//! Library, series, book and user rows plus sample files shared by the book service tests.

use crate::state::AppState;
use kmrs_core::model::book::Book;
use kmrs_core::model::library::{Library, ScanInterval, SeriesCover};
use kmrs_core::model::media::{Media, MediaStatus};
use kmrs_core::model::user::{KomgaUser, UserRole};
use kmrs_core::time_codec::{format_datetime, now_utc};
use kmrs_db::dao::book::BookDao;
use kmrs_db::dao::library::LibraryDao;
use kmrs_db::dao::media::MediaDao;
use std::path::{Path, PathBuf};

fn library(id: &str, analyze_dimensions: bool) -> Library {
    let now = now_utc();
    Library {
        id: id.into(),
        name: "L".into(),
        root: "file:/l/".into(),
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
        scan_interval: ScanInterval::Every6H,
        scan_cbx: true,
        scan_pdf: true,
        scan_epub: true,
        scan_directory_exclusions: vec![],
        repair_extensions: false,
        convert_to_cbz: false,
        empty_trash_after_scan: false,
        series_cover: SeriesCover::First,
        hash_files: true,
        hash_pages: true,
        hash_koreader: true,
        analyze_dimensions,
        oneshots_directory: None,
        unavailable_date: None,
        created_date: now,
        last_modified_date: now,
    }
}

pub(super) fn seed_library(state: &AppState, id: &str, analyze_dimensions: bool) {
    LibraryDao::new(state.db.clone())
        .insert(&library(id, analyze_dimensions))
        .unwrap();
}

pub(super) fn seed_series(state: &AppState, library_id: &str, id: &str) {
    state
        .db
        .rw().unwrap()
        .execute(
            "INSERT INTO SERIES (ID, NAME, URL, FILE_LAST_MODIFIED, LIBRARY_ID) VALUES (?, ?, ?, ?, ?)",
            rusqlite::params![id, "S", "file:/l/s/", format_datetime(now_utc()), library_id],
        )
        .unwrap();
}

pub(super) fn seed_book(
    state: &AppState,
    library_id: &str,
    series_id: &str,
    url: &str,
    file_size: i64,
) -> Book {
    let now = now_utc();
    let book = Book {
        id: String::new(),
        name: "v01".into(),
        url: url.into(),
        file_last_modified: now,
        series_id: series_id.into(),
        library_id: library_id.into(),
        file_size,
        number: 1,
        file_hash: String::new(),
        file_hash_koreader: String::new(),
        deleted_date: None,
        oneshot: false,
        created_date: now,
        last_modified_date: now,
    };
    let id = BookDao::new(state.db.clone()).insert(&book).unwrap();
    let book = Book { id, ..book };
    MediaDao::new(state.db.clone())
        .insert(&Media {
            book_id: book.id.clone(),
            status: MediaStatus::Unknown,
            media_type: None,
            comment: None,
            page_count: 0,
            pages: vec![],
            files: vec![],
            extension_class: None,
            extension_value: None,
            epub_divina_compatible: false,
            epub_is_kepub: false,
            created_date: now,
            last_modified_date: now,
        })
        .unwrap();
    book
}

pub(super) fn seed_user(state: &AppState, email: &str) -> String {
    let user = KomgaUser {
        id: String::new(),
        email: email.into(),
        password: "x".into(),
        roles: [UserRole::Admin].into_iter().collect(),
        shared_libraries_ids: Default::default(),
        shared_all_libraries: true,
        restrictions: Default::default(),
        created_date: now_utc(),
        last_modified_date: now_utc(),
    };
    kmrs_db::dao::user::UserDao::new(state.db.clone())
        .insert(&user)
        .unwrap()
}

pub(super) fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/resources/archives")
}

pub(super) fn png_bytes() -> Vec<u8> {
    kmrs_media::zip::get_entry_bytes(&fixtures().join("zip.zip"), "komga.png").unwrap()
}

pub(super) fn tmpdir() -> PathBuf {
    let dir = std::env::temp_dir().join(format!("kmrs-book-test-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}
