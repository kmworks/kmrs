//! Fixtures shared by the OPDS v2 handler tests: JSON decoding and entity seeding on top
//! of the collections test harness.

use crate::routes::collections::tests::exec;
use kmrs_db::pool::Database;
use serde_json::Value;
use std::path::PathBuf;

fn fixtures() -> PathBuf {
    kmrs_service::test_support::resources_dir()
}

pub(super) fn json(body: &[u8]) -> Value {
    serde_json::from_slice(body).expect("response is JSON")
}

pub(super) fn admin_id(db: &Database) -> String {
    db.ro()
        .unwrap()
        .query_row("SELECT ID FROM USER WHERE EMAIL = 'admin@x.y'", [], |r| {
            r.get(0)
        })
        .unwrap()
}

pub(super) fn seed_readlist(db: &Database, id: &str, name: &str, ordered: bool, books: &[&str]) {
    exec(
        db,
        "INSERT INTO READLIST (ID, NAME, SUMMARY, ORDERED, BOOK_COUNT) VALUES (?, ?, '', ?, ?)",
        rusqlite::params![id, name, ordered, books.len() as i32],
    );
    for (i, b) in books.iter().enumerate() {
        exec(
            db,
            "INSERT INTO READLIST_BOOK (READLIST_ID, BOOK_ID, NUMBER) VALUES (?, ?, ?)",
            rusqlite::params![id, b, i as i32],
        );
    }
}

pub(super) fn seed_read_progress(
    db: &Database,
    book_id: &str,
    user_id: &str,
    page: i32,
    completed: bool,
) {
    exec(
        db,
        "INSERT INTO READ_PROGRESS (BOOK_ID, USER_ID, PAGE, COMPLETED, READ_DATE, DEVICE_ID, DEVICE_NAME) \
         VALUES (?, ?, ?, ?, '2021-06-01 00:00:00.0', '', '')",
        rusqlite::params![book_id, user_id, page, completed],
    );
}

pub(super) fn seed_rps(db: &Database, series_id: &str, user_id: &str, read: i32, in_progress: i32) {
    exec(
        db,
        "INSERT INTO READ_PROGRESS_SERIES (SERIES_ID, USER_ID, READ_COUNT, IN_PROGRESS_COUNT, MOST_RECENT_READ_DATE) \
         VALUES (?, ?, ?, ?, '2021-06-01 00:00:00.0')",
        rusqlite::params![series_id, user_id, read, in_progress],
    );
}

pub(super) fn seed_tag(db: &Database, book_id: &str, tag: &str) {
    exec(
        db,
        "INSERT INTO BOOK_METADATA_TAG (BOOK_ID, TAG) VALUES (?, ?)",
        rusqlite::params![book_id, tag],
    );
}

/// Analyzes a fixture book and seeds the full entity graph (series metadata, aggregation,
/// book metadata, media with pages/files/extension).
pub(super) fn seed_analyzed_book(
    db: &Database,
    library_id: &str,
    series_id: &str,
    book_id: &str,
    fixture: &str,
) -> kmrs_core::model::media::Media {
    let path = fixtures().join(fixture);
    let analysis = kmrs_media::analyzer::Analyzer::new(3, 600, 15, None).analyze(&path, false);
    let mut media = analysis.media;
    media.book_id = book_id.to_string();
    if let Some(ext) = &analysis.epub_extension {
        media.extension_class = Some(kmrs_media::analyzer::EPUB_EXTENSION_CLASS.to_string());
        media.extension_value = Some(kmrs_media::analyzer::encode_epub_extension_gz(ext).unwrap());
    }
    let url = format!("file:{}", path.display());
    exec(
        db,
        "INSERT INTO SERIES (ID, NAME, URL, FILE_LAST_MODIFIED, LIBRARY_ID) \
         VALUES (?, ?, 'file:/l/s/', '2020-01-01 00:00:00.0', ?)",
        rusqlite::params![series_id, series_id, library_id],
    );
    exec(
        db,
        "INSERT INTO SERIES_METADATA (SERIES_ID, STATUS, TITLE, TITLE_SORT, PUBLISHER, LANGUAGE) \
         VALUES (?, 'ONGOING', ?, ?, 'pub', 'ja')",
        rusqlite::params![series_id, series_id, series_id],
    );
    exec(
        db,
        "INSERT INTO BOOK_METADATA_AGGREGATION (SERIES_ID, SUMMARY, SUMMARY_NUMBER) VALUES (?, '', '')",
        [series_id],
    );
    exec(
        db,
        "INSERT INTO BOOK (ID, NAME, URL, FILE_LAST_MODIFIED, SERIES_ID, LIBRARY_ID, FILE_SIZE) \
         VALUES (?, ?, ?, '2020-01-01 00:00:00.0', ?, ?, 1000)",
        rusqlite::params![book_id, book_id, url, series_id, library_id],
    );
    exec(
        db,
        "INSERT INTO BOOK_METADATA (BOOK_ID, TITLE, NUMBER, NUMBER_SORT) VALUES (?, ?, '1', 1.0)",
        rusqlite::params![book_id, book_id],
    );
    kmrs_db::dao::media::MediaDao::new(db.clone())
        .insert(&media)
        .unwrap();
    media
}

pub(super) fn seed_zip_book(db: &Database, library_id: &str, series_id: &str, book_id: &str) {
    seed_analyzed_book(db, library_id, series_id, book_id, "archives/zip.zip");
}
