//! Admin book actions that only enqueue background tasks: analyze, metadata refresh, file
//! deletion, import and thumbnail regeneration.

use super::book_dao;
use crate::auth::RequireAuth;
use crate::error::ApiError;
use crate::http::pagination::{QueryExt, QueryPageable};
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::Json;
use kmrs_core::task::{
    BookMetadataPatchCapability, CopyMode, HIGHEST_PRIORITY, HIGH_PRIORITY, LOWEST_PRIORITY,
};
use kmrs_service::state::AppState;

pub(super) async fn book_analyze(
    State(state): State<AppState>,
    auth: RequireAuth,
    Path(book_id): Path<String>,
) -> Result<StatusCode, ApiError> {
    auth.0.require_admin()?;
    let Some(book) = book_dao(&state).find_by_id(&book_id)? else {
        return Err(ApiError::not_found(""));
    };
    state.task_emitter.analyze_book(&book, HIGH_PRIORITY)?;
    Ok(StatusCode::ACCEPTED)
}

pub(super) async fn book_refresh_metadata(
    State(state): State<AppState>,
    auth: RequireAuth,
    Path(book_id): Path<String>,
) -> Result<StatusCode, ApiError> {
    auth.0.require_admin()?;
    let Some(book) = book_dao(&state).find_by_id(&book_id)? else {
        return Err(ApiError::not_found(""));
    };
    state.task_emitter.refresh_book_metadata(
        &book,
        BookMetadataPatchCapability::all(),
        HIGH_PRIORITY,
    )?;
    state
        .task_emitter
        .refresh_book_local_artwork(&book, HIGH_PRIORITY)?;
    Ok(StatusCode::ACCEPTED)
}

pub(super) async fn delete_book_file(
    State(state): State<AppState>,
    auth: RequireAuth,
    Path(book_id): Path<String>,
) -> Result<StatusCode, ApiError> {
    auth.0.require_admin()?;
    ApiError::require_file_deletion_allowed(&state.config)?;
    state.task_emitter.delete_book(&book_id, HIGHEST_PRIORITY)?;
    Ok(StatusCode::ACCEPTED)
}

#[derive(Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct BookImportBatchDto {
    #[serde(default)]
    books: Vec<BookImportDto>,
    copy_mode: CopyMode,
}

#[derive(Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct BookImportDto {
    source_file: String,
    series_id: String,
    upgrade_book_id: Option<String>,
    destination_name: Option<String>,
}

pub(super) async fn import_books(
    State(state): State<AppState>,
    auth: RequireAuth,
    Json(body): Json<BookImportBatchDto>,
) -> Result<StatusCode, ApiError> {
    auth.0.require_admin()?;
    for book in &body.books {
        if let Err(e) = state.task_emitter.import_book(
            &book.source_file,
            &book.series_id,
            body.copy_mode,
            book.destination_name.as_deref(),
            book.upgrade_book_id.as_deref(),
            HIGHEST_PRIORITY,
        ) {
            tracing::error!("Error while creating import task for: {book:?}: {e}");
        }
    }
    Ok(StatusCode::ACCEPTED)
}

pub(super) async fn books_regenerate_thumbnails(
    State(state): State<AppState>,
    auth: RequireAuth,
    query: QueryPageable,
) -> Result<StatusCode, ApiError> {
    auth.0.require_admin()?;
    let for_bigger_result_only = query
        .params
        .first_bool("for_bigger_result_only")
        .unwrap_or(false);
    state
        .task_emitter
        .find_book_thumbnails_to_regenerate(for_bigger_result_only, LOWEST_PRIORITY)?;
    Ok(StatusCode::ACCEPTED)
}

#[cfg(test)]
mod tests {

    use crate::routes::books::test_support::*;

    use axum::http::StatusCode;

    #[tokio::test]
    async fn delete_file_refused_when_file_deletion_disabled() {
        let state =
            kmrs_service::state::test_state_without_file_deletion(test_state_with_settings());
        let db = state.db.clone();
        seed_library(&db, "l1");
        seed_series(&db, "s1", "l1");
        seed_book(&db, "b1", "s1", "l1", "file:/data/b1.cbz");
        seed_user(&db, "admin@example.org", "pw", true);
        seed_user(&db, "user@example.org", "pw", false);
        let app = test_router(state.clone());

        let admin = basic("admin@example.org", "pw");
        let (status, _, body) =
            call(&app, "DELETE", "/api/v1/books/b1/file", Some(&admin), None).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert!(
            json(&body)["message"]
                .as_str()
                .unwrap()
                .contains("allow-file-deletion = false"),
            "{}",
            json(&body)
        );
        let tasks = kmrs_db::dao::tasks::TasksDao::new(state.tasks_db.clone())
            .find_all()
            .unwrap();
        assert!(tasks.is_empty(), "{tasks:?}");

        // the admin check still comes first
        let user = basic("user@example.org", "pw");
        let (status, _, body) =
            call(&app, "DELETE", "/api/v1/books/b1/file", Some(&user), None).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert!(!String::from_utf8_lossy(&body).contains("allow-file-deletion"));
    }

