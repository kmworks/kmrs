//! Page streaming for WebPub readers, with the media lookup, conversion and
//! conditional-request handling it needs.

use super::auth::require_auth;
use crate::auth::MaybeAuth;
use crate::error::ApiError;
use crate::http::headers::{check_not_modified, format_http_date};
use crate::http::pagination::{QueryExt, QueryPageable};
use crate::routes::restriction;
use axum::extract::{Path, Request, State};
use axum::http::{header, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use kmrs_core::dto::url_to_file_path;
use kmrs_core::model::media::Media;
use kmrs_core::model::user::UserRole;
use kmrs_db::dao::book::BookDao;
use kmrs_db::dao::media::MediaDao;
use kmrs_media::container;
use kmrs_media::image::ImageType;
use kmrs_service::state::AppState;

pub(super) fn require_media(state: &AppState, book_id: &str) -> Result<Media, ApiError> {
    MediaDao::new(state.db.clone())
        .find_by_id(book_id)?
        .ok_or_else(|| ApiError::Internal(format!("no media for book {book_id}")))
}

fn last_modified_millis(media: &Media) -> i64 {
    (media.last_modified_date.unix_timestamp_nanos() / 1_000_000) as i64
}

fn set_last_modified(response: &mut Response, media: &Media) {
    response.headers_mut().insert(
        header::LAST_MODIFIED,
        HeaderValue::from_str(&format_http_date(last_modified_millis(media) / 1000)).unwrap(),
    );
}

fn not_modified_response(media: &Media) -> Response {
    let mut response = StatusCode::NOT_MODIFIED.into_response();
    set_last_modified(&mut response, media);
    response
}

fn parse_convert(convert: Option<&str>) -> Result<Option<ImageType>, ApiError> {
    match convert {
        None => Ok(None),
        Some("") => Ok(None),
        Some(c) if c.eq_ignore_ascii_case("jpeg") => Ok(Some(ImageType::Jpeg)),
        Some(c) if c.eq_ignore_ascii_case("png") => Ok(Some(ImageType::Png)),
        Some(c) => Err(ApiError::bad_request(format!(
            "Invalid conversion format: {c}"
        ))),
    }
}

fn map_media_error(error: kmrs_media::MediaError) -> ApiError {
    match error {
        kmrs_media::MediaError::NotReady => ApiError::not_found("Book analysis failed"),
        kmrs_media::MediaError::PageOutOfBounds(_) => {
            ApiError::bad_request("Page number does not exist")
        }
        kmrs_media::MediaError::Conversion(message) => ApiError::not_found(message),
        kmrs_media::MediaError::NoSuchFile(path) => {
            tracing::warn!("File not found: {path}");
            ApiError::not_found("File not found, it may have moved")
        }
        kmrs_media::MediaError::Unsupported { message, .. } => ApiError::Internal(message),
        kmrs_media::MediaError::EntryNotFound(message) => ApiError::Internal(message),
        error @ (kmrs_media::MediaError::Other(_) | kmrs_media::MediaError::NoThumbnail) => {
            ApiError::Internal(error.to_string())
        }
    }
}

pub(super) async fn get_book_page(
    state: State<AppState>,
    auth: MaybeAuth,
    qp: QueryPageable,
    Path((book_id, page_number)): Path<(String, i32)>,
    request: Request,
) -> Result<Response, ApiError> {
    let (parts, _body) = request.into_parts();
    let auth = match require_auth(&auth, &parts, &state) {
        Ok(a) => a,
        Err(r) => return Ok(*r),
    };
    auth.require_role(UserRole::PageStreaming)?;
    let convert = parse_convert(qp.params.first("convert"))?;

    let Some(book) = BookDao::new(state.db.clone()).find_by_id(&book_id)? else {
        return Err(ApiError::not_found(""));
    };
    let media = require_media(&state, &book_id)?;
    if check_not_modified(last_modified_millis(&media), &parts.headers) {
        return Ok(not_modified_response(&media));
    }
    restriction::check_book(&state, &auth.user, &book)?;

    let path = std::path::PathBuf::from(url_to_file_path(&book.url));
    let name = book.name.clone();
    let media_clone = media.clone();
    let number = usize::try_from(page_number).unwrap_or(usize::MAX);
    let page_content = tokio::task::spawn_blocking(move || {
        container::get_book_page(&path, &name, &media_clone, number, convert, None)
    })
    .await
    .map_err(|e| ApiError::Internal(e.to_string()))?
    .map_err(map_media_error)?;

    Ok(crate::routes::books::image_page_response(
        &book,
        &media,
        page_number,
        page_content,
        true,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::routes::collections::tests::{call, get, seed_base, test_state, ADMIN_KEY};
    use crate::routes::opds_v2::router;
    use crate::routes::opds_v2::test_support::seed_zip_book;

    #[tokio::test]
    async fn pages_endpoint_serves_page_as_is() {
        let state = test_state();
        seed_base(&state.db);
        seed_zip_book(&state.db, "l1", "s9", "b9");
        let (status, headers, body) = call(
            &state,
            router(),
            get("/opds/v2/books/b9/pages/1", ADMIN_KEY),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(headers[header::CONTENT_TYPE].to_str().unwrap(), "image/png");
        assert_eq!(
            headers[header::CONTENT_DISPOSITION].to_str().unwrap(),
            "inline; filename=\"=?UTF-8?Q?b9-1.png?=\"; filename*=UTF-8''b9-1.png"
        );
        assert!(headers.contains_key(header::LAST_MODIFIED));
        assert_eq!(
            headers[header::CONTENT_SECURITY_POLICY],
            "default-src 'none'; style-src 'unsafe-inline'; sandbox"
        );
        assert!(!body.is_empty());

        let mut request = get("/opds/v2/books/b9/pages/1", ADMIN_KEY);
        request.headers_mut().insert(
            header::IF_MODIFIED_SINCE,
            headers[header::LAST_MODIFIED].clone(),
        );
        let (status, headers, body) = call(&state, router(), request).await;
        assert_eq!(status, StatusCode::NOT_MODIFIED);
        assert!(!headers.contains_key(header::CONTENT_SECURITY_POLICY));
        assert!(body.is_empty());
    }

    #[tokio::test]
    async fn pages_endpoint_converted_page_has_csp() {
        let state = test_state();
        seed_base(&state.db);
        seed_zip_book(&state.db, "l1", "s9", "b9");
        let (status, headers, body) = call(
            &state,
            router(),
            get("/opds/v2/books/b9/pages/1?convert=jpeg", ADMIN_KEY),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(headers[header::CONTENT_TYPE], "image/jpeg");
        assert_eq!(
            headers[header::CONTENT_SECURITY_POLICY],
            "default-src 'none'; style-src 'unsafe-inline'; sandbox"
        );
        assert!(body.starts_with(b"\xFF\xD8\xFF"));
    }
}
