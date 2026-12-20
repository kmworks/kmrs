//! Equivalent of `BookController` and `CommonBookController` (read side):
//! `/api/v1/books/**` list/detail/thumbnails/pages/file/progression/read-progress endpoints.

mod detail;
mod download;
mod epub_resource;
mod listing;
mod manifest;
mod metadata;
mod pages;
mod progression;
mod read_progress;
mod response;
mod tasks;
#[cfg(test)]
mod test_support;
mod thumbnails;

pub(crate) use download::download_book_file_internal;
pub(super) use pages::image_page_response;
pub(crate) use pages::{get_page_internal, PageOptions};
pub(crate) use progression::{decode_epub_extension, mark_progression};
pub(crate) use thumbnails::parse_thumbnail_upload;

use crate::error::ApiError;
use axum::{routing, Router};
use kmrs_core::dto::url_to_file_path;
use kmrs_core::model::book::Book;
use kmrs_core::model::media::Media;
use kmrs_db::dao::book::BookDao;
use kmrs_db::dao::media::MediaDao;
use kmrs_db::dao::read_progress::ReadProgressDao;
use kmrs_db::dao::thumbnail::ThumbnailBookDao;
use kmrs_db::dto_dao::book::BookDtoDao;
use kmrs_service::state::AppState;
use std::path::PathBuf;

pub fn router() -> Router<AppState> {
    Router::new()
        .merge(super::bookmarks::router())
        .route(
            "/api/v1/books",
            routing::get(listing::get_all_books_deprecated),
        )
        .route("/api/v1/books/list", routing::post(listing::get_books))
        .route(
            "/api/v1/books/latest",
            routing::get(listing::get_books_latest),
        )
        .route(
            "/api/v1/books/ondeck",
            routing::get(listing::get_books_on_deck),
        )
        .route(
            "/api/v1/books/duplicates",
            routing::get(listing::get_books_duplicates),
        )
        .route(
            "/api/v1/books/{bookId}",
            routing::get(detail::get_book_by_id),
        )
        .route(
            "/api/v1/books/{bookId}/previous",
            routing::get(detail::get_book_sibling_previous),
        )
        .route(
            "/api/v1/books/{bookId}/next",
            routing::get(detail::get_book_sibling_next),
        )
        .route(
            "/api/v1/books/{bookId}/readlists",
            routing::get(detail::get_readlists_by_book_id),
        )
        .route(
            "/api/v1/books/{bookId}/thumbnail",
            routing::get(thumbnails::get_book_thumbnail),
        )
        .route(
            "/api/v1/books/{bookId}/thumbnails",
            routing::get(thumbnails::get_book_thumbnails)
                .post(thumbnails::add_user_uploaded_book_thumbnail),
        )
        .route(
            "/api/v1/books/{bookId}/thumbnails/{thumbnailId}",
            routing::get(thumbnails::get_book_thumbnail_by_id)
                .delete(thumbnails::delete_user_uploaded_book_thumbnail),
        )
        .route(
            "/api/v1/books/{bookId}/thumbnails/{thumbnailId}/selected",
            routing::put(thumbnails::mark_book_thumbnail_selected),
        )
        .route(
            "/api/v1/books/{bookId}/metadata",
            routing::patch(metadata::update_book_metadata),
        )
        .route(
            "/api/v1/books/metadata",
            routing::patch(metadata::update_book_metadata_by_batch),
        )
        .route(
            "/api/v1/books/{bookId}/pages",
            routing::get(pages::get_book_pages),
        )
        .route(
            "/api/v1/books/{bookId}/pages/{pageNumber}",
            routing::get(pages::get_book_page_by_number),
        )
        .route(
            "/api/v1/books/{bookId}/pages/{pageNumber}/thumbnail",
            routing::get(pages::get_book_page_thumbnail_by_number),
        )
        .route(
            "/api/v1/books/{bookId}/pages/{pageNumber}/raw",
            routing::get(pages::get_book_page_raw_by_number),
        )
        .route(
            "/api/v1/books/{bookId}/resource/{*resource}",
            routing::get(epub_resource::get_book_epub_resource),
        )
        // the Java controllers map these OPDS paths to the same handlers
        .route(
            "/opds/v2/books/{bookId}/resource/{*resource}",
            routing::get(epub_resource::get_book_epub_resource),
        )
        .route(
            "/opds/v2/books/{bookId}/file",
            routing::get(download::download_book_file),
        )
        .route(
            "/opds/v2/books/{bookId}/file/{*rest}",
            routing::get(download::download_book_file_wildcard),
        )
        .route(
            "/opds/v2/books/{bookId}/pages/{pageNumber}/raw",
            routing::get(pages::get_book_page_raw_by_number),
        )
        .route(
            "/opds/v2/books/{bookId}/progression",
            routing::get(progression::get_book_progression)
                .put(progression::update_book_progression),
        )
        .route(
            "/api/v1/books/{bookId}/file",
            routing::get(download::download_book_file),
        )
        .route(
            "/api/v1/books/{bookId}/file/{*rest}",
            routing::get(download::download_book_file_wildcard),
        )
        .route(
            "/api/v1/books/{bookId}/manifest",
            routing::get(manifest::get_book_webpub_manifest),
        )
        .route(
            "/api/v1/books/{bookId}/manifest/epub",
            routing::get(manifest::get_book_webpub_manifest_epub),
        )
        .route(
            "/api/v1/books/{bookId}/manifest/pdf",
            routing::get(manifest::get_book_webpub_manifest_pdf),
        )
        .route(
            "/api/v1/books/{bookId}/manifest/divina",
            routing::get(manifest::get_book_webpub_manifest_divina),
        )
        .route(
            "/api/v1/books/{bookId}/positions",
            routing::get(progression::get_book_positions),
        )
        .route(
            "/api/v1/books/{bookId}/progression",
            routing::get(progression::get_book_progression)
                .put(progression::update_book_progression),
        )
        .route(
            "/api/v1/books/{bookId}/read-progress",
            routing::patch(read_progress::mark_book_read_progress)
                .delete(read_progress::delete_book_read_progress),
        )
        .route(
            "/api/v1/books/{bookId}/analyze",
            routing::post(tasks::book_analyze),
        )
        .route(
            "/api/v1/books/{bookId}/metadata/refresh",
            routing::post(tasks::book_refresh_metadata),
        )
        .route(
            "/api/v1/books/{bookId}/file",
            routing::delete(tasks::delete_book_file),
        )
        .route("/api/v1/books/import", routing::post(tasks::import_books))
        .route(
            "/api/v1/books/thumbnails",
            routing::put(tasks::books_regenerate_thumbnails),
        )
}

