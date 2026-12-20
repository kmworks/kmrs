//! On Deck: the next book to read in each series the user has started.

use super::row::{fill_children, row_to_dto, SELECT_CLAUSE};
use super::BookDtoDao;
use crate::dto_dao::{DtoPage, PageRequest};
use crate::error::Result;
use crate::search_sql::{content_restrictions_condition, id_in_or_no_condition, SqlWhere};
use kmrs_core::dto::book::BookDto;
use kmrs_core::model::user::ContentRestrictions;
use rusqlite::params_from_iter;
use rusqlite::types::Value;
use std::collections::BTreeSet;

impl BookDtoDao {
    /// On Deck: the first unread book of each series that has at least one book read and none
    /// in progress (`BookCommonDao.getBooksOnDeckQuery`). `read_since` (kmrs) keeps only series
    /// whose most recent read date is at or after it.
    pub fn find_all_on_deck(
        &self,
        user_id: &str,
        filter_library_ids: Option<&BTreeSet<String>>,
        restrictions: &ContentRestrictions,
        read_since: Option<time::OffsetDateTime>,
        page: &PageRequest,
    ) -> Result<DtoPage<BookDto>> {
        let conn = self.db.ro()?;
        let library_vec: Option<Vec<String>> =
            filter_library_ids.map(|ids| ids.iter().cloned().collect());
        let mut cte_conditions = SqlWhere {
            sql: "READ_PROGRESS_SERIES.IN_PROGRESS_COUNT = 0 \
                  AND READ_PROGRESS_SERIES.READ_COUNT <> SERIES.BOOK_COUNT"
                .to_string(),
            params: vec![],
            joins: BTreeSet::new(),
        };
        // Kotlin ANDs the restriction condition unconditionally; it is noCondition when unrestricted
        cte_conditions = cte_conditions.and(content_restrictions_condition(restrictions));
        if let Some(since) = read_since {
            cte_conditions = cte_conditions.and(SqlWhere {
                sql: "READ_PROGRESS_SERIES.MOST_RECENT_READ_DATE >= ?".to_string(),
                params: vec![Value::Text(kmrs_core::time_codec::format_datetime(since))],
                joins: BTreeSet::new(),
            });
        }
        if let Some(ids) = &library_vec {
            cte_conditions =
                cte_conditions.and(id_in_or_no_condition("SERIES.LIBRARY_ID", Some(ids)));
        }
        let query = format!(
            "WITH cte_series AS MATERIALIZED ( \
               SELECT SERIES.ID, READ_PROGRESS_SERIES.MOST_RECENT_READ_DATE FROM SERIES \
               INNER JOIN READ_PROGRESS_SERIES \
                 ON (SERIES.ID = READ_PROGRESS_SERIES.SERIES_ID AND READ_PROGRESS_SERIES.USER_ID = ?) \
               INNER JOIN SERIES_METADATA ON (SERIES.ID = SERIES_METADATA.SERIES_ID) \
               WHERE {} \
             ), \
             cte_books AS MATERIALIZED ( \
               SELECT BOOK.ID AS cte_books_book_id, BOOK.SERIES_ID AS cte_books_series_id, \
                      BOOK_METADATA.NUMBER_SORT AS cte_books_number_sort, \
                      ROW_NUMBER() OVER ( \
                        PARTITION BY BOOK.SERIES_ID \
                        ORDER BY BOOK_METADATA.NUMBER_SORT, BOOK.ID \
                      ) AS cte_books_rn \
               FROM BOOK \
               INNER JOIN BOOK_METADATA ON (BOOK.ID = BOOK_METADATA.BOOK_ID) \
               LEFT JOIN READ_PROGRESS \
                 ON (BOOK.ID = READ_PROGRESS.BOOK_ID AND READ_PROGRESS.USER_ID = ?) \
               WHERE READ_PROGRESS.COMPLETED IS NULL \
                 AND BOOK.SERIES_ID IN (SELECT ID FROM cte_series) \
             ) \
             {SELECT_CLAUSE}, COUNT(*) OVER () AS total_count FROM cte_series \
             INNER JOIN cte_books AS b1 ON (cte_series.ID = b1.cte_books_series_id) \
             INNER JOIN BOOK ON (b1.cte_books_book_id = BOOK.ID) \
             INNER JOIN MEDIA ON (BOOK.ID = MEDIA.BOOK_ID) \
             INNER JOIN BOOK_METADATA ON (BOOK.ID = BOOK_METADATA.BOOK_ID) \
             INNER JOIN SERIES_METADATA ON (BOOK.SERIES_ID = SERIES_METADATA.SERIES_ID) \
             LEFT OUTER JOIN READ_PROGRESS ON (1 = 0) \
             WHERE b1.cte_books_rn = 1",
            cte_conditions.sql
        );
        let mut params = vec![Value::Text(user_id.to_string())];
        params.extend(cte_conditions.params);
        params.push(Value::Text(user_id.to_string()));

        let mut page_params = params.clone();
        let mut sql = query.clone();
        sql.push_str(" ORDER BY cte_series.MOST_RECENT_READ_DATE DESC");
        if !page.unpaged {
            sql.push_str(" LIMIT ? OFFSET ?");
            page_params.push(Value::Integer(page.size as i64));
            page_params.push(Value::Integer(page.offset() as i64));
        }
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(params_from_iter(&page_params), |row| {
            Ok((row_to_dto(row)?, row.get::<_, i64>("total_count")?))
        })?;
        let mut total: i64 = 0;
        let mut items = Vec::new();
        for row in rows {
            let (dto, count) = row?;
            total = count;
            items.push(dto);
        }
        fill_children(&conn, &mut items)?;
        if items.is_empty() && page.offset() > 0 {
            // an out-of-range page returns no row to read the windowed total from
            total = conn.query_row(
                &format!("SELECT COUNT(*) FROM ({query}) AS \"count\""),
                params_from_iter(&params),
                |r| r.get(0),
            )?;
        }
        // the Kotlin PageImpl is built with Sort.unsorted() for on-deck
        Ok(DtoPage {
            items,
            total,
            sorted: false,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::super::fixtures::*;
    use super::*;

    #[test]
    fn on_deck_read_since_keeps_recently_read_series() {
        let db = base_db();
        let conn = db.rw().unwrap();
        insert_series(&conn, "s4", "l1", 2, false);
        insert_series_metadata(&conn, "s4", "Delta", "P1", None);
        insert_book(&conn, "b7", "s4", "l1", 50, "h4", false, false);
        insert_book(&conn, "b8", "s4", "l1", 60, "h5", false, false);
        insert_media(&conn, "b7", "READY", "application/zip", 1);
        insert_media(&conn, "b8", "READY", "application/zip", 1);
        insert_book_metadata(&conn, "b7", "Book Seven", 1.0, None);
        insert_book_metadata(&conn, "b8", "Book Eight", 2.0, None);
        insert_read_progress(&conn, "b7", "u1", 1, true);
        insert_read_progress_series(&conn, "s4", "u1", 1, 0, Some("2022-01-01 00:00:00.0"));
        drop(conn);

        let d = dao(&db);
        let none = ContentRestrictions::default();
        let at = |s: &str| {
            time::PrimitiveDateTime::parse(
                s,
                time::macros::format_description!("[year]-[month]-[day] [hour]:[minute]:[second]"),
            )
            .unwrap()
            .assume_utc()
        };

        // series s2 was last read on 2021-06-01, series s4 on 2022-01-01
        let page = d
            .find_all_on_deck(
                "u1",
                None,
                &none,
                Some(at("2021-12-31 00:00:00")),
                &unpaged(),
            )
            .unwrap();
        assert_eq!(page.total, 1);
        assert_eq!(ids(&page), ["b8"]);

        // the bound is inclusive
        let page = d
            .find_all_on_deck(
                "u1",
                None,
                &none,
                Some(at("2022-01-01 00:00:00")),
                &unpaged(),
            )
            .unwrap();
        assert_eq!(ids(&page), ["b8"]);

        let page = d
            .find_all_on_deck(
                "u1",
                None,
                &none,
                Some(at("2023-01-01 00:00:00")),
                &unpaged(),
            )
            .unwrap();
        assert_eq!(page.total, 0);
    }

    #[test]
    fn on_deck_returns_first_unread_of_partially_read_series() {
        let db = base_db();
        // a second on-deck series with a newer read date to exercise the ordering
        let conn = db.rw().unwrap();
        insert_series(&conn, "s4", "l1", 2, false);
        insert_series_metadata(&conn, "s4", "Delta", "P1", None);
        insert_book(&conn, "b7", "s4", "l1", 50, "h4", false, false);
        insert_book(&conn, "b8", "s4", "l1", 60, "h5", false, false);
        insert_media(&conn, "b7", "READY", "application/zip", 1);
        insert_media(&conn, "b8", "READY", "application/zip", 1);
        insert_book_metadata(&conn, "b7", "Book Seven", 1.0, None);
        insert_book_metadata(&conn, "b8", "Book Eight", 2.0, None);
        insert_read_progress(&conn, "b7", "u1", 1, true);
        insert_read_progress_series(&conn, "s4", "u1", 1, 0, Some("2022-01-01 00:00:00.0"));
        drop(conn);

        let d = dao(&db);
        let none = ContentRestrictions::default();
        let page = d
            .find_all_on_deck("u1", None, &none, None, &unpaged())
            .unwrap();
        assert_eq!(page.total, 2);
        // most recently read series first
        assert_eq!(ids(&page), ["b8", "b5"]);
        assert!(!page.sorted);
        for book in &page.items {
            assert!(book.read_progress.is_none());
        }

        // s2 has the "kids" label: allowing only "other" empties the deck entirely
        let restrictions = ContentRestrictions::new(
            None,
            ["other".to_string()].into_iter().collect(),
            BTreeSet::new(),
        );
        let page = d
            .find_all_on_deck("u1", None, &restrictions, None, &unpaged())
            .unwrap();
        assert!(page.items.is_empty());

        let restrictions = ContentRestrictions::new(
            None,
            ["kids".to_string()].into_iter().collect(),
            BTreeSet::new(),
        );
        let page = d
            .find_all_on_deck("u1", None, &restrictions, None, &unpaged())
            .unwrap();
        assert_eq!(id_set(&page), set(&["b5"]));

        // library filter: b5 and b8 are both in l1
        let page = d
            .find_all_on_deck("u1", Some(&set(&["l2"])), &none, None, &unpaged())
            .unwrap();
        assert!(page.items.is_empty());
    }

    #[test]
    fn on_deck_picks_lowest_number_sort_then_book_id() {
        let db = base_db();
        // s5 has three unread books: b10 sorts last; b11 and b12 tie on number_sort,
        // so the smaller book id must win
        let conn = db.rw().unwrap();
        insert_series(&conn, "s5", "l1", 4, false);
        insert_series_metadata(&conn, "s5", "Echo", "P1", None);
        for (id, size, hash, sort) in [
            ("b9", 70, "h6", 1.0),
            ("b10", 71, "h7", 2.0),
            ("b11", 72, "h8", 1.0),
            ("b12", 73, "h9", 1.0),
        ] {
            insert_book(&conn, id, "s5", "l1", size, hash, false, false);
            insert_media(&conn, id, "READY", "application/zip", 1);
            insert_book_metadata(&conn, id, &format!("Book {id}"), sort, None);
        }
        insert_read_progress(&conn, "b9", "u1", 1, true);
        insert_read_progress_series(&conn, "s5", "u1", 1, 0, Some("2023-01-01 00:00:00.0"));
        drop(conn);

        let page = dao(&db)
            .find_all_on_deck(
                "u1",
                None,
                &ContentRestrictions::default(),
                None,
                &unpaged(),
            )
            .unwrap();
        assert_eq!(page.total, 2);
        assert_eq!(ids(&page), ["b11", "b5"]);
    }

    #[test]
    fn on_deck_out_of_range_page_keeps_total() {
        let db = base_db();
        let page = dao(&db)
            .find_all_on_deck(
                "u1",
                None,
                &ContentRestrictions::default(),
                None,
                &PageRequest {
                    page: 5,
                    size: 20,
                    unpaged: false,
                    sort: vec![],
                },
            )
            .unwrap();
        assert!(page.items.is_empty());
        assert_eq!(page.total, 1);
    }

    #[test]
    fn on_deck_paged_total_exceeds_page_size() {
        let db = base_db();
        let conn = db.rw().unwrap();
        insert_series(&conn, "s4", "l1", 2, false);
        insert_series_metadata(&conn, "s4", "Delta", "P1", None);
        insert_book(&conn, "b7", "s4", "l1", 50, "h4", false, false);
        insert_book(&conn, "b8", "s4", "l1", 60, "h5", false, false);
        insert_media(&conn, "b7", "READY", "application/zip", 1);
        insert_media(&conn, "b8", "READY", "application/zip", 1);
        insert_book_metadata(&conn, "b7", "Book Seven", 1.0, None);
        insert_book_metadata(&conn, "b8", "Book Eight", 2.0, None);
        insert_read_progress(&conn, "b7", "u1", 1, true);
        insert_read_progress_series(&conn, "s4", "u1", 1, 0, Some("2022-01-01 00:00:00.0"));
        drop(conn);

        let paged = |page: u32| PageRequest {
            page,
            size: 1,
            unpaged: false,
            sort: vec![],
        };
        let d = dao(&db);
        let none = ContentRestrictions::default();
        // two on-deck series, one book per page: total must reflect the full
        // filtered result, not the page size
        let first = d
            .find_all_on_deck("u1", None, &none, None, &paged(0))
            .unwrap();
        assert_eq!(first.total, 2);
        assert_eq!(ids(&first), ["b8"]);
        let second = d
            .find_all_on_deck("u1", None, &none, None, &paged(1))
            .unwrap();
        assert_eq!(second.total, 2);
        assert_eq!(ids(&second), ["b5"]);
    }
}
