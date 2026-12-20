//! Binary book resources behind the acquisition links: thumbnails, OPDS-PSE pages and
//! the book file.

use crate::auth::RequireAuth;
use crate::error::ApiError;
use crate::http::pagination::{QueryExt, QueryPageable};
use crate::routes::restriction;
use axum::extract::{Path, State};
use axum::http::HeaderMap;
use axum::response::{IntoResponse, Response};
use kmrs_core::model::thumbnail::ThumbnailType;
use kmrs_core::model::user::UserRole;
use kmrs_media::image::{self, ImageType};
use kmrs_service::state::AppState;

pub(super) async fn get_book_thumbnail_small(
    State(state): State<AppState>,
    auth: RequireAuth,
    Path(book_id): Path<String>,
) -> Result<Response, ApiError> {
    restriction::check_book_by_id(&state, &auth.0.user, &book_id)?;
    let thumbnail = kmrs_service::book::get_thumbnail(&state, &book_id)?
        .ok_or_else(|| ApiError::not_found(""))?;
    let resize_to = if thumbnail.type_ == ThumbnailType::Generated {
        None
    } else {
        Some(state.settings.get().thumbnail_size.max_edge())
    };
    let content = kmrs_service::book::get_thumbnail_bytes(&state, &book_id, resize_to)?
        .ok_or_else(|| ApiError::not_found(""))?;
    Ok((
        [(axum::http::header::CONTENT_TYPE, "image/jpeg")],
        content.bytes,
    )
        .into_response())
}

pub(super) async fn get_book_thumbnail(
    State(state): State<AppState>,
    auth: RequireAuth,
    Path(book_id): Path<String>,
) -> Result<Response, ApiError> {
    restriction::check_book_by_id(&state, &auth.0.user, &book_id)?;
    let poster = kmrs_service::book::get_thumbnail_bytes_original(&state, &book_id)?
        .ok_or_else(|| ApiError::not_found(""))?;
    let bytes = if poster.media_type != ImageType::Jpeg.media_type() {
        image::convert(&poster.bytes, ImageType::Jpeg)
            .map_err(|e| ApiError::Internal(format!("convert thumbnail to jpeg: {e}")))?
    } else {
        poster.bytes
    };
    Ok(([(axum::http::header::CONTENT_TYPE, "image/jpeg")], bytes).into_response())
}

pub(super) async fn get_book_page_opds(
    State(state): State<AppState>,
    auth: RequireAuth,
    headers: HeaderMap,
    Path((book_id, page_number)): Path<(String, i32)>,
    query: QueryPageable,
) -> Result<Response, ApiError> {
    auth.0.require_role(UserRole::PageStreaming)?;
    // OPDS-PSE pages are 0-based
    crate::routes::books::get_page_internal(
        &state,
        &auth.0.user,
        &headers,
        &book_id,
        page_number + 1,
        crate::routes::books::PageOptions {
            convert: query.params.first("convert"),
            resize_to: None,
            accept: None,
            with_disposition: true,
        },
    )
    .await
}

