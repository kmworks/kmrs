//! Book metadata PATCH endpoints, single and batch.

use super::book_dao;
use crate::auth::RequireAuth;
use crate::dto::book::BookMetadataUpdateDto;
use crate::error::{ApiError, Violation};
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::Json;
use kmrs_db::dao::book::BookMetadataDao;
use kmrs_service::state::AppState;
use std::collections::BTreeSet;

pub(super) async fn update_book_metadata(
    State(state): State<AppState>,
    auth: RequireAuth,
    Path(book_id): Path<String>,
    Json(body): Json<BookMetadataUpdateDto>,
) -> Result<StatusCode, ApiError> {
    auth.0.require_admin()?;
    let violations = body.violations();
    if !violations.is_empty() {
        return Err(ApiError::Violations(violations));
    }
    let dao = BookMetadataDao::new(state.db.clone());
    let Some(existing) = dao.find_by_id(&book_id)? else {
        return Err(ApiError::not_found(""));
    };
    dao.update(&body.apply_to(&existing))?;
    if let Some(book) = book_dao(&state).find_by_id(&book_id)? {
        state
            .task_emitter
            .aggregate_series_metadata(&book.series_id, kmrs_core::task::DEFAULT_PRIORITY)?;
        let _ = state
            .events
            .send(kmrs_service::events::DomainEvent::BookUpdated(book));
    }
    Ok(StatusCode::NO_CONTENT)
}

