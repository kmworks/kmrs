//! Fixtures shared by the `books` child test modules: an in-memory app state, the router
//! with its middleware stack, and seeders for libraries, series, books, media and users.

use super::router;
use axum::body::Body;
use axum::http::{HeaderMap, StatusCode};
use axum::middleware;
use axum::Router;
use kmrs_core::model::book::Book;
use kmrs_core::model::book::BookMetadata;
use kmrs_core::model::library::Library;
use kmrs_core::model::media::BookPage;
use kmrs_core::model::media::{Media, MediaStatus};
use kmrs_core::model::series::{Series, SeriesMetadata, SeriesStatus};
use kmrs_core::model::user::ContentRestrictions;
use kmrs_core::model::user::{KomgaUser, UserRole};
use kmrs_core::time_codec;
use kmrs_db::dao::book::{BookDao, BookMetadataDao};
use kmrs_db::dao::library::LibraryDao;
use kmrs_db::dao::media::MediaDao;
use kmrs_db::dao::read_progress::ReadProgressDao;
use kmrs_db::dao::series::SeriesDao;
use kmrs_db::dao::series::SeriesMetadataDao;
use kmrs_db::dao::user::UserDao;
use kmrs_db::pool::Database;
use kmrs_db::{Migrator, Placeholders};
use kmrs_media::detect;
use kmrs_service::state::test_kmrs_db;
use kmrs_service::state::AppState;
use std::collections::BTreeSet;
use tower::ServiceExt;

pub(super) const FIXTURE_ZIP: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../service/tests/resources/archives/zip.zip"
);

pub(super) const PNG_1X1: &[u8] = &[
    137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 1, 0, 0, 0, 1, 8, 6, 0,
    0, 0, 31, 21, 196, 137, 0, 0, 0, 10, 73, 68, 65, 84, 120, 156, 99, 0, 1, 0, 0, 5, 0, 1, 13, 10,
    45, 180, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66, 96, 130,
];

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
            crate::auth::auth_middleware,
        ))
        .with_state(state)
}

pub(super) fn test_state_with_settings() -> AppState {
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
    let config = kmrs_service::config::ServerConfig::from_env();
    kmrs_service::state::test_app_state(config, db, tasks_db, test_kmrs_db()).0
}

pub(super) fn seed_library(db: &Database, id: &str) {
    let now = time_codec::now_utc();
    let library = Library {
        id: id.to_string(),
        name: format!("Library {id}"),
        root: format!("file:/data/{id}/"),
        import_comicinfo_book: true,
        import_comicinfo_series: true,
        import_comicinfo_collection: true,
        import_comicinfo_readlist: true,
        import_comicinfo_series_append_volume: true,
        import_epub_book: true,
        import_epub_series: true,
        import_mylar_series: true,
        import_local_artwork: true,
        import_barcode_isbn: true,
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
        hash_files: true,
        hash_pages: false,
        hash_koreader: false,
        analyze_dimensions: true,
        oneshots_directory: None,
        unavailable_date: None,
        created_date: now,
        last_modified_date: now,
    };
    LibraryDao::new(db.clone()).insert(&library).unwrap();
}

pub(super) fn seed_series(db: &Database, id: &str, library_id: &str) {
    let now = time_codec::now_utc();
    let series = Series {
        id: id.to_string(),
        name: format!("Series {id}"),
        url: format!("file:/data/{id}/"),
        file_last_modified: now,
        library_id: library_id.to_string(),
        book_count: 0,
        deleted_date: None,
        oneshot: false,
        created_date: now,
        last_modified_date: now,
    };
    SeriesDao::new(db.clone()).insert(&series).unwrap();
    SeriesMetadataDao::new(db.clone())
        .insert(&SeriesMetadata {
            series_id: id.to_string(),
            status: SeriesStatus::Ongoing,
            title: format!("Series {id}"),
            title_sort: format!("Series {id}"),
            summary: String::new(),
            reading_direction: None,
            publisher: String::new(),
            age_rating: None,
            language: String::new(),
            genres: Default::default(),
            tags: Default::default(),
            total_book_count: None,
            sharing_labels: Default::default(),
            links: vec![],
            alternate_titles: vec![],
            status_lock: false,
            title_lock: false,
            title_sort_lock: false,
            summary_lock: false,
            reading_direction_lock: false,
            publisher_lock: false,
            age_rating_lock: false,
            language_lock: false,
            genres_lock: false,
            tags_lock: false,
            total_book_count_lock: false,
            sharing_labels_lock: false,
            links_lock: false,
            alternate_titles_lock: false,
            created_date: now,
            last_modified_date: now,
        })
        .unwrap();
    // the DTO queries expect the aggregation row to exist (komga invariant)
    kmrs_db::dao::series::BookMetadataAggregationDao::new(db.clone())
        .insert(&kmrs_core::model::series::BookMetadataAggregation {
            series_id: id.to_string(),
            authors: vec![],
            notable_entities: vec![],
            tags: Default::default(),
            release_date: None,
            summary: String::new(),
            summary_number: String::new(),
            created_date: now,
            last_modified_date: now,
        })
        .unwrap();
}

