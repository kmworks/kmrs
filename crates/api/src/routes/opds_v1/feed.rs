//! Feed building blocks shared by the handlers: entry builders, paging links and
//! zoned feed timestamps.

use super::atom::{AtomLink, Entry, EntryAcq, EntryNav};
use super::urls::{extension_of, file_name_of, sanitize, uri, with_query};
use crate::error::ApiError;
use kmrs_core::dto::book::BookDto;
use kmrs_core::model::library::Library;
use kmrs_core::model::media::Media;
use kmrs_core::search::*;
use kmrs_db::dao::media::MediaDao;
use kmrs_db::dto_dao::{DtoPage, PageRequest, SortOrder as DbSortOrder};
use kmrs_media::container;
use kmrs_service::state::AppState;
use std::collections::BTreeSet;
use time::OffsetDateTime;

/// `ZonedDateTime.now()` (system zone), used for feed `updated` where the Kotlin side has no entity time.
pub(super) fn now_zoned() -> OffsetDateTime {
    kmrs_core::time_codec::to_zoned_date_time(kmrs_core::time_codec::now_utc())
}

/// `LocalDateTime.atZone(ZoneId.systemDefault())`: wall-clock preserved, offset re-tagged.
pub(super) fn at_zone(dt: OffsetDateTime) -> OffsetDateTime {
    dt.replace_offset(kmrs_core::time_codec::system_offset_for_wall_clock(dt))
}

pub(super) fn link_start(base: &str) -> AtomLink {
    AtomLink::nav("start", uri(base, "/catalog"))
}

pub(super) fn link_page<T>(
    builder: &str,
    page: &DtoPage<T>,
    pageable_page: u32,
    size: u32,
) -> Vec<AtomLink> {
    let total_pages = if size == 0 {
        0
    } else {
        (page.total as u64).div_ceil(size as u64) as u32
    };
    let mut links = vec![];
    if pageable_page > 0 {
        links.push(AtomLink::nav(
            "previous",
            with_query(builder, &[("page", &(pageable_page - 1).to_string())]),
        ));
    }
    if pageable_page + 1 < total_pages {
        links.push(AtomLink::nav(
            "next",
            with_query(builder, &[("page", &(pageable_page + 1).to_string())]),
        ));
    }
    links
}

pub(super) fn page_request(page: u32, size: u32, sort: Vec<DbSortOrder>) -> PageRequest {
    PageRequest {
        page,
        size,
        unpaged: false,
        sort,
    }
}

pub(super) fn series_entry_nav(series: &kmrs_core::dto::series::SeriesDto, base: &str) -> Entry {
    Entry::Nav(EntryNav {
        title: series.metadata.title.clone(),
        updated: series.last_modified,
        id: series.id.clone(),
        content: String::new(),
        link: AtomLink::nav("subsection", uri(base, &format!("/series/{}", series.id))),
    })
}

pub(super) fn library_entry_nav(library: &Library, base: &str) -> Entry {
    Entry::Nav(EntryNav {
        title: library.name.clone(),
        updated: at_zone(library.last_modified_date),
        id: library.id.clone(),
        content: String::new(),
        link: AtomLink::nav(
            "subsection",
            uri(base, &format!("/libraries/{}", library.id)),
        ),
    })
}

pub(super) fn collection_entry_nav(
    collection: &kmrs_core::dto::collection::CollectionDto,
    base: &str,
) -> Entry {
    Entry::Nav(EntryNav {
        title: collection.name.clone(),
        updated: at_zone(collection.last_modified_date),
        id: collection.id.clone(),
        content: String::new(),
        link: AtomLink::nav(
            "subsection",
            uri(base, &format!("/collections/{}", collection.id)),
        ),
    })
}

pub(super) fn readlist_entry_nav(
    readlist: &kmrs_core::dto::readlist::ReadListDto,
    base: &str,
) -> Entry {
    Entry::Nav(EntryNav {
        title: readlist.name.clone(),
        updated: at_zone(readlist.last_modified_date),
        id: readlist.id.clone(),
        content: String::new(),
        link: AtomLink::nav(
            "subsection",
            uri(base, &format!("/readlists/{}", readlist.id)),
        ),
    })
}

