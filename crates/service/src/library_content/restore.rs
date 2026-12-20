//! Matching of new series and books against trashed ones, to carry their state over a move or rename.

use super::{book_path, ScanRootResult};
use crate::state::AppState;
use kmrs_core::model::book::{Book, BookMetadata};
use kmrs_core::model::media::Media;
use kmrs_core::model::series::{Series, SeriesMetadata};
use kmrs_core::model::thumbnail::{ThumbnailBook, ThumbnailSeries, ThumbnailType};
use kmrs_core::task::{BookMetadataPatchCapability, DEFAULT_PRIORITY};
use kmrs_db::dao::book::{BookDao, BookMetadataDao};
use kmrs_db::dao::collection::CollectionDao;
use kmrs_db::dao::media::MediaDao;
use kmrs_db::dao::read_progress::ReadProgressDao;
use kmrs_db::dao::readlist::ReadListDao;
use kmrs_db::dao::series::{SeriesDao, SeriesMetadataDao};
use kmrs_db::dao::thumbnail::{ThumbnailBookDao, ThumbnailSeriesDao};
use kmrs_media::hash::compute_hash;
use std::collections::BTreeSet;

/// A moved/renamed series is matched against soft-deleted series by book count and by every
/// book's size and hash; on a match, metadata, user thumbnails, and collection memberships
/// are transferred, and books go through `try_restore_books`. Unlike Java, a customized
/// (≠ series name) or locked title/titleSort is restored instead of the directory-derived
/// one; a value that still echoes the old directory name follows the new one, and the
/// queued series metadata refresh may overwrite unlocked fields afterwards.
pub(super) fn try_restore_series(
    state: &AppState,
    new_series: &Series,
    new_books: &[Book],
) -> ScanRootResult<()> {
    let book_sizes: BTreeSet<i64> = new_books.iter().map(|b| b.file_size).collect();
    let book_dao = BookDao::new(state.db.clone());
    let series_dao = SeriesDao::new(state.db.clone());
    let deleted = series_dao.find_all_by_condition(
        Some(&kmrs_core::search::SearchConditionSeries::Deleted {
            deleted: kmrs_core::search::BooleanOp::IsTrue,
        }),
        &kmrs_core::search::SearchContext::default(),
    )?;
    let mut candidates = vec![];
    for deleted_candidate in deleted {
        let deleted_books = book_dao.find_by_series_id(&deleted_candidate.id)?;
        let deleted_sizes: BTreeSet<i64> = deleted_books.iter().map(|b| b.file_size).collect();
        if new_books.len() == deleted_books.len()
            && book_sizes.is_superset(&deleted_sizes)
            && deleted_sizes.is_superset(&book_sizes)
            && deleted_books.iter().all(|b| !b.file_hash.is_empty())
        {
            candidates.push((deleted_candidate, deleted_books));
        }
    }
    if candidates.is_empty() {
        return Ok(());
    }

    // hash the new books so they can be matched against the deleted ones
    let mut new_books_with_hash = vec![];
    for book in new_books {
        let mut stored = book_dao
            .find_by_id(&book.id)?
            .expect("new book was just inserted");
        stored.file_hash = compute_hash(&book_path(book))?;
        book_dao.update(&stored)?;
        new_books_with_hash.push(stored);
    }
    let new_hashes: BTreeSet<&str> = new_books_with_hash
        .iter()
        .map(|b| b.file_hash.as_str())
        .collect();
    let found = candidates.into_iter().find(|(_, books)| {
        let deleted_hashes: BTreeSet<&str> = books.iter().map(|b| b.file_hash.as_str()).collect();
        deleted_hashes.is_superset(&new_hashes) && new_hashes.is_superset(&deleted_hashes)
    });
    let Some((deleted_series, _)) = found else {
        return Ok(());
    };

    let metadata_dao = SeriesMetadataDao::new(state.db.clone());
    let deleted_metadata = metadata_dao
        .find_by_id(&deleted_series.id)?
        .expect("deleted series has metadata");
    let new_metadata = metadata_dao
        .find_by_id(&new_series.id)?
        .expect("new series has metadata");
    metadata_dao.update(&SeriesMetadata {
        series_id: new_series.id.clone(),
        title: if deleted_metadata.title_lock
            || deleted_metadata.title != deleted_series.name.trim()
        {
            deleted_metadata.title.clone()
        } else {
            new_metadata.title.clone()
        },
        title_sort: if deleted_metadata.title_sort_lock
            || deleted_metadata.title_sort != deleted_series.name.trim()
        {
            deleted_metadata.title_sort.clone()
        } else {
            new_metadata.title_sort.clone()
        },
        ..deleted_metadata
    })?;

    // move user uploaded thumbnails
    let thumbnail_dao = ThumbnailSeriesDao::new(state.db.clone());
    for thumbnail in thumbnail_dao
        .find_all_by_series_id_and_type(&deleted_series.id, ThumbnailType::UserUploaded)?
    {
        thumbnail_dao.update(&ThumbnailSeries {
            series_id: new_series.id.clone(),
            ..thumbnail
        })?;
    }

    // replace the deleted series in collections
    let collection_dao = CollectionDao::new(state.db.clone());
    for mut collection in collection_dao.find_all_containing_series_id(&deleted_series.id)? {
        collection.series_ids = collection
            .series_ids
            .iter()
            .map(|id| {
                if id == &deleted_series.id {
                    new_series.id.clone()
                } else {
                    id.clone()
                }
            })
            .collect();
        collection_dao.update(&collection)?;
    }

    try_restore_books(state, &new_books_with_hash)?;

    crate::series::delete_many(state, std::slice::from_ref(&deleted_series))?;
    Ok(())
}

