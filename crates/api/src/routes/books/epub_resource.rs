//! EPUB container resources served to the web reader, under both the API and OPDS v2 paths.

use super::response::{
    content_type_header, last_modified_millis, map_media_error, not_modified_response,
    set_last_modified,
};
use super::{book_dao, book_path, require_media};
use crate::auth::RequireAuth;
use crate::error::ApiError;
use crate::http::headers::{check_not_modified, content_disposition};
use crate::routes::restriction;
use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, HeaderValue};
use axum::response::Response;
use kmrs_core::search::MediaProfile;
use kmrs_media::container;
use kmrs_media::detect;
use kmrs_media::error::MediaError;
use kmrs_service::state::AppState;

const CSP_HEADER: &str = "script-src 'none'; object-src 'none';";

/// Best-effort Content-Type for container entries the OPF does not declare
fn undeclared_resource_media_type(name: &str) -> Option<&'static str> {
    let (_, extension) = name.rsplit_once('.')?;
    Some(match extension.to_lowercase().as_str() {
        "jpg" | "jpeg" => detect::IMAGE_JPEG,
        "png" => detect::IMAGE_PNG,
        "gif" => detect::IMAGE_GIF,
        "webp" => detect::IMAGE_WEBP,
        "svg" => "image/svg+xml",
        "avif" => detect::IMAGE_AVIF,
        "bmp" => detect::IMAGE_BMP,
        "tiff" => detect::IMAGE_TIFF,
        "css" => "text/css",
        "xhtml" => "application/xhtml+xml",
        "html" | "htm" => "text/html",
        "js" => "text/javascript",
        "otf" => "font/otf",
        "ttf" => "font/ttf",
        "eot" => "application/vnd.ms-fontobject",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        "ncx" => "application/x-dtbncx+xml",
        _ => return None,
    })
}

pub(super) async fn get_book_epub_resource(
    State(state): State<AppState>,
    auth: RequireAuth,
    headers: HeaderMap,
    Path((book_id, resource)): Path<(String, String)>,
) -> Result<Response, ApiError> {
    let resource_name = resource.strip_prefix('/').unwrap_or(&resource).to_string();

    let Some(book) = book_dao(&state).find_by_id(&book_id)? else {
        return Err(ApiError::not_found(""));
    };
    let media = require_media(&state, &book.id)?;

    if check_not_modified(last_modified_millis(&media), &headers) {
        let mut response = not_modified_response(&media);
        response.headers_mut().insert(
            axum::http::header::CONTENT_SECURITY_POLICY,
            HeaderValue::from_static(CSP_HEADER),
        );
        return Ok(response);
    }

    if container::media_profile(media.media_type.as_deref()) != Some(MediaProfile::Epub) {
        return Err(ApiError::bad_request(format!(
            "Book media type '{}' not compatible with requested profile",
            media.media_type.as_deref().unwrap_or("null")
        )));
    }

    restriction::check_book(&state, &auth.0.user, &book)?;

    // repacked EPUBs often skip OPF declarations for files that are in the container;
    // serve those anyway (intentional deviation from Java, which 404s here)
    let (resource_name, media_type) =
        match media.files.iter().find(|f| f.file_name == resource_name) {
            Some(res) => (resource_name, res.media_type.clone()),
            None => {
                let name = kmrs_media::analyzer::normalize_zip_path(&resource_name);
                if name.split('/').next() == Some("..") {
                    return Err(ApiError::not_found(""));
                }
                let media_type = undeclared_resource_media_type(&name).map(str::to_string);
                (name, media_type)
            }
        };

    let path = book_path(&book);
    let media_clone = media.clone();
    let name = resource_name.clone();
    let bytes = tokio::task::spawn_blocking(move || {
        container::get_file_content(&path, &media_clone, &name)
    })
    .await
    .map_err(|e| ApiError::Internal(e.to_string()))?
    .map_err(|e| match e {
        MediaError::EntryNotFound(_) => ApiError::not_found(""),
        other => map_media_error(other),
    })?;

    let basename = resource_name
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(&resource_name)
        .to_string();
    let mut response = Response::new(Body::from(bytes));
    {
        let headers = response.headers_mut();
        headers.insert(
            axum::http::header::CONTENT_DISPOSITION,
            HeaderValue::from_str(&content_disposition("inline", &basename)).unwrap(),
        );
        headers.insert(
            axum::http::header::CONTENT_SECURITY_POLICY,
            HeaderValue::from_static(CSP_HEADER),
        );
        headers.insert(
            axum::http::header::CONTENT_TYPE,
            content_type_header(media_type.as_deref()),
        );
    }
    set_last_modified(&mut response, &media);
    Ok(response)
}

