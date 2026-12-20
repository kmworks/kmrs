//! The library scan: diffing the filesystem walk against stored series, books and sidecars,
//! creating, updating and trashing rows accordingly.

use super::availability::root_has_visible_entry;
use super::foreign_urls::normalize_foreign_urls;
use super::restore::{try_restore_books, try_restore_series};
use super::trash::{cleanup_empty_sets, empty_trash};
use super::{
    book_path, books_of_series, historical_event, series_path, ScanRootError, ScanRootResult,
};
use crate::events::DomainEvent;
use crate::state::AppState;
use kmrs_core::model::book::Book;
use kmrs_core::model::history::{HistoricalEvent, HistoricalEventType};
use kmrs_core::model::library::Library;
use kmrs_core::model::media::{Media, MediaStatus};
use kmrs_core::model::series::Series;
use kmrs_core::model::sidecar::{SidecarSource, SidecarStored, SidecarType};
use kmrs_core::task::{BookMetadataPatchCapability, DEFAULT_PRIORITY};
use kmrs_core::time_codec;
use kmrs_db::dao::book::BookDao;
use kmrs_db::dao::history::HistoricalEventDao;
use kmrs_db::dao::library::LibraryDao;
use kmrs_db::dao::media::MediaDao;
use kmrs_db::dao::series::SeriesDao;
use kmrs_db::dao::sidecar::SidecarDao;
use kmrs_db::pool::{commit_batch, write_transaction, WRITE_BATCH_SIZE};
use kmrs_db::Result;
use kmrs_media::hash::compute_hash;
use kmrs_media::scanner::{path_to_url, ScanError, ScanOptions, Scanner};
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

