//! Fixtures shared by the `kobo` child test modules: an in-memory app state, the router with
//! its middleware stack, request helpers, and seeders for a Kobo-enabled user and an EPUB book.

use super::{router, KomgaSyncToken, X_KOBO_SYNCTOKEN};
use crate::auth;
use crate::auth::sha512_hex;
use axum::body::Body;
use axum::http::Request;
use axum::http::{HeaderMap, StatusCode};
use axum::middleware;
use axum::Router;
use kmrs_core::model::user::{ApiKey, ContentRestrictions};
use kmrs_core::model::user::{KomgaUser, UserRole};
use kmrs_core::time_codec::now_utc;
use kmrs_db::dao::user::UserDao;
use kmrs_db::pool::Database;
use kmrs_db::{Migrator, Placeholders};
use kmrs_service::config::ServerConfig;
use kmrs_service::state::test_kmrs_db;
use kmrs_service::state::AppState;
use rusqlite::params;
use std::collections::BTreeSet;
use tower::ServiceExt;

pub(super) fn test_state() -> AppState {
    let db = Database::open_in_memory(true).unwrap();
    let migrations = kmrs_db::main_migrations();
    Migrator::new(&migrations, Placeholders::default())
        .migrate(&db.rw().unwrap())
        .unwrap();
    let tasks_db = Database::open_in_memory(false).unwrap();
    let tasks_migrations = kmrs_db::tasks_migrations();
    Migrator::new(&tasks_migrations, Placeholders::default())
        .migrate(&tasks_db.rw().unwrap())
        .unwrap();
    let config = ServerConfig::from_env();
    kmrs_service::state::test_app_state(config, db, tasks_db, test_kmrs_db()).0
}

pub(super) fn test_router(state: AppState) -> Router {
    Router::new()
        .merge(router())
        .layer(middleware::from_fn(
            crate::http::error_path::error_path_middleware,
        ))
        .layer(middleware::from_fn(crate::http::etag::etag_middleware))
        .layer(middleware::from_fn(
            crate::http::cache::cache_control_middleware,
        ))
        .layer(middleware::from_fn_with_state(
            state.clone(),
            auth::auth_middleware,
        ))
        .with_state(state)
}

pub(super) async fn call(
    app: &Router,
    method: &str,
    uri: &str,
    body: Option<String>,
) -> (StatusCode, HeaderMap, Vec<u8>) {
    call_with_headers(app, method, uri, body, &[]).await
}

pub(super) async fn call_with_headers(
    app: &Router,
    method: &str,
    uri: &str,
    body: Option<String>,
    extra_headers: &[(&str, &str)],
) -> (StatusCode, HeaderMap, Vec<u8>) {
    let mut builder = Request::builder()
        .method(method)
        .uri(uri)
        .header("content-type", "application/json");
    for (name, value) in extra_headers {
        builder = builder.header(*name, *value);
    }
    let request = builder.body(Body::from(body.unwrap_or_default())).unwrap();
    let response = app.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let headers = response.headers().clone();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap()
        .to_vec();
    (status, headers, bytes)
}

pub(super) fn json(bytes: &[u8]) -> serde_json::Value {
    serde_json::from_slice(bytes).unwrap()
}

pub(super) fn seed_user(state: &AppState, email: &str, roles: &[UserRole], key: &str) -> String {
    let dao = UserDao::new(state.db.clone());
    let user_id = dao
        .insert(&KomgaUser {
            id: String::new(),
            email: email.to_string(),
            password: bcrypt::hash("pass", 10).unwrap(),
            roles: roles.iter().cloned().collect(),
            shared_libraries_ids: BTreeSet::new(),
            shared_all_libraries: true,
            restrictions: ContentRestrictions::default(),
            created_date: now_utc(),
            last_modified_date: now_utc(),
        })
        .unwrap();
    dao.insert_api_key(&ApiKey {
        id: String::new(),
        user_id: user_id.clone(),
        key: sha512_hex(key),
        comment: "kobo test".to_string(),
        created_date: now_utc(),
        last_modified_date: now_utc(),
    })
    .unwrap();
    user_id
}

pub(super) fn seed_library(db: &Database, id: &str) {
    db.rw()
        .unwrap()
        .execute(
            "INSERT INTO LIBRARY (ID, NAME, ROOT) VALUES (?, ?, 'file:/data/')",
            params![id, "Manga"],
        )
        .unwrap();
}

