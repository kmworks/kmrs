//! WebPub manifests (DiViNa, PDF, EPUB) and profile-based manifest dispatch.

use super::auth::require_auth;
use super::feed::book_dao;
use super::pages::require_media;
use super::MEDIATYPE_OPDS_PUBLICATION_JSON;
use crate::auth::MaybeAuth;
use crate::error::ApiError;
use crate::http::base_url::base_url;
use crate::routes::restriction;
use crate::webpub::{
    decode_epub_extension_view, to_manifest_divina, to_manifest_epub, to_manifest_pdf,
    WPPublicationDto,
};
use axum::extract::{Path, Request, State};
use axum::http::{header, HeaderValue};
use axum::response::{IntoResponse, Response};
use axum::Json;
use kmrs_core::model::user::KomgaUser;
use kmrs_db::dao::media::MediaDao;
use kmrs_db::dao::series::SeriesMetadataDao;
use kmrs_media::{container, detect};
use kmrs_service::state::AppState;

const SEGMENTS: &[&str] = &["opds", "v2"];

pub(super) async fn get_webpub_manifest(
    state: State<AppState>,
    auth: MaybeAuth,
    Path(book_id): Path<String>,
    request: Request,
) -> Result<Response, ApiError> {
    let (parts, _body) = request.into_parts();
    let auth = match require_auth(&auth, &parts, &state) {
        Ok(a) => a,
        Err(r) => return Ok(*r),
    };
    let Some(media) = MediaDao::new(state.db.clone()).find_by_id(&book_id)? else {
        return Err(ApiError::not_found(""));
    };
    match container::media_profile(media.media_type.as_deref()) {
        Some(kmrs_core::search::MediaProfile::Divina) => {
            manifest_divina(&state, &auth.user, &parts, &book_id).await
        }
        Some(kmrs_core::search::MediaProfile::Pdf) => {
            manifest_pdf(&state, &auth.user, &parts, &book_id).await
        }
        Some(kmrs_core::search::MediaProfile::Epub) => {
            manifest_epub(&state, &auth.user, &parts, &book_id).await
        }
        None => Err(ApiError::not_found("Book analysis failed")),
    }
}

pub(super) async fn get_webpub_manifest_epub(
    state: State<AppState>,
    auth: MaybeAuth,
    Path(book_id): Path<String>,
    request: Request,
) -> Result<Response, ApiError> {
    let (parts, _body) = request.into_parts();
    let auth = match require_auth(&auth, &parts, &state) {
        Ok(a) => a,
        Err(r) => return Ok(*r),
    };
    let Some(book) = book_dao(&state).find_by_id(&book_id, &auth.user.id)? else {
        return Err(ApiError::not_found(""));
    };
    if book.media.media_profile != "EPUB" {
        return Err(ApiError::bad_request(format!(
            "Book media type '{}' not compatible with requested profile",
            book.media.media_type
        )));
    }
    manifest_epub(&state, &auth.user, &parts, &book_id).await
}

pub(super) async fn get_webpub_manifest_pdf(
    state: State<AppState>,
    auth: MaybeAuth,
    Path(book_id): Path<String>,
    request: Request,
) -> Result<Response, ApiError> {
    let (parts, _body) = request.into_parts();
    let auth = match require_auth(&auth, &parts, &state) {
        Ok(a) => a,
        Err(r) => return Ok(*r),
    };
    let Some(book) = book_dao(&state).find_by_id(&book_id, &auth.user.id)? else {
        return Err(ApiError::not_found(""));
    };
    if book.media.media_profile != "PDF" {
        return Err(ApiError::bad_request(format!(
            "Book media type '{}' not compatible with requested profile",
            book.media.media_type
        )));
    }
    manifest_pdf(&state, &auth.user, &parts, &book_id).await
}

pub(super) async fn get_webpub_manifest_divina(
    state: State<AppState>,
    auth: MaybeAuth,
    Path(book_id): Path<String>,
    request: Request,
) -> Result<Response, ApiError> {
    let (parts, _body) = request.into_parts();
    let auth = match require_auth(&auth, &parts, &state) {
        Ok(a) => a,
        Err(r) => return Ok(*r),
    };
    manifest_divina(&state, &auth.user, &parts, &book_id).await
}

async fn manifest_divina(
    state: &AppState,
    user: &KomgaUser,
    parts: &axum::http::request::Parts,
    book_id: &str,
) -> Result<Response, ApiError> {
    let Some(book) = book_dao(state).find_by_id(book_id, &user.id)? else {
        return Err(ApiError::not_found(""));
    };
    restriction::check_book_dto(state, user, &book)?;
    let media = require_media(state, book_id)?;
    let series_metadata = SeriesMetadataDao::new(state.db.clone())
        .find_by_id(&book.series_id)?
        .ok_or_else(|| ApiError::Internal(format!("no metadata for series {}", book.series_id)))?;
    let base = base_url(parts, &state.config);
    let dto = to_manifest_divina(
        &book,
        &media,
        &series_metadata,
        &base,
        SEGMENTS,
        detect::IMAGE_JPEG,
    );
    Ok(publication_response(dto))
}