fn book_dao(state: &AppState) -> BookDao {
    BookDao::new(state.db.clone())
}

fn media_dao(state: &AppState) -> MediaDao {
    MediaDao::new(state.db.clone())
}

fn book_dto_dao(state: &AppState) -> BookDtoDao {
    BookDtoDao::new(state.db.clone())
        .with_searcher(Some(kmrs_service::search_index::searcher(state)))
}

fn thumbnail_dao(state: &AppState) -> ThumbnailBookDao {
    ThumbnailBookDao::new(state.db.clone())
}

fn read_progress_dao(state: &AppState) -> ReadProgressDao {
    ReadProgressDao::new(state.db.clone())
}

/// Kotlin `mediaRepository.findById` throws when absent (data invariant) → 500
fn require_media(state: &AppState, book_id: &str) -> Result<Media, ApiError> {
    media_dao(state)
        .find_by_id(book_id)?
        .ok_or_else(|| ApiError::Internal(format!("no media for book {book_id}")))
}

fn book_path(book: &Book) -> PathBuf {
    PathBuf::from(url_to_file_path(&book.url))
}

#[cfg(test)]
mod tests {

    use crate::routes::books::test_support::*;

    use axum::http::StatusCode;

    use kmrs_core::time_codec;

    #[tokio::test]
    async fn epub_bookmarks_are_private_idempotent_and_validated() {
        let state = test_state_with_settings();
        seed_library(&state.db, "lib");
        seed_series(&state.db, "s", "lib");
        seed_book(&state.db, "b", "s", "lib", "file:/book.epub");
        seed_book(&state.db, "other", "s", "lib", "file:/other.epub");
        seed_user(&state.db, "a@example.org", "pw", false);
        let second = seed_user(&state.db, "b@example.org", "pw", false);
        let app = test_router(state.clone());
        let a = basic("a@example.org", "pw");
        let b = basic("b@example.org", "pw");
        let path = "/api/v1/books/b/bookmarks";
        let item = format!("{path}/550e8400-e29b-41d4-a716-446655440000");
        let body = serde_json::json!({
            "chapterIndex": 2, "chapterHref": "Text/chapter3.xhtml",
            "chapterFraction": 0.5, "totalProgression": 0.2,
            "chapterTitle": "Chapter 3", "createdAt": "2026-11-26T10:00:00Z"
        });
        for method in ["GET", "PUT", "DELETE"] {
            let uri = if method == "GET" { path } else { &item };
            assert_eq!(
                call(&app, method, uri, None, Some(body.to_string()))
                    .await
                    .0,
                StatusCode::UNAUTHORIZED
            );
        }
        for _ in 0..2 {
            assert_eq!(
                call(&app, "PUT", &item, Some(&a), Some(body.to_string()))
                    .await
                    .0,
                StatusCode::OK
            );
        }
        let (_, _, bytes) = call(&app, "GET", path, Some(&a), None).await;
        let saved = json(&bytes);
        assert_eq!(saved.as_array().unwrap().len(), 1);
        assert_eq!(saved[0]["bookId"], "b");
        for (key, value) in body.as_object().unwrap() {
            assert_eq!(&saved[0][key], value);
        }
        let (_, _, bytes) = call(&app, "GET", path, Some(&b), None).await;
        assert_eq!(json(&bytes), serde_json::json!([]));
        call(&app, "DELETE", &item, Some(&b), None).await;
        let (_, _, bytes) = call(&app, "GET", path, Some(&a), None).await;
        assert_eq!(json(&bytes).as_array().unwrap().len(), 1);
        let (_, _, bytes) =
            call(&app, "GET", "/api/v1/books/other/bookmarks", Some(&a), None).await;
        assert_eq!(json(&bytes), serde_json::json!([]));
        for (key, value) in [
            ("chapterIndex", serde_json::json!(-1)),
            ("chapterFraction", serde_json::json!(1.1)),
            ("totalProgression", serde_json::json!(-0.1)),
            ("chapterHref", serde_json::json!(" ")),
        ] {
            let mut invalid = body.clone();
            invalid[key] = value;
            assert_eq!(
                call(&app, "PUT", &item, Some(&a), Some(invalid.to_string()))
                    .await
                    .0,
                StatusCode::BAD_REQUEST
            );
        }
        assert_eq!(
            call(
                &app,
                "PUT",
                &format!("{path}/invalid"),
                Some(&a),
                Some(body.to_string())
            )
            .await
            .0,
            StatusCode::BAD_REQUEST
        );
        for method in ["GET", "PUT", "DELETE"] {
            let uri = if method == "GET" {
                path.to_string()
            } else {
                item.clone()
            };
            assert_eq!(
                call(
                    &app,
                    method,
                    &uri.replace("/b/", "/missing/"),
                    Some(&a),
                    Some(body.to_string())
                )
                .await
                .0,
                StatusCode::NOT_FOUND
            );
        }
        state
            .db
            .rw()
            .unwrap()
            .execute(
                "UPDATE USER SET SHARED_ALL_LIBRARIES = 0 WHERE ID = ?",
                [&second],
            )
            .unwrap();
        for method in ["GET", "PUT", "DELETE"] {
            let uri = if method == "GET" { path } else { &item };
            assert_eq!(
                call(&app, method, uri, Some(&b), Some(body.to_string()))
                    .await
                    .0,
                StatusCode::FORBIDDEN
            );
        }
        for _ in 0..2 {
            assert_eq!(
                call(&app, "DELETE", &item, Some(&a), None).await.0,
                StatusCode::NO_CONTENT
            );
        }
        let (_, _, bytes) = call(&app, "GET", path, Some(&a), None).await;
        assert_eq!(json(&bytes), serde_json::json!([]));
    }

