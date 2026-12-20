//! Previous/next book navigation within a series or a read list.

use super::query::select_from;
use super::row::{fetch_and_map, SELECT_CLAUSE};
use super::BookDtoDao;
use crate::error::Result;
use crate::search_sql::{
    content_restrictions_condition, id_in_or_no_condition, readlist_alias, RequiredJoin, SqlWhere,
};
use kmrs_core::dto::book::BookDto;
use kmrs_core::model::readlist::ReadList;
use kmrs_core::model::user::ContentRestrictions;
use rusqlite::types::Value;
use rusqlite::{params_from_iter, OptionalExtension};
use std::collections::BTreeSet;

/// "not read" for skip_read sibling navigation: unread or in progress, same as the
/// read_status IsNot Read search predicate
const NOT_READ: &str = "(READ_PROGRESS.COMPLETED IS NULL OR READ_PROGRESS.COMPLETED = 0)";

impl BookDtoDao {
    pub fn find_previous_in_series(&self, book_id: &str, user_id: &str) -> Result<Option<BookDto>> {
        self.find_sibling_series(book_id, user_id, false, false)
    }

    pub fn find_next_in_series(
        &self,
        book_id: &str,
        user_id: &str,
        skip_read: bool,
    ) -> Result<Option<BookDto>> {
        self.find_sibling_series(book_id, user_id, true, skip_read)
    }

    pub fn find_previous_in_readlist(
        &self,
        readlist: &ReadList,
        book_id: &str,
        user_id: &str,
        filter_library_ids: Option<&BTreeSet<String>>,
        restrictions: &ContentRestrictions,
    ) -> Result<Option<BookDto>> {
        self.find_sibling_readlist(
            readlist,
            book_id,
            user_id,
            filter_library_ids,
            restrictions,
            false,
            false,
        )
    }

    pub fn find_next_in_readlist(
        &self,
        readlist: &ReadList,
        book_id: &str,
        user_id: &str,
        filter_library_ids: Option<&BTreeSet<String>>,
        restrictions: &ContentRestrictions,
        skip_read: bool,
    ) -> Result<Option<BookDto>> {
        self.find_sibling_readlist(
            readlist,
            book_id,
            user_id,
            filter_library_ids,
            restrictions,
            true,
            skip_read,
        )
    }