async fn manifest_pdf(
    state: &AppState,
    user: &KomgaUser,
    parts: &axum::http::request::Parts,
    book_id: &str,
) -> Result<Response, ApiError> {
    let Some(book) = book_dao(state).find_by_id(book_id, &user.id)? else {
        return Err(ApiError::not_found(""));
    };
    restriction::check_book_dto(state, user, &book)?;
    let media = require_media(state, book_id)?;
    let series_metadata = SeriesMetadataDao::new(state.db.clone())
        .find_by_id(&book.series_id)?
        .ok_or_else(|| ApiError::Internal(format!("no metadata for series {}", book.series_id)))?;
    let base = base_url(parts, &state.config);
    let dto = to_manifest_pdf(
        &book,
        &media,
        &series_metadata,
        &base,
        SEGMENTS,
        detect::IMAGE_JPEG,
    );
    Ok(publication_response(dto))
}

async fn manifest_epub(
    state: &AppState,
    user: &KomgaUser,
    parts: &axum::http::request::Parts,
    book_id: &str,
) -> Result<Response, ApiError> {
    let Some(book) = book_dao(state).find_by_id(book_id, &user.id)? else {
        return Err(ApiError::not_found(""));
    };
    restriction::check_book_dto(state, user, &book)?;
    let media = require_media(state, book_id)?;
    let series_metadata = SeriesMetadataDao::new(state.db.clone())
        .find_by_id(&book.series_id)?
        .ok_or_else(|| ApiError::Internal(format!("no metadata for series {}", book.series_id)))?;
    let base = base_url(parts, &state.config);
    let extension = decode_epub_extension_view(media.extension_value.as_deref());
    let dto = to_manifest_epub(
        &book,
        &media,
        extension.as_ref(),
        &series_metadata,
        &base,
        SEGMENTS,
        detect::IMAGE_JPEG,
    );
    Ok(publication_response(dto))
}

