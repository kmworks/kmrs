//! Per-book library endpoints: book metadata and the reading state, which maps onto Readium
//! progression.

use super::auth::KoboAuth;
use super::proxy::{proxied_response, proxy_current, proxy_enabled, proxy_error};
use super::sync::{download_url_base, with_download_urls};
use crate::dto::kobo::*;
use crate::error::ApiError;
use crate::routes::restriction;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, Method, Uri};
use axum::response::{IntoResponse, Response};
use axum::Json;
use kmrs_db::dao::book::BookDao;
use kmrs_db::dto_dao::kobo::KoboDtoDao;
use kmrs_service::state::AppState;

pub(super) async fn get_book_metadata(
    State(state): State<AppState>,
    auth: KoboAuth,
    Path((auth_token, book_id)): Path<(String, String)>,
    uri: Uri,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    if BookDao::new(state.db.clone())
        .find_by_id(&book_id)?
        .is_none()
    {
        if proxy_enabled(&state) {
            let proxied = proxy_current(&state, &Method::GET, &uri, &headers, None, None)
                .await
                .map_err(proxy_error)?;
            return Ok(proxied_response(proxied));
        }
        return Err(ApiError::not_found(""));
    }
    restriction::check_book_by_id(&state, &auth.user, &book_id)?;
    let rows = KoboDtoDao::new(state.db.clone())
        .find_book_metadata_by_ids(std::slice::from_ref(&book_id))?;
    let download_base = download_url_base(&state, &headers, &auth_token);
    let kepub_available = state.kepub.is_available(&state.config);
    let dtos: Vec<KoboBookMetadataDto> = rows
        .iter()
        .map(|row| {
            with_download_urls(
                KoboBookMetadataDto::from(row),
                &download_base,
                kepub_available,
            )
        })
        .collect();
    Ok(Json(dtos).into_response())
}

pub(super) async fn get_state(
    State(state): State<AppState>,
    auth: KoboAuth,
    Path((_auth_token, book_id)): Path<(String, String)>,
    uri: Uri,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let Some(book) = BookDao::new(state.db.clone()).find_by_id(&book_id)? else {
        if proxy_enabled(&state) {
            let proxied = proxy_current(&state, &Method::GET, &uri, &headers, None, None)
                .await
                .map_err(proxy_error)?;
            return Ok(proxied_response(proxied));
        }
        return Err(ApiError::not_found(""));
    };
    restriction::check_book(&state, &auth.user, &book)?;
    let progress = kmrs_db::dao::read_progress::ReadProgressDao::new(state.db.clone())
        .find_by_book_and_user(&book_id, &auth.user.id)?;
    let dto = progress
        .as_ref()
        .map(reading_state_of)
        .unwrap_or_else(|| empty_reading_state(&book_id, book.created_date));
    Ok(Json(vec![dto]).into_response())
}

pub(super) async fn update_state(
    State(state): State<AppState>,
    auth: KoboAuth,
    Path((_auth_token, book_id)): Path<(String, String)>,
    uri: Uri,
    headers: HeaderMap,
    raw_body: Bytes,
) -> Result<Response, ApiError> {
    let body: ReadingStateStateUpdateDto =
        serde_json::from_slice(&raw_body).map_err(|_| ApiError::bad_request(""))?;
    let Some(book) = BookDao::new(state.db.clone()).find_by_id(&book_id)? else {
        if proxy_enabled(&state) {
            let proxied = proxy_current(&state, &Method::PUT, &uri, &headers, Some(raw_body), None)
                .await
                .map_err(proxy_error)?;
            return Ok(proxied_response(proxied));
        }
        return Err(ApiError::not_found(""));
    };
    restriction::check_book(&state, &auth.user, &book)?;

    let Some(update) = body.reading_states.into_iter().next() else {
        return Err(ApiError::bad_request(""));
    };
    if update.current_bookmark.location.is_none()
        || update
            .current_bookmark
            .content_source_progress_percent
            .is_none()
    {
        return Err(ApiError::bad_request(""));
    }
    let location = update.current_bookmark.location.unwrap();
    let progression_percent = update
        .current_bookmark
        .content_source_progress_percent
        .unwrap();

    let locator = if update.status_info.status == StatusDto::Finished {
        // Kobo reports the first resource for finished books: always trust the last position instead
        let media = kmrs_db::dao::media::MediaDao::new(state.db.clone())
            .find_by_id(&book_id)?
            .ok_or_else(|| ApiError::Internal(format!("no media for book {book_id}")))?;
        let extension = crate::routes::books::decode_epub_extension(&media)
            .map_err(|_| ApiError::Internal("Epub extension not found".to_string()))?;
        let Some(last) = extension.positions.into_iter().last() else {
            return Err(ApiError::Internal("Epub extension not found".to_string()));
        };
        last
    } else {
        kmrs_core::dto::progression::R2Locator {
            href: location.source.clone(),
            type_: "application/xhtml+xml".to_string(),
            title: None,
            kobo_span: if location
                .type_
                .as_deref()
                .is_some_and(|t| t.eq_ignore_ascii_case("kobospan"))
            {
                location.value.clone()
            } else {
                None
            },
            locations: Some(kmrs_core::dto::progression::R2Location {
                fragments: vec![],
                progression: Some(progression_percent / 100.0),
                position: None,
                total_progression: update.current_bookmark.progress_percent.map(|p| p / 100.0),
            }),
            text: None,
        }
    };

    let progression = kmrs_core::dto::progression::R2Progression {
        modified: update.last_modified,
        device: kmrs_core::dto::progression::R2Device {
            id: auth
                .api_key_id
                .clone()
                .unwrap_or_else(|| "unknown".to_string()),
            name: auth
                .api_key_comment
                .clone()
                .unwrap_or_else(|| "unknown".to_string()),
        },
        locator,
    };

    match crate::routes::books::mark_progression(&state, &auth.user, &book, &progression) {
        Ok(()) => Ok(Json(update_success(&book_id)).into_response()),
        Err(e) => {
            tracing::error!("Could not update progression for book {book_id}: {e:?}");
            Ok(Json(update_failure(&book_id)).into_response())
        }
    }
}

