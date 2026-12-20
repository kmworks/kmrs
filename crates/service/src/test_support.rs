//! Fixtures shared by this crate's tests and the API crate's: migrated in-memory databases,
//! an `AppState` over them, seeded rows and stub upstream servers.

use crate::auth::sha512_hex;
use crate::config::ServerConfig;
use crate::state::{test_app_state, test_kmrs_db, AppState};
use kmrs_core::model::user::{ApiKey, ContentRestrictions, KomgaUser, UserRole};
use kmrs_core::time_codec::now_utc;
use kmrs_db::dao::user::UserDao;
use kmrs_db::pool::Database;
use kmrs_db::{Migrator, Placeholders};
use std::path::PathBuf;

/// The sample archives and images under `tests/resources`.
pub fn resources_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/resources")
}

/// A state over freshly migrated in-memory main and tasks databases.
pub fn state_with_config(config: ServerConfig) -> AppState {
    let db = Database::open_in_memory(true).unwrap();
    Migrator::new(&kmrs_db::main_migrations(), Placeholders::default())
        .migrate(&db.rw().unwrap())
        .unwrap();
    let tasks_db = Database::open_in_memory(false).unwrap();
    Migrator::new(&kmrs_db::tasks_migrations(), Placeholders::default())
        .migrate(&tasks_db.rw().unwrap())
        .unwrap();
    test_app_state(config, db, tasks_db, test_kmrs_db()).0
}

pub fn test_state() -> AppState {
    let db = Database::open_in_memory(true).unwrap();
    let tasks_db = Database::open_in_memory(false).unwrap();
    let migrations = kmrs_db::main_migrations();
    Migrator::new(&migrations, Placeholders::default())
        .migrate(&db.rw().unwrap())
        .unwrap();
    let tasks_migrations = kmrs_db::tasks_migrations();
    Migrator::new(&tasks_migrations, Placeholders::default())
        .migrate(&tasks_db.rw().unwrap())
        .unwrap();
    crate::state::test_app_state(ServerConfig::from_env(), db, tasks_db, test_kmrs_db()).0
}

/// Inserts a user and an API key whose plaintext is `api_key`; returns the user id
pub fn insert_user(
    db: &Database,
    email: &str,
    roles: &[UserRole],
    shared_libraries: &[&str],
    restrictions: ContentRestrictions,
    api_key: &str,
) -> String {
    let dao = UserDao::new(db.clone());
    let user = KomgaUser {
        id: String::new(),
        email: email.into(),
        password: "x".into(),
        roles: roles.iter().cloned().collect(),
        shared_libraries_ids: shared_libraries.iter().map(|s| s.to_string()).collect(),
        shared_all_libraries: shared_libraries.is_empty(),
        restrictions,
        created_date: now_utc(),
        last_modified_date: now_utc(),
    };
    let user_id = dao.insert(&user).unwrap();
    dao.insert_api_key(&ApiKey {
        id: String::new(),
        user_id: user_id.clone(),
        key: sha512_hex(api_key),
        comment: "test".into(),
        created_date: now_utc(),
        last_modified_date: now_utc(),
    })
    .unwrap();
    user_id
}

pub fn exec(db: &Database, sql: &str, params: impl rusqlite::Params) {
    db.rw().unwrap().execute(sql, params).unwrap();
}

pub fn seed_library(db: &Database, id: &str) {
    exec(
        db,
        "INSERT INTO LIBRARY (ID, NAME, ROOT) VALUES (?, ?, 'file:/l/')",
        rusqlite::params![id, id],
    );
}

pub fn seed_series(db: &Database, id: &str, library_id: &str, title_sort: &str) {
    exec(
        db,
        "INSERT INTO SERIES (ID, NAME, URL, FILE_LAST_MODIFIED, LIBRARY_ID) \
         VALUES (?, ?, 'file:/l/s/', '2020-01-01 00:00:00.0', ?)",
        rusqlite::params![id, id, library_id],
    );
    exec(
        db,
        "INSERT INTO SERIES_METADATA (SERIES_ID, STATUS, TITLE, TITLE_SORT, PUBLISHER) \
         VALUES (?, 'ONGOING', ?, ?, ?)",
        rusqlite::params![id, title_sort, title_sort, format!("pub-{id}")],
    );
    exec(
        db,
        "INSERT INTO BOOK_METADATA_AGGREGATION (SERIES_ID, SUMMARY, SUMMARY_NUMBER) \
         VALUES (?, '', '')",
        [id],
    );
}

