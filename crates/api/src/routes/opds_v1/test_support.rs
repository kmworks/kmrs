//! Fixtures shared by the OPDS v1 handler tests: app state, router and entity seeding.

use super::router;
use crate::{auth, http};
use axum::body::Body;
use axum::http::Request;
use kmrs_core::model::read_progress::ReadProgress;
use kmrs_core::model::user::{ApiKey, ContentRestrictions, UserRole};
use kmrs_core::time_codec::now_utc;
use kmrs_db::dao::read_progress::ReadProgressDao;
use kmrs_db::dao::user::UserDao;
use kmrs_db::pool::{Database, DatabaseConfig, JournalMode};
use kmrs_db::{Migrator, Placeholders};
use kmrs_service::config::ServerConfig;
use kmrs_service::state::{test_kmrs_db, AppState};
use std::collections::BTreeSet;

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
    let db_config = |register_udfs| DatabaseConfig {
        file: std::env::temp_dir(),
        register_udfs,
        journal_mode: JournalMode::Wal,
        ..Default::default()
    };
    let config = ServerConfig {
        config_dir: std::env::temp_dir(),
        lucene_dir: std::env::temp_dir(),
        fonts_dir: std::env::temp_dir(),
        port: 0,
        database: db_config(true),
        tasks_db: db_config(false),
        kmrs_db: db_config(false),
        sessions_db: db_config(false),
        jdbc_session_enabled: false,
        session_timeout: std::time::Duration::from_secs(3600),
        session_cookie: Default::default(),
        cors_allowed_origins: vec![],
        page_hashing: 3,
        epub_divina_letter_count_threshold: 15,
        kobo_sync_item_limit: 100,
        kepubify_path: None,
        server_context_path: None,
        webhooks: Default::default(),
        migration_placeholders: Default::default(),
        oauth2: Default::default(),

        komf_url: None,
        komf_base_url: None,
        komf_auth_key: None,
        history_retention_days: 180,
        update_check_enabled: true,
        allow_file_deletion: true,
        log_level: None,
        sort_locale: None,
        trusted_proxies: Default::default(),
        body_idle_timeout: Some(crate::http::body_timeout::DEFAULT_BODY_IDLE_TIMEOUT),
        thumbnail_storage: Default::default(),
        thumbnail_deep_etag: true,
    };
    kmrs_service::state::test_app_state(config, db, tasks_db, test_kmrs_db()).0
}

pub(super) fn test_app(state: &AppState) -> axum::Router {
    router()
        .layer(axum::middleware::from_fn(
            http::error_path::error_path_middleware,
        ))
        .layer(axum::middleware::from_fn(http::etag::etag_middleware))
        .layer(axum::middleware::from_fn(
            http::cache::cache_control_middleware,
        ))
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            auth::auth_middleware,
        ))
        .with_state(state.clone())
}

pub(super) const ADMIN_KEY: &str = "admin-key";

pub(super) fn seed_user(
    state: &AppState,
    email: &str,
    roles: &[UserRole],
    key: &str,
) -> kmrs_core::model::user::KomgaUser {
    let user = kmrs_core::model::user::KomgaUser {
        id: String::new(),
        email: email.into(),
        password: "x".into(),
        roles: roles.iter().cloned().collect(),
        shared_libraries_ids: BTreeSet::new(),
        shared_all_libraries: true,
        restrictions: ContentRestrictions::default(),
        created_date: now_utc(),
        last_modified_date: now_utc(),
    };
    let dao = UserDao::new(state.db.clone());
    let id = dao.insert(&user).unwrap();
    dao.insert_api_key(&ApiKey {
        id: String::new(),
        user_id: id.clone(),
        key: auth::sha512_hex(key),
        comment: "test".into(),
        created_date: now_utc(),
        last_modified_date: now_utc(),
    })
    .unwrap();
    dao.find_by_id(&id).unwrap().unwrap()
}

pub(super) fn admin(state: &AppState) -> kmrs_core::model::user::KomgaUser {
    seed_user(state, "admin@komga.org", &[UserRole::Admin], ADMIN_KEY)
}

pub(super) fn seed_library(state: &AppState, id: &str, name: &str) {
    state
        .db
        .rw()
        .unwrap()
        .execute(
            "INSERT INTO LIBRARY (ID, NAME, ROOT) VALUES (?, ?, ?)",
            (id, name, format!("file:/data/{name}/")),
        )
        .unwrap();
}

pub(super) fn seed_series(state: &AppState, id: &str, library_id: &str, name: &str) {
    let conn = state.db.rw().unwrap();
    conn.execute(
        "INSERT INTO SERIES (ID, NAME, URL, FILE_LAST_MODIFIED, LIBRARY_ID) \
         VALUES (?, ?, ?, '2020-01-01 00:00:00.0', ?)",
        (id, name, format!("file:/data/{name}/"), library_id),
    )
    .unwrap();
    conn.execute(
        "INSERT INTO SERIES_METADATA (SERIES_ID, STATUS, TITLE, TITLE_SORT) VALUES (?, 'ONGOING', ?, ?)",
        (id, name, name),
    )
    .unwrap();
    conn.execute(
        "INSERT INTO BOOK_METADATA_AGGREGATION (SERIES_ID) VALUES (?)",
        [id],
    )
    .unwrap();
}

