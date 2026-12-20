//! Page listing and page streaming (`CommonBookController.getBookPageInternal`): image
//! conversion and resizing, raw pages, and PDF content negotiation on the Accept header.

use super::response::{
    content_type_header, last_modified_millis, map_media_error, not_modified_response,
    set_last_modified,
};
use super::{book_dao, book_path, require_media};
use crate::auth::RequireAuth;
use crate::error::ApiError;
use crate::http::headers::{check_not_modified, content_disposition};
use crate::http::pagination::{QueryExt, QueryPageable};
use crate::routes::restriction;
use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, HeaderValue};
use axum::response::Response;
use axum::Json;
use kmrs_core::dto::book::PageDto;
use kmrs_core::model::book::Book;
use kmrs_core::model::media::{Media, MediaStatus};
use kmrs_core::model::user::{KomgaUser, UserRole};
use kmrs_core::search::MediaProfile;
use kmrs_media::container;
use kmrs_media::detect;
use kmrs_media::error::MediaError;
use kmrs_media::image::ImageType;
use kmrs_service::state::AppState;

const PAGE_CSP_HEADER: &str = "default-src 'none'; style-src 'unsafe-inline'; sandbox";

pub(super) async fn get_book_pages(
    State(state): State<AppState>,
    auth: RequireAuth,
    Path(book_id): Path<String>,
) -> Result<Json<Vec<PageDto>>, ApiError> {
    let Some(book) = book_dao(&state).find_by_id(&book_id)? else {
        return Err(ApiError::not_found(""));
    };
    restriction::check_book(&state, &auth.0.user, &book)?;
    let media = require_media(&state, &book.id)?;
    let pages = match media.status {
        MediaStatus::Unknown => return Err(ApiError::not_found("Book has not been analyzed yet")),
        MediaStatus::Outdated => {
            return Err(ApiError::not_found(
                "Book is outdated and must be re-analyzed",
            ))
        }
        MediaStatus::Error => return Err(ApiError::not_found("Book analysis failed")),
        MediaStatus::Unsupported => {
            return Err(ApiError::not_found("Book format is not supported"))
        }
        MediaStatus::Ready => {
            if container::media_profile(media.media_type.as_deref()) == Some(MediaProfile::Pdf) {
                container::get_pdf_pages_dynamic(&media).map_err(map_media_error)?
            } else {
                media.pages.clone()
            }
        }
    };
    Ok(Json(
        pages
            .iter()
            .enumerate()
            .map(|(index, page)| PageDto {
                number: index as i32 + 1,
                file_name: page.file_name.clone(),
                media_type: page.media_type.clone(),
                width: page.width,
                height: page.height,
                size_bytes: page.file_size,
                size: PageDto::size_of(page.file_size),
            })
            .collect(),
    ))
}

/// `getBookPageRawInternal` maps MediaUnsupportedException to 400, unlike the image path
fn map_media_error_raw(error: MediaError) -> ApiError {
    match error {
        MediaError::Unsupported { message, .. } => ApiError::bad_request(message),
        other => map_media_error(other),
    }
}

struct PageRequestParams {
    convert: Option<String>,
    zero_based: bool,
    content_negotiation: bool,
}

fn page_params(qp: &QueryPageable) -> PageRequestParams {
    PageRequestParams {
        convert: qp.params.first("convert").map(str::to_string),
        zero_based: qp.params.first_bool("zero_based").unwrap_or(false),
        content_negotiation: qp.params.first_bool("contentNegotiation").unwrap_or(true),
    }
}

/// `getBookPageInternal` validates the convert format after content negotiation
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

struct Mime<'a> {
    type_: &'a str,
    subtype: &'a str,
    specificity_rank: u8,
    param_count: usize,
}

fn parse_accept(header: &str) -> Vec<Mime<'_>> {
    header
        .split(',')
        .filter_map(|part| {
            let part = part.trim();
            let (mime, params) = part.split_once(';').unwrap_or((part, ""));
            let (type_, subtype) = mime.trim().split_once('/')?;
            let type_ = type_.trim();
            let subtype = subtype.trim();
            if type_.is_empty() || subtype.is_empty() {
                return None;
            }
            let param_count = if params.is_empty() {
                0
            } else {
                params.split(';').count()
            };
            let specificity_rank = if type_ == "*" {
                2
            } else if subtype == "*" {
                1
            } else {
                0
            };
            Some(Mime {
                type_,
                subtype,
                specificity_rank,
                param_count,
            })
        })
        .collect()
}

