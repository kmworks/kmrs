//! Whole-file book downloads, streamed from disk.

use super::response::content_type_header;
use super::{book_dao, book_path, require_media};
use crate::auth::RequireAuth;
use crate::error::ApiError;
use crate::http::headers::content_disposition;
use crate::routes::restriction;
use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::HeaderValue;
use axum::response::Response;
use kmrs_core::model::user::UserRole;
use kmrs_service::state::AppState;

pub(super) async fn download_book_file(
    State(state): State<AppState>,
    auth: RequireAuth,
    Path(book_id): Path<String>,
) -> Result<Response, ApiError> {
    download_book_file_internal(state, auth, book_id).await
}

/// `/file/*` variant: the trailing path is ignored, like the Spring mapping
pub(super) async fn download_book_file_wildcard(
    State(state): State<AppState>,
    auth: RequireAuth,
    Path((book_id, _)): Path<(String, String)>,
) -> Result<Response, ApiError> {
    download_book_file_internal(state, auth, book_id).await
}

pub(crate) async fn download_book_file_internal(
    state: AppState,
    auth: RequireAuth,
    book_id: String,
) -> Result<Response, ApiError> {
    auth.0.require_role(UserRole::FileDownload)?;
    let Some(book) = book_dao(&state).find_by_id(&book_id)? else {
        return Err(ApiError::not_found(""));
    };
    restriction::check_book(&state, &auth.0.user, &book)?;
    let media = require_media(&state, &book.id)?;
    let path = book_path(&book);
    let file = match tokio::fs::File::open(&path).await {
        Ok(file) => file,
        Err(_) => {
            tracing::warn!("File not found: {}", path.display());
            return Err(ApiError::not_found("File not found, it may have moved"));
        }
    };
    let length = file
        .metadata()
        .await
        .map_err(|e| ApiError::Internal(e.to_string()))?
        .len();
    let filename = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();

    let mut response = Response::new(Body::from_stream(tokio_util::io::ReaderStream::new(file)));
    {
        let headers = response.headers_mut();
        headers.insert(
            axum::http::header::CONTENT_DISPOSITION,
            HeaderValue::from_str(&content_disposition("attachment", &filename)).unwrap(),
        );
        headers.insert(
            axum::http::header::CONTENT_TYPE,
            content_type_header(media.media_type.as_deref()),
        );
        headers.insert(
            axum::http::header::CONTENT_LENGTH,
            HeaderValue::from_str(&length.to_string()).unwrap(),
        );
    }
    Ok(response)
}

#[cfg(test)]
mod tests {

    use crate::routes::books::test_support::*;

    use axum::http::StatusCode;

    use kmrs_core::model::media::MediaStatus;

    use kmrs_core::model::user::{KomgaUser, UserRole};

    use kmrs_core::time_codec;

    use kmrs_media::detect;

    use std::collections::BTreeSet;

    use kmrs_db::dao::user::UserDao;

    use kmrs_core::model::user::ContentRestrictions;

    #[tokio::test]
    async fn book_file_download() {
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
        let mut roles = BTreeSet::new();
        roles.insert(UserRole::FileDownload);
        let user = KomgaUser {
            id: String::new(),
            email: "dl@example.org".into(),
            password: bcrypt::hash("pw", 4).unwrap(),
            roles,
            shared_libraries_ids: BTreeSet::new(),
            shared_all_libraries: true,
            restrictions: ContentRestrictions::default(),
            created_date: time_codec::now_utc(),
            last_modified_date: time_codec::now_utc(),
        };
        UserDao::new(db.clone()).insert(&user).unwrap();
        seed_user(&db, "user@example.org", "pw", false);
        let app = test_router(state.clone());

        let size = std::fs::metadata(FIXTURE_ZIP).unwrap().len();
        let (status, headers, body) = call(
            &app,
            "GET",
            "/api/v1/books/b1/file",
            Some(&basic("dl@example.org", "pw")),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(headers["content-type"], "application/zip");
        assert_eq!(headers["content-length"], size.to_string());
        let disposition = headers["content-disposition"].to_str().unwrap().to_string();
        assert!(
            disposition.starts_with(
                "attachment; filename=\"=?UTF-8?Q?zip.zip?=\"; filename*=UTF-8''zip.zip"
            ),
            "{disposition}"
        );
        assert_eq!(body.len() as u64, size);

        // /file/* variant
        let (status, _, _) = call(
            &app,
            "GET",
            "/api/v1/books/b1/file/extra",
            Some(&basic("dl@example.org", "pw")),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK);

        // OPDS v2 dual mappings (CommonBookController)
        for uri in ["/opds/v2/books/b1/file", "/opds/v2/books/b1/file/zip.zip"] {
            let (status, _, body) =
                call(&app, "GET", uri, Some(&basic("dl@example.org", "pw")), None).await;
            assert_eq!(status, StatusCode::OK, "{uri}");
            assert_eq!(body.len() as u64, size, "{uri}");
        }

        // no FILE_DOWNLOAD role -> 403
        let (status, _, _) = call(
            &app,
            "GET",
            "/api/v1/books/b1/file",
            Some(&basic("user@example.org", "pw")),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN);
    }
}
