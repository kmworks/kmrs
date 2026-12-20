//! Removal of books: soft delete to trash, hard delete with cascades, and deletion of the
//! book files on disk.

use super::book_path;
use crate::events::DomainEvent;
use crate::state::AppState;
use kmrs_core::dto::url_to_file_path;
use kmrs_core::model::book::Book;
use kmrs_core::model::history::{HistoricalEvent, HistoricalEventType};
use kmrs_core::model::thumbnail::ThumbnailType;
use kmrs_core::time_codec::now_utc;
use kmrs_db::dao::book::{BookDao, BookMetadataDao};
use kmrs_db::dao::book_projection::BookProjectionDao;
use kmrs_db::dao::history::HistoricalEventDao;
use kmrs_db::dao::media::MediaDao;
use kmrs_db::dao::read_progress::ReadProgressDao;
use kmrs_db::dao::thumbnail::ThumbnailBookDao;
use kmrs_db::pool::{commit_batch, write_transaction, WRITE_BATCH_SIZE};
use std::path::{Path, PathBuf};

/// `ReadListRepository.removeBooksFromAll`; the readlist DAO belongs to a parallel
/// change, so the join rows are deleted here directly.
fn remove_books_from_all_readlists_on(
    conn: &rusqlite::Connection,
    book_ids: &[String],
) -> kmrs_db::Result<()> {
    for chunk in book_ids.chunks(500) {
        let placeholders = chunk.iter().map(|_| "?").collect::<Vec<_>>().join(",");
        conn.execute(
            &format!("DELETE FROM READLIST_BOOK WHERE BOOK_ID IN ({placeholders})"),
            rusqlite::params_from_iter(chunk.iter()),
        )?;
    }
    Ok(())
}

pub fn delete_one(state: &AppState, book: &Book) -> kmrs_db::Result<()> {
    tracing::info!("Delete book id: {}", book.id);
    delete_books(state, std::slice::from_ref(book))?;
    let _ = state.events.send(DomainEvent::BookDeleted(book.clone()));
    Ok(())
}

pub fn soft_delete_many(state: &AppState, books: &[Book]) -> kmrs_db::Result<()> {
    tracing::info!("Soft delete books: {books:?}");
    let deleted_date = now_utc();
    let updated: Vec<Book> = books
        .iter()
        .map(|book| Book {
            deleted_date: book.deleted_date.or(Some(deleted_date)),
            ..book.clone()
        })
        .collect();
    let dao = BookDao::new(state.db.clone());
    let mut conn = state.db.rw()?;
    for (chunk, event_chunk) in updated
        .chunks(WRITE_BATCH_SIZE)
        .zip(books.chunks(WRITE_BATCH_SIZE))
    {
        let tx = write_transaction(&mut conn)?;
        for book in chunk {
            dao.update_on(&tx, book)?;
        }
        commit_batch(tx)?;
        // A later batch may still fail: consumers must see every batch that has
        // already committed, just as they did when each row committed separately.
        for book in event_chunk {
            let _ = state.events.send(DomainEvent::BookUpdated(book.clone()));
        }
    }
    Ok(())
}

pub fn delete_many(state: &AppState, books: &[Book]) -> kmrs_db::Result<()> {
    let book_ids: Vec<String> = books.iter().map(|b| b.id.clone()).collect();
    tracing::info!("Delete book ids: {book_ids:?}");
    delete_books(state, books)?;
    for book in books {
        let _ = state.events.send(DomainEvent::BookDeleted(book.clone()));
    }
    Ok(())
}