pub fn seed_book(db: &Database, id: &str, series_id: &str, number_sort: f64, release_date: &str) {
    exec(
        db,
        "INSERT INTO BOOK (ID, NAME, URL, FILE_LAST_MODIFIED, SERIES_ID, LIBRARY_ID) \
         VALUES (?, ?, 'file:/l/s/b.cbz', '2020-01-01 00:00:00.0', ?, \
         (SELECT LIBRARY_ID FROM SERIES WHERE ID = ?))",
        rusqlite::params![id, id, series_id, series_id],
    );
    exec(
        db,
        "INSERT INTO BOOK_METADATA (BOOK_ID, TITLE, NUMBER, NUMBER_SORT, RELEASE_DATE) \
         VALUES (?, ?, '', ?, ?)",
        rusqlite::params![id, id, number_sort, release_date],
    );
    exec(
        db,
        "INSERT INTO MEDIA (BOOK_ID, STATUS, MEDIA_TYPE, PAGE_COUNT) \
         VALUES (?, 'READY', 'application/zip', 10)",
        [id],
    );
}

pub fn seed_collection(db: &Database, id: &str, name: &str, ordered: bool, series: &[&str]) {
    exec(
        db,
        "INSERT INTO COLLECTION (ID, NAME, ORDERED, SERIES_COUNT) VALUES (?, ?, ?, ?)",
        rusqlite::params![id, name, ordered, series.len() as i32],
    );
    for (i, s) in series.iter().enumerate() {
        exec(
            db,
            "INSERT INTO COLLECTION_SERIES (COLLECTION_ID, SERIES_ID, NUMBER) VALUES (?, ?, ?)",
            rusqlite::params![id, s, i as i32],
        );
    }
}

pub fn seed_thumbnail_collection(db: &Database, id: &str, collection_id: &str, selected: bool) {
    exec(
        db,
        "INSERT INTO THUMBNAIL_COLLECTION \
         (ID, COLLECTION_ID, THUMBNAIL, SELECTED, TYPE, MEDIA_TYPE, FILE_SIZE, WIDTH, HEIGHT) \
         VALUES (?, ?, ?, ?, 'USER_UPLOADED', 'image/jpeg', 3, 1, 1)",
        rusqlite::params![id, collection_id, tiny_jpeg(), selected],
    );
}

pub fn seed_thumbnail_book(db: &Database, id: &str, book_id: &str) {
    exec(
        db,
        "INSERT INTO THUMBNAIL_BOOK \
         (ID, BOOK_ID, THUMBNAIL, SELECTED, TYPE, MEDIA_TYPE, FILE_SIZE, WIDTH, HEIGHT) \
         VALUES (?, ?, ?, 1, 'GENERATED', 'image/jpeg', 3, 1, 1)",
        rusqlite::params![id, book_id, tiny_jpeg()],
    );
}

pub fn tiny_jpeg() -> Vec<u8> {
    let img = image::RgbImage::from_pixel(12, 8, image::Rgb([200, 30, 10]));
    let mut out = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgb8(img)
        .write_to(&mut out, image::ImageFormat::Jpeg)
        .unwrap();
    out.into_inner()
}

pub const ADMIN_KEY: &str = "admin-key";
pub const USER_KEY: &str = "user-key";

/// Base fixture: l1/l2 libraries, s1-s3 series with books, c1 (ordered, s1+s2) / c2
/// (unordered, s3) collections, an admin and a restricted user.
pub fn seed_base(db: &Database) {
    seed_library(db, "l1");
    seed_library(db, "l2");
    seed_series(db, "s1", "l1", "Alpha");
    seed_series(db, "s2", "l1", "beta");
    seed_series(db, "s3", "l2", "Gamma");
    seed_book(db, "b1", "s1", 1.0, "2020-01-01");
    seed_book(db, "b2", "s1", 2.0, "2021-01-01");
    seed_book(db, "b3", "s2", 1.0, "2019-01-01");
    seed_book(db, "b4", "s3", 1.0, "2018-01-01");
    seed_collection(db, "c1", "Best", true, &["s1", "s2"]);
    seed_collection(db, "c2", "another", false, &["s3"]);
    insert_user(
        db,
        "admin@x.y",
        &[UserRole::Admin],
        &[],
        ContentRestrictions::default(),
        ADMIN_KEY,
    );
    insert_user(
        db,
        "user@x.y",
        &[],
        &["l1"],
        ContentRestrictions::default(),
        USER_KEY,
    );
}

