//! Response plumbing shared by the endpoints that serve book content: Last-Modified/304,
//! Content-Type defaulting and the media error to HTTP status mapping.

use crate::error::ApiError;
use crate::http::headers::format_http_date;
use axum::http::{HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use kmrs_core::model::media::Media;
use kmrs_media::detect;
use kmrs_media::error::MediaError;

pub(super) fn last_modified_millis(media: &Media) -> i64 {
    (media.last_modified_date.unix_timestamp_nanos() / 1_000_000) as i64
}

pub(super) fn set_last_modified(response: &mut Response, media: &Media) {
    response.headers_mut().insert(
        axum::http::header::LAST_MODIFIED,
        HeaderValue::from_str(&format_http_date(last_modified_millis(media) / 1000)).unwrap(),
    );
}

pub(super) fn not_modified_response(media: &Media) -> Response {
    let mut response = StatusCode::NOT_MODIFIED.into_response();
    set_last_modified(&mut response, media);
    response
}

/// `getMediaTypeOrDefault` for a Content-Type header
pub(super) fn content_type_header(media_type: Option<&str>) -> HeaderValue {
    HeaderValue::from_str(&detect::media_type_or_default(media_type)).unwrap()
}

/// Maps media errors to the HTTP statuses of `getBookPageInternal` / `getBookPageRawInternal`
pub(super) fn map_media_error(error: MediaError) -> ApiError {
    match error {
        MediaError::NotReady => ApiError::not_found("Book analysis failed"),
        MediaError::PageOutOfBounds(_) => ApiError::bad_request("Page number does not exist"),
        MediaError::Conversion(message) => ApiError::not_found(message),
        MediaError::NoSuchFile(path) => {
            tracing::warn!("File not found: {path}");
            ApiError::not_found("File not found, it may have moved")
        }
        // MediaUnsupportedException is uncaught by getBookPageInternal → 500
        MediaError::Unsupported { message, .. } => ApiError::Internal(message),
        MediaError::EntryNotFound(message) => ApiError::Internal(message),
        error @ (MediaError::Other(_) | MediaError::NoThumbnail) => {
            ApiError::Internal(error.to_string())
        }
    }
}
