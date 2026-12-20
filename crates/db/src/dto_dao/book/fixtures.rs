//! Shared seed data and request builders for the book DTO DAO tests.

use super::BookDtoDao;
use crate::dto_dao::{DtoPage, PageRequest};
use crate::migrate::Migrator;
use crate::pool::Database;
use crate::{main_migrations, Placeholders};
use kmrs_core::dto::book::BookDto;
use kmrs_core::model::user::ContentRestrictions;
use kmrs_core::search::{BookSearch, Equality, SearchConditionBook, SearchContext};
use rusqlite::{params, Connection};
use std::collections::BTreeSet;

pub(super) fn db() -> Database {
    let db = Database::open_in_memory(true).unwrap();
    let migrations = main_migrations();
    Migrator::new(&migrations, Placeholders::default())
        .migrate(&db.rw().unwrap())
        .unwrap();
    db
}

pub(super) fn insert_library(conn: &Connection, id: &str) {
    conn.execute(
        "INSERT INTO LIBRARY (ID, NAME, ROOT) VALUES (?, ?, ?)",
        params![id, format!("lib-{id}"), format!("file:/{id}/")],
    )
    .unwrap();
}

pub(super) fn insert_series(
    conn: &Connection,
    id: &str,
    library_id: &str,
    book_count: i32,
    oneshot: bool,
) {
    conn.execute(
        "INSERT INTO SERIES (ID, NAME, URL, FILE_LAST_MODIFIED, LIBRARY_ID, BOOK_COUNT, ONESHOT) \
         VALUES (?, ?, ?, '2020-01-01 00:00:00.0', ?, ?, ?)",
        params![
            id,
            format!("series-{id}"),
            format!("file:/lib/{id}/"),
            library_id,
            book_count,
            oneshot
        ],
    )
    .unwrap();
}

pub(super) fn insert_series_metadata(
    conn: &Connection,
    series_id: &str,
    title_sort: &str,
    publisher: &str,
    age_rating: Option<i32>,
) {
    conn.execute(
        "INSERT INTO SERIES_METADATA (SERIES_ID, STATUS, TITLE, TITLE_SORT, PUBLISHER, AGE_RATING) \
         VALUES (?, 'ONGOING', ?, ?, ?, ?)",
        params![series_id, format!("title-{series_id}"), title_sort, publisher, age_rating],
    )
    .unwrap();
}

#[allow(clippy::too_many_arguments)]
pub(super) fn insert_book(
    conn: &Connection,
    id: &str,
    series_id: &str,
    library_id: &str,
    file_size: i64,
    file_hash: &str,
    deleted: bool,
    oneshot: bool,
) {
    conn.execute(
        "INSERT INTO BOOK (ID, NAME, URL, FILE_LAST_MODIFIED, SERIES_ID, LIBRARY_ID, FILE_SIZE, \
         FILE_HASH, DELETED_DATE, ONESHOT) \
         VALUES (?, ?, ?, '2020-01-01 00:00:00.0', ?, ?, ?, ?, ?, ?)",
        params![
            id,
            format!("book-{id}"),
            format!("file:/lib/{id}.cbz"),
            series_id,
            library_id,
            file_size,
            file_hash,
            if deleted {
                Some("2021-01-01 00:00:00.0")
            } else {
                None
            },
            oneshot,
        ],
    )
    .unwrap();
}

pub(super) fn insert_media(
    conn: &Connection,
    book_id: &str,
    status: &str,
    media_type: &str,
    page_count: i32,
) {
    conn.execute(
        "INSERT INTO MEDIA (BOOK_ID, STATUS, MEDIA_TYPE, PAGE_COUNT) VALUES (?, ?, ?, ?)",
        params![book_id, status, media_type, page_count],
    )
    .unwrap();
}

pub(super) fn insert_book_metadata(
    conn: &Connection,
    book_id: &str,
    title: &str,
    number_sort: f32,
    release_date: Option<&str>,
) {
    conn.execute(
        "INSERT INTO BOOK_METADATA (BOOK_ID, TITLE, NUMBER, NUMBER_SORT, RELEASE_DATE) \
         VALUES (?, ?, ?, ?, ?)",
        params![
            book_id,
            title,
            number_sort.to_string(),
            number_sort,
            release_date
        ],
    )
    .unwrap();
}

pub(super) fn insert_read_progress(
    conn: &Connection,
    book_id: &str,
    user_id: &str,
    page: i32,
    completed: bool,
) {
    conn.execute(
        "INSERT INTO READ_PROGRESS (BOOK_ID, USER_ID, PAGE, COMPLETED) VALUES (?, ?, ?, ?)",
        params![book_id, user_id, page, completed],
    )
    .unwrap();
}

pub(super) fn insert_read_progress_series(
    conn: &Connection,
    series_id: &str,
    user_id: &str,
    read: i32,
    in_progress: i32,
    most_recent: Option<&str>,
) {
    conn.execute(
        "INSERT INTO READ_PROGRESS_SERIES (SERIES_ID, USER_ID, READ_COUNT, IN_PROGRESS_COUNT, \
         MOST_RECENT_READ_DATE) VALUES (?, ?, ?, ?, ?)",
        params![series_id, user_id, read, in_progress, most_recent],
    )
    .unwrap();
}