/// Spring `MediaType.isCompatibleWith`
fn compatible(mime: &Mime<'_>, type_: &str, subtype: &str) -> bool {
    mime.type_ == "*"
        || (mime.type_ == type_
            && (mime.subtype == "*" || subtype == "*" || mime.subtype == subtype))
}

/// `MimeTypeUtils.sortBySpecificity` (stable): concrete < type/* < */*; different concrete types
/// order lexicographically by type; more parameters is more specific
fn sort_by_specificity(mimes: &mut [Mime<'_>]) {
    mimes.sort_by(|a, b| {
        a.specificity_rank
            .cmp(&b.specificity_rank)
            .then_with(|| a.type_.cmp(b.type_))
            .then_with(|| a.subtype.cmp(b.subtype))
            .then_with(|| b.param_count.cmp(&a.param_count))
    });
}

fn raw_page_response(
    book: &Book,
    media: &Media,
    page_number: i32,
    page_content: container::PageContent,
) -> Response {
    let extension = detect::media_type_to_extension(&page_content.media_type).unwrap_or("");
    let mut response = Response::new(Body::from(page_content.bytes));
    let headers = response.headers_mut();
    headers.insert(
        axum::http::header::CONTENT_DISPOSITION,
        HeaderValue::from_str(&content_disposition(
            "inline",
            &format!("{}-{page_number}{extension}", book.name),
        ))
        .unwrap(),
    );
    headers.insert(
        axum::http::header::CONTENT_TYPE,
        content_type_header(Some(&page_content.media_type)),
    );
    headers.insert(
        axum::http::header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(PAGE_CSP_HEADER),
    );
    set_last_modified(&mut response, media);
    response
}

pub(in crate::routes) fn image_page_response(
    book: &Book,
    media: &Media,
    page_number: i32,
    page_content: container::PageContent,
    with_disposition: bool,
) -> Response {
    // Kotlin quirk: the fallback is "jpeg" without a leading dot
    let extension = detect::media_type_to_extension(&page_content.media_type).unwrap_or("jpeg");
    let mut response = Response::new(Body::from(page_content.bytes));
    let headers = response.headers_mut();
    if with_disposition {
        headers.insert(
            axum::http::header::CONTENT_SECURITY_POLICY,
            HeaderValue::from_static(PAGE_CSP_HEADER),
        );
        headers.insert(
            axum::http::header::CONTENT_DISPOSITION,
            HeaderValue::from_str(&content_disposition(
                "inline",
                &format!("{}-{page_number}{extension}", book.name),
            ))
            .unwrap(),
        );
    }
    headers.insert(
        axum::http::header::CONTENT_TYPE,
        content_type_header(Some(&page_content.media_type)),
    );
    set_last_modified(&mut response, media);
    response
}

/// Page extraction parameters, bundled for `get_page_internal`
pub(crate) struct PageOptions<'a> {
    pub(crate) convert: Option<&'a str>,
    pub(crate) resize_to: Option<u32>,
    pub(crate) accept: Option<String>,
    /// the page thumbnail endpoint is the only one without a Content-Disposition header
    pub(crate) with_disposition: bool,
}

/// `CommonBookController.getBookPageInternal`
pub(crate) async fn get_page_internal(
    state: &AppState,
    user: &KomgaUser,
    headers: &HeaderMap,
    book_id: &str,
    page_number: i32,
    options: PageOptions<'_>,
) -> Result<Response, ApiError> {
    let PageOptions {
        convert,
        resize_to,
        accept,
        with_disposition,
    } = options;
    let Some(book) = book_dao(state).find_by_id(book_id)? else {
        return Err(ApiError::not_found(""));
    };
    let media = require_media(state, book_id)?;
    if check_not_modified(last_modified_millis(&media), headers) {
        return Ok(not_modified_response(&media));
    }
    restriction::check_book(state, user, &book)?;

    let is_pdf = container::media_profile(media.media_type.as_deref()) == Some(MediaProfile::Pdf);
    if is_pdf && resize_to.is_none() {
        if let Some(accept) = accept.as_deref() {
            let mut accepted = parse_accept(accept);
            if accepted.iter().any(|m| compatible(m, "application", "pdf")) {
                accepted
                    .retain(|m| compatible(m, "application", "pdf") || compatible(m, "image", "*"));
                sort_by_specificity(&mut accepted);
                if let Some(first) = accepted.first() {
                    if compatible(first, "application", "pdf") {
                        let page_content = extract_page_raw(&book, &media, page_number).await?;
                        return Ok(raw_page_response(&book, &media, page_number, page_content));
                    }
                }
            }
        }
    }

    let convert = parse_convert(convert)?;
    let page_content = extract_page(&book, &media, page_number, convert, resize_to).await?;
    Ok(image_page_response(
        &book,
        &media,
        page_number,
        page_content,
        with_disposition,
    ))
}