fn publication_response(dto: WPPublicationDto) -> Response {
    let mut response = Json(dto).into_response();
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static(MEDIATYPE_OPDS_PUBLICATION_JSON),
    );
    response
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::routes::collections::tests::{call, exec, get, seed_base, test_state, ADMIN_KEY};
    use crate::routes::opds_v2::router;
    use crate::routes::opds_v2::test_support::{json, seed_analyzed_book, seed_zip_book};
    use axum::http::StatusCode;
    use kmrs_core::model::media::MediaStatus;

    #[tokio::test]
    async fn manifest_divina_for_zip() {
        let state = test_state();
        seed_base(&state.db);
        seed_zip_book(&state.db, "l1", "s9", "b9");
        let (status, headers, body) = call(
            &state,
            router(),
            get("/opds/v2/books/b9/manifest", ADMIN_KEY),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            headers[header::CONTENT_TYPE].to_str().unwrap(),
            "application/opds-publication+json"
        );
        let manifest = json(&body);
        assert_eq!(
            manifest["metadata"]["conformsTo"],
            "https://readium.org/webpub-manifest/profiles/divina"
        );
        let reading_order = manifest["readingOrder"].as_array().unwrap();
        assert_eq!(reading_order.len(), 1);
        assert_eq!(reading_order[0]["type"], "image/png");
        assert_eq!(
            reading_order[0]["href"],
            "http://localhost/opds/v2/books/b9/pages/1?contentNegotiation=false"
        );
        // png is a recommended format: no jpeg alternate
        assert!(reading_order[0].get("alternate").is_none());
        assert_eq!(manifest["resources"][0]["type"], "image/jpeg");
        assert_eq!(
            manifest["resources"][0]["href"],
            "http://localhost/opds/v2/books/b9/thumbnail"
        );
    }

    #[tokio::test]
    async fn manifest_divina_alternate_for_non_recommended_page() {
        let state = test_state();
        seed_base(&state.db);
        // build a zip with a BMP page (not in the recommended list)
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("bmpbook.cbz");
        {
            let file = std::fs::File::create(&path).unwrap();
            let mut zip = zip::ZipWriter::new(file);
            let img = ::image::RgbImage::from_pixel(12, 8, ::image::Rgb([10, 200, 30]));
            let mut bmp = std::io::Cursor::new(Vec::new());
            ::image::DynamicImage::ImageRgb8(img)
                .write_to(&mut bmp, ::image::ImageFormat::Bmp)
                .unwrap();
            zip.start_file("page1.bmp", zip::write::SimpleFileOptions::default())
                .unwrap();
            use std::io::Write;
            zip.write_all(&bmp.into_inner()).unwrap();
            zip.finish().unwrap();
        }
        let analysis = kmrs_media::analyzer::Analyzer::new(3, 600, 15, None).analyze(&path, false);
        let mut media = analysis.media;
        media.book_id = "b8".to_string();
        exec(
            &state.db,
            "INSERT INTO SERIES (ID, NAME, URL, FILE_LAST_MODIFIED, LIBRARY_ID) VALUES ('s8', 's8', 'file:/l/', '2020-01-01 00:00:00.0', 'l1')",
            [],
        );
        exec(
            &state.db,
            "INSERT INTO SERIES_METADATA (SERIES_ID, STATUS, TITLE, TITLE_SORT, PUBLISHER) VALUES ('s8', 'ONGOING', 's8', 's8', 'pub')",
            [],
        );
        exec(
            &state.db,
            "INSERT INTO BOOK_METADATA_AGGREGATION (SERIES_ID, SUMMARY, SUMMARY_NUMBER) VALUES ('s8', '', '')",
            [],
        );
        exec(
            &state.db,
            "INSERT INTO BOOK (ID, NAME, URL, FILE_LAST_MODIFIED, SERIES_ID, LIBRARY_ID, FILE_SIZE) VALUES ('b8', 'b8', ?, '2020-01-01 00:00:00.0', 's8', 'l1', 100)",
            [format!("file:{}", path.display())],
        );
        exec(
            &state.db,
            "INSERT INTO BOOK_METADATA (BOOK_ID, TITLE, NUMBER, NUMBER_SORT) VALUES ('b8', 'b8', '1', 1.0)",
            [],
        );
        kmrs_db::dao::media::MediaDao::new(state.db.clone())
            .insert(&media)
            .unwrap();

        let (status, _, body) = call(
            &state,
            router(),
            get("/opds/v2/books/b8/manifest/divina", ADMIN_KEY),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let manifest = json(&body);
        let reading_order = manifest["readingOrder"].as_array().unwrap();
        assert_eq!(reading_order.len(), 1);
        assert_eq!(reading_order[0]["type"], "image/bmp");
        assert_eq!(reading_order[0]["alternate"].as_array().unwrap().len(), 1);
        assert_eq!(reading_order[0]["alternate"][0]["type"], "image/jpeg");
        assert_eq!(
            reading_order[0]["alternate"][0]["href"],
            "http://localhost/opds/v2/books/b8/pages/1?contentNegotiation=false&convert=jpeg"
        );
    }

    #[tokio::test]
    async fn manifest_epub_with_toc_and_rendition() {
        let state = test_state();
        seed_base(&state.db);
        let media = seed_analyzed_book(&state.db, "l1", "s7", "b7", "archives/epub3.epub");
        assert_eq!(media.status, MediaStatus::Ready);
        let extension =
            decode_epub_extension_view(media.extension_value.as_deref()).expect("epub extension");

        let (status, headers, body) = call(
            &state,
            router(),
            get("/opds/v2/books/b7/manifest/epub", ADMIN_KEY),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            headers[header::CONTENT_TYPE].to_str().unwrap(),
            "application/opds-publication+json"
        );
        let manifest = json(&body);
        assert_eq!(
            manifest["metadata"]["conformsTo"],
            "https://readium.org/webpub-manifest/profiles/epub"
        );
        assert_eq!(
            manifest["metadata"]["rendition"]["layout"],
            if extension.is_fixed_layout == Some(true) {
                "fixed"
            } else {
                "reflowable"
            }
        );
        let epub_pages = media
            .files
            .iter()
            .filter(|f| f.sub_type == Some(kmrs_core::model::media::MediaFileSubType::EpubPage))
            .count();
        assert_eq!(
            manifest["readingOrder"].as_array().unwrap().len(),
            epub_pages
        );
        assert_eq!(
            manifest["readingOrder"][0]["href"],
            format!(
                "http://localhost/opds/v2/books/b7/resource/{}",
                media
                    .files
                    .iter()
                    .find(
                        |f| f.sub_type == Some(kmrs_core::model::media::MediaFileSubType::EpubPage)
                    )
                    .unwrap()
                    .file_name
            )
        );
        let epub_assets = media
            .files
            .iter()
            .filter(|f| f.sub_type == Some(kmrs_core::model::media::MediaFileSubType::EpubAsset))
            .count();
        // thumbnail link + one resource per asset
        assert_eq!(
            manifest["resources"].as_array().unwrap().len(),
            epub_assets + 1
        );
        if !extension.toc.is_empty() {
            assert_eq!(
                manifest["toc"].as_array().unwrap().len(),
                extension.toc.len()
            );
        }
        if !extension.page_list.is_empty() {
            assert_eq!(
                manifest["pageList"].as_array().unwrap().len(),
                extension.page_list.len()
            );
        }
    }

    #[tokio::test]
    async fn manifest_profile_mismatch() {
        let state = test_state();
        seed_base(&state.db);
        seed_zip_book(&state.db, "l1", "s9", "b9");
        let (status, _, body) = call(
            &state,
            router(),
            get("/opds/v2/books/b9/manifest/pdf", ADMIN_KEY),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        let error = json(&body);
        assert_eq!(
            error["message"],
            "400 BAD_REQUEST \"Book media type 'application/zip' not compatible with requested profile\""
        );
        let (status, _, body) = call(
            &state,
            router(),
            get("/opds/v2/books/b9/manifest/epub", ADMIN_KEY),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        let error = json(&body);
        assert_eq!(
            error["message"],
            "400 BAD_REQUEST \"Book media type 'application/zip' not compatible with requested profile\""
        );
    }
}
