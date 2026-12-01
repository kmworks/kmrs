//! User-owned EPUB bookmarks in kmrs.sqlite.
use crate::{pool::Database, Result};
use komga_core::{
    dto::bookmark::{EpubBookmark, EpubBookmarkLocation},
    time_codec,
};
use rusqlite::{params, Connection, OptionalExtension, Row, TransactionBehavior};

pub struct BookmarkDao {
    db: Database,
}

#[derive(Debug)]
pub enum BookmarkSave {
    Added(EpubBookmark),
    Changed(EpubBookmark),
    Unchanged(EpubBookmark),
}

#[derive(Debug)]
pub enum BookmarkDelete {
    Deleted(time::OffsetDateTime),
    Missing,
}

/// Wall-clock reads can tie within one clock tick or step backwards; clients use
/// `modifiedAt` to discard stale events, so each accepted change must advance it.
/// One millisecond stays observable to clients that parse timestamps at millisecond precision.
fn next_modified_at(
    now: time::OffsetDateTime,
    previous: Option<time::OffsetDateTime>,
) -> time::OffsetDateTime {
    match previous {
        Some(previous) if now <= previous => previous + time::Duration::milliseconds(1),
        _ => now,
    }
}

fn read_row(book_id: &str, row: &Row<'_>) -> rusqlite::Result<EpubBookmark> {
    let id = row.get::<_, String>(0)?;
    let location = row.get::<_, String>(1)?;
    let location = serde_json::from_str::<EpubBookmarkLocation>(&location).map_err(|error| {
        rusqlite::Error::FromSqlConversionFailure(1, rusqlite::types::Type::Text, Box::new(error))
    })?;
    Ok(EpubBookmark {
        id,
        book_id: book_id.into(),
        modified_at: super::get_datetime(row, 2)?,
        location,
    })
}

impl BookmarkDao {
    pub fn new(db: Database) -> Self {
        Self { db }
    }

    pub fn list(&self, user_id: &str, book_id: &str) -> Result<Vec<EpubBookmark>> {
        let conn = self.db.ro()?;
        let mut stmt = conn.prepare(
            "SELECT ID, LOCATION, MODIFIED_AT FROM EPUB_BOOKMARK WHERE USER_ID = ? AND BOOK_ID = ?",
        )?;
        let rows = stmt.query_map([user_id, book_id], |row| read_row(book_id, row))?;
        let mut bookmarks = Vec::new();
        for row in rows {
            bookmarks.push(row?);
        }
        bookmarks.sort_by(|a, b| {
            a.location
                .chapter_index
                .cmp(&b.location.chapter_index)
                .then_with(|| {
                    a.location
                        .chapter_fraction
                        .total_cmp(&b.location.chapter_fraction)
                })
                .then_with(|| a.id.cmp(&b.id))
        });
        Ok(bookmarks)
    }

    /// Saves a client location with a server timestamp. Repeating an identical write
    /// returns the existing bookmark unchanged so retries do not emit duplicate events.
    pub fn save(
        &self,
        user_id: &str,
        book_id: &str,
        id: &str,
        location: &EpubBookmarkLocation,
    ) -> Result<BookmarkSave> {
        let mut conn = self.db.rw()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let existing = Self::find_on(&tx, user_id, book_id, id)?;
        if let Some(existing) = &existing {
            if &existing.location == location {
                return Ok(BookmarkSave::Unchanged(existing.clone()));
            }
        }

        let modified_at = next_modified_at(
            time_codec::now_utc(),
            existing.as_ref().map(|bookmark| bookmark.modified_at),
        );
        let location_json = serde_json::to_string(location).map_err(std::io::Error::other)?;
        tx.execute(
            "INSERT INTO EPUB_BOOKMARK (USER_ID, BOOK_ID, ID, LOCATION, MODIFIED_AT) \
             VALUES (?, ?, ?, ?, ?) \
             ON CONFLICT (USER_ID, BOOK_ID, ID) DO UPDATE SET \
             LOCATION = excluded.LOCATION, MODIFIED_AT = excluded.MODIFIED_AT",
            params![
                user_id,
                book_id,
                id,
                location_json,
                time_codec::format_datetime(modified_at),
            ],
        )?;
        let bookmark = EpubBookmark {
            id: id.into(),
            book_id: book_id.into(),
            modified_at,
            location: location.clone(),
        };
        tx.commit()?;
        Ok(if existing.is_none() {
            BookmarkSave::Added(bookmark)
        } else {
            BookmarkSave::Changed(bookmark)
        })
    }

