//! `BookDtoDao.kt`: book DTO queries, plus the on-deck query from `BookCommonDao.kt`.

#[cfg(test)]
mod fixtures;
mod navigation;
mod on_deck;
mod query;
mod row;

use self::query::{build_orders, count, dir, join_fragments, select_from, sort_expr};
use self::row::{fetch_and_map, SELECT_CLAUSE};
use super::{search_entity_ids, DtoPage, EntitySearcher, PageRequest};
use crate::error::Result;
use crate::pool::Database;
use crate::search_sql::{book_condition, id_in_or_no_condition};
use kmrs_core::dto::book::BookDto;
use kmrs_core::search::{BookSearch, SearchContext};
use kmrs_core::task::LuceneEntity;
use rusqlite::types::Value;
use std::collections::BTreeSet;
use std::sync::Arc;

pub struct BookDtoDao {
    db: Database,
    searcher: Option<Arc<dyn EntitySearcher>>,
}

impl BookDtoDao {
    pub fn new(db: Database) -> Self {
        Self { db, searcher: None }
    }

    pub fn with_searcher(mut self, searcher: Option<Arc<dyn EntitySearcher>>) -> Self {
        self.searcher = searcher;
        self
    }

    pub fn find_all(
        &self,
        search: &BookSearch,
        ctx: &SearchContext,
        page: &PageRequest,
    ) -> Result<DtoPage<BookDto>> {
        // mirrors Kotlin's requireNotNull on the search context user id
        let user_id = ctx
            .user_id
            .as_deref()
            .expect("Missing userId in search context");
        let ids = search_entity_ids(
            &self.searcher,
            search.full_text_search.as_deref(),
            LuceneEntity::Book,
        );
        let conditions = book_condition(search.condition.as_ref(), ctx)
            .and(id_in_or_no_condition("BOOK.ID", ids.as_deref()));
        let conn = self.db.ro()?;

        let (orders, order_params, order_joins) =
            build_orders(page, &conditions.joins, ids.as_deref(), user_id);
        if page.unpaged {
            // lazily counted like komga 1.29's PageableExtension: unpaged queries skip the
            // COUNT entirely and report the fetched size
            let (from, mut params) = select_from(user_id, &conditions.joins);
            let mut sql = format!("{SELECT_CLAUSE} {from}");
            if !conditions.sql.is_empty() {
                sql.push_str(&format!(" WHERE {}", conditions.sql));
            }
            params.extend(conditions.params.iter().cloned());
            if !orders.is_empty() {
                sql.push_str(&format!(" ORDER BY {}", orders.join(", ")));
            }
            params.extend(order_params);
            let items = fetch_and_map(&conn, &sql, params)?;
            return Ok(DtoPage {
                total: items.len() as i64,
                items,
                sorted: !orders.is_empty(),
            });
        }

        let total = count(&conn, &conditions, user_id)?;

        // Every join available to this query is 1:1 on a primary key, so the page can be
        // computed on BOOK plus only the joins WHERE/ORDER BY reference; the remaining
        // payload joins then hit just the page's rows instead of every match before the sort
        let inner_joins = &conditions.joins | &order_joins;
        let (inner_frags, inner_from_params) = join_fragments(user_id, &inner_joins, true);
        let mut inner = format!("SELECT BOOK.ID FROM BOOK{inner_frags}");
        if !conditions.sql.is_empty() {
            inner.push_str(&format!(" WHERE {}", conditions.sql));
        }
        if !orders.is_empty() {
            inner.push_str(&format!(" ORDER BY {}", orders.join(", ")));
        }
        inner.push_str(" LIMIT ? OFFSET ?");
        let (payload_joins, from_params) = join_fragments(user_id, &conditions.joins, false);
        let mut sql = format!(
            "{SELECT_CLAUSE} FROM ({inner}) page JOIN BOOK ON (BOOK.ID = page.ID){payload_joins}"
        );
        let mut params = inner_from_params;
        params.extend(conditions.params.iter().cloned());
        params.extend(order_params.iter().cloned());
        params.push(Value::Integer(page.size as i64));
        params.push(Value::Integer(page.offset() as i64));
        params.extend(from_params);
        if !orders.is_empty() {
            sql.push_str(&format!(" ORDER BY {}", orders.join(", ")));
            params.extend(order_params);
        }
        let items = fetch_and_map(&conn, &sql, params)?;
        Ok(DtoPage {
            items,
            total,
            sorted: !orders.is_empty(),
        })
    }