pub fn scan_root_folder(
    state: &AppState,
    library: &Library,
    scan_deep: bool,
) -> ScanRootResult<()> {
    tracing::info!("Scan root folder for library: {library:?}");
    let root = PathBuf::from(kmrs_core::dto::url_to_file_path(&library.root));
    let options = ScanOptions {
        force_directory_modified_time: library.scan_force_modified_time,
        oneshots_dir: library.oneshots_directory.clone(),
        scan_cbx: library.scan_cbx,
        scan_pdf: library.scan_pdf,
        scan_epub: library.scan_epub,
        directory_exclusions: library.scan_directory_exclusions.iter().cloned().collect(),
    };
    // checked here, not in the scanner: imports scan folders too, and an empty one
    // must keep listing no books there. Only a library with series left to trash is at
    // risk; a new library on an empty folder is simply empty.
    let scanned = if root_has_visible_entry(&root) == Some(false)
        && !SeriesDao::new(state.db.clone())
            .find_all_not_deleted_by_library_id_and_url_not_in(&library.id, &[])?
            .is_empty()
    {
        // the folder can be read, so the plain "not accessible" message would mislead
        Err(ScanError::DirectoryNotFound(format!(
            "{} (no visible entries)",
            root.to_string_lossy()
        )))
    } else {
        Scanner::new().scan_root_folder(&root, &options)
    };
    let scan_result = match scanned {
        Ok(result) => result,
        Err(e) => {
            // the library root is not accessible: mark it unavailable, then fail the scan
            let mut updated = library.clone();
            updated.unavailable_date = Some(time_codec::now_utc());
            LibraryDao::new(state.db.clone()).update(&updated)?;
            let _ = state.events.send(DomainEvent::LibraryUpdated(updated));
            return Err(ScanRootError::Scan(e));
        }
    };

    if library.unavailable_date.is_some() {
        let mut updated = library.clone();
        updated.unavailable_date = None;
        LibraryDao::new(state.db.clone()).update(&updated)?;
        let _ = state.events.send(DomainEvent::LibraryUpdated(updated));
    }

    normalize_foreign_urls(state, library, &root)?;

    // Directories that could not be fully read during traversal: rows under them are in an
    // unknown state (the files may still exist), so they must be excluded from the "missing"
    // set below — a transient read failure (WebDAV/network mount hiccup) must never
    // soft-delete real books/series. The next scan re-reads those directories.
    let failed_directory_urls: Vec<String> = scan_result
        .failed_directories
        .iter()
        .map(|p| path_to_url(p))
        .collect();
    if !failed_directory_urls.is_empty() {
        tracing::warn!(
            library_id = %library.id,
            failed_directories = failed_directory_urls.len(),
            "scan: treating rows under failed directories as unknown (excluded from deletion)"
        );
    }
    let scanned_series: Vec<(Series, Vec<Book>)> = scan_result
        .series
        .into_iter()
        .map(|(series, books)| {
            (
                Series {
                    library_id: library.id.clone(),
                    ..series
                },
                books
                    .into_iter()
                    .map(|book| Book {
                        library_id: library.id.clone(),
                        ..book
                    })
                    .collect(),
            )
        })
        .collect();

    let series_dao = SeriesDao::new(state.db.clone());
    // delete series that don't exist anymore
    if scanned_series.is_empty() {
        if failed_directory_urls.is_empty() {
            tracing::info!("Scan returned no series, soft deleting all existing series");
            let existing = series_dao.find_by_library_id(&library.id)?;
            // already-trashed series are re-stamped below (Java parity) but are not news
            let newly_trashed: Vec<&Series> = existing
                .iter()
                .filter(|s| s.deleted_date.is_none())
                .collect();
            let cascaded = books_of_series(state, &newly_trashed)?;
            crate::series::soft_delete_many(state, &existing)?;
            insert_series_trashed_events(state, &newly_trashed, &cascaded)?;
        } else {
            // The scan read nothing but some directories failed: the library may not be
            // empty, so keep the existing rows untouched.
            tracing::warn!(
                "Scan returned no series but {} directories failed to read; skipping full soft-delete",
                failed_directory_urls.len()
            );
        }
    } else {
        let urls: Vec<String> = scanned_series.iter().map(|(s, _)| s.url.clone()).collect();
        let gone =
            series_dao.find_all_not_deleted_by_library_id_and_url_not_in(&library.id, &urls)?;
        let gone: Vec<Series> = gone
            .into_iter()
            .filter(|s| !is_protected_url(&s.url, &failed_directory_urls))
            .collect();
        if !gone.is_empty() {
            tracing::info!("Soft deleting series not on disk anymore: {gone:?}");
            let gone_refs: Vec<&Series> = gone.iter().collect();
            let cascaded = books_of_series(state, &gone_refs)?;
            crate::series::soft_delete_many(state, &gone)?;
            insert_series_trashed_events(state, &gone_refs, &cascaded)?;
        }
    }

    // delete books that don't exist anymore. We need to do this now, so trash bin can work
    let book_dao = BookDao::new(state.db.clone());
    let book_urls: Vec<String> = scanned_series
        .iter()
        .flat_map(|(_, books)| books.iter().map(|b| b.url.clone()))
        .collect();
    let gone_books =
        book_dao.find_all_not_deleted_by_library_id_and_url_not_in(&library.id, &book_urls)?;
    let gone_books: Vec<Book> = gone_books
        .into_iter()
        .filter(|b| !is_protected_url(&b.url, &failed_directory_urls))
        .collect();
    let mut series_to_sort_and_refresh: Vec<Series> = vec![];
    if !gone_books.is_empty() {
        tracing::info!("Soft deleting books not on disk anymore: {gone_books:?}");
        crate::book::soft_delete_many(state, &gone_books)?;
        let events: Vec<HistoricalEvent> = gone_books
            .iter()
            .map(|book| {
                historical_event(
                    HistoricalEventType::BookTrashed,
                    Some(&book.id),
                    Some(&book.series_id),
                    "File is no longer on disk",
                    &book_path(book),
                )
            })
            .collect();
        HistoricalEventDao::new(state.db.clone()).insert_many(&events)?;
        let mut seen = BTreeSet::new();
        for book in &gone_books {
            if seen.insert(book.series_id.clone()) {
                if let Some(series) = series_dao.find_by_id(&book.series_id)? {
                    series_to_sort_and_refresh.push(series);
                }
            }
        }
    }
    // series that had books deleted are refreshed even if their file modified date did not
    // change (NFS/SMB caches can hide the change)
    let series_url_with_deleted_books: BTreeSet<String> = series_to_sort_and_refresh
        .iter()
        .map(|s| s.url.clone())
        .collect();

    for (new_series, new_books) in &scanned_series {
        match series_dao
            .find_not_deleted_by_library_id_and_url_or_null(&library.id, &new_series.url)?
        {
            None => {
                tracing::info!("Adding new series: {new_series:?}");
                let created = crate::series::create_series(state, new_series)?;
                let added = crate::series::add_books(state, &created, new_books)?;
                try_restore_series(state, &created, &added)?;
                try_restore_books(state, &added)?;
                series_to_sort_and_refresh.push(created);
            }
            Some(existing_series) => {
                let series_changed = time_codec::truncate_to_millis(new_series.file_last_modified)
                    != time_codec::truncate_to_millis(existing_series.file_last_modified)
                    || existing_series.deleted_date.is_some()
                    || series_url_with_deleted_books.contains(&new_series.url);
                if series_changed {
                    tracing::info!("Series changed on disk, updating: {existing_series:?}");
                    series_dao.update(
                        &Series {
                            file_last_modified: new_series.file_last_modified,
                            deleted_date: None,
                            ..existing_series.clone()
                        },
                        true,
                    )?;
                }
                if scan_deep || series_changed {
                    let existing_books = book_dao.find_by_series_id(&existing_series.id)?;
                    let mut books_to_update = vec![];
                    let mut media_to_update = BTreeMap::new();
                    let media_dao = MediaDao::new(state.db.clone());
                    for new_book in new_books {
                        let Some(existing_book) = existing_books
                            .iter()
                            .find(|b| b.url == new_book.url && b.deleted_date.is_none())
                        else {
                            continue;
                        };
                        if time_codec::truncate_to_millis(new_book.file_last_modified)
                            == time_codec::truncate_to_millis(existing_book.file_last_modified)
                        {
                            continue;
                        }
                        // hashing is only worth it when the size matches and we have a baseline
                        let hash = if existing_book.file_size == new_book.file_size
                            && !existing_book.file_hash.is_empty()
                        {
                            Some(compute_hash(&book_path(new_book))?)
                        } else {
                            None
                        };
                        if hash.as_deref() == Some(existing_book.file_hash.as_str()) {
                            tracing::info!(
                                "Book changed on disk, but still has the same hash, no need to reset media status: {existing_book:?}"
                            );
                            books_to_update.push(Book {
                                file_last_modified: new_book.file_last_modified,
                                file_size: new_book.file_size,
                                file_hash: hash.expect("checked above"),
                                ..existing_book.clone()
                            });
                        } else {
                            tracing::info!(
                                "Book changed on disk, update and reset media status: {existing_book:?}"
                            );
                            if let Some(media) = media_dao.find_by_id(&existing_book.id)? {
                                media_to_update.insert(
                                    existing_book.id.clone(),
                                    Media {
                                        status: MediaStatus::Outdated,
                                        ..media
                                    },
                                );
                            }
                            books_to_update.push(Book {
                                file_last_modified: new_book.file_last_modified,
                                file_size: new_book.file_size,
                                file_hash: hash.unwrap_or_default(),
                                // the KOReader hash identifies the file content: a changed
                                // file invalidates it, and clearing it re-queues hashing
                                // via the empty-hash scan task
                                file_hash_koreader: String::new(),
                                ..existing_book.clone()
                            });
                        }
                    }
                    {
                        let mut conn = state.db.rw()?;
                        // Media updates rewrite every page/file row, so their lock
                        // window stays per book. Book-only updates can share a batch.
                        for book in books_to_update
                            .iter()
                            .filter(|book| media_to_update.contains_key(&book.id))
                        {
                            let tx = write_transaction(&mut conn)?;
                            media_dao.update_on(&tx, &media_to_update[&book.id])?;
                            book_dao.update_on(&tx, book)?;
                            commit_batch(tx)?;
                        }
                        let book_only: Vec<&Book> = books_to_update
                            .iter()
                            .filter(|book| !media_to_update.contains_key(&book.id))
                            .collect();
                        for chunk in book_only.chunks(WRITE_BATCH_SIZE) {
                            let tx = write_transaction(&mut conn)?;
                            for book in chunk {
                                book_dao.update_on(&tx, book)?;
                            }
                            commit_batch(tx)?;
                        }
                    }

                    let existing_urls: BTreeSet<&str> = existing_books
                        .iter()
                        .filter(|b| b.deleted_date.is_none())
                        .map(|b| b.url.as_str())
                        .collect();
                    let books_to_add: Vec<Book> = new_books
                        .iter()
                        .filter(|b| !existing_urls.contains(b.url.as_str()))
                        .cloned()
                        .collect();
                    if !books_to_add.is_empty() {
                        tracing::info!("Adding new books: {books_to_add:?}");
                        let added =
                            crate::series::add_books(state, &existing_series, &books_to_add)?;
                        try_restore_books(state, &added)?;
                        series_to_sort_and_refresh.push(existing_series);
                    }
                }
            }
        }
    }

    // for all series where books have been removed or added, sort and refresh metadata
    let mut seen = BTreeSet::new();
    for series in &series_to_sort_and_refresh {
        if seen.insert(series.id.clone()) {
            crate::series::sort_books(state, series)?;
            state
                .task_emitter
                .refresh_series_metadata(&series.id, DEFAULT_PRIORITY)?;
        }
    }

    // sidecars: refresh the owning entity when a sidecar appears or changes
    let sidecar_dao = SidecarDao::new(state.db.clone());
    let existing_sidecars = sidecar_dao.find_all()?;
    let mut changed_sidecars = vec![];
    for new_sidecar in &scan_result.sidecars {
        let changed = match existing_sidecars.iter().find(|s| s.url == new_sidecar.url) {
            Some(existing) => {
                time_codec::truncate_to_millis(existing.last_modified_time)
                    != time_codec::truncate_to_millis(new_sidecar.last_modified_time)
            }
            None => true,
        };
        if !changed {
            continue;
        }
        match new_sidecar.source {
            SidecarSource::Series => {
                if let Some(series) = series_dao.find_not_deleted_by_library_id_and_url_or_null(
                    &library.id,
                    &new_sidecar.parent_url,
                )? {
                    match new_sidecar.type_ {
                        SidecarType::Artwork => state
                            .task_emitter
                            .refresh_series_local_artwork(&series.id, DEFAULT_PRIORITY)?,
                        SidecarType::Metadata => state
                            .task_emitter
                            .refresh_series_metadata(&series.id, DEFAULT_PRIORITY)?,
                    }
                }
            }
            SidecarSource::Book => {
                if let Some(book) =
                    find_not_deleted_book_by_url(&state.db, &library.id, &new_sidecar.parent_url)?
                {
                    match new_sidecar.type_ {
                        SidecarType::Artwork => state
                            .task_emitter
                            .refresh_book_local_artwork(&book, DEFAULT_PRIORITY)?,
                        SidecarType::Metadata => state.task_emitter.refresh_book_metadata(
                            &book,
                            BookMetadataPatchCapability::all(),
                            DEFAULT_PRIORITY,
                        )?,
                    }
                }
            }
        }
        changed_sidecars.push(SidecarStored {
            url: new_sidecar.url.clone(),
            parent_url: new_sidecar.parent_url.clone(),
            last_modified_time: new_sidecar.last_modified_time,
            library_id: library.id.clone(),
        });
    }
    sidecar_dao.save_many(&changed_sidecars)?;

    // cleanup sidecars that don't exist anymore
    let new_urls: BTreeSet<&str> = scan_result
        .sidecars
        .iter()
        .map(|s| s.url.as_str())
        .collect();
    let gone_urls: Vec<String> = existing_sidecars
        .iter()
        .filter(|s| !new_urls.contains(s.url.as_str()))
        // a sidecar under a failed directory is in an unknown state: keep the row so the
        // next clean scan re-saves it instead of hard-deleting it here
        .filter(|s| !is_protected_url(&s.url, &failed_directory_urls))
        .map(|s| s.url.clone())
        .collect();
    if !gone_urls.is_empty() {
        sidecar_dao.delete_by_library_id_and_urls(&library.id, &gone_urls)?;
    }

    if library.empty_trash_after_scan {
        empty_trash(state, library, "Trash emptied automatically after scan")?;
    } else {
        cleanup_empty_sets(state)?;
    }

    let _ = state
        .events
        .send(DomainEvent::LibraryScanned(library.clone()));
    Ok(())
}