    pub fn delete(&self, user_id: &str, book_id: &str, id: &str) -> Result<BookmarkDelete> {
        let conn = self.db.rw()?;
        let deleted_at = conn
            .query_row(
                "DELETE FROM EPUB_BOOKMARK WHERE USER_ID = ? AND BOOK_ID = ? AND ID = ? \
                 RETURNING MODIFIED_AT",
                [user_id, book_id, id],
                |row| super::get_datetime(row, 0),
            )
            .optional()?;
        let Some(deleted_at) = deleted_at else {
            return Ok(BookmarkDelete::Missing);
        };
        Ok(BookmarkDelete::Deleted(next_modified_at(
            time_codec::now_utc(),
            Some(deleted_at),
        )))
    }

    fn find_on(
        conn: &Connection,
        user_id: &str,
        book_id: &str,
        id: &str,
    ) -> Result<Option<EpubBookmark>> {
        conn.query_row(
            "SELECT ID, LOCATION, MODIFIED_AT FROM EPUB_BOOKMARK \
             WHERE USER_ID = ? AND BOOK_ID = ? AND ID = ?",
            [user_id, book_id, id],
            |row| read_row(book_id, row),
        )
        .optional()
        .map_err(Into::into)
    }

    /// Preserve the source until the caller has successfully deleted the old book.
    /// A retry must not overwrite a bookmark already edited on the replacement book.
    pub fn copy_to_book(&self, source_id: &str, target_id: &str) -> Result<()> {
        self.db.rw()?.execute(
            "INSERT INTO EPUB_BOOKMARK (USER_ID, BOOK_ID, ID, LOCATION, MODIFIED_AT) \
             SELECT USER_ID, ?, ID, LOCATION, MODIFIED_AT FROM EPUB_BOOKMARK WHERE BOOK_ID = ? \
             ON CONFLICT (USER_ID, BOOK_ID, ID) DO NOTHING",
            [target_id, source_id],
        )?;
        Ok(())
    }

    pub fn delete_by_user(&self, user_id: &str) -> Result<()> {
        self.db
            .rw()?
            .execute("DELETE FROM EPUB_BOOKMARK WHERE USER_ID = ?", [user_id])?;
        Ok(())
    }

    pub fn delete_by_books(&self, book_ids: &[String]) -> Result<()> {
        let mut conn = self.db.rw()?;
        let tx = conn.transaction()?;
        for id in book_ids {
            tx.execute("DELETE FROM EPUB_BOOKMARK WHERE BOOK_ID = ?", [id])?;
        }
        tx.commit()?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Migrator, Placeholders};

    fn test_dao() -> BookmarkDao {
        let db = Database::open_in_memory(false).unwrap();
        Migrator::new(&crate::kmrs_migrations(), Placeholders::default())
            .migrate(&db.rw().unwrap())
            .unwrap();
        BookmarkDao::new(db)
    }

    fn location(chapter_index: i32) -> EpubBookmarkLocation {
        EpubBookmarkLocation {
            chapter_index,
            chapter_href: "chapter.xhtml".into(),
            chapter_fraction: 0.5,
            total_progression: 0.5,
            chapter_title: None,
            created_at: time::OffsetDateTime::UNIX_EPOCH,
        }
    }

    fn saved(result: BookmarkSave) -> EpubBookmark {
        match result {
            BookmarkSave::Added(bookmark)
            | BookmarkSave::Changed(bookmark)
            | BookmarkSave::Unchanged(bookmark) => bookmark,
        }
    }