pub(super) fn seed_series(db: &Database, library_id: &str, id: &str) {
    let now = "2024-01-02 03:04:05.0";
    let rw = db.rw().unwrap();
    rw.execute(
        "INSERT INTO SERIES (ID, NAME, URL, FILE_LAST_MODIFIED, LIBRARY_ID, BOOK_COUNT, ONESHOT, CREATED_DATE, LAST_MODIFIED_DATE) \
         VALUES (?, ?, 'file:/data/berserk/', ?, ?, 1, 0, ?, ?)",
        params![id, "Berserk", now, library_id, now, now],
    )
    .unwrap();
    rw.execute(
        "INSERT INTO SERIES_METADATA (SERIES_ID, STATUS, TITLE, TITLE_SORT, SUMMARY, PUBLISHER, LANGUAGE, CREATED_DATE, LAST_MODIFIED_DATE) \
         VALUES (?, 'ONGOING', 'Berserk', 'Berserk', '', 'Hakusensha', 'ja', ?, ?)",
        params![id, now, now],
    )
    .unwrap();
}

pub(super) fn seed_book(db: &Database, series_id: &str, library_id: &str, id: &str, name: &str) {
    let now = "2024-01-02 03:04:05.0";
    let rw = db.rw().unwrap();
    rw.execute(
        "INSERT INTO BOOK (ID, NAME, URL, FILE_LAST_MODIFIED, SERIES_ID, LIBRARY_ID, FILE_SIZE, NUMBER, FILE_HASH, FILE_HASH_KOREADER, ONESHOT, CREATED_DATE, LAST_MODIFIED_DATE) \
         VALUES (?, ?, 'file:/data/berserk/v01.epub', ?, ?, ?, 16227, 1, '', '', 0, ?, ?)",
        params![id, name, now, series_id, library_id, now, now],
    )
    .unwrap();
    rw.execute(
        "INSERT INTO BOOK_METADATA (BOOK_ID, TITLE, SUMMARY, NUMBER, NUMBER_SORT, ISBN, CREATED_DATE, LAST_MODIFIED_DATE) \
         VALUES (?, 'Berserk v01', 'Guts', '1', 1.0, '9781593070205', ?, ?)",
        params![id, now, now],
    )
    .unwrap();
    rw.execute(
        "INSERT INTO MEDIA (BOOK_ID, STATUS, MEDIA_TYPE, PAGE_COUNT, EPUB_DIVINA_COMPATIBLE, EPUB_IS_KEPUB, CREATED_DATE, LAST_MODIFIED_DATE) \
         VALUES (?, 'READY', 'application/epub+zip', 2, 1, 0, ?, ?)",
        params![id, now, now],
    )
    .unwrap();
    for (page, sub) in [
        ("page_1.xhtml", "EPUB_PAGE"),
        ("page_2.xhtml", "EPUB_PAGE"),
        ("style.css", "EPUB_ASSET"),
    ] {
        rw.execute(
            "INSERT INTO MEDIA_FILE (BOOK_ID, FILE_NAME, MEDIA_TYPE, SUB_TYPE) VALUES (?, ?, 'application/xhtml+xml', ?)",
            params![id, page, sub],
        )
        .unwrap();
    }
    rw.execute(
        "INSERT INTO THUMBNAIL_BOOK (ID, BOOK_ID, THUMBNAIL, TYPE, SELECTED, MEDIA_TYPE, FILE_SIZE, WIDTH, HEIGHT, CREATED_DATE, LAST_MODIFIED_DATE) \
         VALUES (?, ?, X'00', 'GENERATED', 1, 'image/jpeg', 100, 48, 48, ?, ?)",
        params![format!("thumb-{id}"), id, now, now],
    )
    .unwrap();
    rw.execute(
        "UPDATE SERIES SET BOOK_COUNT = (SELECT COUNT(*) FROM BOOK WHERE SERIES_ID = ?) WHERE ID = ?",
        params![series_id, series_id],
    )
    .unwrap();
}

pub(super) fn seed_base(state: &AppState, email: &str) -> String {
    let user_id = seed_user(
        state,
        email,
        &[UserRole::Admin, UserRole::KoboSync, UserRole::FileDownload],
        "kobokey",
    );
    let db = &state.db;
    seed_library(db, "lib1");
    seed_series(db, "lib1", "s1");
    user_id
}

pub(super) fn bearer_token(headers: &HeaderMap) -> KomgaSyncToken {
    KomgaSyncToken::from_base64(
        headers
            .get(X_KOBO_SYNCTOKEN)
            .and_then(|v| v.to_str().ok())
            .unwrap(),
    )
}

pub(super) fn save_setting_bool(state: &AppState, key: &str, value: bool) {
    kmrs_db::dao::settings::SettingsDao::new(state.db.clone())
        .save_setting_bool(key, value)
        .unwrap();
    state.settings.reload();
}
