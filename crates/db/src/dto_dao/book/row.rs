//! The base select and its row mapping: BOOK (14 columns) + MEDIA (11) + BOOK_METADATA (18) +
//! READ_PROGRESS (10) + SERIES_METADATA.TITLE (1); column offsets are tied to `SELECT_CLAUSE`
//! and must stay in sync with it.

use crate::dao::{get_date, get_datetime, get_datetime_opt};
use crate::error::Result;
use kmrs_core::dto::book::{BookDto, BookMetadataDto, MediaDto, NotableEntityDto, ReadProgressDto};
use kmrs_core::dto::common::{AuthorDto, WebLinkDto};
use kmrs_core::dto::url_to_file_path;
use rusqlite::types::Value;
use rusqlite::{params_from_iter, Connection, Row};
use std::collections::{BTreeSet, HashMap};

pub(super) const SELECT_CLAUSE: &str = "SELECT \
 BOOK.ID, BOOK.NAME, BOOK.URL, BOOK.FILE_LAST_MODIFIED, BOOK.SERIES_ID, BOOK.LIBRARY_ID, \
 BOOK.FILE_SIZE, BOOK.NUMBER, BOOK.FILE_HASH, BOOK.FILE_HASH_KOREADER, BOOK.DELETED_DATE, \
 BOOK.ONESHOT, BOOK.CREATED_DATE, BOOK.LAST_MODIFIED_DATE, \
 MEDIA.BOOK_ID, MEDIA.STATUS, MEDIA.MEDIA_TYPE, MEDIA.COMMENT, MEDIA.PAGE_COUNT, \
 MEDIA.EPUB_DIVINA_COMPATIBLE, MEDIA.EPUB_IS_KEPUB, MEDIA.EXTENSION_CLASS, \
 MEDIA.EXTENSION_VALUE_BLOB, MEDIA.CREATED_DATE, MEDIA.LAST_MODIFIED_DATE, \
 BOOK_METADATA.BOOK_ID, BOOK_METADATA.TITLE, BOOK_METADATA.TITLE_LOCK, BOOK_METADATA.SUMMARY, \
 BOOK_METADATA.SUMMARY_LOCK, BOOK_METADATA.NUMBER, BOOK_METADATA.NUMBER_LOCK, \
 BOOK_METADATA.NUMBER_SORT, BOOK_METADATA.NUMBER_SORT_LOCK, BOOK_METADATA.RELEASE_DATE, \
 BOOK_METADATA.RELEASE_DATE_LOCK, BOOK_METADATA.AUTHORS_LOCK, BOOK_METADATA.TAGS_LOCK, \
 BOOK_METADATA.ISBN, BOOK_METADATA.ISBN_LOCK, BOOK_METADATA.LINKS_LOCK, \
 BOOK_METADATA.CREATED_DATE, BOOK_METADATA.LAST_MODIFIED_DATE, \
 READ_PROGRESS.BOOK_ID, READ_PROGRESS.USER_ID, READ_PROGRESS.PAGE, READ_PROGRESS.COMPLETED, \
 READ_PROGRESS.READ_DATE, READ_PROGRESS.DEVICE_ID, READ_PROGRESS.DEVICE_NAME, \
 READ_PROGRESS.LOCATOR, READ_PROGRESS.CREATED_DATE, READ_PROGRESS.LAST_MODIFIED_DATE, \
 SERIES_METADATA.TITLE, BOOK_METADATA.NOTABLE_ENTITIES_LOCK";

