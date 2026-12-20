//! Incremental SQL builder shared by the referential queries.

use crate::dto_dao::PageRequest;
use kmrs_core::natural_sort::strip_accents;
use rusqlite::types::Value;
use std::collections::BTreeSet;

pub(super) const U3: &str = "COLLATE COLLATION_UNICODE_3";

/// Incremental SQL builder for the referential queries: FROM with joins, AND-ed WHEREs, ORDER BY.
pub(super) struct Query {
    pub(super) from: String,
    pub(super) wheres: Vec<String>,
    pub(super) params: Vec<Value>,
    pub(super) order: String,
}

impl Query {
    pub(super) fn new(select_from: &str) -> Self {
        Self {
            from: select_from.to_string(),
            wheres: vec![],
            params: vec![],
            order: String::new(),
        }
    }

    /// `field LIKE ('%' || ? || '%') ESCAPE '!'` over the accent-stripped field (jOOQ `contains`)
    pub(super) fn where_contains(&mut self, field: &str, search: &str) {
        self.wheres.push(format!(
            "UDF_STRIP_ACCENTS({field}) LIKE ('%' || ? || '%') ESCAPE '!'"
        ));
        self.params
            .push(Value::Text(escape_like(&strip_accents(search))));
    }

    pub(super) fn where_eq(&mut self, field: &str, value: &str) {
        self.wheres.push(format!("{field} = ?"));
        self.params.push(Value::Text(value.to_string()));
    }

    pub(super) fn where_in(&mut self, field: &str, ids: &BTreeSet<String>) {
        let (sql, params) = in_clause(field, ids);
        self.wheres.push(sql);
        self.params.extend(params);
    }

    pub(super) fn where_raw(&mut self, sql: &str) {
        self.wheres.push(sql.to_string());
    }

    pub(super) fn order_by(&mut self, order: &str) {
        self.order = format!(" ORDER BY {order}");
    }

    pub(super) fn where_parts(&self) -> (String, Vec<Value>) {
        let sql = if self.wheres.is_empty() {
            String::new()
        } else {
            format!(" WHERE {}", self.wheres.join(" AND "))
        };
        (sql, self.params.clone())
    }

    pub(super) fn into_sql(self) -> (String, Vec<Value>) {
        let (where_sql, params) = self.where_parts();
        (format!("{}{}{}", self.from, where_sql, self.order), params)
    }

    /// LIMIT/OFFSET is appended only for paged requests, matching jOOQ
    pub(super) fn paged_sql(mut self, page: &PageRequest) -> (String, Vec<Value>) {
        if !page.unpaged {
            self.order
                .push_str(&format!(" LIMIT {} OFFSET {}", page.size, page.offset()));
        }
        self.into_sql()
    }
}

pub(super) fn union_of(a: Query, b: Query) -> (String, Vec<Value>) {
    let (a_sql, a_params) = a.into_sql();
    let (b_sql, b_params) = b.into_sql();
    (
        format!("{a_sql} UNION {b_sql}"),
        [a_params, b_params].concat(),
    )
}

/// jOOQ `Field.in`: an empty collection renders the false condition `1 = 0`
pub(super) fn in_clause(field: &str, ids: &BTreeSet<String>) -> (String, Vec<Value>) {
    if ids.is_empty() {
        return ("1 = 0".to_string(), vec![]);
    }
    let ph = ids.iter().map(|_| "?").collect::<Vec<_>>().join(", ");
    (
        format!("{field} IN ({ph})"),
        ids.iter().map(|i| Value::Text(i.clone())).collect(),
    )
}

/// jOOQ escapes LIKE patterns with `!`
fn escape_like(value: &str) -> String {
    value
        .replace('!', "!!")
        .replace('%', "!%")
        .replace('_', "!_")
}