    fn find_sibling_series(
        &self,
        book_id: &str,
        user_id: &str,
        next: bool,
        skip_read: bool,
    ) -> Result<Option<BookDto>> {
        let conn = self.db.ro()?;
        // Kotlin uses fetchOne()!! here: an unknown book id is an internal error (500), not a 404
        let (series_id, number_sort): (String, Option<f32>) = conn.query_row(
            "SELECT BOOK.SERIES_ID, BOOK_METADATA.NUMBER_SORT FROM BOOK \
             LEFT JOIN BOOK_METADATA ON (BOOK.ID = BOOK_METADATA.BOOK_ID) WHERE BOOK.ID = ?",
            [book_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        // jOOQ `.seek(null)` renders a comparison against NULL, which never matches
        let Some(number_sort) = number_sort else {
            return Ok(None);
        };
        let (cmp, dir) = if next { (">", "ASC") } else { ("<", "DESC") };
        let fetch = |extra_where: &str| -> Result<Option<BookDto>> {
            let (from, mut params) = select_from(user_id, &BTreeSet::new());
            // BOOK.ID breaks number_sort ties so navigation stays stable and matches On Deck ordering
            let sql = format!(
                "{SELECT_CLAUSE} {from} WHERE BOOK.SERIES_ID = ? \
                 AND (BOOK_METADATA.NUMBER_SORT {cmp} ? \
                      OR (BOOK_METADATA.NUMBER_SORT = ? AND BOOK.ID {cmp} ?)) \
                 {extra_where} \
                 ORDER BY BOOK_METADATA.NUMBER_SORT {dir}, BOOK.ID {dir} LIMIT 1"
            );
            params.push(Value::Text(series_id.clone()));
            params.push(Value::Real(number_sort as f64));
            params.push(Value::Real(number_sort as f64));
            params.push(Value::Text(book_id.to_string()));
            Ok(fetch_and_map(&conn, &sql, params)?.into_iter().next())
        };
        // all later books read: fall back to the plain next so re-reading still moves forward
        if skip_read {
            if let Some(dto) = fetch(&format!("AND {NOT_READ}"))? {
                return Ok(Some(dto));
            }
        }
        fetch("")
    }

    #[allow(clippy::too_many_arguments)]
    fn find_sibling_readlist(
        &self,
        readlist: &ReadList,
        book_id: &str,
        user_id: &str,
        filter_library_ids: Option<&BTreeSet<String>>,
        restrictions: &ContentRestrictions,
        next: bool,
        skip_read: bool,
    ) -> Result<Option<BookDto>> {
        let conn = self.db.ro()?;
        let library_vec: Option<Vec<String>> =
            filter_library_ids.map(|ids| ids.iter().cloned().collect());
        if readlist.ordered {
            let mut sql = String::from(
                "SELECT READLIST_BOOK.NUMBER FROM BOOK \
                 LEFT JOIN READLIST_BOOK ON (BOOK.ID = READLIST_BOOK.BOOK_ID) \
                 WHERE BOOK.ID = ? AND READLIST_BOOK.READLIST_ID = ?",
            );
            let mut params = vec![
                Value::Text(book_id.to_string()),
                Value::Text(readlist.id.clone()),
            ];
            if let Some(ids) = &library_vec {
                let w = id_in_or_no_condition("BOOK.LIBRARY_ID", Some(ids));
                sql.push_str(&format!(" AND {}", w.sql));
                params.extend(w.params);
            }
            let number: Option<Option<i32>> = conn
                .query_row(&sql, params_from_iter(params), |r| r.get(0))
                .optional()?;
            // jOOQ `.seek(null)` never matches
            let Some(Some(number)) = number else {
                return Ok(None);
            };

            let mut joins = BTreeSet::new();
            joins.insert(RequiredJoin::ReadList(readlist.id.clone()));
            let mut conditions = SqlWhere::no_condition();
            if restrictions.is_restricted() {
                conditions = conditions.and(content_restrictions_condition(restrictions));
            }
            if let Some(ids) = &library_vec {
                conditions = conditions.and(id_in_or_no_condition("BOOK.LIBRARY_ID", Some(ids)));
            }
            let alias = readlist_alias(&readlist.id);
            let (cmp, dir) = if next { (">", "ASC") } else { ("<", "DESC") };
            conditions = conditions.and(SqlWhere {
                sql: format!("{alias}.NUMBER {cmp} ?"),
                params: vec![Value::Integer(number as i64)],
                joins: BTreeSet::new(),
            });
            let fetch = |extra_where: &str| -> Result<Option<BookDto>> {
                let (from, mut params) = select_from(user_id, &joins);
                let mut sql = format!(
                    "{SELECT_CLAUSE} {from} WHERE {}{extra_where}",
                    conditions.sql
                );
                params.extend(conditions.params.iter().cloned());
                sql.push_str(&format!(" ORDER BY {alias}.NUMBER {dir} LIMIT 1"));
                Ok(fetch_and_map(&conn, &sql, params)?.into_iter().next())
            };
            // all later books read: fall back to the plain next so re-reading still moves forward
            if skip_read {
                if let Some(dto) = fetch(&format!(" AND {NOT_READ}"))? {
                    return Ok(Some(dto));
                }
            }
            fetch("")
        } else {
            // a seek by release date is impossible (null and non-unique values), so the whole
            // list is pulled and the sibling is located in memory, as in the Kotlin code
            let mut sql = String::from(
                "SELECT BOOK.ID, READ_PROGRESS.COMPLETED FROM BOOK \
                 LEFT JOIN READLIST_BOOK ON (BOOK.ID = READLIST_BOOK.BOOK_ID) \
                 LEFT JOIN READ_PROGRESS \
                   ON (BOOK.ID = READ_PROGRESS.BOOK_ID AND READ_PROGRESS.USER_ID = ?) \
                 LEFT JOIN BOOK_METADATA ON (BOOK.ID = BOOK_METADATA.BOOK_ID)",
            );
            if restrictions.is_restricted() {
                sql.push_str(
                    " LEFT JOIN SERIES_METADATA ON (BOOK.SERIES_ID = SERIES_METADATA.SERIES_ID)",
                );
            }
            let mut conditions = SqlWhere {
                sql: "READLIST_BOOK.READLIST_ID = ?".to_string(),
                params: vec![Value::Text(readlist.id.clone())],
                joins: BTreeSet::new(),
            };
            if restrictions.is_restricted() {
                conditions = conditions.and(content_restrictions_condition(restrictions));
            }
            if let Some(ids) = &library_vec {
                conditions = conditions.and(id_in_or_no_condition("BOOK.LIBRARY_ID", Some(ids)));
            }
            sql.push_str(&format!(
                " WHERE {} ORDER BY BOOK_METADATA.RELEASE_DATE",
                conditions.sql
            ));
            let mut params = vec![Value::Text(user_id.to_string())];
            params.extend(conditions.params);
            let mut stmt = conn.prepare(&sql)?;
            let books: Vec<(String, bool)> = stmt
                .query_map(params_from_iter(params), |r| {
                    Ok((r.get(0)?, r.get::<_, Option<bool>>(1)?.unwrap_or(false)))
                })?
                .collect::<std::result::Result<_, _>>()?;
            let Some(index) = books.iter().position(|(id, _)| id == book_id) else {
                return Ok(None);
            };
            let sibling = if next {
                let later = &books[index + 1..];
                // all later books read: fall back to the plain next so re-reading still moves forward
                if skip_read {
                    later
                        .iter()
                        .find(|(_, read)| !read)
                        .or_else(|| later.first())
                } else {
                    later.first()
                }
            } else {
                index.checked_sub(1).and_then(|i| books.get(i))
            };
            let Some((sibling_id, _)) = sibling else {
                return Ok(None);
            };

            let (from, mut params) = select_from(user_id, &BTreeSet::new());
            let mut conditions = SqlWhere {
                sql: "BOOK.ID = ?".to_string(),
                params: vec![Value::Text(sibling_id.clone())],
                joins: BTreeSet::new(),
            };
            if let Some(ids) = &library_vec {
                conditions = conditions.and(id_in_or_no_condition("BOOK.LIBRARY_ID", Some(ids)));
            }
            let sql = format!("{SELECT_CLAUSE} {from} WHERE {} LIMIT 1", conditions.sql);
            params.extend(conditions.params);
            Ok(fetch_and_map(&conn, &sql, params)?.into_iter().next())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::fixtures::*;
    use super::*;

    #[test]
    fn sibling_series_navigation() {
        let db = base_db();
        let d = dao(&db);
        assert_eq!(
            d.find_next_in_series("b1", "u1", false)
                .unwrap()
                .map(|b| b.id),
            Some("b2".to_string())
        );
        assert!(d.find_next_in_series("b3", "u1", false).unwrap().is_none());
        assert_eq!(
            d.find_previous_in_series("b3", "u1").unwrap().map(|b| b.id),
            Some("b2".to_string())
        );
        assert!(d.find_previous_in_series("b1", "u1").unwrap().is_none());
        // unknown book id is an internal error, mirroring Kotlin's fetchOne()!!
        assert!(d.find_next_in_series("nope", "u1", false).is_err());
    }

    #[test]
    fn sibling_series_skip_read() {
        let db = base_db();
        let d = dao(&db);
        // fixture: b1 completed, b2 in progress; in progress counts as not read
        assert_eq!(
            d.find_next_in_series("b1", "u1", true)
                .unwrap()
                .map(|b| b.id),
            Some("b2".to_string())
        );
        let conn = db.rw().unwrap();
        conn.execute(
            "UPDATE READ_PROGRESS SET COMPLETED = 1 WHERE BOOK_ID = 'b2'",
            [],
        )
        .unwrap();
        drop(conn);
        assert_eq!(
            d.find_next_in_series("b1", "u1", true)
                .unwrap()
                .map(|b| b.id),
            Some("b3".to_string())
        );
        // every later book read: falls back to the plain next
        let conn = db.rw().unwrap();
        insert_read_progress(&conn, "b3", "u1", 10, true);
        drop(conn);
        assert_eq!(
            d.find_next_in_series("b1", "u1", true)
                .unwrap()
                .map(|b| b.id),
            Some("b2".to_string())
        );
        // previous is unaffected by read state
        assert_eq!(
            d.find_previous_in_series("b3", "u1").unwrap().map(|b| b.id),
            Some("b2".to_string())
        );
    }

    #[test]
    fn sibling_series_navigation_breaks_number_sort_ties_by_book_id() {
        let db = base_db();
        let conn = db.rw().unwrap();
        insert_series(&conn, "s9", "l1", 4, false);
        insert_series_metadata(&conn, "s9", "Zeta", "P1", None);
        for (id, sort) in [("c1", 1.0), ("c2", 2.0), ("c3", 2.0), ("c4", 3.0)] {
            insert_book(
                &conn,
                id,
                "s9",
                "l1",
                100,
                &format!("hash-{id}"),
                false,
                false,
            );
            insert_media(&conn, id, "READY", "application/zip", 10);
            insert_book_metadata(&conn, id, id, sort, None);
        }
        drop(conn);

        let d = dao(&db);
        // c2 and c3 tie on number_sort: the smaller book id comes first in both directions
        assert_eq!(
            d.find_next_in_series("c2", "u1", false)
                .unwrap()
                .map(|b| b.id),
            Some("c3".to_string())
        );
        assert_eq!(
            d.find_previous_in_series("c3", "u1").unwrap().map(|b| b.id),
            Some("c2".to_string())
        );
        assert_eq!(
            d.find_next_in_series("c3", "u1", false)
                .unwrap()
                .map(|b| b.id),
            Some("c4".to_string())
        );
        assert_eq!(
            d.find_previous_in_series("c2", "u1").unwrap().map(|b| b.id),
            Some("c1".to_string())
        );
    }

    fn readlist(id: &str, ordered: bool) -> ReadList {
        ReadList {
            id: id.to_string(),
            name: id.to_string(),
            summary: String::new(),
            ordered,
            book_ids: Default::default(),
            filtered: false,
            created_date: kmrs_core::time_codec::now_utc(),
            last_modified_date: kmrs_core::time_codec::now_utc(),
        }
    }

    #[test]
    fn sibling_readlist_ordered_navigation() {
        let db = base_db();
        let d = dao(&db);
        let rl = readlist("rl1", true);
        let none = ContentRestrictions::default();
        assert_eq!(
            d.find_next_in_readlist(&rl, "b1", "u1", None, &none, false)
                .unwrap()
                .map(|b| b.id),
            Some("b3".to_string())
        );
        assert_eq!(
            d.find_next_in_readlist(&rl, "b3", "u1", None, &none, false)
                .unwrap()
                .map(|b| b.id),
            Some("b5".to_string())
        );
        assert!(d
            .find_next_in_readlist(&rl, "b5", "u1", None, &none, false)
            .unwrap()
            .is_none());
        assert_eq!(
            d.find_previous_in_readlist(&rl, "b5", "u1", None, &none)
                .unwrap()
                .map(|b| b.id),
            Some("b3".to_string())
        );
        assert!(d
            .find_previous_in_readlist(&rl, "b1", "u1", None, &none)
            .unwrap()
            .is_none());
    }

    #[test]
    fn sibling_readlist_ordered_with_library_filter_and_restrictions() {
        let db = base_db();
        let d = dao(&db);
        let rl = readlist("rl1", true);
        let none = ContentRestrictions::default();
        // b5 is in l1: filtering on l2 hides it
        assert!(d
            .find_next_in_readlist(&rl, "b3", "u1", Some(&set(&["l2"])), &none, false)
            .unwrap()
            .is_none());
        // b5's series has the "kids" sharing label: allowing "other" hides it
        let restrictions = ContentRestrictions::new(
            None,
            ["other".to_string()].into_iter().collect(),
            BTreeSet::new(),
        );
        assert!(d
            .find_next_in_readlist(&rl, "b3", "u1", None, &restrictions, false)
            .unwrap()
            .is_none());
        let restrictions = ContentRestrictions::new(
            None,
            ["kids".to_string()].into_iter().collect(),
            BTreeSet::new(),
        );
        assert_eq!(
            d.find_next_in_readlist(&rl, "b3", "u1", None, &restrictions, false)
                .unwrap()
                .map(|b| b.id),
            Some("b5".to_string())
        );
    }

    #[test]
    fn sibling_readlist_unordered_uses_release_date() {
        let db = base_db();
        let d = dao(&db);
        let rl = readlist("rl2", false);
        let none = ContentRestrictions::default();
        // release dates: b5 NULL (first), b3 2019-01-01, b1 2020-01-01
        assert_eq!(
            d.find_next_in_readlist(&rl, "b5", "u1", None, &none, false)
                .unwrap()
                .map(|b| b.id),
            Some("b3".to_string())
        );
        assert_eq!(
            d.find_next_in_readlist(&rl, "b3", "u1", None, &none, false)
                .unwrap()
                .map(|b| b.id),
            Some("b1".to_string())
        );
        assert!(d
            .find_next_in_readlist(&rl, "b1", "u1", None, &none, false)
            .unwrap()
            .is_none());
        assert_eq!(
            d.find_previous_in_readlist(&rl, "b1", "u1", None, &none)
                .unwrap()
                .map(|b| b.id),
            Some("b3".to_string())
        );
    }

    #[test]
    fn sibling_readlist_skip_read() {
        let db = base_db();
        let d = dao(&db);
        let none = ContentRestrictions::default();
        // ordered rl1: b1 (completed), b3, b5
        let rl = readlist("rl1", true);
        assert_eq!(
            d.find_next_in_readlist(&rl, "b1", "u1", None, &none, true)
                .unwrap()
                .map(|b| b.id),
            Some("b3".to_string())
        );
        let conn = db.rw().unwrap();
        insert_read_progress(&conn, "b3", "u1", 10, true);
        drop(conn);
        assert_eq!(
            d.find_next_in_readlist(&rl, "b1", "u1", None, &none, true)
                .unwrap()
                .map(|b| b.id),
            Some("b5".to_string())
        );
        // every later book read: falls back to the plain next
        let conn = db.rw().unwrap();
        insert_read_progress(&conn, "b5", "u1", 10, true);
        drop(conn);
        assert_eq!(
            d.find_next_in_readlist(&rl, "b1", "u1", None, &none, true)
                .unwrap()
                .map(|b| b.id),
            Some("b3".to_string())
        );

        // unordered rl2 by release date: b5, b3, b1 — b3 read above, b1 read in the fixture,
        // so skipping falls back to the plain next
        let rl = readlist("rl2", false);
        assert_eq!(
            d.find_next_in_readlist(&rl, "b5", "u1", None, &none, true)
                .unwrap()
                .map(|b| b.id),
            Some("b3".to_string())
        );
        // with b1 unread again, skipping walks past the read b3
        let conn = db.rw().unwrap();
        conn.execute("DELETE FROM READ_PROGRESS WHERE BOOK_ID = 'b1'", [])
            .unwrap();
        drop(conn);
        assert_eq!(
            d.find_next_in_readlist(&rl, "b5", "u1", None, &none, true)
                .unwrap()
                .map(|b| b.id),
            Some("b1".to_string())
        );
    }
}