    pub fn find_by_id(&self, book_id: &str, user_id: &str) -> Result<Option<BookDto>> {
        let conn = self.db.ro()?;
        let (from, mut params) = select_from(user_id, &BTreeSet::new());
        let sql = format!("{SELECT_CLAUSE} {from} WHERE BOOK.ID = ?");
        params.push(Value::Text(book_id.to_string()));
        Ok(fetch_and_map(&conn, &sql, params)?.into_iter().next())
    }

    /// Batch variant of `find_by_id` for the search-index event consumer, which
    /// resolves a scan burst to one upsert per book and fetches them together.
    pub fn find_all_by_ids(&self, book_ids: &[String], user_id: &str) -> Result<Vec<BookDto>> {
        let conn = self.db.ro()?;
        let (from, base_params) = select_from(user_id, &BTreeSet::new());
        let mut dtos = vec![];
        // chunked like fill_children to stay under SQLite's parameter limit
        for chunk in book_ids.chunks(500) {
            let ph = chunk.iter().map(|_| "?").collect::<Vec<_>>().join(", ");
            let sql = format!("{SELECT_CLAUSE} {from} WHERE BOOK.ID IN ({ph})");
            let mut params = base_params.clone();
            params.extend(chunk.iter().map(|id| Value::Text(id.clone())));
            dtos.extend(fetch_and_map(&conn, &sql, params)?);
        }
        Ok(dtos)
    }

