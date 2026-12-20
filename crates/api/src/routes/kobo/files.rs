//! Book file and cover downloads, including on-the-fly kepubify conversion.

use super::auth::KoboAuth;
use super::proxy::proxy_enabled;
use crate::auth::RequireAuth;
use crate::error::ApiError;
use crate::http::headers::content_disposition;
use crate::routes::restriction;
use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::{HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use kmrs_core::dto::url_to_file_path;
use kmrs_core::model::book_projection::{BookProjection, KEPUB_DEFAULT};
use kmrs_core::model::user::UserRole;
use kmrs_core::time_codec;
use kmrs_db::dao::book::BookDao;
use kmrs_db::dao::book_projection::BookProjectionDao;
use kmrs_db::dao::media::MediaDao;
use kmrs_db::dao::thumbnail::ThumbnailBookDao;
use kmrs_service::kobo_proxy::IMAGE_HOST_URL;
use kmrs_service::state::AppState;

pub(super) async fn get_book_file(
    State(state): State<AppState>,
    auth: KoboAuth,
    Path((_auth_token, book_id)): Path<(String, String)>,
    axum::extract::RawQuery(raw_query): axum::extract::RawQuery,
) -> Result<Response, ApiError> {
    let query = crate::http::pagination::parse_query_multi(raw_query.as_deref().unwrap_or(""));
    let convert_kepub = crate::http::pagination::QueryExt::first(&query, "convert_kepub")
        .map(|v| v.eq_ignore_ascii_case("true"))
        .unwrap_or(false);
    if !convert_kepub {
        return crate::routes::books::download_book_file_internal(
            state,
            RequireAuth(crate::auth::Auth {
                user: auth.user,
                source: crate::auth::AuthSource::ApiKey,
                api_key_id: auth.api_key_id,
                session_id: None,
            }),
            book_id,
        )
        .await;
    }

    if !auth.user.roles.contains(&UserRole::FileDownload) && !auth.user.is_admin() {
        return Err(ApiError::forbidden(""));
    }
    let Some(book) = BookDao::new(state.db.clone()).find_by_id(&book_id)? else {
        return Err(ApiError::not_found(""));
    };
    restriction::check_book(&state, &auth.user, &book)?;
    let media = MediaDao::new(state.db.clone())
        .find_by_id(&book.id)?
        .ok_or_else(|| ApiError::Internal(format!("no media for book {book_id}")))?;
    let book_path = std::path::PathBuf::from(url_to_file_path(&book.url));
    if media.media_type.as_deref() != Some(kmrs_media::detect::APPLICATION_EPUB) {
        return Err(ApiError::Internal(format!(
            "Cannot convert, not an EPUB: {}",
            book_path.display()
        )));
    }
    if media.epub_is_kepub {
        return Err(ApiError::Internal(format!(
            "Cannot convert, EPUB is already a KEPUB: {}",
            book_path.display()
        )));
    }
    if !book_path.exists() {
        return Err(ApiError::Internal(format!(
            "Source file does not exist: {}",
            book_path.display()
        )));
    }

    let conversion_failed = || ApiError::Status {
        status: StatusCode::SERVICE_UNAVAILABLE,
        message: "Kepub conversion failed".to_string(),
    };
    let kepubify = state
        .kepub
        .kepubify_path(&state.config)
        .ok_or_else(conversion_failed)?;
    // `Book.computeCacheKey`: "$id-$fileLastModified"
    let cache_key = format!("{}-{}", book.id, book.file_last_modified);
    let kepub_path = state
        .kepub
        .cached_or_convert(&cache_key, |tmp_dir| {
            let converted = kmrs_media::kepubify::convert(&kepubify, &book_path, Some(tmp_dir))?;
            // store the kepub file size, so it can be passed back during Kobo Sync
            match std::fs::metadata(&converted) {
                Ok(meta) => {
                    if let Err(e) = BookProjectionDao::new(state.db.clone()).save(&BookProjection {
                        book_id: book.id.clone(),
                        profile: KEPUB_DEFAULT.to_string(),
                        file_size: meta.len() as i64,
                        created_date: time_codec::now_utc(),
                        last_modified_date: time_codec::now_utc(),
                    }) {
                        tracing::warn!("Could not store kepub file size for {}: {e}", book.id);
                    }
                }
                Err(e) => {
                    tracing::warn!(
                        "Could not stat converted kepub {}: {e}",
                        converted.display()
                    )
                }
            }
            Some(converted)
        })
        .ok_or_else(conversion_failed)?;

    let file = match tokio::fs::File::open(&kepub_path).await {
        Ok(file) => file,
        Err(_) => {
            tracing::warn!("File not found: {}", kepub_path.display());
            return Err(ApiError::not_found("File not found, it may have moved"));
        }
    };
    let length = file
        .metadata()
        .await
        .map_err(|e| ApiError::Internal(e.to_string()))?
        .len();
    let stem = book_path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let filename = format!("{stem}.kepub.epub");

    let mut response = Response::new(Body::from_stream(tokio_util::io::ReaderStream::new(file)));
    {
        let headers = response.headers_mut();
        headers.insert(
            axum::http::header::CONTENT_DISPOSITION,
            HeaderValue::from_str(&content_disposition("attachment", &filename)).unwrap(),
        );
        headers.insert(
            axum::http::header::CONTENT_TYPE,
            HeaderValue::from_static("application/epub+zip"),
        );
        headers.insert(
            axum::http::header::CONTENT_LENGTH,
            HeaderValue::from_str(&length.to_string()).unwrap(),
        );
    }
    Ok(response)
}

pub(super) async fn get_book_cover(
    State(state): State<AppState>,
    auth: KoboAuth,
    Path((_auth_token, thumbnail_id, width, height, _grey)): Path<(
        String,
        String,
        String,
        String,
        String,
    )>,
) -> Result<Response, ApiError> {
    book_cover(&state, &auth, &thumbnail_id, &width, &height).await
}

pub(super) async fn get_book_cover_quality(
    State(state): State<AppState>,
    auth: KoboAuth,
    Path((_auth_token, thumbnail_id, width, height, _q, _grey)): Path<(
        String,
        String,
        String,
        String,
        String,
        String,
    )>,
) -> Result<Response, ApiError> {
    book_cover(&state, &auth, &thumbnail_id, &width, &height).await
}

async fn book_cover(
    state: &AppState,
    auth: &KoboAuth,
    thumbnail_id: &str,
    width: &str,
    height: &str,
) -> Result<Response, ApiError> {
    if !ThumbnailBookDao::new(state.db.clone()).exists_by_id(thumbnail_id)? && proxy_enabled(state)
    {
        let location = IMAGE_HOST_URL
            .replace("{ImageId}", thumbnail_id)
            .replace("{Width}", width)
            .replace("{Height}", height);
        return Ok((
            StatusCode::TEMPORARY_REDIRECT,
            [(axum::http::header::LOCATION, location)],
        )
            .into_response());
    }
    restriction::check_book_thumbnail(state, &auth.user, thumbnail_id)?;
    let Some(poster) =
        kmrs_service::book::get_thumbnail_bytes_by_thumbnail_id(state, thumbnail_id)?
    else {
        return Err(ApiError::not_found(""));
    };
    let bytes = if poster.media_type != kmrs_media::detect::IMAGE_JPEG {
        kmrs_media::image::convert(&poster.bytes, kmrs_media::image::ImageType::Jpeg)
            .map_err(|e| ApiError::Internal(e.to_string()))?
    } else {
        poster.bytes
    };
    Ok((
        [(
            axum::http::header::CONTENT_TYPE,
            kmrs_media::detect::IMAGE_JPEG,
        )],
        bytes,
    )
        .into_response())
}

#[cfg(test)]
mod tests {

    use crate::routes::kobo::test_support::*;

    use axum::http::StatusCode;

    #[tokio::test]
    async fn file_epub_kepub_unavailable_and_thumbnail() {
        let state = test_state();
        seed_base(&state, "a@b.c");
        seed_book(&state.db, "s1", "lib1", "b1", "v01");
        let app = test_router(state.clone());

        // the source file does not exist: the require check fails before conversion (500)
        let (status, _, _) = call(
            &app,
            "GET",
            "/kobo/kobokey/v1/books/b1/file/epub?convert_kepub=true",
            None,
        )
        .await;
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);

        // the source file exists but kepubify is not configured: 503
        let dir = tempfile::tempdir().unwrap();
        let epub = dir.path().join("v01.epub");
        std::fs::write(&epub, b"epub").unwrap();
        state
            .db
            .rw()
            .unwrap()
            .execute(
                "UPDATE BOOK SET URL = ? WHERE ID = 'b1'",
                [format!("file:{}", epub.display())],
            )
            .unwrap();
        let (status, _, bytes) = call(
            &app,
            "GET",
            "/kobo/kobokey/v1/books/b1/file/epub?convert_kepub=true",
            None,
        )
        .await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        assert!(String::from_utf8_lossy(&bytes).contains("Kepub conversion failed"));

        // thumbnail by id: a JPEG thumbnail passes through
        let (status, headers, bytes) = call(
            &app,
            "GET",
            "/kobo/kobokey/v1/books/thumb-b1/thumbnail/48/48/false/image.jpg",
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(headers.get("content-type").unwrap(), "image/jpeg");
        assert!(!bytes.is_empty());
    }

    fn executable_script(path: &std::path::Path, content: &str) {
        std::fs::write(path, content).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
    }

    #[tokio::test]
    async fn kepubify_available_advertises_kepub_and_downloads_converted() {
        let mut state = test_state();
        seed_base(&state, "a@b.c");
        seed_book(&state.db, "s1", "lib1", "b1", "v01");
        let dir = tempfile::tempdir().unwrap();
        let epub = dir.path().join("v01.epub");
        std::fs::write(&epub, b"EPUB-BYTES").unwrap();
        state
            .db
            .rw()
            .unwrap()
            .execute(
                "UPDATE BOOK SET URL = ? WHERE ID = 'b1'",
                [format!("file:{}", epub.display())],
            )
            .unwrap();
        // fake kepubify: copies input to output, appending 5 bytes, counting invocations
        let counter = dir.path().join("count");
        let script = dir.path().join("kepubify");
        executable_script(
            &script,
            &format!(
                "#!/bin/sh\necho x >> \"{}\"\ncp \"$1\" \"$3\"\nprintf EXTRA >> \"$3\"\n",
                counter.display()
            ),
        );
        let mut config = (*state.config).clone();
        config.kepubify_path = Some(script);
        state.config = std::sync::Arc::new(config);
        let app = test_router(state.clone());

        // download URLs advertise KEPUB with convert_kepub=true, with the original file size
        // until a conversion has happened
        let (status, _, bytes) = call(&app, "GET", "/kobo/kobokey/v1/library/sync", None).await;
        assert_eq!(status, StatusCode::OK);
        let body = json(&bytes);
        let url = &body[0]["NewEntitlement"]["BookMetadata"]["DownloadUrls"][0];
        assert_eq!(url["Format"], "KEPUB");
        assert_eq!(url["Size"], 16227);
        assert!(url["Url"]
            .as_str()
            .unwrap()
            .contains("/file/epub?convert_kepub=true"));

        // the converted download: converted bytes, kepub file name, epub content type
        let (status, headers, bytes) = call(
            &app,
            "GET",
            "/kobo/kobokey/v1/books/b1/file/epub?convert_kepub=true",
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(headers.get("content-type").unwrap(), "application/epub+zip");
        let disposition = headers
            .get("content-disposition")
            .unwrap()
            .to_str()
            .unwrap();
        assert!(disposition.contains("v01.kepub.epub"), "{disposition}");
        assert_eq!(bytes, b"EPUB-BYTESEXTRA");
        let runs = std::fs::read_to_string(&counter).unwrap().lines().count();
        assert_eq!(runs, 1);

        // after the conversion, sync reports the converted file size
        let (status, _, bytes) = call(&app, "GET", "/kobo/kobokey/v1/library/sync", None).await;
        assert_eq!(status, StatusCode::OK);
        let body = json(&bytes);
        assert_eq!(
            body[0]["NewEntitlement"]["BookMetadata"]["DownloadUrls"][0]["Size"],
            15
        );

        // the second download is served from the cache: no new conversion
        let (status, _, bytes) = call(
            &app,
            "GET",
            "/kobo/kobokey/v1/books/b1/file/epub?convert_kepub=true",
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(bytes, b"EPUB-BYTESEXTRA");
        let runs = std::fs::read_to_string(&counter).unwrap().lines().count();
        assert_eq!(runs, 1);
    }
}