async fn extract_page(
    book: &Book,
    media: &Media,
    page_number: i32,
    convert: Option<ImageType>,
    resize_to: Option<u32>,
) -> Result<container::PageContent, ApiError> {
    let path = book_path(book);
    let name = book.name.clone();
    let media = media.clone();
    let number = usize::try_from(page_number).unwrap_or(usize::MAX);
    tokio::task::spawn_blocking(move || {
        container::get_book_page(&path, &name, &media, number, convert, resize_to)
    })
    .await
    .map_err(|e| ApiError::Internal(e.to_string()))?
    .map_err(map_media_error)
}

async fn extract_page_raw(
    book: &Book,
    media: &Media,
    page_number: i32,
) -> Result<container::PageContent, ApiError> {
    let path = book_path(book);
    let media = media.clone();
    let number = usize::try_from(page_number).unwrap_or(usize::MAX);
    tokio::task::spawn_blocking(move || container::get_page_content_raw(&path, &media, number))
        .await
        .map_err(|e| ApiError::Internal(e.to_string()))?
        .map_err(map_media_error_raw)
}

pub(super) async fn get_book_page_by_number(
    State(state): State<AppState>,
    auth: RequireAuth,
    headers: HeaderMap,
    Path((book_id, page_number)): Path<(String, i32)>,
    qp: QueryPageable,
) -> Result<Response, ApiError> {
    auth.0.require_role(UserRole::PageStreaming)?;
    let params = page_params(&qp);
    let page_number = if params.zero_based {
        page_number + 1
    } else {
        page_number
    };
    let accept = if params.content_negotiation {
        headers
            .get(axum::http::header::ACCEPT)
            .and_then(|v| v.to_str().ok())
            .map(str::to_string)
    } else {
        None
    };
    get_page_internal(
        &state,
        &auth.0.user,
        &headers,
        &book_id,
        page_number,
        PageOptions {
            convert: params.convert.as_deref(),
            resize_to: None,
            accept,
            with_disposition: true,
        },
    )
    .await
}

pub(super) async fn get_book_page_thumbnail_by_number(
    State(state): State<AppState>,
    auth: RequireAuth,
    headers: HeaderMap,
    Path((book_id, page_number)): Path<(String, i32)>,
) -> Result<Response, ApiError> {
    get_page_internal(
        &state,
        &auth.0.user,
        &headers,
        &book_id,
        page_number,
        PageOptions {
            convert: None,
            resize_to: Some(300),
            accept: None,
            with_disposition: false,
        },
    )
    .await
}