fn delete_books(state: &AppState, books: &[Book]) -> kmrs_db::Result<()> {
    let book_ids: Vec<String> = books.iter().map(|b| b.id.clone()).collect();
    kmrs_db::dao::series_metadata_contribution::SeriesMetadataContributionDao::new(
        state.kmrs_db.clone(),
    )
    .delete_by_book_ids(&book_ids)?;

    let progress_dao = ReadProgressDao::new(state.db.clone());
    let media_dao = MediaDao::new(state.db.clone());
    let thumbnail_dao = ThumbnailBookDao::new(state.db.clone());
    let metadata_dao = BookMetadataDao::new(state.db.clone());
    let projection_dao = BookProjectionDao::new(state.db.clone());
    let book_dao = BookDao::new(state.db.clone());
    let mut conn = state.db.rw()?;
    for chunk in book_ids.chunks(WRITE_BATCH_SIZE) {
        let tx = write_transaction(&mut conn)?;
        progress_dao.delete_by_books_on(&tx, chunk)?;
        remove_books_from_all_readlists_on(&tx, chunk)?;
        media_dao.delete_many_on(&tx, chunk)?;
        thumbnail_dao.delete_by_book_ids_on(&tx, chunk)?;
        metadata_dao.delete_many_on(&tx, chunk)?;
        projection_dao.delete_by_book_ids_on(&tx, chunk)?;
        book_dao.delete_many_on(&tx, chunk)?;
        commit_batch(tx)?;
        kmrs_db::dao::bookmark::BookmarkDao::new(state.kmrs_db.clone()).delete_by_books(chunk)?;
    }
    Ok(())
}

fn insert_history(
    state: &AppState,
    type_: HistoricalEventType,
    book_id: Option<&str>,
    series_id: Option<&str>,
    reason: &str,
    name: &Path,
) -> kmrs_db::Result<()> {
    let event = HistoricalEvent {
        id: String::new(),
        type_,
        book_id: book_id.map(str::to_string),
        series_id: series_id.map(str::to_string),
        properties: [
            ("reason".to_string(), reason.to_string()),
            ("name".to_string(), name.display().to_string()),
        ]
        .into_iter()
        .collect(),
        timestamp: now_utc(),
    };
    HistoricalEventDao::new(state.db.clone()).insert(&event)?;
    Ok(())
}

pub fn delete_book_or_series_files(state: &AppState, book: &Book) -> kmrs_db::Result<()> {
    if book.oneshot {
        let series = kmrs_db::dao::series::SeriesDao::new(state.db.clone())
            .find_by_id(&book.series_id)?
            .expect("book references a missing series");
        crate::series::delete_series_files(state, &series)
    } else {
        delete_book_files(state, book)
    }
}