    #[test]
    fn copying_bookmarks_preserves_owners_and_target_edits_on_retry() {
        let dao = test_dao();
        for user in ["a", "b"] {
            saved(dao.save(user, "source", "id", &location(0)).unwrap());
        }
        dao.copy_to_book("source", "target").unwrap();
        for user in ["a", "b"] {
            assert_eq!(dao.list(user, "source").unwrap().len(), 1);
            assert_eq!(dao.list(user, "target").unwrap().len(), 1);
        }

        let mut edited = location(0);
        edited.chapter_title = Some("Edited".into());
        saved(dao.save("a", "target", "id", &edited).unwrap());
        dao.copy_to_book("source", "target").unwrap();
        dao.delete_by_books(&["source".into()]).unwrap();
        assert_eq!(
            dao.list("a", "target").unwrap()[0]
                .location
                .chapter_title
                .as_deref(),
            Some("Edited")
        );
        assert!(dao.list("b", "target").unwrap()[0]
            .location
            .chapter_title
            .is_none());
    }

    #[test]
    fn bookmarks_sort_replace_and_cleanup_by_owner_or_book() {
        let dao = test_dao();
        saved(dao.save("a", "book", "first", &location(2)).unwrap());
        saved(dao.save("b", "book", "first", &location(2)).unwrap());
        saved(dao.save("a", "book", "second", &location(1)).unwrap());
        assert_eq!(
            dao.list("a", "book")
                .unwrap()
                .iter()
                .map(|b| b.id.as_str())
                .collect::<Vec<_>>(),
            ["second", "first"]
        );

        let mut edited = location(2);
        edited.chapter_title = Some("Updated".into());
        saved(dao.save("a", "book", "first", &edited).unwrap());
        let saved_rows = dao.list("a", "book").unwrap();
        assert_eq!(saved_rows.len(), 2);
        assert_eq!(
            saved_rows[1].location.chapter_title.as_deref(),
            Some("Updated")
        );
        dao.delete_by_user("a").unwrap();
        assert!(dao.list("a", "book").unwrap().is_empty());
        assert_eq!(dao.list("b", "book").unwrap().len(), 1);
        saved(dao.save("b", "other", "first", &location(2)).unwrap());
        dao.delete_by_books(&["book".into()]).unwrap();
        assert!(dao.list("b", "book").unwrap().is_empty());
        assert_eq!(dao.list("b", "other").unwrap().len(), 1);
    }

    #[test]
    fn modified_at_advances_past_stored_timestamp_on_update() {
        let dao = test_dao();
        saved(dao.save("a", "book", "id", &location(0)).unwrap());
        let ahead = time_codec::now_utc() + time::Duration::hours(1);
        dao.db
            .rw()
            .unwrap()
            .execute(
                "UPDATE EPUB_BOOKMARK SET MODIFIED_AT = ? WHERE USER_ID = 'a' AND BOOK_ID = 'book' AND ID = 'id'",
                [time_codec::format_datetime(ahead)],
            )
            .unwrap();

        let updated = saved(dao.save("a", "book", "id", &location(1)).unwrap());
        assert!(updated.modified_at > ahead);
    }

    #[test]
    fn modified_timestamps_idempotency_and_delete() {
        let dao = test_dao();
        let first = saved(dao.save("a", "book", "id", &location(0)).unwrap());
        assert!(first.modified_at > time::OffsetDateTime::UNIX_EPOCH);
        assert!(matches!(
            dao.save("a", "book", "id", &location(0)).unwrap(),
            BookmarkSave::Unchanged(bookmark) if bookmark.modified_at == first.modified_at
        ));

        let updated = saved(dao.save("a", "book", "id", &location(1)).unwrap());
        assert!(updated.modified_at > first.modified_at);
        assert_eq!(updated.location.chapter_index, 1);
        assert!(matches!(
            dao.delete("b", "book", "id").unwrap(),
            BookmarkDelete::Missing
        ));
        assert!(matches!(
            dao.delete("a", "book", "id").unwrap(),
            BookmarkDelete::Deleted(at) if at > updated.modified_at
        ));
        assert!(dao.list("a", "book").unwrap().is_empty());
        assert!(matches!(
            dao.delete("a", "book", "id").unwrap(),
            BookmarkDelete::Missing
        ));
        assert!(matches!(
            dao.save("a", "book", "id", &location(2)).unwrap(),
            BookmarkSave::Added(_)
        ));
    }
}