const PSE_SUPPORTED: [&str; 3] = ["image/jpeg", "image/png", "image/gif"];

fn book_entry_acq(book: &BookDto, media: &Media, prepend: &str, base: &str) -> Entry {
    let profile = container::media_profile(media.media_type.as_deref());
    let media_types: Vec<&str> = match profile {
        Some(MediaProfile::Divina) => media
            .pages
            .iter()
            .map(|p| p.media_type.as_str())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect(),
        Some(MediaProfile::Pdf) => vec!["image/jpeg"],
        Some(MediaProfile::Epub) if media.epub_divina_compatible => media
            .pages
            .iter()
            .map(|p| p.media_type.as_str())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect(),
        _ => vec![],
    };

    let (page, read_date) = match &book.read_progress {
        Some(rp) => (Some(rp.page), Some(rp.read_date)),
        None => (None, None),
    };
    let streaming = if media_types.is_empty() {
        None
    } else if media_types.len() == 1 && PSE_SUPPORTED.contains(&media_types[0]) {
        Some(AtomLink::page_streaming(
            media_types[0],
            uri(base, &format!("/books/{}/pages/", book.id)) + "{pageNumber}",
            media.page_count,
            page,
            read_date,
        ))
    } else {
        Some(AtomLink::page_streaming(
            "image/jpeg",
            uri(base, &format!("/books/{}/pages/", book.id)) + "{pageNumber}?convert=jpeg",
            media.page_count,
            page,
            read_date,
        ))
    };

    let mut content = format!("{} - {}", extension_of(&book.url).to_lowercase(), book.size);
    if !book.metadata.summary.is_empty() {
        content.push_str(&format!("\n\n{}", book.metadata.summary));
    }

    let mut links = vec![
        AtomLink::image_thumbnail(
            "image/jpeg",
            uri(base, &format!("/books/{}/thumbnail/small", book.id)),
        ),
        AtomLink::image(
            "image/jpeg",
            uri(base, &format!("/books/{}/thumbnail", book.id)),
        ),
        AtomLink::file_acquisition(
            media.media_type.as_deref(),
            uri(
                base,
                &format!(
                    "/books/{}/file/{}",
                    book.id,
                    sanitize(file_name_of(&book.url))
                ),
            ),
        ),
    ];
    links.extend(streaming);

    Entry::Acq(EntryAcq {
        title: format!("{prepend}{}", book.metadata.title),
        updated: kmrs_core::time_codec::to_zoned_date_time(book.last_modified),
        id: book.id.clone(),
        content: content.replace('\n', "<br/>"),
        authors: book
            .metadata
            .authors
            .iter()
            .map(|a| a.name.clone())
            .collect(),
        links,
    })
}

pub(super) fn entries_with_series_title(
    state: &AppState,
    books: &[BookDto],
    base: &str,
) -> Result<Vec<Entry>, ApiError> {
    entries_with_prepend(state, books, base, |book| {
        format!("{} {}: ", book.series_title, book.metadata.number)
    })
}

/// Book entries without the series-title prepend (komga only prepends in the
/// keep-reading/on-deck/latest/readlist feeds, not in the series detail feed).
pub(super) fn entries_plain(
    state: &AppState,
    books: &[BookDto],
    base: &str,
) -> Result<Vec<Entry>, ApiError> {
    entries_with_prepend(state, books, base, |_| String::new())
}

fn entries_with_prepend(
    state: &AppState,
    books: &[BookDto],
    base: &str,
    prepend: impl Fn(&BookDto) -> String,
) -> Result<Vec<Entry>, ApiError> {
    let dao = MediaDao::new(state.db.clone());
    books
        .iter()
        .map(|book| {
            let media = dao
                .find_by_id(&book.id)?
                .ok_or_else(|| ApiError::Internal(format!("no media for book {}", book.id)))?;
            Ok(book_entry_acq(book, &media, &prepend(book), base))
        })
        .collect()
}
