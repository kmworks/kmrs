//! FROM/JOIN skeleton, ORDER BY rendering and the grouped count shared by the book queries.

use crate::dto_dao::PageRequest;
use crate::error::Result;
use crate::search_sql::{join_referenced, readlist_alias, sort_by_values, RequiredJoin, SqlWhere};
use rusqlite::types::Value;
use rusqlite::{params_from_iter, Connection};
use std::collections::BTreeSet;

pub(super) fn dir(descending: bool) -> &'static str {
    if descending {
        "DESC"
    } else {
        "ASC"
    }
}

/// `sorts` from `BookDtoDao.kt`; unknown properties are dropped from the ORDER BY.
/// The join the expression references rides along so the paged find_all can render
/// it in the inner page query.
pub(super) fn sort_expr(
    property: &str,
    user_id: &str,
) -> Option<(&'static str, Option<RequiredJoin>)> {
    Some(match property {
        "name" => ("BOOK.NAME COLLATE COLLATION_UNICODE_3", None),
        "series" => (
            "SERIES_METADATA.TITLE_SORT COLLATE COLLATION_UNICODE_3",
            Some(RequiredJoin::SeriesMetadata),
        ),
        "created" | "createdDate" => ("BOOK.CREATED_DATE", None),
        "lastModified" | "lastModifiedDate" => ("BOOK.LAST_MODIFIED_DATE", None),
        "fileSize" | "size" => ("BOOK.FILE_SIZE", None),
        "fileHash" => ("BOOK.FILE_HASH", None),
        "url" => ("BOOK.URL COLLATE NOCASE", None),
        "media.status" => ("MEDIA.STATUS COLLATE NOCASE", Some(RequiredJoin::Media)),
        "media.comment" => ("MEDIA.COMMENT COLLATE NOCASE", Some(RequiredJoin::Media)),
        "media.mediaType" => ("MEDIA.MEDIA_TYPE COLLATE NOCASE", Some(RequiredJoin::Media)),
        "media.pagesCount" => ("MEDIA.PAGE_COUNT", Some(RequiredJoin::Media)),
        "metadata.title" => (
            "BOOK_METADATA.TITLE COLLATE COLLATION_UNICODE_3",
            Some(RequiredJoin::BookMetadata),
        ),
        "metadata.numberSort" => (
            "BOOK_METADATA.NUMBER_SORT",
            Some(RequiredJoin::BookMetadata),
        ),
        "metadata.releaseDate" => (
            "BOOK_METADATA.RELEASE_DATE",
            Some(RequiredJoin::BookMetadata),
        ),
        "readProgress.lastModified" => (
            "READ_PROGRESS.LAST_MODIFIED_DATE",
            Some(RequiredJoin::ReadProgress(user_id.to_string())),
        ),
        "readProgress.readDate" => (
            "READ_PROGRESS.READ_DATE",
            Some(RequiredJoin::ReadProgress(user_id.to_string())),
        ),
        _ => return None,
    })
}

pub(super) fn build_orders(
    page: &PageRequest,
    joins: &BTreeSet<RequiredJoin>,
    lucene_ids: Option<&[String]>,
    user_id: &str,
) -> (Vec<String>, Vec<Value>, BTreeSet<RequiredJoin>) {
    let mut orders = vec![];
    let mut params = vec![];
    let mut order_joins = BTreeSet::new();
    for o in &page.sort {
        if o.property == "relevance" {
            // only meaningful with lucene hits; otherwise dropped like the Kotlin mapNotNull
            if let Some(ids) = lucene_ids {
                if !ids.is_empty() {
                    let (case, case_params) = sort_by_values("BOOK.ID", ids, !o.descending);
                    orders.push(case);
                    params.extend(case_params);
                }
            }
            continue;
        }
        if o.property == "readList.number" {
            // Kotlin uses the first read-list join; without one the order is dropped
            if let Some(id) = joins.iter().find_map(|j| match j {
                RequiredJoin::ReadList(id) => Some(id),
                _ => None,
            }) {
                orders.push(format!(
                    "{}.NUMBER {}",
                    readlist_alias(id),
                    dir(o.descending)
                ));
            }
            continue;
        }
        if let Some((expr, join)) = sort_expr(&o.property, user_id) {
            if let Some(join) = join {
                order_joins.insert(join);
            }
            orders.push(format!("{expr} {}", dir(o.descending)));
        }
    }
    (orders, params, order_joins)
}