pub(super) async fn update_book_metadata_by_batch(
    State(state): State<AppState>,
    auth: RequireAuth,
    Json(body): Json<serde_json::Map<String, serde_json::Value>>,
) -> Result<StatusCode, ApiError> {
    auth.0.require_admin()?;
    let mut violations = vec![];
    let mut patches = vec![];
    for (book_id, value) in &body {
        let dto: BookMetadataUpdateDto = serde_json::from_value(value.clone())
            .map_err(|e| ApiError::bad_request(e.to_string()))?;
        for violation in dto.violations() {
            violations.push(Violation {
                field_name: format!("{book_id}.{}", violation.field_name),
                message: violation.message,
            });
        }
        patches.push((book_id.clone(), dto));
    }
    if !violations.is_empty() {
        return Err(ApiError::Violations(violations));
    }
    let metadata_dao = BookMetadataDao::new(state.db.clone());
    let mut updated_books = vec![];
    let mut metadatas = vec![];
    for (book_id, dto) in patches {
        let Some(existing) = metadata_dao.find_by_id(&book_id)? else {
            continue;
        };
        metadatas.push(dto.apply_to(&existing));
        if let Some(book) = book_dao(&state).find_by_id(&book_id)? {
            updated_books.push(book);
        }
    }
    metadata_dao.update_many(&metadatas)?;
    for book in &updated_books {
        let _ = state
            .events
            .send(kmrs_service::events::DomainEvent::BookUpdated(book.clone()));
    }
    let series_ids: BTreeSet<String> = updated_books.iter().map(|b| b.series_id.clone()).collect();
    for series_id in series_ids {
        state
            .task_emitter
            .aggregate_series_metadata(&series_id, kmrs_core::task::DEFAULT_PRIORITY)?;
    }
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {

    use crate::routes::books::test_support::*;

    use axum::http::StatusCode;

    use kmrs_db::dao::book::BookMetadataDao;

    #[tokio::test]
    async fn patch_book_metadata_isset_and_aggregate() {
        let state = test_state_with_settings();
        seed_library(&state.db, "lib1");
        seed_series(&state.db, "s1", "lib1");
        set_series_book_count(&state.db, "s1", 1);
        seed_book(&state.db, "b1", "s1", "lib1", "file:/data/b1.cbz");
        seed_user(&state.db, "admin@example.org", "pw", true);
        let mut events = state.events.subscribe();
        let app = test_router(state.clone());

        let (status, _, _) = call(
            &app,
            "PATCH",
            "/api/v1/books/b1/metadata",
            Some(&basic("admin@example.org", "pw")),
            Some(
                serde_json::json!({
                    "title": "Renamed",
                    "summary": null,
                    "number": "2",
                    "numberSort": 2.0,
                    "releaseDate": "2020-05-01",
                    "authors": [{"name": "  Studio Gaga  ", "role": " Penciller "}],
                    "notableEntities": [{"kind": " Character ", "name": " Guts "}, {"kind": "location", "name": "Midland"}],
                    "tags": ["action", "seinen", "action"],
                    "isbn": "978-1-23-456789-7",
                    "links": [{"label": "wiki", "url": "https://example.org/wiki"}],
                    "titleLock": true
                })
                .to_string(),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::NO_CONTENT);

        let dao = BookMetadataDao::new(state.db.clone());
        let updated = dao.find_by_id("b1").unwrap().unwrap();
        assert_eq!(updated.title, "Renamed");
        assert!(updated.title_lock);
        assert_eq!(updated.summary, ""); // isSet explicit null → cleared
        assert_eq!(updated.number, "2");
        assert_eq!(updated.number_sort, 2.0);
        assert_eq!(
            updated.release_date,
            time::Date::from_calendar_date(2020, time::Month::May, 1).ok()
        );
        assert_eq!(updated.authors.len(), 1);
        assert_eq!(updated.authors[0].name, "Studio Gaga");
        assert_eq!(updated.authors[0].role, "penciller");
        // kind lowercased, name trimmed (NotableEntity construction semantics)
        assert_eq!(
            updated.notable_entities,
            vec![
                kmrs_core::model::common::NotableEntity::new("character", "Guts"),
                kmrs_core::model::common::NotableEntity::new("location", "Midland"),
            ]
        );
        assert_eq!(updated.tags, vec!["action", "seinen"]); // dedup by first occurrence
        assert_eq!(updated.isbn, "9781234567897");
        assert_eq!(updated.links.len(), 1);

        // aggregate task for the book's series + BookUpdated event
        let tasks = kmrs_db::dao::tasks::TasksDao::new(state.tasks_db.clone())
            .find_all()
            .unwrap();
        assert_eq!(tasks.len(), 1);
        assert_eq!(tasks[0].unique_id(), "AGGREGATE_SERIES_METADATA_s1");
        assert_eq!(tasks[0].priority(), 4);
        assert!(matches!(
            events.try_recv().unwrap(),
            kmrs_service::events::DomainEvent::BookUpdated(ref b) if b.id == "b1"
        ));

        // empty body: nothing changes, no new event
        let (status, _, _) = call(
            &app,
            "PATCH",
            "/api/v1/books/b1/metadata",
            Some(&basic("admin@example.org", "pw")),
            Some("{}".into()),
        )
        .await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        assert_eq!(dao.find_by_id("b1").unwrap().unwrap().title, "Renamed");
    }

    #[tokio::test]
    async fn patch_book_metadata_violations_and_404() {
        let state = test_state_with_settings();
        seed_library(&state.db, "lib1");
        seed_series(&state.db, "s1", "lib1");
        seed_book(&state.db, "b1", "s1", "lib1", "file:/data/b1.cbz");
        seed_user(&state.db, "admin@example.org", "pw", true);
        let app = test_router(state.clone());

        let (status, _, body) = call(
            &app,
            "PATCH",
            "/api/v1/books/b1/metadata",
            Some(&basic("admin@example.org", "pw")),
            Some(
                serde_json::json!({
                    "title": "  ",
                    "number": " ",
                    "isbn": "9781234567890",
                    "authors": [{"role": "writer"}],
                    "notableEntities": [{"kind": "character"}, {"name": "Midland"}],
                    "links": [{"url": "nope"}]
                })
                .to_string(),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        let violations = json(&body)["violations"].as_array().unwrap().clone();
        let fields: Vec<&str> = violations
            .iter()
            .map(|v| v["fieldName"].as_str().unwrap())
            .collect();
        assert!(fields.contains(&"title"));
        assert!(fields.contains(&"number"));
        assert!(fields.contains(&"isbn"));
        assert!(fields.contains(&"authors[0].name"));
        assert!(fields.contains(&"notableEntities[0].name"));
        assert!(fields.contains(&"notableEntities[1].kind"));
        assert!(fields.contains(&"links[0].url"));

        let (status, _, _) = call(
            &app,
            "PATCH",
            "/api/v1/books/nope/metadata",
            Some(&basic("admin@example.org", "pw")),
            Some(r#"{"title":"x"}"#.into()),
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn patch_book_metadata_bulk() {
        let state = test_state_with_settings();
        seed_library(&state.db, "lib1");
        seed_series(&state.db, "s1", "lib1");
        seed_series(&state.db, "s2", "lib1");
        seed_book(&state.db, "b1", "s1", "lib1", "file:/data/b1.cbz");
        seed_book(&state.db, "b2", "s2", "lib1", "file:/data/b2.cbz");
        seed_user(&state.db, "admin@example.org", "pw", true);
        let app = test_router(state.clone());

        let (status, _, _) = call(
            &app,
            "PATCH",
            "/api/v1/books/metadata",
            Some(&basic("admin@example.org", "pw")),
            Some(
                serde_json::json!({
                    "b1": {"title": "Bulk One"},
                    "b2": {"tags": ["x"]},
                    "missing": {"title": "Skipped"}
                })
                .to_string(),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::NO_CONTENT);

        let dao = BookMetadataDao::new(state.db.clone());
        assert_eq!(dao.find_by_id("b1").unwrap().unwrap().title, "Bulk One");
        assert_eq!(dao.find_by_id("b2").unwrap().unwrap().tags, vec!["x"]);

        // aggregate tasks for both distinct series, nothing for the skipped one
        let mut tasks = kmrs_db::dao::tasks::TasksDao::new(state.tasks_db.clone())
            .find_all()
            .unwrap();
        tasks.sort_by_key(|t| t.unique_id());
        assert_eq!(tasks.len(), 2);
        assert_eq!(tasks[0].unique_id(), "AGGREGATE_SERIES_METADATA_s1");
        assert_eq!(tasks[1].unique_id(), "AGGREGATE_SERIES_METADATA_s2");
    }
}