/// Base dataset: l1/s1(b1,b2,b3) + l1/s2(b4,b5) + l2/s3(b6 oneshot+deleted)
pub(super) fn base_db() -> Database {
    let db = db();
    let conn = db.rw().unwrap();
    insert_library(&conn, "l1");
    insert_library(&conn, "l2");
    conn.execute(
        "INSERT INTO USER (ID, EMAIL, PASSWORD) VALUES ('u1', 'u1@example.org', 'x')",
        [],
    )
    .unwrap();
    for (id, lib, count, oneshot) in [
        ("s1", "l1", 3, false),
        ("s2", "l1", 2, false),
        ("s3", "l2", 1, true),
    ] {
        insert_series(&conn, id, lib, count, oneshot);
    }
    insert_series_metadata(&conn, "s1", "Alpha", "P1", None);
    insert_series_metadata(&conn, "s2", "beta", "p2", Some(18));
    insert_series_metadata(&conn, "s3", "Gamma", "P1", None);
    conn.execute(
        "INSERT INTO SERIES_METADATA_SHARING (SERIES_ID, LABEL) VALUES ('s2', 'kids')",
        [],
    )
    .unwrap();

    insert_book(&conn, "b1", "s1", "l1", 100, "h1", false, false);
    insert_book(&conn, "b2", "s1", "l1", 100, "h1", false, false);
    insert_book(&conn, "b3", "s1", "l1", 200, "h2", false, false);
    insert_book(&conn, "b4", "s2", "l1", 999, "h1", false, false);
    insert_book(&conn, "b5", "s2", "l1", 300, "", false, false);
    insert_book(&conn, "b6", "s3", "l2", 300, "h3", true, true);

    insert_media(&conn, "b1", "READY", "application/zip", 10);
    insert_media(&conn, "b2", "ERROR", "application/zip", 0);
    insert_media(&conn, "b3", "READY", "application/pdf", 5);
    insert_media(&conn, "b4", "READY", "application/epub+zip", 7);
    insert_media(&conn, "b5", "UNKNOWN", "application/zip", 0);
    insert_media(&conn, "b6", "READY", "application/zip", 12);

    insert_book_metadata(&conn, "b1", "Book One", 1.0, Some("2020-01-01"));
    insert_book_metadata(&conn, "b2", "Book Two", 2.0, None);
    insert_book_metadata(&conn, "b3", "Book Three", 3.0, Some("2019-01-01"));
    insert_book_metadata(&conn, "b4", "Book Four", 1.0, None);
    insert_book_metadata(&conn, "b5", "Book Five", 2.0, None);
    insert_book_metadata(&conn, "b6", "Book Six", 1.0, None);

    conn.execute(
        "INSERT INTO BOOK_METADATA_AUTHOR (BOOK_ID, NAME, ROLE) VALUES ('b1', 'Miura', 'writer')",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO BOOK_METADATA_TAG (BOOK_ID, TAG) VALUES ('b1', 'action')",
        [],
    )
    .unwrap();

    insert_read_progress(&conn, "b1", "u1", 10, true);
    insert_read_progress(&conn, "b2", "u1", 3, false);
    insert_read_progress(&conn, "b4", "u1", 7, true);
    insert_read_progress_series(&conn, "s1", "u1", 1, 1, Some("2021-01-01 00:00:00.0"));
    insert_read_progress_series(&conn, "s2", "u1", 1, 0, Some("2021-06-01 00:00:00.0"));

    conn.execute(
        "INSERT INTO READLIST (ID, NAME, BOOK_COUNT, ORDERED) VALUES ('rl1', 'rl1', 3, 1)",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO READLIST_BOOK (READLIST_ID, BOOK_ID, NUMBER) \
         VALUES ('rl1', 'b1', 0), ('rl1', 'b3', 1), ('rl1', 'b5', 2)",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO READLIST (ID, NAME, BOOK_COUNT, ORDERED) VALUES ('rl2', 'rl2', 3, 0)",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO READLIST_BOOK (READLIST_ID, BOOK_ID, NUMBER) \
         VALUES ('rl2', 'b1', 0), ('rl2', 'b3', 1), ('rl2', 'b5', 2)",
        [],
    )
    .unwrap();
    db
}

pub(super) fn ctx_user() -> SearchContext {
    SearchContext {
        user_id: Some("u1".to_string()),
        restrictions: ContentRestrictions::default(),
        library_ids: None,
    }
}

pub(super) fn dao(db: &Database) -> BookDtoDao {
    BookDtoDao::new(db.clone())
}

pub(super) fn paged(page: u32, size: u32) -> PageRequest {
    PageRequest {
        page,
        size,
        unpaged: false,
        sort: vec![],
    }
}

pub(super) fn unpaged() -> PageRequest {
    PageRequest {
        page: 0,
        size: 20,
        unpaged: true,
        sort: vec![],
    }
}

pub(super) fn search(condition: Option<SearchConditionBook>) -> BookSearch {
    BookSearch {
        condition,
        full_text_search: None,
    }
}

pub(super) fn is(value: &str) -> Equality<String> {
    Equality::Is {
        value: value.to_string(),
    }
}

pub(super) fn is_not(value: &str) -> Equality<String> {
    Equality::IsNot {
        value: value.to_string(),
    }
}

pub(super) fn ids(page: &DtoPage<BookDto>) -> Vec<String> {
    page.items.iter().map(|b| b.id.clone()).collect()
}

pub(super) fn id_set(page: &DtoPage<BookDto>) -> BTreeSet<String> {
    ids(page).into_iter().collect()
}

pub(super) fn set(ids: &[&str]) -> BTreeSet<String> {
    ids.iter().map(|s| s.to_string()).collect()
}