/// A moved/renamed book is matched against soft-deleted books by size, then hash; on a match,
/// media, thumbnails, metadata, read progress, and readlist memberships are transferred, and
/// the deleted book is removed. Unlike Java, a customized (≠ file name) or locked title is
/// restored instead of the file-name-derived one; a title that still echoes the old file
/// name follows the new one, and a Title-capable refresh is still queued for unlocked titles.
pub(super) fn try_restore_books(state: &AppState, new_books: &[Book]) -> ScanRootResult<()> {
    let book_dao = BookDao::new(state.db.clone());
    for book_to_add in new_books {
        let deleted_candidates: Vec<Book> = book_dao
            .find_all_deleted_by_file_size(book_to_add.file_size)?
            .into_iter()
            .filter(|b| !b.file_hash.is_empty())
            .collect();
        if deleted_candidates.is_empty() {
            continue;
        }

        // if the book has no hash, compute it and store it
        let book_with_hash = if !book_to_add.file_hash.is_empty() {
            book_to_add.clone()
        } else {
            let mut stored = book_dao
                .find_by_id(&book_to_add.id)?
                .expect("new book was just inserted");
            stored.file_hash = compute_hash(&book_path(book_to_add))?;
            book_dao.update(&stored)?;
            stored
        };

        let Some(matched) = deleted_candidates
            .into_iter()
            .find(|b| b.file_hash == book_with_hash.file_hash)
        else {
            continue;
        };

        // copy koreader hash: same content means same KOReader sync identity
        book_dao.update(&Book {
            file_hash_koreader: matched.file_hash_koreader.clone(),
            ..book_with_hash.clone()
        })?;

        // copy media
        let media_dao = MediaDao::new(state.db.clone());
        if let Some(media) = media_dao.find_by_id(&matched.id)? {
            media_dao.update(&Media {
                book_id: book_to_add.id.clone(),
                ..media
            })?;
        }

        // move generated and user uploaded thumbnails
        let thumbnail_dao = ThumbnailBookDao::new(state.db.clone());
        for type_ in [ThumbnailType::Generated, ThumbnailType::UserUploaded] {
            for thumbnail in thumbnail_dao.find_all_by_book_id_and_type(&matched.id, type_)? {
                thumbnail_dao.update(&ThumbnailBook {
                    book_id: book_to_add.id.clone(),
                    ..thumbnail
                })?;
            }
        }

        let metadata_dao = BookMetadataDao::new(state.db.clone());
        let deleted_metadata = metadata_dao
            .find_by_id(&matched.id)?
            .expect("deleted book has metadata");
        let new_metadata = metadata_dao
            .find_by_id(&book_to_add.id)?
            .expect("new book has metadata");
        metadata_dao.update(&BookMetadata {
            book_id: book_to_add.id.clone(),
            title: if deleted_metadata.title_lock || deleted_metadata.title != matched.name.trim() {
                deleted_metadata.title.clone()
            } else {
                new_metadata.title.clone()
            },
            ..deleted_metadata
        })?;
        if !deleted_metadata.title_lock {
            state.task_emitter.refresh_book_metadata(
                book_to_add,
                [BookMetadataPatchCapability::Title].into_iter().collect(),
                DEFAULT_PRIORITY,
            )?;
        }

        // copy read progress
        let progress_dao = ReadProgressDao::new(state.db.clone());
        let progresses: Vec<kmrs_core::model::read_progress::ReadProgress> = progress_dao
            .find_by_book(&matched.id)?
            .into_iter()
            .map(|p| kmrs_core::model::read_progress::ReadProgress {
                book_id: book_to_add.id.clone(),
                ..p
            })
            .collect();
        progress_dao.save_many(&progresses)?;
        kmrs_db::dao::bookmark::BookmarkDao::new(state.kmrs_db.clone())
            .copy_to_book(&matched.id, &book_to_add.id)?;

        // replace the deleted book in read lists
        let readlist_dao = ReadListDao::new(state.db.clone());
        for mut readlist in readlist_dao.find_all_containing_book_id(&matched.id)? {
            readlist.book_ids = readlist
                .book_ids
                .values()
                .enumerate()
                .map(|(index, id)| {
                    (
                        index as i32,
                        if id == &matched.id {
                            book_to_add.id.clone()
                        } else {
                            id.clone()
                        },
                    )
                })
                .collect();
            readlist_dao.update(&readlist)?;
        }

        crate::book::delete_one(state, &matched)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library_content::test_fixtures::{
        all_books, all_series, history_events, library, scan, scan_root, write_file,
    };
    use crate::series::tests::{seed_user, test_state};
    use kmrs_core::model::history::HistoricalEventType;
    use kmrs_core::model::media::MediaStatus;
    use kmrs_core::time_codec;

    #[test]
    fn moved_book_is_restored_by_hash() {
        let state = test_state();
        let tmp = tempfile::tempdir().unwrap();
        let root = scan_root(&tmp);
        // a non-book file keeps the root from looking like an empty mount point
        write_file(&root, "notes.txt", b"");
        write_file(&root.join("s1"), "v01.cbz", b"content-bytes");
        write_file(&root.join("s1"), "v02.cbz", b"other-content");
        let lib = library(&state.db, "lib1", &root);
        let user = seed_user(&state.db, "a@b.c");
        scan(&state, &lib);

        // hash the books (HashBook is a later task; set it directly)
        let books = all_books(&state);
        let book = books.iter().find(|b| b.name == "v01").unwrap();
        for b in &books {
            let hash = compute_hash(std::path::Path::new(&kmrs_core::dto::url_to_file_path(
                &b.url,
            )))
            .unwrap();
            state
                .db
                .rw()
                .unwrap()
                .execute(
                    "UPDATE BOOK SET FILE_HASH = ? WHERE ID = ?",
                    rusqlite::params![hash, b.id],
                )
                .unwrap();
        }
        // v01 gets a customized (unlocked) title, v02 keeps the default file-name echo
        let metadata_dao = BookMetadataDao::new(state.db.clone());
        let mut metadata = metadata_dao.find_by_id(&book.id).unwrap().unwrap();
        metadata.title = "自定义标题".into();
        metadata_dao.update(&metadata).unwrap();
        // give v01 READY media with a page, read progress, and a readlist
        let media_dao = MediaDao::new(state.db.clone());
        let mut media = media_dao.find_by_id(&book.id).unwrap().unwrap();
        media.status = MediaStatus::Ready;
        media.page_count = 42;
        media_dao.update(&media).unwrap();
        let progress_dao = ReadProgressDao::new(state.db.clone());
        progress_dao
            .insert_or_update(&kmrs_core::model::read_progress::ReadProgress {
                book_id: book.id.clone(),
                user_id: user.id.clone(),
                page: 42,
                completed: true,
                read_date: time_codec::now_utc(),
                device_id: String::new(),
                device_name: String::new(),
                locator: None,
                created_date: time_codec::now_utc(),
                last_modified_date: time_codec::now_utc(),
            })
            .unwrap();
        let readlist_dao = ReadListDao::new(state.db.clone());
        let readlist_id = readlist_dao
            .insert(&kmrs_core::model::readlist::ReadList {
                id: String::new(),
                name: "rl".into(),
                summary: String::new(),
                ordered: false,
                book_ids: [(0, book.id.clone())].into_iter().collect(),
                filtered: false,
                created_date: time_codec::now_utc(),
                last_modified_date: time_codec::now_utc(),
            })
            .unwrap();

        let bookmarks = kmrs_db::dao::bookmark::BookmarkDao::new(state.kmrs_db.clone());
        let location = kmrs_core::dto::bookmark::EpubBookmarkLocation {
            chapter_index: 0,
            chapter_href: "chapter.xhtml".into(),
            chapter_fraction: 0.5,
            total_progression: 0.5,
            chapter_title: None,
            created_at: time_codec::now_utc(),
        };
        bookmarks
            .save(
                &user.id,
                &book.id,
                "550e8400-e29b-41d4-a716-446655440000",
                &location,
            )
            .unwrap();
        // the book "moves": old dir removed, same content elsewhere
        std::fs::remove_dir_all(root.join("s1")).unwrap();
        scan(&state, &lib);
        assert!(BookDao::new(state.db.clone())
            .find_by_id(&book.id)
            .unwrap()
            .unwrap()
            .deleted_date
            .is_some());

        write_file(&root.join("s2"), "v01-renamed.cbz", b"content-bytes");
        write_file(&root.join("s2"), "v02-renamed.cbz", b"other-content");
        scan(&state, &lib);

        let alive: Vec<Book> = all_books(&state)
            .into_iter()
            .filter(|b| b.deleted_date.is_none())
            .collect();
        assert_eq!(alive.len(), 2);
        let restored = alive.iter().find(|b| b.name == "v01-renamed").unwrap();
        assert_eq!(restored.name, "v01-renamed");
        let saved = bookmarks.list(&user.id, &restored.id).unwrap();
        assert_eq!(saved.len(), 1);
        assert_eq!(saved[0].id, "550e8400-e29b-41d4-a716-446655440000");
        assert_eq!(
            serde_json::to_value(&saved[0].location).unwrap(),
            serde_json::to_value(&location).unwrap()
        );
        assert!(bookmarks.list(&user.id, &book.id).unwrap().is_empty());

        // a customized title is restored from the deleted book
        let restored_metadata = BookMetadataDao::new(state.db.clone())
            .find_by_id(&restored.id)
            .unwrap()
            .unwrap();
        assert_eq!(restored_metadata.title, "自定义标题");
        // a default title that only echoed the old file name follows the new file name
        let restored2 = alive.iter().find(|b| b.name == "v02-renamed").unwrap();
        let restored2_metadata = metadata_dao.find_by_id(&restored2.id).unwrap().unwrap();
        assert_eq!(restored2_metadata.title, "v02-renamed");
        // media copied
        let media = media_dao.find_by_id(&restored.id).unwrap().unwrap();
        assert_eq!(media.status, MediaStatus::Ready);
        assert_eq!(media.page_count, 42);
        // progress copied
        let progress = progress_dao
            .find_by_book_and_user(&restored.id, &user.id)
            .unwrap()
            .unwrap();
        assert!(progress.completed);
        assert_eq!(progress.page, 42);
        // readlist now points at the restored book
        let readlist = readlist_dao.find_by_id(&readlist_id).unwrap().unwrap();
        assert_eq!(
            readlist.book_ids.values().collect::<Vec<_>>(),
            vec![&restored.id]
        );
        // the deleted book is gone for good
        assert!(BookDao::new(state.db.clone())
            .find_by_id(&book.id)
            .unwrap()
            .is_none());

        // the scan trashed the old row (via its series), but the restore's hard delete must not
        // be reported as a purge
        let events = history_events(&state);
        assert!(events
            .iter()
            .any(|e| e.type_ == HistoricalEventType::BookTrashed
                && e.book_id.as_deref() == Some(book.id.as_str())));
        assert!(!events
            .iter()
            .any(|e| e.type_ == HistoricalEventType::BookPurged));
    }

    /// A moved/renamed book matched against a soft-deleted row inherits its KOReader hash:
    /// same content means same KOReader identity, no re-hash needed.
    #[test]
    fn restored_book_keeps_koreader_hash() {
        let state = test_state();
        let tmp = tempfile::tempdir().unwrap();
        let root = scan_root(&tmp);
        // a non-book file keeps the root from looking like an empty mount point
        write_file(&root, "notes.txt", b"");
        write_file(&root.join("s1"), "v01.cbz", b"content-bytes");
        let lib = library(&state.db, "lib1", &root);
        scan(&state, &lib);

        let book = all_books(&state).into_iter().next().unwrap();
        let hash = compute_hash(std::path::Path::new(&kmrs_core::dto::url_to_file_path(
            &book.url,
        )))
        .unwrap();
        state
            .db
            .rw()
            .unwrap()
            .execute(
                "UPDATE BOOK SET FILE_HASH = ?, FILE_HASH_KOREADER = ? WHERE ID = ?",
                rusqlite::params![hash, "koreader-hash-from-deleted", book.id],
            )
            .unwrap();

        std::fs::remove_dir_all(root.join("s1")).unwrap();
        scan(&state, &lib);
        write_file(&root.join("s2"), "v01-renamed.cbz", b"content-bytes");
        scan(&state, &lib);

        let restored = all_books(&state)
            .into_iter()
            .find(|b| b.name == "v01-renamed")
            .unwrap();
        assert_eq!(restored.file_hash, hash);
        assert_eq!(
            restored.file_hash_koreader, "koreader-hash-from-deleted",
            "restored book must inherit the KOReader hash of the matched deleted book"
        );
    }

    #[test]
    fn moved_series_is_restored_with_locked_metadata_and_collections() {
        let state = test_state();
        let tmp = tempfile::tempdir().unwrap();
        let root = scan_root(&tmp);
        // a non-book file keeps the root from looking like an empty mount point
        write_file(&root, "notes.txt", b"");
        write_file(&root.join("s1"), "v01.cbz", b"aaa");
        write_file(&root.join("s1"), "v02.cbz", b"bbbb");
        // a second series keeps default metadata, to pin the follow-new-name branch
        write_file(&root.join("t1"), "v01.cbz", b"ccc");
        let lib = library(&state.db, "lib1", &root);
        scan(&state, &lib);

        let seeded = all_series(&state);
        let s1 = seeded.iter().find(|s| s.name == "s1").unwrap();
        let t1 = seeded.iter().find(|s| s.name == "t1").unwrap();
        // lock a custom title, and set a customized (unlocked) titleSort
        let metadata_dao = SeriesMetadataDao::new(state.db.clone());
        let mut metadata = metadata_dao.find_by_id(&s1.id).unwrap().unwrap();
        metadata.title = "Custom Title".into();
        metadata.title_lock = true;
        metadata.title_sort = "Custom Sort".into();
        metadata_dao.update(&metadata).unwrap();
        // hash the books and put the series in a collection
        for book in all_books(&state) {
            let hash = compute_hash(std::path::Path::new(&kmrs_core::dto::url_to_file_path(
                &book.url,
            )))
            .unwrap();
            state
                .db
                .rw()
                .unwrap()
                .execute(
                    "UPDATE BOOK SET FILE_HASH = ? WHERE ID = ?",
                    rusqlite::params![hash, book.id],
                )
                .unwrap();
        }
        let collection_dao = CollectionDao::new(state.db.clone());
        let collection_id = collection_dao
            .insert(&kmrs_core::model::collection::SeriesCollection {
                id: String::new(),
                name: "col".into(),
                ordered: false,
                series_ids: vec![s1.id.clone()],
                filtered: false,
                created_date: time_codec::now_utc(),
                last_modified_date: time_codec::now_utc(),
            })
            .unwrap();
        // give books READY media so restore has something to copy
        let media_dao = MediaDao::new(state.db.clone());
        for book in all_books(&state) {
            let mut media = media_dao.find_by_id(&book.id).unwrap().unwrap();
            media.status = MediaStatus::Ready;
            media_dao.update(&media).unwrap();
        }

        // both series "move" to new directories
        std::fs::remove_dir_all(root.join("s1")).unwrap();
        std::fs::remove_dir_all(root.join("t1")).unwrap();
        scan(&state, &lib);
        assert!(SeriesDao::new(state.db.clone())
            .find_by_id(&s1.id)
            .unwrap()
            .unwrap()
            .deleted_date
            .is_some());

        write_file(&root.join("s2"), "v01.cbz", b"aaa");
        write_file(&root.join("s2"), "v02.cbz", b"bbbb");
        write_file(&root.join("t2"), "v01.cbz", b"ccc");
        scan(&state, &lib);

        let alive: Vec<_> = all_series(&state)
            .into_iter()
            .filter(|s| s.deleted_date.is_none())
            .collect();
        assert_eq!(alive.len(), 2);
        let s2 = alive.iter().find(|s| s.name == "s2").unwrap();
        let t2 = alive.iter().find(|s| s.name == "t2").unwrap();
        // locked title wins over the directory name
        let metadata = metadata_dao.find_by_id(&s2.id).unwrap().unwrap();
        assert_eq!(metadata.title, "Custom Title");
        // customized (unlocked) titleSort is restored from the deleted series
        assert_eq!(metadata.title_sort, "Custom Sort");
        // collection points at the restored series
        let collection = collection_dao.find_by_id(&collection_id).unwrap().unwrap();
        assert_eq!(collection.series_ids, vec![s2.id.clone()]);
        // books have their READY media back
        for book in BookDao::new(state.db.clone())
            .find_by_series_id(&s2.id)
            .unwrap()
        {
            let media = media_dao.find_by_id(&book.id).unwrap().unwrap();
            assert_eq!(media.status, MediaStatus::Ready);
        }
        // the deleted series is gone for good
        assert!(SeriesDao::new(state.db.clone())
            .find_by_id(&s1.id)
            .unwrap()
            .is_none());

        // the default-metadata series was restored too (its deleted row is consumed),
        // and its echo values follow the new directory name
        let t2_metadata = metadata_dao.find_by_id(&t2.id).unwrap().unwrap();
        assert_eq!(t2_metadata.title, "t2");
        assert_eq!(t2_metadata.title_sort, "t2");
        assert!(SeriesDao::new(state.db.clone())
            .find_by_id(&t1.id)
            .unwrap()
            .is_none());
    }
}