/// The static joins of the base select, in render order. Each hits the joined table's
/// primary key (1:1), so a join the WHERE fragment does not reference cannot change
/// the grouped count and is skipped there; the row select always renders them all.
fn base_joins(user_id: &str) -> [(RequiredJoin, &'static str, Vec<Value>); 4] {
    [
        (
            RequiredJoin::Media,
            " LEFT JOIN MEDIA ON (BOOK.ID = MEDIA.BOOK_ID)",
            vec![],
        ),
        (
            RequiredJoin::BookMetadata,
            " LEFT JOIN BOOK_METADATA ON (BOOK.ID = BOOK_METADATA.BOOK_ID)",
            vec![],
        ),
        (
            RequiredJoin::ReadProgress(user_id.to_string()),
            " LEFT JOIN READ_PROGRESS ON (BOOK.ID = READ_PROGRESS.BOOK_ID AND READ_PROGRESS.USER_ID = ?)",
            vec![Value::Text(user_id.to_string())],
        ),
        (
            RequiredJoin::SeriesMetadata,
            " LEFT JOIN SERIES_METADATA ON (BOOK.SERIES_ID = SERIES_METADATA.SERIES_ID)",
            vec![],
        ),
    ]
}

/// The shared FROM/JOIN skeleton (`selectBase`). With `referenced_only` (the count
/// query) only the static joins the WHERE fragment references render.
fn from_book(
    user_id: &str,
    joins: &BTreeSet<RequiredJoin>,
    referenced_only: bool,
) -> (String, Vec<Value>) {
    let (fragments, params) = join_fragments(user_id, joins, referenced_only);
    (format!("FROM BOOK{fragments}"), params)
}

/// The JOIN fragments of the FROM skeleton, without the leading `FROM BOOK`; the
/// paged find_all composes its inner page query and payload join-back from these.
/// Bind parameters come in SQL text order: the read-progress user id first, then
/// the read-list join ids.
pub(super) fn join_fragments(
    user_id: &str,
    joins: &BTreeSet<RequiredJoin>,
    referenced_only: bool,
) -> (String, Vec<Value>) {
    let mut sql = String::new();
    let mut params = vec![];
    for (key, fragment, fragment_params) in base_joins(user_id) {
        if !referenced_only || join_referenced(&key, joins) {
            sql.push_str(fragment);
            params.extend(fragment_params);
        }
    }
    for join in joins {
        if let RequiredJoin::ReadList(id) = join {
            let alias = readlist_alias(id);
            sql.push_str(&format!(
                " LEFT JOIN READLIST_BOOK AS \"{alias}\" \
                 ON ({alias}.BOOK_ID = BOOK.ID AND {alias}.READLIST_ID = ?)"
            ));
            params.push(Value::Text(id.clone()));
        }
    }
    (sql, params)
}

pub(super) fn select_from(user_id: &str, joins: &BTreeSet<RequiredJoin>) -> (String, Vec<Value>) {
    from_book(user_id, joins, false)
}

fn count_from(user_id: &str, joins: &BTreeSet<RequiredJoin>) -> (String, Vec<Value>) {
    from_book(user_id, joins, true)
}

/// jOOQ `fetchCount` over the grouped id subquery
pub(super) fn count(conn: &Connection, conditions: &SqlWhere, user_id: &str) -> Result<i64> {
    let (from, mut params) = count_from(user_id, &conditions.joins);
    let mut sql = format!("SELECT COUNT(*) FROM (SELECT BOOK.ID {from}");
    if !conditions.sql.is_empty() {
        sql.push_str(&format!(" WHERE {}", conditions.sql));
    }
    sql.push_str(" GROUP BY BOOK.ID) AS \"count\"");
    params.extend(conditions.params.iter().cloned());
    let total = conn.query_row(&sql, params_from_iter(params), |r| r.get(0))?;
    Ok(total)
}

#[cfg(test)]
mod tests {
    use super::super::fixtures::ctx_user;
    use super::*;
    use crate::search_sql::book_condition;
    use kmrs_core::model::user::{AgeRestriction, AllowExclude, ContentRestrictions};
    use kmrs_core::search::{Equality, ReadStatus, SearchConditionBook, StringOp};

    #[test]
    fn count_from_joins_only_tables_the_where_references() {
        let joins = |w: &SqlWhere| count_from("u1", &w.joins);
        let has = |sql: &str, table: &str| sql.contains(&format!(" LEFT JOIN {table} ON"));

        // unrestricted search: the count is a bare BOOK scan
        let (sql, params) = count_from("u1", &BTreeSet::new());
        assert_eq!(sql, "FROM BOOK");
        assert!(params.is_empty());

        // read status pulls in READ_PROGRESS only, binding the user id
        let w = book_condition(
            Some(&SearchConditionBook::ReadStatus {
                operator: Equality::Is {
                    value: ReadStatus::Unread,
                },
            }),
            &ctx_user(),
        );
        let (sql, params) = joins(&w);
        assert!(has(&sql, "READ_PROGRESS"));
        assert!(!has(&sql, "MEDIA"));
        assert!(!has(&sql, "BOOK_METADATA"));
        assert!(!has(&sql, "SERIES_METADATA"));
        assert_eq!(params, [Value::Text("u1".to_string())]);

        // media status, title and content restrictions each pull in their own table
        let mut ctx = ctx_user();
        ctx.restrictions = ContentRestrictions::new(
            Some(AgeRestriction {
                age: 18,
                restriction: AllowExclude::Exclude,
            }),
            BTreeSet::new(),
            BTreeSet::new(),
        );
        let w = book_condition(
            Some(&SearchConditionBook::AllOf {
                conditions: vec![
                    SearchConditionBook::MediaStatus {
                        operator: Equality::Is {
                            value: kmrs_core::model::media::MediaStatus::Ready,
                        },
                    },
                    SearchConditionBook::Title {
                        title: StringOp::Is {
                            value: "x".to_string(),
                        },
                    },
                ],
            }),
            &ctx,
        );
        let (sql, params) = joins(&w);
        assert!(has(&sql, "MEDIA"));
        assert!(has(&sql, "BOOK_METADATA"));
        assert!(has(&sql, "SERIES_METADATA"));
        assert!(!has(&sql, "READ_PROGRESS"));
        assert!(params.is_empty());
    }
}