pub(super) fn set_series_book_count(db: &Database, series_id: &str, count: i32) {
    db.rw()
        .unwrap()
        .execute(
            "UPDATE SERIES SET BOOK_COUNT = ? WHERE ID = ?",
            rusqlite::params![count, series_id],
        )
        .unwrap();
}

pub(super) fn seed_book(db: &Database, id: &str, series_id: &str, library_id: &str, url: &str) {
    seed_book_with(db, id, series_id, library_id, url, 1.0);
}

pub(super) fn seed_book_with(
    db: &Database,
    id: &str,
    series_id: &str,
    library_id: &str,
    url: &str,
    number_sort: f32,
) {
    let now = time_codec::now_utc();
    let book = Book {
        id: id.to_string(),
        name: format!("Book {id}"),
        url: url.to_string(),
        file_last_modified: now,
        series_id: series_id.to_string(),
        library_id: library_id.to_string(),
        file_size: 1000,
        number: 1,
        file_hash: String::new(),
        file_hash_koreader: String::new(),
        deleted_date: None,
        oneshot: false,
        created_date: now,
        last_modified_date: now,
    };
    BookDao::new(db.clone()).insert(&book).unwrap();
    BookMetadataDao::new(db.clone())
        .insert(&BookMetadata {
            book_id: id.to_string(),
            title: format!("Book {id}"),
            summary: String::new(),
            number: "1".into(),
            number_sort,
            release_date: None,
            authors: vec![],
            notable_entities: vec![],
            tags: vec![],
            isbn: String::new(),
            links: vec![],
            title_lock: false,
            summary_lock: false,
            number_lock: false,
            number_sort_lock: false,
            release_date_lock: false,
            authors_lock: false,
            notable_entities_lock: false,
            tags_lock: false,
            isbn_lock: false,
            links_lock: false,
            created_date: now,
            last_modified_date: now,
        })
        .unwrap();
    // komga invariant: every book has a MEDIA row; queries LEFT JOIN it and map non-null
    upsert_media(db, id, MediaStatus::Ready, detect::APPLICATION_ZIP, vec![]);
}

fn upsert_media(
    db: &Database,
    book_id: &str,
    status: MediaStatus,
    media_type: &str,
    pages: Vec<BookPage>,
) {
    let now = time_codec::now_utc();
    let media = Media {
        book_id: book_id.to_string(),
        status,
        media_type: Some(media_type.to_string()),
        comment: None,
        page_count: pages.len() as i32,
        pages,
        files: vec![],
        extension_class: None,
        extension_value: None,
        epub_divina_compatible: false,
        epub_is_kepub: false,
        created_date: now,
        last_modified_date: now,
    };
    let dao = MediaDao::new(db.clone());
    if dao.find_by_id(book_id).unwrap().is_some() {
        dao.update(&media).unwrap();
    } else {
        dao.insert(&media).unwrap();
    }
}

pub(super) fn seed_media(
    db: &Database,
    book_id: &str,
    status: MediaStatus,
    media_type: &str,
    pages: Vec<BookPage>,
) {
    upsert_media(db, book_id, status, media_type, pages)
}

pub(super) fn zip_pages() -> Vec<BookPage> {
    vec![BookPage {
        file_name: "komga.png".into(),
        media_type: "image/png".into(),
        width: Some(48),
        height: Some(48),
        file_hash: String::new(),
        file_size: Some(3108),
    }]
}

pub(super) fn seed_user(db: &Database, email: &str, password: &str, admin: bool) -> String {
    let mut roles = BTreeSet::new();
    if admin {
        roles.insert(UserRole::Admin);
    }
    let user = KomgaUser {
        id: String::new(),
        email: email.to_string(),
        password: bcrypt::hash(password, 4).unwrap(),
        roles,
        shared_libraries_ids: BTreeSet::new(),
        shared_all_libraries: true,
        restrictions: ContentRestrictions::default(),
        created_date: time_codec::now_utc(),
        last_modified_date: time_codec::now_utc(),
    };
    UserDao::new(db.clone()).insert(&user).unwrap()
}

pub(super) fn basic(email: &str, password: &str) -> String {
    use base64::Engine;
    format!(
        "Basic {}",
        base64::engine::general_purpose::STANDARD.encode(format!("{email}:{password}"))
    )
}

pub(super) async fn call(
    app: &Router,
    method: &str,
    uri: &str,
    auth: Option<&str>,
    body: Option<String>,
) -> (StatusCode, HeaderMap, Vec<u8>) {
    let mut builder = axum::http::Request::builder()
        .method(method)
        .uri(uri)
        .header("content-type", "application/json");
    if let Some(auth) = auth {
        builder = builder.header("authorization", auth);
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

pub(super) fn read_progress_dao_for(db: &Database) -> ReadProgressDao {
    ReadProgressDao::new(db.clone())
}

pub(super) fn user_id_of(db: &Database, email: &str) -> String {
    UserDao::new(db.clone())
        .find_by_email_ignore_case(email)
        .unwrap()
        .unwrap()
        .id
}