/// `CommonBookController.getBookFile`: the trailing path is ignored, like the Spring mapping
pub(super) async fn download_book_file(
    State(state): State<AppState>,
    auth: RequireAuth,
    Path((book_id, _)): Path<(String, String)>,
) -> Result<Response, ApiError> {
    crate::routes::books::download_book_file_internal(state, auth, book_id).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::routes::opds_v1::test_support::{
        admin, authed, seed_book, seed_library, seed_series, test_app, test_state, ADMIN_KEY,
    };
    use axum::http::StatusCode;
    use kmrs_core::model::thumbnail::ThumbnailBook;
    use kmrs_core::time_codec::now_utc;
    use kmrs_db::dao::thumbnail::ThumbnailBookDao;
    use tower::ServiceExt;

    #[tokio::test]
    async fn thumbnail_small_generated_vs_sidecar() {
        let state = test_state();
        admin(&state);
        seed_library(&state, "lib1", "L");
        seed_series(&state, "s1", "lib1", "S");
        seed_book(&state, "b1", "s1", "lib1", "B1");
        seed_book(&state, "b2", "s1", "lib1", "B2");

        // tiny png (48x48 real fixture)
        let png_bytes = std::fs::read(
            kmrs_service::test_support::resources_dir().join("hashpage/tg.png/1.png"),
        )
        .expect("read png fixture");
        let dir = tempfile::tempdir().unwrap();
        let sidecar_path = dir.path().join("sidecar.jpg");
        std::fs::write(&sidecar_path, &png_bytes).unwrap();

        let dao = ThumbnailBookDao::new(state.db.clone());
        dao.insert(&ThumbnailBook {
            id: String::new(),
            book_id: "b1".into(),
            thumbnail: Some(png_bytes.clone()),
            url: None,
            selected: true,
            type_: ThumbnailType::Generated,
            media_type: "image/png".into(),
            file_size: png_bytes.len() as i64,
            dimension: kmrs_core::model::thumbnail::Dimension {
                width: 48,
                height: 48,
            },
            created_date: now_utc(),
            last_modified_date: now_utc(),
        })
        .unwrap();
        dao.insert(&ThumbnailBook {
            id: String::new(),
            book_id: "b2".into(),
            thumbnail: None,
            url: Some(format!("file:{}", sidecar_path.display())),
            selected: true,
            type_: ThumbnailType::Sidecar,
            media_type: "image/png".into(),
            file_size: png_bytes.len() as i64,
            dimension: kmrs_core::model::thumbnail::Dimension {
                width: 48,
                height: 48,
            },
            created_date: now_utc(),
            last_modified_date: now_utc(),
        })
        .unwrap();

        let app = test_app(&state);

        // generated: original bytes returned untouched
        let response = app
            .clone()
            .oneshot(authed("/opds/v1.2/books/b1/thumbnail/small", ADMIN_KEY))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        assert_eq!(&bytes[..], &png_bytes[..]);

        // sidecar: resized and re-encoded as jpeg
        let response = app
            .oneshot(authed("/opds/v1.2/books/b2/thumbnail/small", ADMIN_KEY))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        assert_eq!(&bytes[0..3], b"\xFF\xD8\xFF");
    }

    #[tokio::test]
    async fn thumbnail_served_on_opds_v2_path() {
        let state = test_state();
        admin(&state);
        seed_library(&state, "lib1", "L");
        seed_series(&state, "s1", "lib1", "S");
        seed_book(&state, "b1", "s1", "lib1", "B1");

        let png_bytes = std::fs::read(
            kmrs_service::test_support::resources_dir().join("hashpage/tg.png/1.png"),
        )
        .expect("read png fixture");
        let file_size = png_bytes.len() as i64;
        // a generated thumbnail would be re-extracted from the (missing) book file
        let dir = tempfile::tempdir().unwrap();
        let sidecar_path = dir.path().join("cover.png");
        std::fs::write(&sidecar_path, &png_bytes).unwrap();
        ThumbnailBookDao::new(state.db.clone())
            .insert(&ThumbnailBook {
                id: String::new(),
                book_id: "b1".into(),
                thumbnail: None,
                url: Some(format!("file:{}", sidecar_path.display())),
                selected: true,
                type_: ThumbnailType::Sidecar,
                media_type: "image/png".into(),
                file_size,
                dimension: kmrs_core::model::thumbnail::Dimension {
                    width: 48,
                    height: 48,
                },
                created_date: now_utc(),
                last_modified_date: now_utc(),
            })
            .unwrap();

        let app = test_app(&state);
        let response = app
            .oneshot(authed("/opds/v2/books/b1/thumbnail", ADMIN_KEY))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response.headers()[axum::http::header::CONTENT_TYPE],
            "image/jpeg"
        );
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        // png original is re-encoded as jpeg
        assert_eq!(&bytes[0..3], b"\xFF\xD8\xFF");
    }

    #[tokio::test]
    async fn book_file_served_on_opds_v1_path() {
        let state = test_state();
        admin(&state);
        seed_library(&state, "lib1", "L");
        seed_series(&state, "s1", "lib1", "S");

        let dir = tempfile::tempdir().unwrap();
        let book_path = dir.path().join("v01.cbz");
        std::fs::copy(
            kmrs_service::test_support::resources_dir().join("archives/zip.zip"),
            &book_path,
        )
        .expect("copy zip fixture");
        {
            let conn = state.db.rw().unwrap();
            conn.execute(
                "INSERT INTO BOOK (ID, NAME, URL, FILE_LAST_MODIFIED, SERIES_ID, LIBRARY_ID) \
                 VALUES ('b1', 'v01', ?, '2020-01-01 00:00:00.0', 's1', 'lib1')",
                [format!("file:{}", book_path.display())],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO MEDIA (BOOK_ID, STATUS, MEDIA_TYPE, PAGE_COUNT) VALUES ('b1', 'READY', 'application/zip', 1)",
                [],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO BOOK_METADATA (BOOK_ID, NUMBER, NUMBER_SORT, TITLE) VALUES ('b1', 1, 1.0, 'v01')",
                [],
            )
            .unwrap();
        }

        let app = test_app(&state);
        let response = app
            .oneshot(authed("/opds/v1.2/books/b1/file/v01.cbz", ADMIN_KEY))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let size = std::fs::metadata(&book_path).unwrap().len();
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        assert_eq!(bytes.len() as u64, size);
    }

    #[tokio::test]
    async fn pages_zero_based() {
        let state = test_state();
        admin(&state);
        seed_library(&state, "lib1", "L");
        seed_series(&state, "s1", "lib1", "S");

        // real zip book on disk
        let dir = tempfile::tempdir().unwrap();
        let book_path = dir.path().join("v01.cbz");
        std::fs::copy(
            kmrs_service::test_support::resources_dir().join("archives/zip.zip"),
            &book_path,
        )
        .expect("copy zip fixture");
        {
            let conn = state.db.rw().unwrap();
            conn.execute(
                "INSERT INTO BOOK (ID, NAME, URL, FILE_LAST_MODIFIED, SERIES_ID, LIBRARY_ID) \
                 VALUES ('b1', 'v01', ?, '2020-01-01 00:00:00.0', 's1', 'lib1')",
                [format!("file:{}", book_path.display())],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO MEDIA (BOOK_ID, STATUS, MEDIA_TYPE, PAGE_COUNT) VALUES ('b1', 'READY', 'application/zip', 1)",
                [],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO MEDIA_PAGE (BOOK_ID, FILE_NAME, MEDIA_TYPE, NUMBER, FILE_HASH) VALUES ('b1', 'komga.png', 'image/png', 0, '')",
                [],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO BOOK_METADATA (BOOK_ID, NUMBER, NUMBER_SORT, TITLE) VALUES ('b1', 1, 1.0, 'v01')",
                [],
            )
            .unwrap();
        }

        let app = test_app(&state);
        let response = app
            .oneshot(authed("/opds/v1.2/books/b1/pages/0", ADMIN_KEY))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response
                .headers()
                .get(axum::http::header::CONTENT_TYPE)
                .unwrap(),
            "image/png"
        );
    }
}
