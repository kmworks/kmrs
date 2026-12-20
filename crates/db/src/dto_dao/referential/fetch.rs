//! Row fetch helpers turning a built query into typed values, plus the page count.

use super::query::Query;
use super::ReferentialDao;
use crate::error::Result;
use kmrs_core::model::common::Author;
use rusqlite::types::Value;
use rusqlite::Row;
use std::collections::BTreeSet;
use time::Date;

impl ReferentialDao {
    pub(super) fn fetch_authors(&self, q: Query) -> Result<Vec<Author>> {
        let (sql, params) = q.into_sql();
        self.fetch_map(&sql, params, |row| {
            let name: String = row.get(0)?;
            let role: String = row.get(1)?;
            Ok(Author::new(&name, &role))
        })
    }

    pub(super) fn fetch_strings(&self, q: Query) -> Result<Vec<String>> {
        let (sql, params) = q.into_sql();
        self.fetch_map(&sql, params, |row| row.get::<_, String>(0))
    }

    /// Plain (non-DISTINCT) selects whose duplicates are removed like jOOQ's `fetchSet`,
    /// keeping the SQL ORDER BY
    pub(super) fn fetch_strings_dedup(&self, q: Query) -> Result<Vec<String>> {
        let (sql, params) = q.into_sql();
        let rows = self.fetch_map(&sql, params, |row| row.get::<_, String>(0))?;
        let mut seen = BTreeSet::new();
        Ok(rows
            .into_iter()
            .filter(|s| seen.insert(s.clone()))
            .collect())
    }

    /// UNION tag queries: jOOQ `fetchSet`, sorted with the same ICU-based
    /// natural sort as the `COLLATION_UNICODE_3` SQL collation.
    pub(super) fn fetch_sorted_tags(&self, sql: &str, params: Vec<Value>) -> Result<Vec<String>> {
        let mut tags = self.fetch_map(sql, params, |row| row.get::<_, String>(0))?;
        tags.sort_by(|a, b| kmrs_core::sort_locale::compare_natural(a, b));
        Ok(tags)
    }

    pub(super) fn fetch_ints(&self, q: Query) -> Result<Vec<Option<i32>>> {
        let (sql, params) = q.into_sql();
        self.fetch_map(&sql, params, |row| row.get::<_, Option<i32>>(0))
    }

    pub(super) fn fetch_dates(&self, q: Query) -> Result<Vec<Date>> {
        let (sql, params) = q.into_sql();
        self.fetch_map(&sql, params, |row| {
            let s: String = row.get(0)?;
            kmrs_core::time_codec::parse_date(&s)
                .ok_or_else(|| crate::dao::invalid_column(row, 0, "date", &s))
        })
    }

    pub(super) fn fetch_map<T>(
        &self,
        sql: &str,
        params: Vec<Value>,
        mut map: impl FnMut(&Row<'_>) -> rusqlite::Result<T>,
    ) -> Result<Vec<T>> {
        let conn = self.db.ro()?;
        let mut stmt = conn.prepare(sql)?;
        let mut rows = stmt.query(rusqlite::params_from_iter(params))?;
        let mut out = Vec::new();
        while let Some(row) = rows.next()? {
            out.push(map(row)?);
        }
        Ok(out)
    }

    pub(super) fn count(&self, sql: &str, params: &[Value]) -> Result<i64> {
        let conn = self.db.ro()?;
        let n = conn.query_row(sql, rusqlite::params_from_iter(params), |r| {
            r.get::<_, i64>(0)
        })?;
        Ok(n)
    }
}