    #[tokio::test]
    async fn epub_bookmarks_emit_events_only_on_actual_changes() {
        let state = test_state_with_settings();
        seed_library(&state.db, "lib");
        seed_series(&state.db, "s", "lib");
        seed_book(&state.db, "b", "s", "lib", "file:/book.epub");
        seed_user(&state.db, "a@example.org", "pw", false);
        let mut events = state.events.subscribe();
        let app = test_router(state.clone());
        let a = basic("a@example.org", "pw");
        let path = "/api/v1/books/b/bookmarks";
        let item = format!("{path}/550e8400-e29b-41d4-a716-446655440000");
        let mut body = serde_json::json!({
            "chapterIndex": 2, "chapterHref": "Text/chapter3.xhtml",
            "chapterFraction": 0.5, "totalProgression": 0.2,
            "chapterTitle": "Chapter 3", "createdAt": "2026-11-26T10:00:00Z"
        });

        let (status, _, bytes) = call(&app, "PUT", &item, Some(&a), Some(body.to_string())).await;
        assert_eq!(status, StatusCode::OK);
        let saved = json(&bytes);
        let saved_at =
            time_codec::parse_datetime_utc(saved["modifiedAt"].as_str().unwrap()).unwrap();
        assert!(matches!(
            events.try_recv().unwrap(),
            kmrs_service::events::DomainEvent::EpubBookmarkAdded(ref event)
                if event.bookmark_id == saved["id"].as_str().unwrap()
                    && event.modified_at == saved_at
        ));

        // Retrying the same mutation changes neither the timestamp nor the event stream.
        let (status, _, bytes) = call(&app, "PUT", &item, Some(&a), Some(body.to_string())).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(json(&bytes)["modifiedAt"], saved["modifiedAt"]);
        assert!(events.try_recv().is_err());

        body["chapterTitle"] = serde_json::json!("Changed");
        let (status, _, bytes) = call(&app, "PUT", &item, Some(&a), Some(body.to_string())).await;
        assert_eq!(status, StatusCode::OK);
        let changed = json(&bytes);
        assert_eq!(changed["chapterTitle"], "Changed");
        let changed_at =
            time_codec::parse_datetime_utc(changed["modifiedAt"].as_str().unwrap()).unwrap();
        assert!(matches!(
            events.try_recv().unwrap(),
            kmrs_service::events::DomainEvent::EpubBookmarkChanged(ref event)
                if event.bookmark_id == saved["id"].as_str().unwrap()
                    && event.modified_at == changed_at
                    && changed_at > saved_at
        ));
        let (_, _, bytes) = call(&app, "GET", path, Some(&a), None).await;
        assert_eq!(json(&bytes).as_array().unwrap().len(), 1);

        // A stored timestamp ahead of the wall clock must still be exceeded by the deletion event.
        let ahead = time_codec::now_utc() + time::Duration::hours(1);
        state
            .kmrs_db
            .rw()
            .unwrap()
            .execute(
                "UPDATE EPUB_BOOKMARK SET MODIFIED_AT = ? WHERE BOOK_ID = 'b'",
                [time_codec::format_datetime(ahead)],
            )
            .unwrap();
        assert_eq!(
            call(&app, "DELETE", &item, Some(&a), None).await.0,
            StatusCode::NO_CONTENT
        );
        assert!(matches!(
            events.try_recv().unwrap(),
            kmrs_service::events::DomainEvent::EpubBookmarkDeleted(ref event)
                if event.bookmark_id == saved["id"].as_str().unwrap()
                    && event.book_id == "b"
                    && event.modified_at > ahead
        ));
        assert_eq!(
            call(&app, "DELETE", &item, Some(&a), None).await.0,
            StatusCode::NO_CONTENT
        );
        assert!(events.try_recv().is_err());
        let (_, _, bytes) = call(&app, "GET", path, Some(&a), None).await;
        assert_eq!(json(&bytes), serde_json::json!([]));
    }
}