/// URL-component-aware prefix check: is `url` at or below `ancestor`?
///
/// URLs are produced by `path_to_url` (percent-encoded, path components separated by `/`),
/// so a plain byte prefix could wrongly match a sibling like `seriesAB` under `seriesA`.
/// The comparison is case-insensitive to absorb Windows path-case differences; being
/// conservative here only delays a deletion to the next clean scan, it never deletes.
fn is_protected_url(url: &str, failed_directory_urls: &[String]) -> bool {
    let url = url.to_ascii_lowercase();
    failed_directory_urls.iter().any(|ancestor| {
        let ancestor = ancestor.to_ascii_lowercase();
        url == ancestor
            || url.strip_prefix(&ancestor).is_some_and(|rest| {
                // `seriesA/v01.cbz` under `seriesA` (no trailing slash) leaves "/v01.cbz";
                // a failed directory URL ends with "/", so any remainder is a descendant.
                rest.starts_with('/') || ancestor.ends_with('/')
            })
    })
}

/// `BookRepository.findNotDeletedByLibraryIdAndUrlOrNull`
fn find_not_deleted_book_by_url(
    db: &kmrs_db::pool::Database,
    library_id: &str,
    url: &str,
) -> Result<Option<Book>> {
    fn datetime(row: &rusqlite::Row<'_>, idx: usize) -> rusqlite::Result<time::OffsetDateTime> {
        let s: String = row.get(idx)?;
        time_codec::parse_datetime_utc(&s).ok_or_else(|| {
            rusqlite::Error::FromSqlConversionFailure(
                idx,
                rusqlite::types::Type::Text,
                std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    format!("invalid datetime: {s}"),
                )
                .into(),
            )
        })
    }
    let conn = db.ro()?;
    let mut stmt = conn.prepare(
        "SELECT ID, NAME, URL, FILE_LAST_MODIFIED, SERIES_ID, LIBRARY_ID, FILE_SIZE, NUMBER, FILE_HASH, FILE_HASH_KOREADER, DELETED_DATE, ONESHOT, CREATED_DATE, LAST_MODIFIED_DATE \
         FROM BOOK WHERE LIBRARY_ID = ? AND URL = ? AND DELETED_DATE IS NULL ORDER BY LAST_MODIFIED_DATE DESC",
    )?;
    let mut rows = stmt.query_map(rusqlite::params![library_id, url], |row| {
        let deleted_date: Option<String> = row.get(10)?;
        Ok(Book {
            id: row.get(0)?,
            name: row.get(1)?,
            url: row.get(2)?,
            file_last_modified: datetime(row, 3)?,
            series_id: row.get(4)?,
            library_id: row.get(5)?,
            file_size: row.get(6)?,
            number: row.get(7)?,
            file_hash: row.get(8)?,
            file_hash_koreader: row.get(9)?,
            deleted_date: deleted_date
                .map(|s| time_codec::parse_datetime_utc(&s).expect("stored datetime is valid")),
            oneshot: row.get(11)?,
            created_date: datetime(row, 12)?,
            last_modified_date: datetime(row, 13)?,
        })
    })?;
    Ok(rows.next().transpose()?)
}