    pub fn find_all_duplicates(
        &self,
        user_id: &str,
        page: &PageRequest,
    ) -> Result<DtoPage<BookDto>> {
        let conn = self.db.ro()?;
        let mut stmt = conn.prepare(
            "SELECT FILE_HASH, COUNT(ID) FROM BOOK WHERE FILE_HASH <> '' \
             GROUP BY FILE_HASH, FILE_SIZE HAVING COUNT(ID) > 1",
        )?;
        let hashes: Vec<(String, i64)> = stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<std::result::Result<_, _>>()?;
        let total: i64 = hashes.iter().map(|(_, c)| c).sum();
        let hash_list: Vec<String> = hashes.into_iter().map(|(h, _)| h).collect();

        let mut orders = vec![];
        for o in &page.sort {
            if let Some((expr, _)) = sort_expr(&o.property, user_id) {
                orders.push(format!("{expr} {}", dir(o.descending)));
            }
        }
        let (from, mut params) = select_from(user_id, &BTreeSet::new());
        let hash_condition = id_in_or_no_condition("BOOK.FILE_HASH", Some(&hash_list));
        let mut sql = format!("{SELECT_CLAUSE} {from} WHERE {}", hash_condition.sql);
        params.extend(hash_condition.params);
        if !orders.is_empty() {
            sql.push_str(&format!(" ORDER BY {}", orders.join(", ")));
        }
        if !page.unpaged {
            sql.push_str(" LIMIT ? OFFSET ?");
            params.push(Value::Integer(page.size as i64));
            params.push(Value::Integer(page.offset() as i64));
        }
        let items = fetch_and_map(&conn, &sql, params)?;
        Ok(DtoPage {
            items,
            total,
            sorted: !orders.is_empty(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::fixtures::*;
    use super::*;
    use crate::dto_dao::SortOrder;
    use kmrs_core::dto::common::AuthorDto;
    use kmrs_core::model::user::{AgeRestriction, AllowExclude, ContentRestrictions};
    use kmrs_core::search::*;
    use rusqlite::params;
    use time::{Date, Month};

    #[test]
    fn find_all_unpaged_returns_everything_including_deleted() {
        let db = base_db();
        let page = dao(&db)
            .find_all(&search(None), &ctx_user(), &unpaged())
            .unwrap();
        assert_eq!(page.total, 6);
        assert_eq!(page.items.len(), 6);
        assert!(!page.sorted);
    }

    #[test]
    fn find_all_decode_error_names_column_and_row() {
        let db = base_db();
        db.rw()
            .unwrap()
            .execute(
                "UPDATE READ_PROGRESS SET READ_DATE = 'garbage' WHERE BOOK_ID = 'b1'",
                [],
            )
            .unwrap();
        let err = dao(&db)
            .find_all(&search(None), &ctx_user(), &unpaged())
            .unwrap_err();
        let msg = err.to_string();
        assert!(msg.contains("READ_DATE"), "{msg}");
        assert!(msg.contains("b1"), "{msg}");
    }

    #[test]
    fn find_all_parses_iso8601_read_date() {
        let db = base_db();
        db.rw().unwrap()
            .execute(
                "UPDATE READ_PROGRESS SET READ_DATE = '2026-09-21T05:33:30.327Z' WHERE BOOK_ID = 'b1'",
                [],
            )
            .unwrap();
        let page = dao(&db)
            .find_all(&search(None), &ctx_user(), &unpaged())
            .unwrap();
        let b1 = page.items.iter().find(|b| b.id == "b1").unwrap();
        assert_eq!(
            b1.read_progress.as_ref().unwrap().read_date,
            kmrs_core::time_codec::parse_datetime_utc("2026-09-21 05:33:30.327").unwrap()
        );
    }

    #[test]
    fn find_all_paged_with_sort() {
        let db = base_db();
        let mut page = paged(0, 2);
        page.sort = vec![SortOrder {
            property: "name".to_string(),
            descending: false,
        }];
        let result = dao(&db)
            .find_all(&search(None), &ctx_user(), &page)
            .unwrap();
        assert_eq!(result.total, 6);
        assert!(result.sorted);
        assert_eq!(ids(&result), ["b1", "b2"]);

        let mut page = paged(2, 2);
        page.sort = vec![SortOrder {
            property: "name".to_string(),
            descending: false,
        }];
        let result = dao(&db)
            .find_all(&search(None), &ctx_user(), &page)
            .unwrap();
        assert_eq!(ids(&result), ["b5", "b6"]);
    }

    #[test]
    fn find_all_paged_library_filter_created_sort() {
        let db = base_db();
        {
            let conn = db.rw().unwrap();
            for (id, day) in [
                ("b1", 1),
                ("b2", 2),
                ("b3", 3),
                ("b4", 4),
                ("b5", 5),
                ("b6", 6),
            ] {
                conn.execute(
                    &format!(
                        "UPDATE BOOK SET CREATED_DATE = '2021-01-{day:02} 00:00:00.0' WHERE ID = '{id}'"
                    ),
                    [],
                )
                .unwrap();
            }
        }
        let search = search(Some(SearchConditionBook::LibraryId { operator: is("l1") }));
        let sort = || {
            vec![SortOrder {
                property: "createdDate".to_string(),
                descending: true,
            }]
        };

        let mut page = paged(0, 2);
        page.sort = sort();
        let result = dao(&db).find_all(&search, &ctx_user(), &page).unwrap();
        assert_eq!(result.total, 5);
        assert_eq!(ids(&result), ["b5", "b4"]);

        let mut page = paged(2, 2);
        page.sort = sort();
        let result = dao(&db).find_all(&search, &ctx_user(), &page).unwrap();
        assert_eq!(result.total, 5);
        assert_eq!(ids(&result), ["b1"]);
    }

    #[test]
    fn find_all_paged_read_status_filter() {
        let db = base_db();
        let search = search(Some(SearchConditionBook::ReadStatus {
            operator: Equality::Is {
                value: ReadStatus::Read,
            },
        }));
        let sort = || {
            vec![SortOrder {
                property: "name".to_string(),
                descending: false,
            }]
        };

        let mut page = paged(0, 1);
        page.sort = sort();
        let result = dao(&db).find_all(&search, &ctx_user(), &page).unwrap();
        assert_eq!(result.total, 2);
        assert_eq!(ids(&result), ["b1"]);

        let mut page = paged(1, 1);
        page.sort = sort();
        let result = dao(&db).find_all(&search, &ctx_user(), &page).unwrap();
        assert_eq!(result.total, 2);
        assert_eq!(ids(&result), ["b4"]);
    }

    #[test]
    fn find_all_paged_metadata_title_sort() {
        let db = base_db();
        let sort = || {
            vec![SortOrder {
                property: "metadata.title".to_string(),
                descending: false,
            }]
        };

        let mut page = paged(0, 2);
        page.sort = sort();
        let result = dao(&db)
            .find_all(&search(None), &ctx_user(), &page)
            .unwrap();
        assert_eq!(result.total, 6);
        assert_eq!(ids(&result), ["b5", "b4"]);

        let mut page = paged(1, 2);
        page.sort = sort();
        let result = dao(&db)
            .find_all(&search(None), &ctx_user(), &page)
            .unwrap();
        assert_eq!(ids(&result), ["b1", "b6"]);
    }

    #[test]
    fn find_all_paged_media_status_sort() {
        let db = base_db();
        let sort = || {
            vec![SortOrder {
                property: "media.status".to_string(),
                descending: false,
            }]
        };

        let mut page = paged(0, 1);
        page.sort = sort();
        let result = dao(&db)
            .find_all(&search(None), &ctx_user(), &page)
            .unwrap();
        assert_eq!(result.total, 6);
        assert_eq!(ids(&result), ["b2"]);

        let mut page = paged(5, 1);
        page.sort = sort();
        let result = dao(&db)
            .find_all(&search(None), &ctx_user(), &page)
            .unwrap();
        assert_eq!(ids(&result), ["b5"]);
    }

    #[test]
    fn find_all_paged_read_progress_read_date_sort() {
        let db = base_db();
        {
            let conn = db.rw().unwrap();
            for (id, date) in [
                ("b1", "2021-01-01 00:00:00.0"),
                ("b2", "2021-03-01 00:00:00.0"),
                ("b4", "2021-06-01 00:00:00.0"),
            ] {
                conn.execute(
                    &format!(
                        "UPDATE READ_PROGRESS SET READ_DATE = '{date}' WHERE BOOK_ID = '{id}'"
                    ),
                    [],
                )
                .unwrap();
            }
        }
        let sort = || {
            vec![SortOrder {
                property: "readProgress.readDate".to_string(),
                descending: true,
            }]
        };

        // DESC puts the dated rows first (b4 > b2 > b1), the null-read-date rest last
        for (page_no, expected) in [(0, "b4"), (1, "b2"), (2, "b1")] {
            let mut page = paged(page_no, 1);
            page.sort = sort();
            let result = dao(&db)
                .find_all(&search(None), &ctx_user(), &page)
                .unwrap();
            assert_eq!(result.total, 6);
            assert_eq!(ids(&result), [expected]);
        }
    }

    #[test]
    fn find_all_paged_readlist_number_sort() {
        let db = base_db();
        let search = search(Some(SearchConditionBook::ReadListId {
            operator: is("rl1"),
        }));
        let sort = || {
            vec![SortOrder {
                property: "readList.number".to_string(),
                descending: false,
            }]
        };

        let mut page = paged(0, 2);
        page.sort = sort();
        let result = dao(&db).find_all(&search, &ctx_user(), &page).unwrap();
        assert_eq!(result.total, 3);
        assert_eq!(ids(&result), ["b1", "b3"]);

        let mut page = paged(1, 2);
        page.sort = sort();
        let result = dao(&db).find_all(&search, &ctx_user(), &page).unwrap();
        assert_eq!(result.total, 3);
        assert_eq!(ids(&result), ["b5"]);
    }

    #[test]
    fn find_all_unknown_sort_property_is_dropped() {
        let db = base_db();
        let mut page = unpaged();
        page.sort = vec![SortOrder {
            property: "bogus".to_string(),
            descending: false,
        }];
        let result = dao(&db)
            .find_all(&search(None), &ctx_user(), &page)
            .unwrap();
        assert_eq!(result.items.len(), 6);
        assert!(!result.sorted);
    }

    #[test]
    fn find_all_filter_library_id() {
        let db = base_db();
        let page = dao(&db)
            .find_all(
                &search(Some(SearchConditionBook::LibraryId { operator: is("l1") })),
                &ctx_user(),
                &unpaged(),
            )
            .unwrap();
        assert_eq!(id_set(&page), set(&["b1", "b2", "b3", "b4", "b5"]));

        let mut ctx = ctx_user();
        ctx.library_ids = Some(set(&["l2"]));
        let page = dao(&db).find_all(&search(None), &ctx, &unpaged()).unwrap();
        assert_eq!(id_set(&page), set(&["b6"]));
    }

    #[test]
    fn find_all_filter_series_id() {
        let db = base_db();
        let page = dao(&db)
            .find_all(
                &search(Some(SearchConditionBook::SeriesId { operator: is("s1") })),
                &ctx_user(),
                &unpaged(),
            )
            .unwrap();
        assert_eq!(id_set(&page), set(&["b1", "b2", "b3"]));
    }

    #[test]
    fn find_all_filter_media_status() {
        let db = base_db();
        let page = dao(&db)
            .find_all(
                &search(Some(SearchConditionBook::MediaStatus {
                    operator: Equality::Is {
                        value: kmrs_core::model::media::MediaStatus::Ready,
                    },
                })),
                &ctx_user(),
                &unpaged(),
            )
            .unwrap();
        assert_eq!(id_set(&page), set(&["b1", "b3", "b4", "b6"]));

        let page = dao(&db)
            .find_all(
                &search(Some(SearchConditionBook::MediaStatus {
                    operator: Equality::IsNot {
                        value: kmrs_core::model::media::MediaStatus::Ready,
                    },
                })),
                &ctx_user(),
                &unpaged(),
            )
            .unwrap();
        assert_eq!(id_set(&page), set(&["b2", "b5"]));
    }

    #[test]
    fn find_all_filter_read_status() {
        let db = base_db();
        let by = |status: ReadStatus, negate: bool| {
            let operator = if negate {
                Equality::IsNot { value: status }
            } else {
                Equality::Is { value: status }
            };
            SearchConditionBook::ReadStatus { operator }
        };
        let d = dao(&db);
        let page = d
            .find_all(
                &search(Some(by(ReadStatus::Read, false))),
                &ctx_user(),
                &unpaged(),
            )
            .unwrap();
        assert_eq!(id_set(&page), set(&["b1", "b4"]));
        let page = d
            .find_all(
                &search(Some(by(ReadStatus::Unread, false))),
                &ctx_user(),
                &unpaged(),
            )
            .unwrap();
        assert_eq!(id_set(&page), set(&["b3", "b5", "b6"]));
        let page = d
            .find_all(
                &search(Some(by(ReadStatus::InProgress, false))),
                &ctx_user(),
                &unpaged(),
            )
            .unwrap();
        assert_eq!(id_set(&page), set(&["b2"]));
        let page = d
            .find_all(
                &search(Some(by(ReadStatus::Unread, true))),
                &ctx_user(),
                &unpaged(),
            )
            .unwrap();
        assert_eq!(id_set(&page), set(&["b1", "b2", "b4"]));
    }

    #[test]
    fn find_all_filter_tag() {
        let db = base_db();
        let page = dao(&db)
            .find_all(
                &search(Some(SearchConditionBook::Tag {
                    tag: EqualityNullable::Is {
                        value: "action".to_string(),
                    },
                })),
                &ctx_user(),
                &unpaged(),
            )
            .unwrap();
        assert_eq!(id_set(&page), set(&["b1"]));

        let page = dao(&db)
            .find_all(
                &search(Some(SearchConditionBook::Tag {
                    tag: EqualityNullable::IsNull,
                })),
                &ctx_user(),
                &unpaged(),
            )
            .unwrap();
        assert_eq!(page.items.len(), 5);
    }

    #[test]
    fn find_all_filter_author() {
        let db = base_db();
        let by = |name: Option<&str>, role: Option<&str>| SearchConditionBook::Author {
            author: Equality::Is {
                value: AuthorMatch {
                    name: name.map(String::from),
                    role: role.map(String::from),
                },
            },
        };
        let d = dao(&db);
        let page = d
            .find_all(
                &search(Some(by(Some("Miura"), None))),
                &ctx_user(),
                &unpaged(),
            )
            .unwrap();
        assert_eq!(id_set(&page), set(&["b1"]));
        let page = d
            .find_all(
                &search(Some(by(Some("Miura"), Some("writer")))),
                &ctx_user(),
                &unpaged(),
            )
            .unwrap();
        assert_eq!(id_set(&page), set(&["b1"]));
        let page = d
            .find_all(
                &search(Some(by(Some("Miura"), Some("editor")))),
                &ctx_user(),
                &unpaged(),
            )
            .unwrap();
        assert!(page.items.is_empty());
        // empty AuthorMatch matches books having any author
        let page = d
            .find_all(&search(Some(by(None, None))), &ctx_user(), &unpaged())
            .unwrap();
        assert_eq!(id_set(&page), set(&["b1"]));
        let page = d
            .find_all(
                &search(Some(SearchConditionBook::Author {
                    author: Equality::IsNot {
                        value: AuthorMatch {
                            name: None,
                            role: None,
                        },
                    },
                })),
                &ctx_user(),
                &unpaged(),
            )
            .unwrap();
        assert_eq!(id_set(&page), set(&["b2", "b3", "b4", "b5", "b6"]));
    }

    #[test]
    fn find_all_filter_number_sort() {
        let db = base_db();
        let page = dao(&db)
            .find_all(
                &search(Some(SearchConditionBook::NumberSort {
                    operator: Numeric::GreaterThan { value: 1.5 },
                })),
                &ctx_user(),
                &unpaged(),
            )
            .unwrap();
        // greaterThan maps to >= in komga
        assert_eq!(id_set(&page), set(&["b2", "b3", "b5"]));

        let page = dao(&db)
            .find_all(
                &search(Some(SearchConditionBook::NumberSort {
                    operator: Numeric::Is { value: 1.0 },
                })),
                &ctx_user(),
                &unpaged(),
            )
            .unwrap();
        assert_eq!(id_set(&page), set(&["b1", "b4", "b6"]));
    }

    #[test]
    fn find_all_filter_release_date() {
        let db = base_db();
        let dt = time::OffsetDateTime::parse(
            "2019-06-01T00:00:00Z",
            &time::format_description::well_known::Iso8601::DEFAULT,
        )
        .unwrap();
        let page = dao(&db)
            .find_all(
                &search(Some(SearchConditionBook::ReleaseDate {
                    operator: DateOp::After { date_time: dt },
                })),
                &ctx_user(),
                &unpaged(),
            )
            .unwrap();
        assert_eq!(id_set(&page), set(&["b1"]));

        let page = dao(&db)
            .find_all(
                &search(Some(SearchConditionBook::ReleaseDate {
                    operator: DateOp::Before { date_time: dt },
                })),
                &ctx_user(),
                &unpaged(),
            )
            .unwrap();
        assert_eq!(id_set(&page), set(&["b3"]));
    }

    #[test]
    fn find_all_filter_read_date_is_per_user_and_exact() {
        let db = base_db();
        let conn = db.rw().unwrap();
        // base_db: u1 has read b1, b2 and b4
        for (book, read_date) in [
            ("b1", "2024-03-01 08:00:00.0"),
            ("b2", "2024-03-01 20:00:00.5"),
            ("b4", "2023-01-01 00:00:00.0"),
        ] {
            conn.execute(
                "UPDATE READ_PROGRESS SET READ_DATE = ? WHERE BOOK_ID = ? AND USER_ID = 'u1'",
                params![read_date, book],
            )
            .unwrap();
        }
        drop(conn);
        let at = |s: &str| {
            time::OffsetDateTime::parse(s, &time::format_description::well_known::Rfc3339).unwrap()
        };
        let find = |operator: DateOp, ctx: &SearchContext| {
            let page = dao(&db)
                .find_all(
                    &search(Some(SearchConditionBook::ReadDate { operator })),
                    ctx,
                    &unpaged(),
                )
                .unwrap();
            id_set(&page)
        };

        // the same day splits by time of day
        assert_eq!(
            find(
                DateOp::After {
                    date_time: at("2024-03-01T12:00:00Z")
                },
                &ctx_user()
            ),
            set(&["b2"])
        );
        assert_eq!(
            find(
                DateOp::Before {
                    date_time: at("2024-03-01T12:00:00Z")
                },
                &ctx_user()
            ),
            set(&["b1", "b4"])
        );
        assert_eq!(
            find(DateOp::IsNotNull, &ctx_user()),
            set(&["b1", "b2", "b4"])
        );

        // another user's read dates don't count
        let other = SearchContext {
            user_id: Some("u2".to_string()),
            ..ctx_user()
        };
        assert_eq!(find(DateOp::IsNotNull, &other), set(&[]));
    }

    #[test]
    fn find_all_filter_media_profile() {
        let db = base_db();
        let by = |profile: MediaProfile| SearchConditionBook::MediaProfile {
            operator: Equality::Is { value: profile },
        };
        let d = dao(&db);
        let page = d
            .find_all(
                &search(Some(by(MediaProfile::Divina))),
                &ctx_user(),
                &unpaged(),
            )
            .unwrap();
        assert_eq!(id_set(&page), set(&["b1", "b2", "b5", "b6"]));
        let page = d
            .find_all(
                &search(Some(by(MediaProfile::Pdf))),
                &ctx_user(),
                &unpaged(),
            )
            .unwrap();
        assert_eq!(id_set(&page), set(&["b3"]));
        let page = d
            .find_all(
                &search(Some(by(MediaProfile::Epub))),
                &ctx_user(),
                &unpaged(),
            )
            .unwrap();
        assert_eq!(id_set(&page), set(&["b4"]));
    }

    #[test]
    fn find_all_filter_oneshot_and_deleted() {
        let db = base_db();
        let d = dao(&db);
        let page = d
            .find_all(
                &search(Some(SearchConditionBook::OneShot {
                    operator: BooleanOp::IsTrue,
                })),
                &ctx_user(),
                &unpaged(),
            )
            .unwrap();
        assert_eq!(id_set(&page), set(&["b6"]));

        let page = d
            .find_all(
                &search(Some(SearchConditionBook::Deleted {
                    deleted: BooleanOp::IsTrue,
                })),
                &ctx_user(),
                &unpaged(),
            )
            .unwrap();
        assert_eq!(id_set(&page), set(&["b6"]));

        let page = d
            .find_all(
                &search(Some(SearchConditionBook::Deleted {
                    deleted: BooleanOp::IsFalse,
                })),
                &ctx_user(),
                &unpaged(),
            )
            .unwrap();
        assert_eq!(page.items.len(), 5);
    }

    #[test]
    fn find_all_filter_poster() {
        let db = base_db();
        db.rw().unwrap()
            .execute(
                "INSERT INTO THUMBNAIL_BOOK (ID, BOOK_ID, TYPE, SELECTED) VALUES ('t1', 'b3', 'GENERATED', 1)",
                [],
            )
            .unwrap();
        let d = dao(&db);
        let page = d
            .find_all(
                &search(Some(SearchConditionBook::Poster {
                    poster: Equality::Is {
                        value: PosterMatch {
                            type_: None,
                            selected: Some(true),
                        },
                    },
                })),
                &ctx_user(),
                &unpaged(),
            )
            .unwrap();
        assert_eq!(id_set(&page), set(&["b3"]));

        let page = d
            .find_all(
                &search(Some(SearchConditionBook::Poster {
                    poster: Equality::IsNot {
                        value: PosterMatch {
                            type_: None,
                            selected: Some(true),
                        },
                    },
                })),
                &ctx_user(),
                &unpaged(),
            )
            .unwrap();
        assert_eq!(page.items.len(), 5);
    }

    #[test]
    fn find_all_sort_number_sort_then_name() {
        let db = base_db();
        let mut page = unpaged();
        page.sort = vec![
            SortOrder {
                property: "metadata.numberSort".to_string(),
                descending: false,
            },
            SortOrder {
                property: "name".to_string(),
                descending: false,
            },
        ];
        let result = dao(&db)
            .find_all(&search(None), &ctx_user(), &page)
            .unwrap();
        assert_eq!(ids(&result), ["b1", "b4", "b6", "b2", "b5", "b3"]);
    }

    #[test]
    fn find_all_sort_series_title() {
        let db = base_db();
        let mut page = unpaged();
        page.sort = vec![SortOrder {
            property: "series".to_string(),
            descending: false,
        }];
        let result = dao(&db)
            .find_all(&search(None), &ctx_user(), &page)
            .unwrap();
        let result_ids = ids(&result);
        // ICU tertiary: Alpha < beta < Gamma
        assert_eq!(&result_ids[0..3], &["b1", "b2", "b3"]);
        assert_eq!(&result_ids[3..5], &["b4", "b5"]);
        assert_eq!(result_ids[5], "b6");
    }

    #[test]
    fn find_all_with_content_restrictions() {
        let db = base_db();
        let restricted = |labels: &[&str]| {
            let mut ctx = ctx_user();
            ctx.restrictions = ContentRestrictions::new(
                None,
                labels.iter().map(|s| s.to_string()).collect(),
                BTreeSet::new(),
            );
            ctx
        };
        let page = dao(&db)
            .find_all(&search(None), &restricted(&["kids"]), &unpaged())
            .unwrap();
        assert_eq!(id_set(&page), set(&["b4", "b5"]));

        let mut ctx = ctx_user();
        ctx.restrictions = ContentRestrictions::new(
            None,
            BTreeSet::new(),
            ["kids".to_string()].into_iter().collect(),
        );
        let page = dao(&db).find_all(&search(None), &ctx, &unpaged()).unwrap();
        assert_eq!(id_set(&page), set(&["b1", "b2", "b3", "b6"]));

        let mut ctx = ctx_user();
        ctx.restrictions = ContentRestrictions::new(
            Some(AgeRestriction {
                age: 16,
                restriction: AllowExclude::AllowOnly,
            }),
            BTreeSet::new(),
            BTreeSet::new(),
        );
        let page = dao(&db).find_all(&search(None), &ctx, &unpaged()).unwrap();
        assert!(page.items.is_empty());

        let mut ctx = ctx_user();
        ctx.restrictions = ContentRestrictions::new(
            Some(AgeRestriction {
                age: 18,
                restriction: AllowExclude::Exclude,
            }),
            BTreeSet::new(),
            BTreeSet::new(),
        );
        let page = dao(&db).find_all(&search(None), &ctx, &unpaged()).unwrap();
        assert_eq!(id_set(&page), set(&["b1", "b2", "b3", "b6"]));
    }

    #[test]
    fn find_all_full_text_stub_returns_empty() {
        let db = base_db();
        let mut s = search(None);
        s.full_text_search = Some("anything".to_string());
        let page = dao(&db).find_all(&s, &ctx_user(), &unpaged()).unwrap();
        assert_eq!(page.total, 0);
        assert!(page.items.is_empty());
    }

    struct StubSearcher(Option<Vec<String>>);

    impl EntitySearcher for StubSearcher {
        fn search_entity_ids(
            &self,
            _term: Option<&str>,
            entity: LuceneEntity,
        ) -> Option<Vec<String>> {
            match entity {
                LuceneEntity::Book => self.0.clone(),
                _ => None,
            }
        }
    }

    #[test]
    fn find_all_full_text_filters_by_searcher_ids() {
        let db = base_db();
        let dao_with =
            |ids: Vec<String>| dao(&db).with_searcher(Some(Arc::new(StubSearcher(Some(ids)))));
        let mut s = search(None);
        s.full_text_search = Some("anything".to_string());
        let page = dao_with(vec!["b3".to_string(), "b1".to_string()])
            .find_all(&s, &ctx_user(), &unpaged())
            .unwrap();
        assert_eq!(page.total, 2);
        assert_eq!(id_set(&page), set(&["b1", "b3"]));

        // searcher returning nothing yields an empty page
        let page = dao_with(vec![])
            .find_all(&s, &ctx_user(), &unpaged())
            .unwrap();
        assert_eq!(page.total, 0);

        // relevance order follows the searcher's id order
        let page = dao_with(vec!["b3".to_string(), "b1".to_string()])
            .find_all(
                &s,
                &ctx_user(),
                &PageRequest {
                    page: 0,
                    size: 20,
                    unpaged: false,
                    sort: vec![crate::dto_dao::SortOrder {
                        property: "relevance".to_string(),
                        descending: false,
                    }],
                },
            )
            .unwrap();
        assert_eq!(ids(&page), vec!["b3".to_string(), "b1".to_string()]);
    }

    #[test]
    fn find_by_id_maps_all_fields() {
        let db = base_db();
        let book = dao(&db)
            .find_by_id("b1", "u1")
            .unwrap()
            .expect("book not found");
        assert_eq!(book.series_id, "s1");
        assert_eq!(book.series_title, "title-s1");
        assert_eq!(book.library_id, "l1");
        assert_eq!(book.name, "book-b1");
        assert_eq!(book.url, "/lib/b1.cbz");
        assert_eq!(book.size_bytes, 100);
        assert_eq!(book.size, "100 B");
        assert!(!book.deleted);
        assert!(!book.oneshot);
        assert_eq!(book.file_hash, "h1");
        assert_eq!(book.media.status, "READY");
        assert_eq!(book.media.media_type, "application/zip");
        assert_eq!(book.media.media_profile, "DIVINA");
        assert_eq!(book.media.pages_count, 10);
        assert_eq!(book.metadata.title, "Book One");
        assert_eq!(book.metadata.number_sort, 1.0);
        assert_eq!(
            book.metadata.release_date,
            Some(Date::from_calendar_date(2020, Month::January, 1).unwrap())
        );
        assert_eq!(
            book.metadata.authors,
            vec![AuthorDto {
                name: "Miura".to_string(),
                role: "writer".to_string(),
            }]
        );
        assert_eq!(
            book.metadata.tags,
            ["action".to_string()].into_iter().collect::<BTreeSet<_>>()
        );
        let progress = book.read_progress.expect("read progress missing");
        assert!(progress.completed);
        assert_eq!(progress.page, 10);

        let book = dao(&db).find_by_id("b3", "u1").unwrap().unwrap();
        assert!(book.read_progress.is_none());

        assert!(dao(&db).find_by_id("nope", "u1").unwrap().is_none());
    }

    #[test]
    fn duplicates_grouped_by_hash_and_size() {
        let db = base_db();
        let mut page = unpaged();
        page.sort = vec![SortOrder {
            property: "fileHash".to_string(),
            descending: false,
        }];
        let result = dao(&db).find_all_duplicates("u1", &page).unwrap();
        // (h1, 100) is the only duplicate (hash, size) group, so total counts only b1+b2;
        // but the listing filters on hash alone, so b4 (h1 with a different size) is listed too —
        // same quirk as the Kotlin query
        assert_eq!(result.total, 2);
        assert_eq!(id_set(&result), set(&["b1", "b2", "b4"]));
        assert!(result.sorted);
    }

    #[test]
    fn find_all_sort_by_readlist_number() {
        let db = base_db();
        let mut page = unpaged();
        page.sort = vec![SortOrder {
            property: "readList.number".to_string(),
            descending: false,
        }];
        let result = dao(&db)
            .find_all(
                &search(Some(SearchConditionBook::ReadListId {
                    operator: is("rl1"),
                })),
                &ctx_user(),
                &page,
            )
            .unwrap();
        assert_eq!(ids(&result), ["b1", "b3", "b5"]);
        // the count runs over the same read-list join
        assert_eq!(result.total, 3);
        assert!(result.sorted);
    }

    #[test]
    fn find_all_readlist_is_not() {
        let db = base_db();
        let page = dao(&db)
            .find_all(
                &search(Some(SearchConditionBook::ReadListId {
                    operator: is_not("rl1"),
                })),
                &ctx_user(),
                &unpaged(),
            )
            .unwrap();
        assert_eq!(id_set(&page), set(&["b2", "b4", "b6"]));
    }
}