pub(super) async fn get_book_page_raw_by_number(
    State(state): State<AppState>,
    auth: RequireAuth,
    headers: HeaderMap,
    Path((book_id, page_number)): Path<(String, i32)>,
) -> Result<Response, ApiError> {
    auth.0.require_role(UserRole::PageStreaming)?;
    let Some(book) = book_dao(&state).find_by_id(&book_id)? else {
        return Err(ApiError::not_found(""));
    };
    let media = require_media(&state, &book_id)?;
    if check_not_modified(last_modified_millis(&media), &headers) {
        return Ok(not_modified_response(&media));
    }
    restriction::check_book(&state, &auth.0.user, &book)?;
    let page_content = extract_page_raw(&book, &media, page_number).await?;
    Ok(raw_page_response(&book, &media, page_number, page_content))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::routes::books::test_support::*;

    use axum::http::StatusCode;

    use tower::ServiceExt;

    #[tokio::test]
    async fn book_pages_and_status_branches() {
        let state = test_state_with_settings();
        let db = state.db.clone();
        seed_library(&db, "l1");
        seed_series(&db, "s1", "l1");
        seed_book(&db, "b1", "s1", "l1", &format!("file:{FIXTURE_ZIP}"));
        seed_book(&db, "b2", "s1", "l1", "file:/data/b2.cbz");
        seed_media(
            &db,
            "b1",
            MediaStatus::Ready,
            detect::APPLICATION_ZIP,
            zip_pages(),
        );
        seed_media(
            &db,
            "b2",
            MediaStatus::Unknown,
            detect::APPLICATION_ZIP,
            vec![],
        );
        seed_user(&db, "admin@example.org", "pw", true);
        let app = test_router(state.clone());

        let (status, _, body) = call(
            &app,
            "GET",
            "/api/v1/books/b1/pages",
            Some(&basic("admin@example.org", "pw")),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let pages = json(&body);
        assert_eq!(pages.as_array().unwrap().len(), 1);
        assert_eq!(pages[0]["number"], 1);
        assert_eq!(pages[0]["fileName"], "komga.png");
        assert_eq!(pages[0]["width"], 48);

        let (status, _, body) = call(
            &app,
            "GET",
            "/api/v1/books/b2/pages",
            Some(&basic("admin@example.org", "pw")),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(
            json(&body)["message"],
            "404 NOT_FOUND \"Book has not been analyzed yet\""
        );
    }

    #[tokio::test]
    async fn book_page_stream() {
        let state = test_state_with_settings();
        let db = state.db.clone();
        seed_library(&db, "l1");
        seed_series(&db, "s1", "l1");
        seed_book(&db, "b1", "s1", "l1", &format!("file:{FIXTURE_ZIP}"));
        seed_media(
            &db,
            "b1",
            MediaStatus::Ready,
            detect::APPLICATION_ZIP,
            zip_pages(),
        );
        seed_user(&db, "admin@example.org", "pw", true);
        let app = test_router(state.clone());

        let (status, headers, body) = call(
            &app,
            "GET",
            "/api/v1/books/b1/pages/1",
            Some(&basic("admin@example.org", "pw")),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(headers["content-type"], "image/png");
        assert_eq!(
            headers
                .get("content-security-policy")
                .and_then(|value| value.to_str().ok()),
            Some("default-src 'none'; style-src 'unsafe-inline'; sandbox")
        );
        assert_eq!(&body[0..4], b"\x89PNG");
        let disposition = headers["content-disposition"].to_str().unwrap().to_string();
        assert!(
            disposition.starts_with("inline; filename=\"=?UTF-8?Q?"),
            "{disposition}"
        );
        assert!(headers.contains_key("last-modified"));
        let last_modified = headers["last-modified"].to_str().unwrap().to_string();

        // conditional request -> 304
        let builder = axum::http::Request::builder()
            .method("GET")
            .uri("/api/v1/books/b1/pages/1")
            .header("authorization", basic("admin@example.org", "pw"))
            .header("if-modified-since", &last_modified);
        let request = builder.body(Body::empty()).unwrap();
        let response = app.clone().oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::NOT_MODIFIED);
        assert!(!response.headers().contains_key("content-security-policy"));

        // zero_based: page 0 == page 1
        let (status, _, _) = call(
            &app,
            "GET",
            "/api/v1/books/b1/pages/0?zero_based=true",
            Some(&basic("admin@example.org", "pw")),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK);

        // out of bounds
        let (status, _, body) = call(
            &app,
            "GET",
            "/api/v1/books/b1/pages/2",
            Some(&basic("admin@example.org", "pw")),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(
            json(&body)["message"],
            "400 BAD_REQUEST \"Page number does not exist\""
        );

        // invalid convert
        let (status, _, body) = call(
            &app,
            "GET",
            "/api/v1/books/b1/pages/1?convert=bmp",
            Some(&basic("admin@example.org", "pw")),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(
            json(&body)["message"],
            "400 BAD_REQUEST \"Invalid conversion format: bmp\""
        );

        // convert to jpeg
        let (status, headers, body) = call(
            &app,
            "GET",
            "/api/v1/books/b1/pages/1?convert=jpeg",
            Some(&basic("admin@example.org", "pw")),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(headers["content-type"], "image/jpeg");
        assert_eq!(
            headers
                .get("content-security-policy")
                .and_then(|value| value.to_str().ok()),
            Some("default-src 'none'; style-src 'unsafe-inline'; sandbox")
        );
        assert_eq!(&body[0..3], b"\xFF\xD8\xFF");
    }

    #[test]
    fn book_page_raw_response_has_csp() {
        let state = test_state_with_settings();
        let db = state.db.clone();
        seed_library(&db, "l1");
        seed_series(&db, "s1", "l1");
        seed_book(&db, "b1", "s1", "l1", "file:/data/b1.pdf");
        seed_media(
            &db,
            "b1",
            MediaStatus::Ready,
            detect::APPLICATION_PDF,
            zip_pages(),
        );
        let book = book_dao(&state).find_by_id("b1").unwrap().unwrap();
        let media = require_media(&state, "b1").unwrap();
        let response = raw_page_response(
            &book,
            &media,
            1,
            container::PageContent {
                bytes: b"%PDF-1.7".to_vec(),
                media_type: detect::APPLICATION_PDF.to_string(),
            },
        );
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.headers()["content-type"], "application/pdf");
        assert_eq!(
            response
                .headers()
                .get("content-security-policy")
                .and_then(|value| value.to_str().ok()),
            Some("default-src 'none'; style-src 'unsafe-inline'; sandbox")
        );
    }

    #[tokio::test]
    async fn book_page_requires_page_streaming_role() {
        let state = test_state_with_settings();
        let db = state.db.clone();
        seed_library(&db, "l1");
        seed_series(&db, "s1", "l1");
        seed_book(&db, "b1", "s1", "l1", &format!("file:{FIXTURE_ZIP}"));
        seed_media(
            &db,
            "b1",
            MediaStatus::Ready,
            detect::APPLICATION_ZIP,
            zip_pages(),
        );
        seed_user(&db, "user@example.org", "pw", false);
        let app = test_router(state.clone());

        let (status, _, _) = call(
            &app,
            "GET",
            "/api/v1/books/b1/pages/1",
            Some(&basic("user@example.org", "pw")),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN);
    }

    #[tokio::test]
    async fn book_page_thumbnail_resizes() {
        let state = test_state_with_settings();
        let db = state.db.clone();
        seed_library(&db, "l1");
        seed_series(&db, "s1", "l1");
        seed_book(&db, "b1", "s1", "l1", &format!("file:{FIXTURE_ZIP}"));
        seed_media(
            &db,
            "b1",
            MediaStatus::Ready,
            detect::APPLICATION_ZIP,
            zip_pages(),
        );
        seed_user(&db, "admin@example.org", "pw", true);
        let app = test_router(state.clone());

        let (status, headers, body) = call(
            &app,
            "GET",
            "/api/v1/books/b1/pages/1/thumbnail",
            Some(&basic("admin@example.org", "pw")),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(headers["content-type"], "image/jpeg");
        assert_eq!(&body[0..3], b"\xFF\xD8\xFF");
        assert!(!headers.contains_key("content-security-policy"));
    }

    #[tokio::test]
    async fn book_page_raw_rejects_non_pdf() {
        let state = test_state_with_settings();
        let db = state.db.clone();
        seed_library(&db, "l1");
        seed_series(&db, "s1", "l1");
        seed_book(&db, "b1", "s1", "l1", &format!("file:{FIXTURE_ZIP}"));
        seed_media(
            &db,
            "b1",
            MediaStatus::Ready,
            detect::APPLICATION_ZIP,
            zip_pages(),
        );
        seed_user(&db, "admin@example.org", "pw", true);
        let app = test_router(state.clone());

        // the OPDS v2 PDF manifest links the same handler (CommonBookController)
        for uri in [
            "/api/v1/books/b1/pages/1/raw",
            "/opds/v2/books/b1/pages/1/raw",
        ] {
            let (status, _, body) = call(
                &app,
                "GET",
                uri,
                Some(&basic("admin@example.org", "pw")),
                None,
            )
            .await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{uri}");
            assert_eq!(
                json(&body)["message"],
                "400 BAD_REQUEST \"Extractor does not support raw extraction of pages\"",
                "{uri}"
            );
        }
    }
}
