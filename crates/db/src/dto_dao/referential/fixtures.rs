//! Shared seed data and request builders for the referential DAO tests.

use crate::dto_dao::PageRequest;
use crate::migrate::Migrator;
use crate::pool::Database;
use crate::{main_migrations, Placeholders};
use kmrs_core::model::user::ContentRestrictions;
use kmrs_core::search::SearchContext;
use std::collections::BTreeSet;

pub(super) fn db() -> Database {
    let db = Database::open_in_memory(true).unwrap();
    let migrations = main_migrations();
    Migrator::new(&migrations, Placeholders::default())
        .migrate(&db.rw().unwrap())
        .unwrap();
    db
}

pub(super) fn exec(db: &Database, sql: &str, params: impl rusqlite::Params) {
    db.rw().unwrap().execute(sql, params).unwrap();
}

pub(super) fn library(db: &Database, id: &str) {
    exec(
        db,
        "INSERT INTO LIBRARY (ID, NAME, ROOT) VALUES (?, 'lib', 'file:/data/')",
        [id],
    );
}

pub(super) fn series(db: &Database, id: &str, library_id: &str) {
    exec(
        db,
        "INSERT INTO SERIES (ID, NAME, URL, FILE_LAST_MODIFIED, LIBRARY_ID) \
         VALUES (?, ?, 'file:/data/x/', '2024-01-01 00:00:00.0', ?)",
        rusqlite::params![id, id, library_id],
    );
}

pub(super) fn series_metadata(
    db: &Database,
    series_id: &str,
    publisher: &str,
    language: &str,
    age_rating: Option<i32>,
) {
    exec(
        db,
        "INSERT INTO SERIES_METADATA (SERIES_ID, STATUS, TITLE, TITLE_SORT, PUBLISHER, LANGUAGE, AGE_RATING) \
         VALUES (?, 'ONGOING', ?, ?, ?, ?, ?)",
        rusqlite::params![series_id, series_id, series_id, publisher, language, age_rating],
    );
}

pub(super) fn book(db: &Database, id: &str, series_id: &str, library_id: &str) {
    exec(
        db,
        "INSERT INTO BOOK (ID, NAME, URL, FILE_LAST_MODIFIED, SERIES_ID, LIBRARY_ID) \
         VALUES (?, ?, 'file:/data/x.cbz', '2024-01-01 00:00:00.0', ?, ?)",
        rusqlite::params![id, id, series_id, library_id],
    );
}

pub(super) fn book_metadata(
    db: &Database,
    book_id: &str,
    number_sort: f32,
    release_date: Option<&str>,
) {
    exec(
        db,
        "INSERT INTO BOOK_METADATA (BOOK_ID, TITLE, NUMBER, NUMBER_SORT, RELEASE_DATE) VALUES (?, ?, '', ?, ?)",
        rusqlite::params![book_id, book_id, number_sort, release_date],
    );
}

pub(super) fn collection(db: &Database, id: &str, series_ids: &[&str]) {
    exec(
        db,
        "INSERT INTO COLLECTION (ID, NAME, ORDERED, SERIES_COUNT) VALUES (?, ?, 1, ?)",
        rusqlite::params![id, id, series_ids.len() as i32],
    );
    for (i, sid) in series_ids.iter().enumerate() {
        exec(
            db,
            "INSERT INTO COLLECTION_SERIES (COLLECTION_ID, SERIES_ID, NUMBER) VALUES (?, ?, ?)",
            rusqlite::params![id, sid, i as i32],
        );
    }
}

pub(super) fn readlist(db: &Database, id: &str, book_ids: &[&str]) {
    exec(
        db,
        "INSERT INTO READLIST (ID, NAME, BOOK_COUNT) VALUES (?, ?, ?)",
        rusqlite::params![id, id, book_ids.len() as i32],
    );
    for (i, bid) in book_ids.iter().enumerate() {
        exec(
            db,
            "INSERT INTO READLIST_BOOK (READLIST_ID, BOOK_ID, NUMBER) VALUES (?, ?, ?)",
            rusqlite::params![id, bid, i as i32],
        );
    }
}

/// Base dataset:
/// - l1: s1 (publisher P1, lang en, age 18, genre action, series tag st1, sharing kid)
///   books b1 (author Miura/writer, tag bt1), b2
/// - l2: s2 (publisher P2, lang ja, no age, genre drama, series tag st2, sharing adult)
///   book b3 (author Stan/writer, tag bt2)
/// - collection c1: [s1]; readlist r1: [b1, b3]
pub(super) fn seed(db: &Database) {
    library(db, "l1");
    library(db, "l2");
    series(db, "s1", "l1");
    series(db, "s2", "l2");
    series_metadata(db, "s1", "P1", "en", Some(18));
    series_metadata(db, "s2", "P2", "ja", None);

    exec(db, "INSERT INTO SERIES_METADATA_GENRE (SERIES_ID, GENRE) VALUES ('s1', 'action'), ('s2', 'drama')", []);
    exec(
        db,
        "INSERT INTO SERIES_METADATA_TAG (SERIES_ID, TAG) VALUES ('s1', 'st1'), ('s2', 'st2')",
        [],
    );
    exec(db, "INSERT INTO SERIES_METADATA_SHARING (SERIES_ID, LABEL) VALUES ('s1', 'kid'), ('s2', 'adult')", []);

    book(db, "b1", "s1", "l1");
    book(db, "b2", "s1", "l1");
    book(db, "b3", "s2", "l2");
    book_metadata(db, "b1", 1.0, Some("2020-05-01"));
    book_metadata(db, "b2", 2.0, Some("2021-06-01"));
    book_metadata(db, "b3", 1.0, Some("2023-07-01"));

    exec(db, "INSERT INTO BOOK_METADATA_AUTHOR (BOOK_ID, NAME, ROLE) VALUES ('b1', 'Miura', 'writer'), ('b3', 'Stan', 'writer')", []);
    exec(
        db,
        "INSERT INTO BOOK_METADATA_TAG (BOOK_ID, TAG) VALUES ('b1', 'bt1'), ('b3', 'bt2')",
        [],
    );
    exec(db, "INSERT INTO BOOK_METADATA_AGGREGATION (SERIES_ID, RELEASE_DATE) VALUES ('s1', '2021-06-01'), ('s2', '2023-07-01')", []);
    exec(db, "INSERT INTO BOOK_METADATA_AGGREGATION_AUTHOR (SERIES_ID, NAME, ROLE) VALUES ('s1', 'Miura', 'writer'), ('s2', 'Stan', 'writer')", []);
    exec(db, "INSERT INTO BOOK_METADATA_AGGREGATION_TAG (SERIES_ID, TAG) VALUES ('s1', 'bt1'), ('s2', 'bt2')", []);

    collection(db, "c1", &["s1"]);
    readlist(db, "r1", &["b1", "b3"]);
}

pub(super) fn ctx_all(user_id: Option<&str>) -> SearchContext {
    SearchContext {
        user_id: user_id.map(String::from),
        restrictions: ContentRestrictions::default(),
        library_ids: None,
    }
}

pub(super) fn ids(values: &[&str]) -> BTreeSet<String> {
    values.iter().map(|s| s.to_string()).collect()
}

pub(super) fn page_req() -> PageRequest {
    PageRequest {
        page: 0,
        size: 20,
        unpaged: false,
        sort: vec![],
    }
}
