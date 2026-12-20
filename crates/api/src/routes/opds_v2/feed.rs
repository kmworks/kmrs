//! Shared feed plumbing: paged metadata, the OPDS JSON response, system-zone timestamps
//! and the searcher-backed DTO DAOs.

use super::dto::FeedMetadataDto;
use super::MEDIATYPE_OPDS_JSON;
use axum::http::{header, HeaderValue};
use axum::response::Response;
use kmrs_db::dto_dao::book::BookDtoDao;
use kmrs_db::dto_dao::series::SeriesDtoDao;
use kmrs_db::dto_dao::PageRequest;
use kmrs_service::search_index::searcher;
use kmrs_service::state::AppState;
use time::OffsetDateTime;

pub(super) fn non_empty(value: String) -> Option<String> {
    if value.trim().is_empty() {
        None
    } else {
        Some(value)
    }
}

/// `LocalDateTime.atZone(systemDefault())`: re-labels the naive wall clock with the system zone
pub(super) fn at_system_zone(dt: OffsetDateTime) -> OffsetDateTime {
    dt.replace_offset(kmrs_core::time_codec::system_offset_for_wall_clock(dt))
}

/// `LocalDateTime.toZonedDateTime()`: converts the UTC instant to the system zone
pub(super) fn utc_to_system_zone(dt: OffsetDateTime) -> OffsetDateTime {
    kmrs_core::time_codec::to_zoned_date_time(dt)
}

pub(super) fn now_system() -> OffsetDateTime {
    kmrs_core::time_codec::to_zoned_date_time(OffsetDateTime::now_utc())
}

pub(super) fn feed_metadata_page(title: &str, page: &PageRequest, total: i64) -> FeedMetadataDto {
    FeedMetadataDto {
        title: title.to_string(),
        items_per_page: Some(page.size),
        current_page: Some(page.page + 1),
        number_of_items: Some(total),
        ..Default::default()
    }
}

pub(super) fn opds_json(mut response: Response) -> Response {
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static(MEDIATYPE_OPDS_JSON),
    );
    response
}

pub(super) fn book_dao(state: &AppState) -> BookDtoDao {
    BookDtoDao::new(state.db.clone()).with_searcher(Some(searcher(state)))
}

pub(super) fn series_dao(state: &AppState) -> SeriesDtoDao {
    SeriesDtoDao::new(state.db.clone()).with_searcher(Some(searcher(state)))
}