pub fn test_config() -> crate::config::ServerConfig {
    crate::config::ServerConfig {
        config_dir: PathBuf::new(),
        lucene_dir: PathBuf::new(),
        fonts_dir: PathBuf::new(),
        port: 25600,
        database: Default::default(),
        tasks_db: Default::default(),
        kmrs_db: Default::default(),
        sessions_db: Default::default(),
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
        body_idle_timeout: Some(crate::config::DEFAULT_BODY_IDLE_TIMEOUT),
        thumbnail_storage: Default::default(),
        thumbnail_deep_etag: true,
    }
}

pub fn insert_plain_user(
    db: &Database,
    email: &str,
    admin: bool,
    shared_all: bool,
    shared_ids: &[&str],
) -> String {
    let user = KomgaUser {
        id: String::new(),
        email: email.into(),
        password: "x".into(),
        roles: if admin {
            [UserRole::Admin].into_iter().collect()
        } else {
            Default::default()
        },
        shared_libraries_ids: shared_ids.iter().map(|s| s.to_string()).collect(),
        shared_all_libraries: shared_all,
        restrictions: Default::default(),
        created_date: now_utc(),
        last_modified_date: now_utc(),
    };
    UserDao::new(db.clone()).insert(&user).unwrap()
}

pub fn insert_api_key(db: &Database, user_id: &str, plain: &str) {
    let key = ApiKey {
        id: String::new(),
        user_id: user_id.into(),
        key: crate::auth::sha512_hex(plain),
        comment: "test".into(),
        created_date: now_utc(),
        last_modified_date: now_utc(),
    };
    UserDao::new(db.clone()).insert_api_key(&key).unwrap();
}

pub fn insert_library(db: &Database, id: &str, name: &str) {
    let library = kmrs_core::model::library::Library {
        id: id.into(),
        name: name.into(),
        root: format!("file:/data/{}/", name.to_lowercase()),
        import_comicinfo_book: false,
        import_comicinfo_series: false,
        import_comicinfo_collection: false,
        import_comicinfo_readlist: false,
        import_comicinfo_series_append_volume: false,
        import_epub_book: false,
        import_epub_series: false,
        import_mylar_series: false,
        import_local_artwork: false,
        import_barcode_isbn: false,
        scan_force_modified_time: false,
        scan_on_startup: false,
        scan_interval: kmrs_core::model::library::ScanInterval::Daily,
        scan_cbx: true,
        scan_pdf: true,
        scan_epub: true,
        scan_directory_exclusions: vec![],
        repair_extensions: false,
        convert_to_cbz: false,
        empty_trash_after_scan: false,
        series_cover: kmrs_core::model::library::SeriesCover::First,
        hash_files: false,
        hash_pages: false,
        hash_koreader: false,
        analyze_dimensions: false,
        oneshots_directory: None,
        unavailable_date: None,
        created_date: now_utc(),
        last_modified_date: now_utc(),
    };
    kmrs_db::dao::library::LibraryDao::new(db.clone())
        .insert(&library)
        .unwrap();
}

/// A GitHub releases endpoint answering `body`; returns its URL.
pub async fn serve_releases(body: &'static str) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        loop {
            let (socket, _) = listener.accept().await.unwrap();
            let body = body.to_string();
            tokio::spawn(async move {
                use tokio::io::{AsyncReadExt, AsyncWriteExt};
                let mut socket = socket;
                let mut request = Vec::new();
                let mut chunk = [0u8; 1024];
                loop {
                    let n = socket.read(&mut chunk).await.unwrap_or(0);
                    if n == 0 {
                        break;
                    }
                    request.extend_from_slice(&chunk[..n]);
                    if request.windows(4).any(|w| w == b"\r\n\r\n") {
                        break;
                    }
                }
                // GitHub rejects requests without a User-Agent with 403
                let request = String::from_utf8_lossy(&request).to_lowercase();
                let (status, body) = if request.contains("user-agent: kmrs/") {
                    ("200 OK", body)
                } else {
                    ("403 Forbidden", "Forbidden".to_string())
                };
                let response = format!(
                    "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = socket.write_all(response.as_bytes()).await;
            });
        }
    });
    format!("http://127.0.0.1:{port}/releases")
}