pub fn delete_book_files(state: &AppState, book: &Book) -> kmrs_db::Result<()> {
    let path = book_path(book);
    let thumbnails: Vec<PathBuf> = ThumbnailBookDao::new(state.db.clone())
        .find_all_by_book_id_and_type(&book.id, ThumbnailType::Sidecar)?
        .into_iter()
        .filter_map(|t| t.url.map(|u| PathBuf::from(url_to_file_path(&u))))
        .collect();

    if crate::remove_file_if_exists("Cannot delete book file", &path)? {
        tracing::info!("Deleted file: {}", path.display());
        insert_history(
            state,
            HistoricalEventType::BookFileDeleted,
            Some(&book.id),
            Some(&book.series_id),
            "File was deleted by user request",
            &path,
        )?;
    }
    for thumbnail in thumbnails {
        if crate::remove_file_if_exists("Cannot delete thumbnail", &thumbnail)? {
            tracing::info!("Deleted file: {}", thumbnail.display());
        }
    }

    if let Some(parent) = path.parent() {
        if let Some(mut entries) = crate::read_dir_if_exists("Cannot read series folder", parent)? {
            let is_empty = entries
                .next()
                .transpose()
                .map_err(|e| crate::io_error("Cannot read series folder", parent, e))?
                .is_none();
            if is_empty && crate::remove_dir_if_exists("Cannot delete series folder", parent)? {
                tracing::info!("Deleted directory: {}", parent.display());
                insert_history(
                    state,
                    HistoricalEventType::SeriesFolderDeleted,
                    None,
                    Some(&book.series_id),
                    "Folder was deleted because it was empty",
                    parent,
                )?;
            }
        }
    }

    soft_delete_many(state, std::slice::from_ref(book))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::book::test_fixtures::{
        fixtures, png_bytes, seed_book, seed_library, seed_series, seed_user, tmpdir,
    };
    use crate::test_support::test_state;
    use kmrs_core::model::read_progress::ReadProgress;
    use kmrs_core::model::thumbnail::{Dimension, ThumbnailBook};
    use kmrs_core::time_codec::format_datetime;
    use kmrs_db::dao::series_metadata_contribution::{
        SeriesMetadataContributionDao, SeriesMetadataContributionSource,
    };

    #[test]
    fn delete_one_cascades() {
        let state = test_state();
        seed_library(&state, "lib1", true);
        seed_series(&state, "lib1", "s1");
        let book = seed_book(&state, "lib1", "s1", "file:/l/s/v01.cbz", 1);
        let user_id = seed_user(&state, "u@x.y");
        ReadProgressDao::new(state.db.clone())
            .insert_or_update(&ReadProgress {
                book_id: book.id.clone(),
                user_id: user_id.clone(),
                page: 1,
                completed: false,
                read_date: now_utc(),
                device_id: String::new(),
                device_name: String::new(),
                locator: None,
                created_date: now_utc(),
                last_modified_date: now_utc(),
            })
            .unwrap();
        state
            .db
            .rw().unwrap()
            .execute(
                "INSERT INTO READLIST (ID, NAME, SUMMARY, ORDERED, BOOK_COUNT, CREATED_DATE, LAST_MODIFIED_DATE) VALUES ('rl1', 'RL', '', 1, 1, ?, ?)",
                rusqlite::params![format_datetime(now_utc()), format_datetime(now_utc())],
            )
            .unwrap();
        state
            .db
            .rw()
            .unwrap()
            .execute(
                "INSERT INTO READLIST_BOOK (READLIST_ID, BOOK_ID, NUMBER) VALUES ('rl1', ?, 0)",
                [&book.id],
            )
            .unwrap();

        // a persisted series contribution must be cleaned up too
        let contribution_source = SeriesMetadataContributionSource {
            book_id: book.id.clone(),
            file_last_modified_seconds: 1,
            file_size: 1,
            media_type: "application/zip".into(),
            media_modified_seconds: 1,
        };
        SeriesMetadataContributionDao::new(state.kmrs_db.clone())
            .upsert("COMICINFO", &contribution_source, "ABSENT", None)
            .unwrap();

        let mut rx = state.events.subscribe();
        delete_one(&state, &book).unwrap();

        let ro = state.db.ro().unwrap();
        let count = |table: &str| -> i64 {
            ro.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0))
                .unwrap()
        };
        assert_eq!(count("READ_PROGRESS"), 0);
        assert_eq!(count("READLIST_BOOK"), 0);
        assert_eq!(count("MEDIA"), 0);
        assert_eq!(count("BOOK"), 0);
        let contributions: i64 = state
            .kmrs_db
            .ro()
            .unwrap()
            .query_row(
                "SELECT COUNT(*) FROM SERIES_METADATA_CONTRIBUTION",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(contributions, 0);
        assert!(matches!(rx.try_recv(), Ok(DomainEvent::BookDeleted(_))));
    }

    #[test]
    fn failed_book_deletion_preserves_bookmarks() {
        let state = test_state();
        seed_library(&state, "lib1", true);
        seed_series(&state, "lib1", "s1");
        let book = seed_book(&state, "lib1", "s1", "file:/l/s/v01.epub", 1);
        let bookmarks = kmrs_db::dao::bookmark::BookmarkDao::new(state.kmrs_db.clone());
        let location = kmrs_core::dto::bookmark::EpubBookmarkLocation {
            chapter_index: 0,
            chapter_href: "chapter.xhtml".into(),
            chapter_fraction: 0.5,
            total_progression: 0.5,
            chapter_title: None,
            created_at: kmrs_core::time_codec::now_utc(),
        };
        bookmarks
            .save(
                "u1",
                &book.id,
                "550e8400-e29b-41d4-a716-446655440000",
                &location,
            )
            .unwrap();
        state.db.rw().unwrap().execute_batch("CREATE TRIGGER reject_book_delete BEFORE DELETE ON BOOK BEGIN SELECT RAISE(ABORT, 'test deletion failure'); END;").unwrap();
        assert!(delete_one(&state, &book).is_err());
        assert!(BookDao::new(state.db.clone())
            .find_by_id(&book.id)
            .unwrap()
            .is_some());
        assert_eq!(bookmarks.list("u1", &book.id).unwrap().len(), 1);
        state
            .db
            .rw()
            .unwrap()
            .execute_batch("DROP TRIGGER reject_book_delete")
            .unwrap();
        delete_one(&state, &book).unwrap();
        assert!(bookmarks.list("u1", &book.id).unwrap().is_empty());
    }

    #[test]
    fn delete_many_cascades() {
        let state = test_state();
        seed_library(&state, "lib1", true);
        seed_series(&state, "lib1", "s1");
        let book1 = seed_book(&state, "lib1", "s1", "file:/l/s/v01.cbz", 1);
        let book2 = seed_book(&state, "lib1", "s1", "file:/l/s/v02.cbz", 1);
        let user_id = seed_user(&state, "u@x.y");
        let progress_dao = ReadProgressDao::new(state.db.clone());
        for book in [&book1, &book2] {
            progress_dao
                .insert_or_update(&ReadProgress {
                    book_id: book.id.clone(),
                    user_id: user_id.clone(),
                    page: 1,
                    completed: true,
                    read_date: now_utc(),
                    device_id: String::new(),
                    device_name: String::new(),
                    locator: None,
                    created_date: now_utc(),
                    last_modified_date: now_utc(),
                })
                .unwrap();
        }

        // persisted series contributions must be cleaned up too
        let dao = SeriesMetadataContributionDao::new(state.kmrs_db.clone());
        for book in [&book1, &book2] {
            dao.upsert(
                "COMICINFO",
                &SeriesMetadataContributionSource {
                    book_id: book.id.clone(),
                    file_last_modified_seconds: 1,
                    file_size: 1,
                    media_type: "application/zip".into(),
                    media_modified_seconds: 1,
                },
                "ABSENT",
                None,
            )
            .unwrap();
        }

        let commits = crate::state::commit_counter(&state.db);
        delete_many(&state, &[book1, book2]).unwrap();
        assert_eq!(commits.load(std::sync::atomic::Ordering::Relaxed), 1);
        let count: i64 = state
            .db
            .ro()
            .unwrap()
            .query_row("SELECT COUNT(*) FROM BOOK", [], |r| r.get(0))
            .unwrap();
        assert_eq!(count, 0);
        let count: i64 = state
            .db
            .ro()
            .unwrap()
            .query_row("SELECT COUNT(*) FROM READ_PROGRESS", [], |r| r.get(0))
            .unwrap();
        assert_eq!(count, 0);
        let contributions: i64 = state
            .kmrs_db
            .ro()
            .unwrap()
            .query_row(
                "SELECT COUNT(*) FROM SERIES_METADATA_CONTRIBUTION",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(contributions, 0);
    }

    #[test]
    fn soft_delete_many_marks_deleted() {
        let state = test_state();
        seed_library(&state, "lib1", true);
        seed_series(&state, "lib1", "s1");
        let book1 = seed_book(&state, "lib1", "s1", "file:/l/s/v01.cbz", 1);
        let book2 = seed_book(&state, "lib1", "s1", "file:/l/s/v02.cbz", 1);

        let mut rx = state.events.subscribe();
        let commits = crate::state::commit_counter(&state.db);
        soft_delete_many(&state, &[book1, book2]).unwrap();
        assert_eq!(commits.load(std::sync::atomic::Ordering::Relaxed), 1);
        let books = BookDao::new(state.db.clone()).find_all().unwrap();
        assert_eq!(books.len(), 2);
        assert!(books.iter().all(|book| book.deleted_date.is_some()));
        assert!(matches!(rx.try_recv(), Ok(DomainEvent::BookUpdated(_))));
        assert!(matches!(rx.try_recv(), Ok(DomainEvent::BookUpdated(_))));
    }

    #[test]
    fn soft_delete_many_emits_events_for_committed_batches_before_a_failure() {
        let state = test_state();
        seed_library(&state, "lib1", true);
        seed_series(&state, "lib1", "s1");
        let books: Vec<Book> = (1..=101)
            .map(|number| {
                seed_book(
                    &state,
                    "lib1",
                    "s1",
                    &format!("file:/l/s/v{number:03}.cbz"),
                    1,
                )
            })
            .collect();
        state
            .db
            .rw()
            .unwrap()
            .execute(
                "CREATE TRIGGER fail_second_soft_delete BEFORE UPDATE ON BOOK \
                 WHEN OLD.URL = 'file:/l/s/v101.cbz' BEGIN SELECT RAISE(ABORT, 'forced'); END",
                [],
            )
            .unwrap();
        let mut rx = state.events.subscribe();

        soft_delete_many(&state, &books).unwrap_err();

        let books = BookDao::new(state.db.clone()).find_all().unwrap();
        assert_eq!(
            books
                .iter()
                .filter(|book| book.deleted_date.is_some())
                .count(),
            100
        );
        let emitted = std::iter::from_fn(|| rx.try_recv().ok()).count();
        assert_eq!(emitted, 100);
    }

    #[test]
    fn delete_book_files_removes_files_and_records_history() {
        let state = test_state();
        seed_library(&state, "lib1", true);
        seed_series(&state, "lib1", "s1");
        let dir = tmpdir();
        let series_dir = dir.join("series");
        std::fs::create_dir_all(&series_dir).unwrap();
        let zip_path = series_dir.join("v01.cbz");
        std::fs::copy(fixtures().join("zip.zip"), &zip_path).unwrap();
        let cover_path = series_dir.join("cover.png");
        std::fs::write(&cover_path, png_bytes()).unwrap();

        let book = seed_book(
            &state,
            "lib1",
            "s1",
            &format!("file:{}", zip_path.display()),
            3260,
        );
        ThumbnailBookDao::new(state.db.clone())
            .insert(&ThumbnailBook {
                id: state.tsid.create_string(),
                book_id: book.id.clone(),
                thumbnail: None,
                url: Some(format!("file:{}", cover_path.display())),
                selected: true,
                type_: ThumbnailType::Sidecar,
                media_type: "image/png".into(),
                file_size: 100,
                dimension: Dimension {
                    width: 48,
                    height: 48,
                },
                created_date: now_utc(),
                last_modified_date: now_utc(),
            })
            .unwrap();

        delete_book_files(&state, &book).unwrap();

        assert!(!zip_path.exists());
        assert!(!cover_path.exists());
        // the series directory only contained the book and the sidecar: removed too
        assert!(!series_dir.exists());

        let events: Vec<(String, String)> = {
            let ro = state.db.ro().unwrap();
            let mut stmt = ro.prepare("SELECT TYPE, (SELECT VALUE FROM HISTORICAL_EVENT_PROPERTIES p WHERE p.ID = HISTORICAL_EVENT.ID AND KEY = 'reason') FROM HISTORICAL_EVENT ORDER BY TIMESTAMP").unwrap();
            let rows = stmt
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
                .unwrap()
                .collect::<std::result::Result<Vec<_>, _>>()
                .unwrap();
            rows
        };
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].0, "BookFileDeleted");
        assert_eq!(events[0].1, "File was deleted by user request");
        assert_eq!(events[1].0, "SeriesFolderDeleted");
        assert_eq!(events[1].1, "Folder was deleted because it was empty");

        let deleted = BookDao::new(state.db.clone())
            .find_by_id(&book.id)
            .unwrap()
            .unwrap();
        assert!(deleted.deleted_date.is_some());
    }

    #[test]
    fn delete_book_files_missing_file_completes_without_history() {
        let state = test_state();
        seed_library(&state, "lib1", true);
        seed_series(&state, "lib1", "s1");
        let book = seed_book(&state, "lib1", "s1", "file:/nonexistent/v01.cbz", 1);
        delete_book_files(&state, &book).unwrap();
        let deleted = BookDao::new(state.db.clone())
            .find_by_id(&book.id)
            .unwrap()
            .unwrap();
        assert!(deleted.deleted_date.is_some());
        let count: i64 = state
            .db
            .ro()
            .unwrap()
            .query_row("SELECT COUNT(*) FROM HISTORICAL_EVENT", [], |r| r.get(0))
            .unwrap();
        assert_eq!(count, 0);
    }

    #[test]
    fn delete_book_files_returns_error_and_keeps_record_when_removal_fails() {
        let state = test_state();
        seed_library(&state, "lib1", true);
        seed_series(&state, "lib1", "s1");
        let dir = tmpdir();
        let book_path = dir.join("v01.cbz");
        std::fs::create_dir(&book_path).unwrap();
        let book = seed_book(
            &state,
            "lib1",
            "s1",
            &kmrs_media::scanner::path_to_url(&book_path),
            1,
        );

        let err = delete_book_files(&state, &book).unwrap_err();

        assert!(err.to_string().contains("v01.cbz"), "{err}");
        assert!(BookDao::new(state.db.clone())
            .find_by_id(&book.id)
            .unwrap()
            .unwrap()
            .deleted_date
            .is_none());
    }

    #[test]
    fn delete_book_files_retry_continues_after_sidecar_failure() {
        let state = test_state();
        seed_library(&state, "lib1", true);
        seed_series(&state, "lib1", "s1");
        let dir = tmpdir();
        let series_dir = dir.join("series");
        std::fs::create_dir_all(&series_dir).unwrap();
        let book_path = series_dir.join("v01.cbz");
        std::fs::write(&book_path, b"book").unwrap();
        let cover_path = series_dir.join("cover.jpg");
        std::fs::create_dir(&cover_path).unwrap();
        let book = seed_book(
            &state,
            "lib1",
            "s1",
            &kmrs_media::scanner::path_to_url(&book_path),
            1,
        );
        ThumbnailBookDao::new(state.db.clone())
            .insert(&ThumbnailBook {
                id: state.tsid.create_string(),
                book_id: book.id.clone(),
                thumbnail: None,
                url: Some(kmrs_media::scanner::path_to_url(&cover_path)),
                selected: true,
                type_: ThumbnailType::Sidecar,
                media_type: "image/jpeg".into(),
                file_size: 5,
                dimension: Dimension {
                    width: 1,
                    height: 1,
                },
                created_date: now_utc(),
                last_modified_date: now_utc(),
            })
            .unwrap();

        delete_book_files(&state, &book).unwrap_err();
        assert!(!book_path.exists());
        std::fs::remove_dir(&cover_path).unwrap();

        delete_book_files(&state, &book).unwrap();

        assert!(!series_dir.exists());
        let deleted = BookDao::new(state.db.clone())
            .find_by_id(&book.id)
            .unwrap()
            .unwrap();
        let deleted_date = deleted.deleted_date;
        assert!(deleted_date.is_some());
        let history_count: i64 = state
            .db
            .ro()
            .unwrap()
            .query_row("SELECT COUNT(*) FROM HISTORICAL_EVENT", [], |r| r.get(0))
            .unwrap();

        delete_book_files(&state, &deleted).unwrap();

        assert_eq!(
            BookDao::new(state.db.clone())
                .find_by_id(&book.id)
                .unwrap()
                .unwrap()
                .deleted_date,
            deleted_date
        );
        let current_history_count: i64 = state
            .db
            .ro()
            .unwrap()
            .query_row("SELECT COUNT(*) FROM HISTORICAL_EVENT", [], |r| r.get(0))
            .unwrap();
        assert_eq!(current_history_count, history_count);
    }
}