// column offsets within a base-select row
const B_NAME: usize = 1;
const B_URL: usize = 2;
const B_FILE_LAST_MODIFIED: usize = 3;
const B_SERIES_ID: usize = 4;
const B_LIBRARY_ID: usize = 5;
const B_FILE_SIZE: usize = 6;
const B_NUMBER: usize = 7;
const B_FILE_HASH: usize = 8;
const B_DELETED_DATE: usize = 10;
const B_ONESHOT: usize = 11;
const B_CREATED_DATE: usize = 12;
const B_LAST_MODIFIED_DATE: usize = 13;
const M_STATUS: usize = 15;
const M_MEDIA_TYPE: usize = 16;
const M_COMMENT: usize = 17;
const M_PAGE_COUNT: usize = 18;
const M_EPUB_DIVINA_COMPATIBLE: usize = 19;
const M_EPUB_IS_KEPUB: usize = 20;
const D_TITLE: usize = 26;
const D_TITLE_LOCK: usize = 27;
const D_SUMMARY: usize = 28;
const D_SUMMARY_LOCK: usize = 29;
const D_NUMBER: usize = 30;
const D_NUMBER_LOCK: usize = 31;
const D_NUMBER_SORT: usize = 32;
const D_NUMBER_SORT_LOCK: usize = 33;
const D_RELEASE_DATE: usize = 34;
const D_RELEASE_DATE_LOCK: usize = 35;
const D_AUTHORS_LOCK: usize = 36;
const D_TAGS_LOCK: usize = 37;
const D_ISBN: usize = 38;
const D_ISBN_LOCK: usize = 39;
const D_LINKS_LOCK: usize = 40;
const D_CREATED_DATE: usize = 41;
const D_LAST_MODIFIED_DATE: usize = 42;
const R_USER_ID: usize = 44;
const R_PAGE: usize = 45;
const R_COMPLETED: usize = 46;
const R_READ_DATE: usize = 47;
const R_DEVICE_ID: usize = 48;
const R_DEVICE_NAME: usize = 49;
const R_CREATED_DATE: usize = 51;
const R_LAST_MODIFIED_DATE: usize = 52;
const SD_TITLE: usize = 53;
const D_NOTABLE_ENTITIES_LOCK: usize = 54;

pub(super) fn fetch_and_map(
    conn: &Connection,
    sql: &str,
    params: Vec<Value>,
) -> Result<Vec<BookDto>> {
    let mut stmt = conn.prepare(sql)?;
    let mut dtos = stmt
        .query_map(params_from_iter(params), row_to_dto)?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    fill_children(conn, &mut dtos)?;
    Ok(dtos)
}

/// Second-pass batch fetch of authors/tags/links for the page's books (`fetchAndMap`)
pub(super) fn fill_children(conn: &Connection, dtos: &mut [BookDto]) -> Result<()> {
    if dtos.is_empty() {
        return Ok(());
    }
    let ids: Vec<String> = dtos.iter().map(|d| d.id.clone()).collect();
    let mut authors: HashMap<String, Vec<AuthorDto>> = HashMap::new();
    let mut notable_entities: HashMap<String, Vec<NotableEntityDto>> = HashMap::new();
    let mut tags: HashMap<String, Vec<String>> = HashMap::new();
    let mut links: HashMap<String, Vec<WebLinkDto>> = HashMap::new();
    for chunk in ids.chunks(500) {
        let ph = chunk.iter().map(|_| "?").collect::<Vec<_>>().join(", ");
        let params: Vec<Value> = chunk.iter().map(|i| Value::Text(i.clone())).collect();

        let mut stmt = conn.prepare(&format!(
            "SELECT BOOK_ID, NAME, ROLE FROM BOOK_METADATA_AUTHOR WHERE BOOK_ID IN ({ph})"
        ))?;
        let rows = stmt.query_map(params_from_iter(&params), |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, Option<String>>(1)?,
                r.get::<_, String>(2)?,
            ))
        })?;
        for row in rows {
            let (book_id, name, role) = row?;
            // Kotlin filters out null names
            if let Some(name) = name {
                authors
                    .entry(book_id)
                    .or_default()
                    .push(AuthorDto { name, role });
            }
        }

        let mut stmt = conn.prepare(&format!(
            "SELECT BOOK_ID, KIND, NAME FROM BOOK_METADATA_NOTABLE_ENTITIES WHERE BOOK_ID IN ({ph})"
        ))?;
        let rows = stmt.query_map(params_from_iter(&params), |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        })?;
        for row in rows {
            let (book_id, kind, name) = row?;
            notable_entities
                .entry(book_id)
                .or_default()
                .push(NotableEntityDto { kind, name });
        }

        let mut stmt = conn.prepare(&format!(
            "SELECT BOOK_ID, TAG FROM BOOK_METADATA_TAG WHERE BOOK_ID IN ({ph})"
        ))?;
        let rows = stmt.query_map(params_from_iter(&params), |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })?;
        for row in rows {
            let (book_id, tag) = row?;
            tags.entry(book_id).or_default().push(tag);
        }

        let mut stmt = conn.prepare(&format!(
            "SELECT BOOK_ID, LABEL, URL FROM BOOK_METADATA_LINK WHERE BOOK_ID IN ({ph})"
        ))?;
        let rows = stmt.query_map(params_from_iter(&params), |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        })?;
        for row in rows {
            let (book_id, label, url) = row?;
            links
                .entry(book_id)
                .or_default()
                .push(WebLinkDto { label, url });
        }
    }
    for dto in dtos.iter_mut() {
        if let Some(a) = authors.remove(&dto.id) {
            dto.metadata.authors = a;
        }
        if let Some(ne) = notable_entities.remove(&dto.id) {
            dto.metadata.notable_entities = ne;
        }
        if let Some(t) = tags.remove(&dto.id) {
            dto.metadata.tags = t.into_iter().collect();
        }
        if let Some(l) = links.remove(&dto.id) {
            dto.metadata.links = l;
        }
    }
    Ok(())
}