#[cfg(test)]
mod tests {

    use crate::routes::kobo::test_support::*;

    use axum::http::StatusCode;

    use kmrs_db::pool::Database;

    fn seed_epub_extension(db: &Database, book_id: &str, is_fixed_layout: bool) {
        let positions = serde_json::json!([
            {"href":"page_1.xhtml","type":"application/xhtml+xml","locations":{"progression":0.1,"position":1,"totalProgression":0.5},"koboSpan":"kobo.1.1"},
            {"href":"page_1.xhtml","type":"application/xhtml+xml","locations":{"progression":0.5,"position":2,"totalProgression":0.75},"koboSpan":"kobo.1.2"},
            {"href":"page_2.xhtml","type":"application/xhtml+xml","locations":{"progression":0.9,"position":3,"totalProgression":0.99},"koboSpan":"kobo.1.3"},
        ]);
        let ext = serde_json::json!({
            "toc": [], "landmarks": [], "pageList": [],
            "isFixedLayout": is_fixed_layout,
            "positions": positions,
        });
        use std::io::Write;
        let mut enc = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        enc.write_all(ext.to_string().as_bytes()).unwrap();
        let blob = enc.finish().unwrap();
        db.rw().unwrap()
            .execute(
                "UPDATE MEDIA SET EXTENSION_CLASS = 'org.gotson.komga.domain.model.MediaExtensionEpub', EXTENSION_VALUE_BLOB = ? WHERE BOOK_ID = ?",
                rusqlite::params![blob, book_id],
            )
            .unwrap();
    }

    #[tokio::test]
    async fn state_get_and_update() {
        let state = test_state();
        let user_id = seed_base(&state, "a@b.c");
        seed_book(&state.db, "s1", "lib1", "b1", "v01");
        seed_epub_extension(&state.db, "b1", false);
        let app = test_router(state.clone());

        // GET with no progress -> ReadyToRead
        let (status, _, bytes) = call(&app, "GET", "/kobo/kobokey/v1/library/b1/state", None).await;
        assert_eq!(status, StatusCode::OK);
        let body = json(&bytes);
        assert_eq!(body[0]["StatusInfo"]["Status"], "ReadyToRead");

        // PUT a normal progression
        let update = serde_json::json!({
            "ReadingStates": [{
                "EntitlementId": "b1",
                "LastModified": "2026-09-19T10:00:00Z",
                "CurrentBookmark": {
                    "LastModified": "2026-09-19T10:00:00Z",
                    "ContentSourceProgressPercent": 42.0,
                    "ProgressPercent": 21.0,
                    "Location": {"Source": "page_1.xhtml", "Type": "KoboSpan", "Value": "kobo.1.1"}
                },
                "Statistics": {"LastModified": "2026-09-19T10:00:00Z"},
                "StatusInfo": {"LastModified": "2026-09-19T10:00:00Z", "Status": "Reading"}
            }]
        });
        let (status, _, bytes) = call(
            &app,
            "PUT",
            "/kobo/kobokey/v1/library/b1/state",
            Some(update.to_string()),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let body = json(&bytes);
        assert_eq!(body["RequestResult"], "Success");
        let saved = kmrs_db::dao::read_progress::ReadProgressDao::new(state.db.clone())
            .find_by_book_and_user("b1", &user_id)
            .unwrap()
            .expect("progress saved");
        assert_eq!(saved.page, 1);
        assert!(!saved.completed);

        // FINISHED takes the last extension position
        seed_epub_extension(&state.db, "b1", false);
        let update = serde_json::json!({
            "ReadingStates": [{
                "EntitlementId": "b1",
                "LastModified": "2026-09-19T11:00:00Z",
                "CurrentBookmark": {
                    "LastModified": "2026-09-19T11:00:00Z",
                    "ContentSourceProgressPercent": 100.0,
                    "ProgressPercent": 100.0,
                    "Location": {"Source": "page_1.xhtml", "Type": "KoboSpan", "Value": "kobo.1.1"}
                },
                "Statistics": {"LastModified": "2026-09-19T11:00:00Z"},
                "StatusInfo": {"LastModified": "2026-09-19T11:00:00Z", "Status": "Finished"}
            }]
        });
        let (status, _, bytes) = call(
            &app,
            "PUT",
            "/kobo/kobokey/v1/library/b1/state",
            Some(update.to_string()),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let body = json(&bytes);
        assert_eq!(body["RequestResult"], "Success");
        {
            let rows: Vec<(String, String, i32, i64, String)> = state
                .db
                .ro()
                .unwrap()
                .prepare("SELECT BOOK_ID, USER_ID, PAGE, COMPLETED, READ_DATE FROM READ_PROGRESS")
                .unwrap()
                .query_map([], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
                })
                .unwrap()
                .collect::<std::result::Result<_, _>>()
                .unwrap();
            println!("read_progress rows: {rows:?} (user_id={user_id})");
        }
        let saved = kmrs_db::dao::read_progress::ReadProgressDao::new(state.db.clone())
            .find_by_book_and_user("b1", &user_id)
            .unwrap()
            .expect("progress saved");
        assert!(saved.completed);
        let locator = saved.locator.unwrap();
        assert_eq!(locator["href"], "page_2.xhtml");
        assert_eq!(locator["koboSpan"], "kobo.1.3");
    }
}