/// Scan-trash of whole series records one event per book plus one per series — the same
/// granularity as user-requested file deletion, where every deleted book file gets an event.
/// `books` must be queried before the soft delete re-stamps them; already-trashed ones were
/// recorded when they were trashed.
fn insert_series_trashed_events(
    state: &AppState,
    series: &[&Series],
    books: &[Book],
) -> Result<()> {
    let mut events = vec![];
    for book in books.iter().filter(|b| b.deleted_date.is_none()) {
        events.push(historical_event(
            HistoricalEventType::BookTrashed,
            Some(&book.id),
            Some(&book.series_id),
            "File is no longer on disk",
            &book_path(book),
        ));
    }
    for s in series {
        events.push(historical_event(
            HistoricalEventType::SeriesTrashed,
            None,
            Some(&s.id),
            "Folder is no longer on disk",
            &series_path(s),
        ));
    }
    HistoricalEventDao::new(state.db.clone()).insert_many(&events)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library_content::test_fixtures::{
        all_books, all_series, history_events, library, scan, scan_root, write_file,
    };
    use crate::series::tests::test_state;
    use kmrs_db::dao::book::BookMetadataDao;
    use kmrs_db::dao::tasks::TasksDao;

    #[test]
    fn protected_url_matches_ancestor_and_descendants_only() {
        let failed = "file:/comics/base/seriesA".to_string();
        let urls = vec![failed];

        // the failed directory itself
        assert!(is_protected_url("file:/comics/base/seriesA", &urls));
        // a book directly under it
        assert!(is_protected_url("file:/comics/base/seriesA/v01.cbz", &urls));
        // a nested subdirectory
        assert!(is_protected_url(
            "file:/comics/base/seriesA/sub/v01.cbz",
            &urls
        ));
        // case-insensitive (Windows path-case safety)
        assert!(is_protected_url("FILE:/COMICS/BASE/SERIESA/V01.CBZ", &urls));
        // sibling directories must NOT be protected (component-aware prefix)
        assert!(!is_protected_url(
            "file:/comics/base/seriesAB/v01.cbz",
            &urls
        ));
        assert!(!is_protected_url(
            "file:/comics/base/seriesA2/v01.cbz",
            &urls
        ));
        // unrelated paths must not be protected
        assert!(!is_protected_url("file:/comics/other/v01.cbz", &urls));

        // a failed directory URL carries a trailing slash (it is a real directory):
        // any remainder after the ancestor is a descendant, siblings stay unprotected
        let dir_urls = vec!["file:/comics/base/seriesA/".to_string()];
        assert!(is_protected_url("file:/comics/base/seriesA/", &dir_urls));
        assert!(is_protected_url(
            "file:/comics/base/seriesA/v01.cbz",
            &dir_urls
        ));
        assert!(is_protected_url(
            "file:/comics/base/seriesA/sub/v01.cbz",
            &dir_urls
        ));
        assert!(!is_protected_url(
            "file:/comics/base/seriesAB/v01.cbz",
            &dir_urls
        ));
    }

    #[test]
    fn first_scan_creates_series_books_media_metadata_and_sidecars() {
        let state = test_state();
        let tmp = tempfile::tempdir().unwrap();
        let root = scan_root(&tmp);
        write_file(&root.join("berserk"), "v01.cbz", b"book-one");
        write_file(&root.join("berserk"), "v02.cbz", b"book-two!");
        write_file(&root.join("berserk"), "cover.jpg", b"cover");
        write_file(&root.join("berserk"), "series.json", b"{}");
        write_file(&root.join("solo"), "v01.cbz", b"solo-book");
        let lib = library(&state.db, "lib1", &root);

        scan(&state, &lib);

        let series = all_series(&state);
        assert_eq!(series.len(), 2);
        let berserk = series.iter().find(|s| s.name == "berserk").unwrap();
        assert_eq!(berserk.book_count, 2);

        let books = all_books(&state);
        assert_eq!(books.len(), 3);
        // every book has media (UNKNOWN) and metadata
        for book in &books {
            let media = MediaDao::new(state.db.clone())
                .find_by_id(&book.id)
                .unwrap()
                .unwrap();
            assert_eq!(media.status, MediaStatus::Unknown);
            assert!(BookMetadataDao::new(state.db.clone())
                .find_by_id(&book.id)
                .unwrap()
                .is_some());
        }
        // natural sort renumbers v01 < v02
        let v01 = books
            .iter()
            .find(|b| b.name == "v01" && b.series_id == berserk.id)
            .unwrap();
        let v02 = books
            .iter()
            .find(|b| b.name == "v02" && b.series_id == berserk.id)
            .unwrap();
        assert!(v01.number < v02.number);

        // sidecars recorded: cover.jpg (ARTWORK/SERIES), series.json (METADATA/SERIES)
        let sidecars = SidecarDao::new(state.db.clone()).find_all().unwrap();
        assert_eq!(sidecars.len(), 2);
        assert!(sidecars.iter().any(|s| s.url.ends_with("cover.jpg")));
        assert!(sidecars.iter().any(|s| s.url.ends_with("series.json")));

        // sortBooks queued numbering refreshes and a series metadata refresh
        let task_ids: Vec<String> = TasksDao::new(state.tasks_db.clone())
            .find_all()
            .unwrap()
            .iter()
            .map(|t| t.unique_id())
            .collect();
        assert!(task_ids
            .iter()
            .any(|id| id.starts_with("REFRESH_SERIES_METADATA_")));
        assert!(task_ids
            .iter()
            .any(|id| id.starts_with("REFRESH_BOOK_METADATA_")));
        // sidecar refreshes
        assert!(task_ids
            .iter()
            .any(|id| id.starts_with("REFRESH_SERIES_LOCAL_ARTWORK_")));
    }

    /// Service-layer pin for the failed-directory protection: rows under a directory that
    /// fails to read during a scan must NOT be soft-deleted (their state is unknown), and
    /// sidecar rows under it must NOT be hard-deleted either.
    #[cfg(unix)]
    #[test]
    fn unreadable_directory_keeps_series_book_and_sidecar_rows() {
        use std::os::unix::fs::PermissionsExt;

        let state = test_state();
        let tmp = tempfile::tempdir().unwrap();
        let root = scan_root(&tmp);
        let dir = root.join("berserk");
        write_file(&dir, "v01.cbz", b"book-one");
        write_file(&dir, "cover.jpg", b"cover");
        let lib = library(&state.db, "lib1", &root);
        scan(&state, &lib);

        // sanity: the clean scan indexed the series, its book, and the artwork sidecar
        assert_eq!(all_series(&state).len(), 1);
        assert_eq!(all_books(&state).len(), 1);
        assert_eq!(
            SidecarDao::new(state.db.clone()).find_all().unwrap().len(),
            1
        );

        // make the series directory unreadable and rescan: a transient read failure must
        // not soft-delete the rows under it, nor hard-delete the sidecar
        let mut perms = std::fs::metadata(&dir).unwrap().permissions();
        perms.set_mode(0o000);
        std::fs::set_permissions(&dir, perms).unwrap();
        scan(&state, &lib);
        // restore permissions so tempdir cleanup can remove the fixture
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();

        assert!(all_series(&state).iter().all(|s| s.deleted_date.is_none()));
        assert!(all_books(&state).iter().all(|b| b.deleted_date.is_none()));
        assert_eq!(
            SidecarDao::new(state.db.clone()).find_all().unwrap().len(),
            1
        );
    }

    #[test]
    fn second_scan_without_changes_is_a_no_op() {
        let state = test_state();
        let tmp = tempfile::tempdir().unwrap();
        let root = scan_root(&tmp);
        write_file(&root.join("s1"), "v01.cbz", b"one");
        let lib = library(&state.db, "lib1", &root);
        scan(&state, &lib);
        let book_rows: i64 = state
            .db
            .ro()
            .unwrap()
            .query_row("SELECT COUNT(*) FROM BOOK", [], |r| r.get(0))
            .unwrap();
        let media_rows: i64 = state
            .db
            .ro()
            .unwrap()
            .query_row("SELECT COUNT(*) FROM MEDIA", [], |r| r.get(0))
            .unwrap();

        let mut rx = state.events.subscribe();
        scan(&state, &lib);

        let book_rows_after: i64 = state
            .db
            .ro()
            .unwrap()
            .query_row("SELECT COUNT(*) FROM BOOK", [], |r| r.get(0))
            .unwrap();
        assert_eq!(book_rows, book_rows_after);
        let media_rows_after: i64 = state
            .db
            .ro()
            .unwrap()
            .query_row("SELECT COUNT(*) FROM MEDIA", [], |r| r.get(0))
            .unwrap();
        assert_eq!(media_rows, media_rows_after);
        // only the LibraryScanned event fires; nothing else changed
        let mut saw_scanned = false;
        while let Ok(event) = rx.try_recv() {
            match event {
                DomainEvent::LibraryScanned(_) => saw_scanned = true,
                other => panic!("unexpected event after no-op scan: {other:?}"),
            }
        }
        assert!(saw_scanned);
    }

    #[test]
    fn changed_book_resets_media_to_outdated() {
        let state = test_state();
        let tmp = tempfile::tempdir().unwrap();
        let root = scan_root(&tmp);
        let book_path = write_file(&root.join("s1"), "v01.cbz", b"one");
        let lib = library(&state.db, "lib1", &root);
        scan(&state, &lib);
        let book = all_books(&state).into_iter().next().unwrap();

        // change content (size changes) and age the stored mtimes so the series and the book
        // both look changed to the scanner
        std::fs::write(&book_path, b"one-longer-content").unwrap();
        state
            .db
            .rw()
            .unwrap()
            .execute(
                "UPDATE BOOK SET FILE_LAST_MODIFIED = '2020-01-01 00:00:00.0' WHERE ID = ?",
                [&book.id],
            )
            .unwrap();
        state
            .db
            .rw()
            .unwrap()
            .execute(
                "UPDATE SERIES SET FILE_LAST_MODIFIED = '2020-01-01 00:00:00.0'",
                [],
            )
            .unwrap();

        scan(&state, &lib);

        let media = MediaDao::new(state.db.clone())
            .find_by_id(&book.id)
            .unwrap()
            .unwrap();
        assert_eq!(media.status, MediaStatus::Outdated);
    }

    #[test]
    fn changed_book_with_same_hash_keeps_media_ready() {
        let state = test_state();
        let tmp = tempfile::tempdir().unwrap();
        let root = scan_root(&tmp);
        let book_path = write_file(&root.join("s1"), "v01.cbz", b"same-bytes");
        let lib = library(&state.db, "lib1", &root);
        scan(&state, &lib);
        let book = all_books(&state).into_iter().next().unwrap();

        // store the hash of the current content, then age the stored mtimes
        let hash = compute_hash(&book_path).unwrap();
        state.db.rw().unwrap().execute(
            "UPDATE BOOK SET FILE_HASH = ?, FILE_LAST_MODIFIED = '2020-01-01 00:00:00.0' WHERE ID = ?",
            rusqlite::params![hash, book.id],
        ).unwrap();
        state
            .db
            .rw()
            .unwrap()
            .execute(
                "UPDATE SERIES SET FILE_LAST_MODIFIED = '2020-01-01 00:00:00.0'",
                [],
            )
            .unwrap();

        scan(&state, &lib);

        let media = MediaDao::new(state.db.clone())
            .find_by_id(&book.id)
            .unwrap()
            .unwrap();
        assert_eq!(media.status, MediaStatus::Unknown);
        let book = BookDao::new(state.db.clone())
            .find_by_id(&book.id)
            .unwrap()
            .unwrap();
        assert!(
            book.file_last_modified
                > time_codec::parse_datetime_utc("2020-01-01 00:00:00.0").unwrap()
        );
    }

    #[test]
    fn vanished_book_is_soft_deleted_and_series_resorted() {
        let state = test_state();
        let tmp = tempfile::tempdir().unwrap();
        let root = scan_root(&tmp);
        write_file(&root.join("s1"), "v01.cbz", b"one");
        let path2 = write_file(&root.join("s1"), "v02.cbz", b"two!");
        let lib = library(&state.db, "lib1", &root);
        scan(&state, &lib);
        assert_eq!(all_books(&state).len(), 2);

        std::fs::remove_file(&path2).unwrap();
        scan(&state, &lib);

        let books = all_books(&state);
        let gone = books.iter().find(|b| b.name == "v02").unwrap();
        assert!(gone.deleted_date.is_some());
        let alive = books.iter().find(|b| b.name == "v01").unwrap();
        assert!(alive.deleted_date.is_none());
        let series = all_series(&state).into_iter().next().unwrap();
        // Kotlin's sortBooks counts soft-deleted books too (findAllBySeriesId has no trash filter)
        assert_eq!(series.book_count, 2);

        let events = history_events(&state);
        let trashed: Vec<_> = events
            .iter()
            .filter(|e| e.type_ == HistoricalEventType::BookTrashed)
            .collect();
        assert_eq!(trashed.len(), 1);
        assert_eq!(trashed[0].book_id.as_deref(), Some(gone.id.as_str()));
        assert_eq!(
            trashed[0].properties.get("reason").map(String::as_str),
            Some("File is no longer on disk")
        );
    }

    #[test]
    fn vanished_series_is_soft_deleted_with_books() {
        let state = test_state();
        let tmp = tempfile::tempdir().unwrap();
        let root = scan_root(&tmp);
        write_file(&root.join("s1"), "v01.cbz", b"one");
        write_file(&root.join("s2"), "v01.cbz", b"two");
        let lib = library(&state.db, "lib1", &root);
        scan(&state, &lib);
        assert_eq!(all_series(&state).len(), 2);

        std::fs::remove_dir_all(root.join("s1")).unwrap();
        scan(&state, &lib);

        let s1 = all_series(&state)
            .into_iter()
            .find(|s| s.name == "s1")
            .unwrap();
        assert!(s1.deleted_date.is_some());
        let book = all_books(&state)
            .into_iter()
            .find(|b| b.series_id == s1.id)
            .unwrap();
        assert!(book.deleted_date.is_some());
        let s2 = all_series(&state)
            .into_iter()
            .find(|s| s.name == "s2")
            .unwrap();
        assert!(s2.deleted_date.is_none());

        // the vanished series records one SeriesTrashed plus one BookTrashed per book — the
        // same granularity as user-requested file deletion
        let events = history_events(&state);
        let series_trashed: Vec<_> = events
            .iter()
            .filter(|e| e.type_ == HistoricalEventType::SeriesTrashed)
            .collect();
        assert_eq!(series_trashed.len(), 1);
        assert_eq!(series_trashed[0].series_id.as_deref(), Some(s1.id.as_str()));
        assert_eq!(
            series_trashed[0]
                .properties
                .get("reason")
                .map(String::as_str),
            Some("Folder is no longer on disk")
        );
        let books_trashed: Vec<_> = events
            .iter()
            .filter(|e| e.type_ == HistoricalEventType::BookTrashed)
            .collect();
        assert_eq!(books_trashed.len(), 1);
        assert_eq!(books_trashed[0].book_id.as_deref(), Some(book.id.as_str()));
    }

    /// A book whose file content changed must lose its KOReader hash: the hash identifies
    /// the file content, and keeping the stale value would sync KOReader against the wrong
    /// document. Clearing it re-queues hashing via the empty-hash scan task.
    #[test]
    fn changed_book_file_clears_koreader_hash() {
        let state = test_state();
        let tmp = tempfile::tempdir().unwrap();
        let root = scan_root(&tmp);
        let path = write_file(&root.join("s1"), "v01.cbz", b"original-content");
        let lib = library(&state.db, "lib1", &root);
        scan(&state, &lib);

        let book_dao = BookDao::new(state.db.clone());
        let book = all_books(&state).into_iter().next().unwrap();
        let hash = compute_hash(&path).unwrap();
        state
            .db
            .rw()
            .unwrap()
            .execute(
                "UPDATE BOOK SET FILE_HASH = ?, FILE_HASH_KOREADER = ? WHERE ID = ?",
                rusqlite::params![hash, "stale-koreader-hash", book.id],
            )
            .unwrap();

        // different size: no baseline hash, straight into the "content changed" branch
        std::fs::write(&path, b"the file has been replaced with different content!").unwrap();
        scan_root_folder(&state, &lib, true).unwrap();

        let updated = book_dao.find_by_id(&book.id).unwrap().unwrap();
        assert!(updated.file_hash.is_empty());
        assert!(
            updated.file_hash_koreader.is_empty(),
            "stale KOReader hash must be cleared when the file changed"
        );
        let media = MediaDao::new(state.db.clone())
            .find_by_id(&book.id)
            .unwrap()
            .unwrap();
        assert_eq!(media.status, MediaStatus::Outdated);
    }

    #[test]
    fn unavailable_library_is_marked_then_recovered() {
        let state = test_state();
        let tmp = tempfile::tempdir().unwrap();
        let missing = scan_root(&tmp).join("missing");
        let lib = library(&state.db, "lib1", &missing);

        let mut rx = state.events.subscribe();
        let err = scan_root_folder(&state, &lib, false).unwrap_err();
        assert!(matches!(
            &err,
            ScanRootError::Scan(ScanError::DirectoryNotFound(path)) if !path.ends_with("(no visible entries)")
        ));
        let lib_after = LibraryDao::new(state.db.clone())
            .find_by_id("lib1")
            .unwrap()
            .unwrap();
        assert!(lib_after.unavailable_date.is_some());
        assert!(std::iter::from_fn(|| rx.try_recv().ok())
            .any(|e| matches!(e, DomainEvent::LibraryUpdated(_))));

        // the root comes back: the flag is cleared on the next scan
        std::fs::create_dir_all(&missing).unwrap();
        write_file(&missing, "v01.cbz", b"one");
        scan(&state, &lib_after);
        let lib_recovered = LibraryDao::new(state.db.clone())
            .find_by_id("lib1")
            .unwrap()
            .unwrap();
        assert!(lib_recovered.unavailable_date.is_none());
    }

    #[cfg(unix)]
    #[test]
    fn unreadable_root_keeps_the_scanner_message() {
        use std::os::unix::fs::PermissionsExt;
        let state = test_state();
        let tmp = tempfile::tempdir().unwrap();
        let root = scan_root(&tmp);
        let lib = library(&state.db, "lib1", &root);
        std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o000)).unwrap();
        // the superuser can list any folder, so the case cannot be set up there
        let listable = std::fs::read_dir(&root).is_ok();
        let result = (!listable).then(|| scan_root_folder(&state, &lib, false));
        std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o755)).unwrap();
        let Some(result) = result else {
            return;
        };
        assert!(matches!(
            result,
            Err(ScanRootError::Scan(ScanError::DirectoryNotFound(path))) if !path.ends_with("(no visible entries)")
        ));
    }

    #[test]
    fn empty_root_marks_the_library_unavailable_and_keeps_its_series() {
        let state = test_state();
        let tmp = tempfile::tempdir().unwrap();
        let root = scan_root(&tmp);
        write_file(&root.join("Series A"), "v01.cbz", b"one");
        let lib = library(&state.db, "lib1", &root);
        scan(&state, &lib);

        // a mount point with nothing mounted: the folder exists but shows no entries,
        // or only hidden ones that scans ignore anyway
        std::fs::remove_dir_all(root.join("Series A")).unwrap();
        write_file(&root, ".DS_Store", b"");
        let err = scan_root_folder(&state, &lib, false).unwrap_err();
        assert!(matches!(
            &err,
            ScanRootError::Scan(ScanError::DirectoryNotFound(path)) if path.ends_with("(no visible entries)")
        ));

        let lib_after = LibraryDao::new(state.db.clone())
            .find_by_id("lib1")
            .unwrap()
            .unwrap();
        assert!(lib_after.unavailable_date.is_some());
        assert!(all_series(&state).iter().all(|s| s.deleted_date.is_none()));
        assert!(all_books(&state).iter().all(|b| b.deleted_date.is_none()));
    }

    #[test]
    fn new_library_on_an_empty_folder_stays_available() {
        let state = test_state();
        let tmp = tempfile::tempdir().unwrap();
        let root = scan_root(&tmp);
        write_file(&root, ".DS_Store", b"");
        let lib = library(&state.db, "lib1", &root);

        // nothing to trash yet, so an empty folder is just an empty library
        scan_root_folder(&state, &lib, false).unwrap();
        let lib_after = LibraryDao::new(state.db.clone())
            .find_by_id("lib1")
            .unwrap()
            .unwrap();
        assert!(lib_after.unavailable_date.is_none());
    }

    #[test]
    fn oneshot_directory_creates_oneshot_series_per_book() {
        let state = test_state();
        let tmp = tempfile::tempdir().unwrap();
        let root = scan_root(&tmp);
        write_file(&root.join("oneshots"), "story-a.cbz", b"aaa");
        write_file(&root.join("oneshots"), "story-b.cbz", b"bbb");
        library(&state.db, "lib1", &root);
        state
            .db
            .rw()
            .unwrap()
            .execute(
                "UPDATE LIBRARY SET ONESHOTS_DIRECTORY = 'oneshots' WHERE ID = 'lib1'",
                [],
            )
            .unwrap();
        let lib = LibraryDao::new(state.db.clone())
            .find_by_id("lib1")
            .unwrap()
            .unwrap();

        scan(&state, &lib);

        let series = all_series(&state);
        assert_eq!(series.len(), 2);
        assert!(series.iter().all(|s| s.oneshot));
        let names: Vec<&str> = series.iter().map(|s| s.name.as_str()).collect();
        assert!(names.contains(&"story-a"));
        assert!(names.contains(&"story-b"));
        // books are oneshot too
        assert!(all_books(&state).iter().all(|b| b.oneshot));
    }

    #[test]
    fn scan_force_modified_time_takes_max_of_dir_and_books() {
        let state = test_state();
        let tmp = tempfile::tempdir().unwrap();
        let root = scan_root(&tmp);
        let book = write_file(&root.join("s1"), "v01.cbz", b"one");
        library(&state.db, "lib1", &root);
        state
            .db
            .rw()
            .unwrap()
            .execute(
                "UPDATE LIBRARY SET SCAN_FORCE_MODIFIED_TIME = 1 WHERE ID = 'lib1'",
                [],
            )
            .unwrap();
        let lib = LibraryDao::new(state.db.clone())
            .find_by_id("lib1")
            .unwrap()
            .unwrap();

        // make the book clearly newer than its parent directory
        let later = std::time::SystemTime::now() + std::time::Duration::from_secs(3600);
        std::fs::File::open(&book)
            .unwrap()
            .set_modified(later)
            .unwrap();
        let book_mtime_millis = later
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis();

        scan(&state, &lib);

        let series = all_series(&state).into_iter().next().unwrap();
        let series_millis = (series.file_last_modified.unix_timestamp_nanos() / 1_000_000) as u128;
        assert_eq!(series_millis, book_mtime_millis);
    }
}