pub(super) fn row_to_dto(row: &Row<'_>) -> rusqlite::Result<BookDto> {
    let media_type: Option<String> = row.get(M_MEDIA_TYPE)?;
    let media_type = media_type.unwrap_or_default();
    let comment: Option<String> = row.get(M_COMMENT)?;
    let read_progress = match row.get::<_, Option<String>>(R_USER_ID)? {
        Some(_) => Some(ReadProgressDto {
            page: row.get(R_PAGE)?,
            completed: row.get(R_COMPLETED)?,
            read_date: get_datetime(row, R_READ_DATE)?,
            created: get_datetime(row, R_CREATED_DATE)?,
            last_modified: get_datetime(row, R_LAST_MODIFIED_DATE)?,
            device_id: row.get(R_DEVICE_ID)?,
            device_name: row.get(R_DEVICE_NAME)?,
        }),
        None => None,
    };
    let series_title: Option<String> = row.get(SD_TITLE)?;
    let url: String = row.get(B_URL)?;
    let file_size: i64 = row.get(B_FILE_SIZE)?;
    let deleted_date = get_datetime_opt(row, B_DELETED_DATE)?;
    Ok(BookDto {
        id: row.get(0)?,
        series_id: row.get(B_SERIES_ID)?,
        // jOOQ feeds the (nullable) join column into a non-null DTO field and would NPE;
        // an empty string keeps the JSON contract instead
        series_title: series_title.unwrap_or_default(),
        library_id: row.get(B_LIBRARY_ID)?,
        name: row.get(B_NAME)?,
        url: url_to_file_path(&url),
        number: row.get(B_NUMBER)?,
        created: get_datetime(row, B_CREATED_DATE)?,
        last_modified: get_datetime(row, B_LAST_MODIFIED_DATE)?,
        file_last_modified: get_datetime(row, B_FILE_LAST_MODIFIED)?,
        size_bytes: file_size,
        size: BookDto::size_of(file_size),
        media: MediaDto {
            status: row.get(M_STATUS)?,
            media_profile: MediaDto::media_profile_of(&media_type),
            media_type,
            pages_count: row.get(M_PAGE_COUNT)?,
            comment: comment.unwrap_or_default(),
            epub_divina_compatible: row.get(M_EPUB_DIVINA_COMPATIBLE)?,
            epub_is_kepub: row.get(M_EPUB_IS_KEPUB)?,
        },
        metadata: BookMetadataDto {
            title: row.get(D_TITLE)?,
            title_lock: row.get(D_TITLE_LOCK)?,
            summary: row.get(D_SUMMARY)?,
            summary_lock: row.get(D_SUMMARY_LOCK)?,
            number: row.get(D_NUMBER)?,
            number_lock: row.get(D_NUMBER_LOCK)?,
            number_sort: row.get(D_NUMBER_SORT)?,
            number_sort_lock: row.get(D_NUMBER_SORT_LOCK)?,
            release_date: get_date(row, D_RELEASE_DATE)?,
            release_date_lock: row.get(D_RELEASE_DATE_LOCK)?,
            authors: vec![],
            authors_lock: row.get(D_AUTHORS_LOCK)?,
            notable_entities: vec![],
            notable_entities_lock: row.get(D_NOTABLE_ENTITIES_LOCK)?,
            tags: BTreeSet::new(),
            tags_lock: row.get(D_TAGS_LOCK)?,
            isbn: row.get(D_ISBN)?,
            isbn_lock: row.get(D_ISBN_LOCK)?,
            links: vec![],
            links_lock: row.get(D_LINKS_LOCK)?,
            created: get_datetime(row, D_CREATED_DATE)?,
            last_modified: get_datetime(row, D_LAST_MODIFIED_DATE)?,
        },
        read_progress,
        deleted: deleted_date.is_some(),
        file_hash: row.get(B_FILE_HASH)?,
        oneshot: row.get(B_ONESHOT)?,
    })
}