#[cfg(test)]
mod tests {

    use crate::routes::books::test_support::*;

    use axum::http::StatusCode;

    use kmrs_core::model::media::{Media, MediaStatus};

    use kmrs_core::time_codec;

    use kmrs_db::dao::media::MediaDao;

    use kmrs_media::detect;

    use std::path::PathBuf;

    use kmrs_core::model::media::{MediaFile, MediaFileSubType};

    use kmrs_db::pool::Database;

    fn write_epub(dir: &std::path::Path, entries: &[(&str, &[u8])]) -> PathBuf {
        let path = dir.join("book.epub");
        let file = std::fs::File::create(&path).unwrap();
        let mut writer = zip::ZipWriter::new(file);
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored);
        for (name, bytes) in entries {
            writer.start_file(name, options).unwrap();
            std::io::Write::write_all(&mut writer, bytes).unwrap();
        }
        writer.finish().unwrap();
        path
    }

    fn epub_resource_book(db: &Database, url: &str, files: Vec<MediaFile>) {
        seed_book(db, "b1", "s1", "l1", url);
        let media = Media {
            book_id: "b1".into(),
            status: MediaStatus::Ready,
            media_type: Some(detect::APPLICATION_EPUB.to_string()),
            comment: None,
            page_count: 0,
            pages: vec![],
            files,
            extension_class: None,
            extension_value: None,
            epub_divina_compatible: false,
            epub_is_kepub: false,
            created_date: time_codec::now_utc(),
            last_modified_date: time_codec::now_utc(),
        };
        MediaDao::new(db.clone()).update(&media).unwrap();
    }

    #[tokio::test]
    async fn epub_resource_served_on_api_and_opds_v2_paths() {
        let state = test_state_with_settings();
        let db = state.db.clone();
        seed_library(&db, "l1");
        seed_series(&db, "s1", "l1");
        let dir = tempfile::tempdir().unwrap();
        let epub = write_epub(dir.path(), &[("images/cover.png", PNG_1X1)]);
        epub_resource_book(
            &db,
            &format!("file:{}", epub.display()),
            vec![MediaFile {
                file_name: "images/cover.png".into(),
                media_type: Some(detect::IMAGE_PNG.to_string()),
                sub_type: Some(MediaFileSubType::EpubAsset),
                file_size: None,
            }],
        );
        seed_user(&db, "admin@example.org", "pw", true);
        let app = test_router(state.clone());

        for uri in [
            "/api/v1/books/b1/resource/images/cover.png",
            "/opds/v2/books/b1/resource/images/cover.png",
        ] {
            let (status, headers, body) = call(
                &app,
                "GET",
                uri,
                Some(&basic("admin@example.org", "pw")),
                None,
            )
            .await;
            assert_eq!(status, StatusCode::OK, "{uri}");
            assert_eq!(body, PNG_1X1, "{uri}");
            assert_eq!(
                headers[axum::http::header::CONTENT_TYPE],
                "image/png",
                "{uri}"
            );
        }
    }

    #[tokio::test]
    async fn epub_resource_undeclared_entry_served_from_container() {
        let state = test_state_with_settings();
        let db = state.db.clone();
        seed_library(&db, "l1");
        seed_series(&db, "s1", "l1");
        let dir = tempfile::tempdir().unwrap();
        // repacked EPUBs often skip manifest declarations: these entries sit in the
        // container but not in the parsed OPF manifest (media.files)
        let epub = write_epub(
            dir.path(),
            &[
                ("images/cover.png", PNG_1X1),
                ("images/illustration.png", PNG_1X1),
                ("styles/main.css", b"body {}".as_slice()),
                ("misc/data.bin", b"\x00\x01".as_slice()),
                ("fonts/declared.ttf", b"ttf".as_slice()),
                ("fonts/undeclared.ttf", b"ttf".as_slice()),
                ("images/vector.svg", b"<svg/>".as_slice()),
            ],
        );
        epub_resource_book(
            &db,
            &format!("file:{}", epub.display()),
            vec![
                MediaFile {
                    file_name: "images/cover.png".into(),
                    media_type: Some(detect::IMAGE_PNG.to_string()),
                    sub_type: Some(MediaFileSubType::EpubAsset),
                    file_size: None,
                },
                MediaFile {
                    file_name: "fonts/declared.ttf".into(),
                    media_type: Some("font/ttf".to_string()),
                    sub_type: Some(MediaFileSubType::EpubAsset),
                    file_size: None,
                },
            ],
        );
        seed_user(&db, "admin@example.org", "pw", true);
        let app = test_router(state.clone());

        // declared entry: served with the manifest's media type
        let (status, headers, body) = call(
            &app,
            "GET",
            "/api/v1/books/b1/resource/images/cover.png",
            Some(&basic("admin@example.org", "pw")),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body, PNG_1X1);
        assert_eq!(headers[axum::http::header::CONTENT_TYPE], "image/png");

        // undeclared but present in the container: served with a guessed Content-Type
        let (status, headers, body) = call(
            &app,
            "GET",
            "/api/v1/books/b1/resource/images/illustration.png",
            Some(&basic("admin@example.org", "pw")),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body, PNG_1X1);
        assert_eq!(headers[axum::http::header::CONTENT_TYPE], "image/png");

        let (status, headers, body) = call(
            &app,
            "GET",
            "/api/v1/books/b1/resource/styles/main.css",
            Some(&basic("admin@example.org", "pw")),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body, b"body {}");
        assert_eq!(headers[axum::http::header::CONTENT_TYPE], "text/css");

        // unknown extension: octet-stream
        let (status, headers, _) = call(
            &app,
            "GET",
            "/api/v1/books/b1/resource/misc/data.bin",
            Some(&basic("admin@example.org", "pw")),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            headers[axum::http::header::CONTENT_TYPE],
            "application/octet-stream"
        );

        // neither declared nor in the container: still 404
        let (status, _, _) = call(
            &app,
            "GET",
            "/api/v1/books/b1/resource/images/missing.png",
            Some(&basic("admin@example.org", "pw")),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);

        // escaping the archive root: 404
        let (status, _, _) = call(
            &app,
            "GET",
            "/api/v1/books/b1/resource/../images/cover.png",
            Some(&basic("admin@example.org", "pw")),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);

        // non-canonical paths are normalized before the container lookup
        let (status, _, body) = call(
            &app,
            "GET",
            "/api/v1/books/b1/resource/images/./illustration.png",
            Some(&basic("admin@example.org", "pw")),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body, PNG_1X1);

        // undeclared font: served to users with book access
        let (status, headers, body) = call(
            &app,
            "GET",
            "/api/v1/books/b1/resource/fonts/undeclared.ttf",
            Some(&basic("admin@example.org", "pw")),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body, b"ttf");
        assert_eq!(headers[axum::http::header::CONTENT_TYPE], "font/ttf");

        // anonymous requests are rejected, fonts included
        for uri in [
            "/api/v1/books/b1/resource/images/cover.png",
            "/api/v1/books/b1/resource/fonts/declared.ttf",
            "/api/v1/books/b1/resource/fonts/undeclared.ttf",
            "/api/v1/books/b1/resource/images/vector.svg",
        ] {
            let (status, _, _) = call(&app, "GET", uri, None, None).await;
            assert_eq!(status, StatusCode::UNAUTHORIZED, "{uri}");
        }
    }
}