pub(super) fn seed_book(state: &AppState, id: &str, series_id: &str, library_id: &str, name: &str) {
    seed_book_pages(state, id, series_id, library_id, name, 1.0, &["image/png"]);
}

pub(super) fn seed_book_pages(
    state: &AppState,
    id: &str,
    series_id: &str,
    library_id: &str,
    name: &str,
    number_sort: f32,
    page_types: &[&str],
) {
    let conn = state.db.rw().unwrap();
    conn.execute(
        "INSERT INTO BOOK (ID, NAME, URL, FILE_LAST_MODIFIED, SERIES_ID, LIBRARY_ID) \
         VALUES (?, ?, ?, '2020-01-01 00:00:00.0', ?, ?)",
        (
            id,
            name,
            format!("file:/data/{name}.cbz"),
            series_id,
            library_id,
        ),
    )
    .unwrap();
    conn.execute(
        "INSERT INTO MEDIA (BOOK_ID, STATUS, MEDIA_TYPE, PAGE_COUNT) VALUES (?, 'READY', 'application/zip', ?)",
        (id, page_types.len() as i64),
    )
    .unwrap();
    for (i, media_type) in page_types.iter().enumerate() {
        conn.execute(
            "INSERT INTO MEDIA_PAGE (BOOK_ID, FILE_NAME, MEDIA_TYPE, NUMBER, FILE_HASH) VALUES (?, ?, ?, ?, '')",
            (id, format!("page-{}.bin", i + 1), media_type, i as i64),
        )
        .unwrap();
    }
    conn.execute(
        "INSERT INTO BOOK_METADATA (BOOK_ID, NUMBER, NUMBER_SORT, TITLE) VALUES (?, ?, ?, ?)",
        (id, number_sort as i64, number_sort, name),
    )
    .unwrap();
    conn.execute(
        "UPDATE SERIES SET BOOK_COUNT = (SELECT COUNT(*) FROM BOOK WHERE SERIES_ID = ?) WHERE ID = ?",
        (series_id, series_id),
    )
    .unwrap();
}

pub(super) fn seed_progress(
    state: &AppState,
    book_id: &str,
    user_id: &str,
    page: i32,
    completed: bool,
) {
    ReadProgressDao::new(state.db.clone())
        .insert_or_update(&ReadProgress {
            book_id: book_id.into(),
            user_id: user_id.into(),
            page,
            completed,
            read_date: now_utc(),
            device_id: String::new(),
            device_name: String::new(),
            locator: None,
            created_date: now_utc(),
            last_modified_date: now_utc(),
        })
        .unwrap();
}

fn seed_collection(state: &AppState, id: &str, name: &str, series_ids: &[&str]) {
    let conn = state.db.rw().unwrap();
    conn.execute(
        "INSERT INTO COLLECTION (ID, NAME, SERIES_COUNT) VALUES (?, ?, ?)",
        (id, name, series_ids.len() as i64),
    )
    .unwrap();
    for (i, sid) in series_ids.iter().enumerate() {
        conn.execute(
            "INSERT INTO COLLECTION_SERIES (COLLECTION_ID, SERIES_ID, NUMBER) VALUES (?, ?, ?)",
            (id, sid, i as i64),
        )
        .unwrap();
    }
}

fn seed_readlist(state: &AppState, id: &str, name: &str, book_ids: &[&str]) {
    let conn = state.db.rw().unwrap();
    conn.execute(
        "INSERT INTO READLIST (ID, NAME, ORDERED, BOOK_COUNT) VALUES (?, ?, 1, ?)",
        (id, name, book_ids.len() as i64),
    )
    .unwrap();
    for (i, bid) in book_ids.iter().enumerate() {
        conn.execute(
            "INSERT INTO READLIST_BOOK (READLIST_ID, BOOK_ID, NUMBER) VALUES (?, ?, ?)",
            (id, bid, i as i64),
        )
        .unwrap();
    }
}

pub(super) fn seed_publisher(state: &AppState, series_id: &str, publisher: &str) {
    state
        .db
        .rw()
        .unwrap()
        .execute(
            "UPDATE SERIES_METADATA SET PUBLISHER = ? WHERE SERIES_ID = ?",
            (publisher, series_id),
        )
        .unwrap();
}

pub(super) fn authed(path: &str, key: &str) -> Request<Body> {
    Request::builder()
        .uri(path)
        .header("X-API-Key", key)
        .body(Body::empty())
        .unwrap()
}

pub(super) async fn body_string(response: axum::response::Response) -> String {
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    String::from_utf8(bytes.to_vec()).unwrap()
}