    #[tokio::test]
    async fn book_analyze_and_refresh_and_delete_file() {
        let state = test_state_with_settings();
        let db = state.db.clone();
        seed_library(&db, "l1");
        seed_series(&db, "s1", "l1");
        seed_book(&db, "b1", "s1", "l1", "file:/data/b1.cbz");
        seed_user(&db, "admin@example.org", "pw", true);
        seed_user(&db, "user@example.org", "pw", false);
        let app = test_router(state.clone());
        let auth = basic("admin@example.org", "pw");

        // analyze: 202 + task
        let (status, _, _) =
            call(&app, "POST", "/api/v1/books/b1/analyze", Some(&auth), None).await;
        assert_eq!(status, StatusCode::ACCEPTED);
        let tasks = kmrs_db::dao::tasks::TasksDao::new(state.tasks_db.clone())
            .find_all()
            .unwrap();
        assert_eq!(tasks.len(), 1);
        assert_eq!(tasks[0].unique_id(), "ANALYZE_BOOK_b1");
        assert_eq!(tasks[0].priority(), 6);
        assert_eq!(tasks[0].group_id(), Some("s1".to_string()));

        // metadata/refresh: 202 + 2 tasks
        let (status, _, _) = call(
            &app,
            "POST",
            "/api/v1/books/b1/metadata/refresh",
            Some(&auth),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::ACCEPTED);
        let ids: Vec<String> = kmrs_db::dao::tasks::TasksDao::new(state.tasks_db.clone())
            .find_all()
            .unwrap()
            .iter()
            .map(|t| t.unique_id())
            .collect();
        assert!(
            ids.contains(&"REFRESH_BOOK_METADATA_b1".to_string()),
            "{ids:?}"
        );
        assert!(
            ids.contains(&"REFRESH_BOOK_LOCAL_ARTWORK_b1".to_string()),
            "{ids:?}"
        );

        // delete file
        let (status, _, _) = call(&app, "DELETE", "/api/v1/books/b1/file", Some(&auth), None).await;
        assert_eq!(status, StatusCode::ACCEPTED);
        let ids: Vec<String> = kmrs_db::dao::tasks::TasksDao::new(state.tasks_db.clone())
            .find_all()
            .unwrap()
            .iter()
            .map(|t| t.unique_id())
            .collect();
        assert!(ids.contains(&"DELETE_BOOK_b1".to_string()), "{ids:?}");

        // 404s
        let (status, _, _) = call(
            &app,
            "POST",
            "/api/v1/books/nope/analyze",
            Some(&auth),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        let (status, _, _) = call(
            &app,
            "POST",
            "/api/v1/books/nope/metadata/refresh",
            Some(&auth),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);

        // non-admin: 403
        let (status, _, _) = call(
            &app,
            "POST",
            "/api/v1/books/b1/analyze",
            Some(&basic("user@example.org", "pw")),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN);
    }

    #[tokio::test]
    async fn books_import_submits_tasks_per_book() {
        let state = test_state_with_settings();
        let db = state.db.clone();
        seed_library(&db, "l1");
        seed_series(&db, "s1", "l1");
        seed_user(&db, "admin@example.org", "pw", true);
        let app = test_router(state.clone());

        let payload = serde_json::json!({
            "copyMode": "MOVE",
            "books": [
                {"sourceFile": "/tmp/incoming/a.cbz", "seriesId": "s1"},
                {"sourceFile": "/tmp/incoming/b.cbz", "seriesId": "s1", "destinationName": "renamed", "upgradeBookId": "b9"},
            ],
        });
        let (status, _, _) = call(
            &app,
            "POST",
            "/api/v1/books/import",
            Some(&basic("admin@example.org", "pw")),
            Some(payload.to_string()),
        )
        .await;
        assert_eq!(status, StatusCode::ACCEPTED);

        let mut tasks = kmrs_db::dao::tasks::TasksDao::new(state.tasks_db.clone())
            .find_all()
            .unwrap();
        assert_eq!(tasks.len(), 2);
        tasks.sort_by_key(|t| t.unique_id());
        assert_eq!(tasks[0].unique_id(), "IMPORT_BOOK_s1_/tmp/incoming/a.cbz");
        assert_eq!(tasks[1].unique_id(), "IMPORT_BOOK_s1_/tmp/incoming/b.cbz");
        assert!(tasks.iter().all(|t| t.priority() == 8));
        assert!(tasks.iter().all(|t| t.group_id() == Some("s1".to_string())));
        let payload1 = tasks[1].to_payload();
        assert_eq!(payload1["destinationName"], "renamed");
        assert_eq!(payload1["upgradeBookId"], "b9");
        assert_eq!(payload1["copyMode"], "MOVE");
    }

    #[tokio::test]
    async fn books_regenerate_thumbnails_submits_task() {
        let state = test_state_with_settings();
        seed_user(&state.db, "admin@example.org", "pw", true);
        let app = test_router(state.clone());

        let (status, _, _) = call(
            &app,
            "PUT",
            "/api/v1/books/thumbnails?for_bigger_result_only=true",
            Some(&basic("admin@example.org", "pw")),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::ACCEPTED);

        let tasks = kmrs_db::dao::tasks::TasksDao::new(state.tasks_db.clone())
            .find_all()
            .unwrap();
        assert_eq!(tasks.len(), 1);
        assert_eq!(tasks[0].unique_id(), "FIND_BOOK_THUMBNAILS_TO_REGENERATE");
        assert_eq!(tasks[0].priority(), 0);
        assert_eq!(tasks[0].to_payload()["forBiggerResultOnly"], true);
    }
}
