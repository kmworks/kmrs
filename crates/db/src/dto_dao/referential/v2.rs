//! v2 referential queries, all paged through `find_generic`, which mirrors the jOOQ query
//! shape: table-driven joins, restriction/library/filter conditions, DISTINCT select, count + page.

use super::query::{in_clause, Query, U3};
use super::ReferentialDao;
use crate::dto_dao::{DtoPage, PageRequest};
use crate::error::Result;
use crate::search_sql::{content_restrictions_condition, RequiredJoin};
use kmrs_core::dto::book::NotableEntityDto;
use kmrs_core::dto::common::AuthorDto;
use kmrs_core::model::common::{Author, NotableEntity};
use kmrs_core::search::{FilterBy, FilterByEntity, FilterTags, SearchContext};
use rusqlite::types::Value;
use rusqlite::Row;

impl ReferentialDao {
    pub fn find_authors(
        &self,
        ctx: &SearchContext,
        search: Option<&str>,
        role: Option<&str>,
        filter_by: Option<&FilterBy>,
        page: &PageRequest,
    ) -> Result<DtoPage<AuthorDto>> {
        let extra_condition = role.map(|r| {
            (
                "BOOK_METADATA_AUTHOR.ROLE = ?".to_string(),
                vec![Value::Text(r.to_string())],
            )
        });
        self.find_generic(
            ctx,
            search,
            filter_by,
            page,
            "BOOK_METADATA_AUTHOR",
            Some("BOOK_METADATA_AUTHOR.NAME"),
            None,
            Some("BOOK_METADATA_AUTHOR.BOOK_ID"),
            &["BOOK_METADATA_AUTHOR.ROLE"],
            extra_condition,
            None,
            |row| {
                let name: String = row.get(0)?;
                let role: String = row.get(1)?;
                Ok(Some(AuthorDto::from(&Author::new(&name, &role))))
            },
        )
    }

    pub fn find_authors_roles(
        &self,
        ctx: &SearchContext,
        filter_by: Option<&FilterBy>,
        page: &PageRequest,
    ) -> Result<DtoPage<String>> {
        self.find_generic(
            ctx,
            None,
            filter_by,
            page,
            "BOOK_METADATA_AUTHOR",
            None,
            None,
            Some("BOOK_METADATA_AUTHOR.BOOK_ID"),
            &["BOOK_METADATA_AUTHOR.ROLE"],
            None,
            Some("BOOK_METADATA_AUTHOR.ROLE"),
            |row| Ok(Some(row.get::<_, String>(0)?)),
        )
    }

    pub fn find_authors_names(
        &self,
        ctx: &SearchContext,
        search: Option<&str>,
        role: Option<&str>,
        filter_by: Option<&FilterBy>,
        page: &PageRequest,
    ) -> Result<DtoPage<String>> {
        let extra_condition = role.map(|r| {
            (
                "BOOK_METADATA_AUTHOR.ROLE = ?".to_string(),
                vec![Value::Text(r.to_string())],
            )
        });
        self.find_generic(
            ctx,
            search,
            filter_by,
            page,
            "BOOK_METADATA_AUTHOR",
            Some("BOOK_METADATA_AUTHOR.NAME"),
            None,
            Some("BOOK_METADATA_AUTHOR.BOOK_ID"),
            &[],
            extra_condition,
            None,
            |row| Ok(Some(row.get::<_, String>(0)?)),
        )
    }

    pub fn find_notable_entities(
        &self,
        ctx: &SearchContext,
        search: Option<&str>,
        kind: Option<&str>,
        filter_by: Option<&FilterBy>,
        page: &PageRequest,
    ) -> Result<DtoPage<NotableEntityDto>> {
        let extra_condition = kind.map(|k| {
            (
                "BOOK_METADATA_NOTABLE_ENTITIES.KIND = ?".to_string(),
                vec![Value::Text(k.to_string())],
            )
        });
        self.find_generic(
            ctx,
            search,
            filter_by,
            page,
            "BOOK_METADATA_NOTABLE_ENTITIES",
            Some("BOOK_METADATA_NOTABLE_ENTITIES.NAME"),
            None,
            Some("BOOK_METADATA_NOTABLE_ENTITIES.BOOK_ID"),
            &["BOOK_METADATA_NOTABLE_ENTITIES.KIND"],
            extra_condition,
            None,
            |row| {
                let name: String = row.get(0)?;
                let kind: String = row.get(1)?;
                // the domain construction normalizes kind/name, matching `toDomain().toDto()`
                let entity = NotableEntity::new(&kind, &name);
                Ok(Some(NotableEntityDto {
                    kind: entity.kind,
                    name: entity.name,
                }))
            },
        )
    }

    pub fn find_notable_entities_kinds(
        &self,
        ctx: &SearchContext,
        filter_by: Option<&FilterBy>,
        page: &PageRequest,
    ) -> Result<DtoPage<String>> {
        self.find_generic(
            ctx,
            None,
            filter_by,
            page,
            "BOOK_METADATA_NOTABLE_ENTITIES",
            None,
            None,
            Some("BOOK_METADATA_NOTABLE_ENTITIES.BOOK_ID"),
            &["BOOK_METADATA_NOTABLE_ENTITIES.KIND"],
            None,
            Some("BOOK_METADATA_NOTABLE_ENTITIES.KIND"),
            |row| Ok(Some(row.get::<_, String>(0)?)),
        )
    }

    pub fn find_notable_entities_names(
        &self,
        ctx: &SearchContext,
        search: Option<&str>,
        kind: Option<&str>,
        filter_by: Option<&FilterBy>,
        page: &PageRequest,
    ) -> Result<DtoPage<String>> {
        let extra_condition = kind.map(|k| {
            (
                "BOOK_METADATA_NOTABLE_ENTITIES.KIND = ?".to_string(),
                vec![Value::Text(k.to_string())],
            )
        });
        self.find_generic(
            ctx,
            search,
            filter_by,
            page,
            "BOOK_METADATA_NOTABLE_ENTITIES",
            Some("BOOK_METADATA_NOTABLE_ENTITIES.NAME"),
            None,
            Some("BOOK_METADATA_NOTABLE_ENTITIES.BOOK_ID"),
            &[],
            extra_condition,
            None,
            |row| Ok(Some(row.get::<_, String>(0)?)),
        )
    }

    pub fn find_genres(
        &self,
        ctx: &SearchContext,
        search: Option<&str>,
        filter_by: Option<&FilterBy>,
        page: &PageRequest,
    ) -> Result<DtoPage<String>> {
        require_library_or_collection(filter_by);
        self.find_generic(
            ctx,
            search,
            filter_by,
            page,
            "SERIES_METADATA_GENRE",
            Some("GENRE"),
            Some("SERIES_METADATA_GENRE.SERIES_ID"),
            None,
            &[],
            None,
            None,
            |row| Ok(Some(row.get::<_, String>(0)?)),
        )
    }

    pub fn find_sharing_labels(
        &self,
        ctx: &SearchContext,
        search: Option<&str>,
        filter_by: Option<&FilterBy>,
        page: &PageRequest,
    ) -> Result<DtoPage<String>> {
        require_library_or_collection(filter_by);
        self.find_generic(
            ctx,
            search,
            filter_by,
            page,
            "SERIES_METADATA_SHARING",
            Some("LABEL"),
            Some("SERIES_METADATA_SHARING.SERIES_ID"),
            None,
            &[],
            None,
            None,
            |row| Ok(Some(row.get::<_, String>(0)?)),
        )
    }

    pub fn find_languages(
        &self,
        ctx: &SearchContext,
        search: Option<&str>,
        filter_by: Option<&FilterBy>,
        page: &PageRequest,
    ) -> Result<DtoPage<String>> {
        require_library_or_collection(filter_by);
        self.find_generic(
            ctx,
            search,
            filter_by,
            page,
            "SERIES_METADATA",
            Some("LANGUAGE"),
            Some("SERIES_METADATA.SERIES_ID"),
            None,
            &[],
            Some(("LANGUAGE <> ''".to_string(), vec![])),
            None,
            |row| Ok(Some(row.get::<_, String>(0)?)),
        )
    }

    pub fn find_publishers(
        &self,
        ctx: &SearchContext,
        search: Option<&str>,
        filter_by: Option<&FilterBy>,
        page: &PageRequest,
    ) -> Result<DtoPage<String>> {
        require_library_or_collection(filter_by);
        self.find_generic(
            ctx,
            search,
            filter_by,
            page,
            "SERIES_METADATA",
            Some("PUBLISHER"),
            Some("SERIES_METADATA.SERIES_ID"),
            None,
            &[],
            Some(("PUBLISHER <> ''".to_string(), vec![])),
            None,
            |row| Ok(Some(row.get::<_, String>(0)?)),
        )
    }

    pub fn find_tags(
        &self,
        ctx: &SearchContext,
        search: Option<&str>,
        filter_by: Option<&FilterBy>,
        include_tags: FilterTags,
        page: &PageRequest,
    ) -> Result<DtoPage<String>> {
        let (table, series_id_field, book_id_field) = match include_tags {
            FilterTags::Series => (
                "SERIES_METADATA_TAG",
                Some("SERIES_METADATA_TAG.SERIES_ID"),
                None,
            ),
            FilterTags::Book => ("BOOK_METADATA_TAG", None, Some("BOOK_METADATA_TAG.BOOK_ID")),
            FilterTags::Both => (
                "SERIES_AND_BOOK_TAG",
                Some("SERIES_AND_BOOK_TAG.SERIES_ID"),
                None,
            ),
        };
        self.find_generic(
            ctx,
            search,
            filter_by,
            page,
            table,
            Some("TAG"),
            series_id_field,
            book_id_field,
            &[],
            None,
            None,
            |row| Ok(Some(row.get::<_, String>(0)?)),
        )
    }

    pub fn find_age_ratings(
        &self,
        ctx: &SearchContext,
        filter_by: Option<&FilterBy>,
        page: &PageRequest,
    ) -> Result<DtoPage<i32>> {
        require_library_or_collection(filter_by);
        // NULL age ratings are counted in the total but dropped from the items, as in komga
        self.find_generic(
            ctx,
            None,
            filter_by,
            page,
            "SERIES_METADATA",
            None,
            Some("SERIES_METADATA.SERIES_ID"),
            None,
            &["AGE_RATING"],
            None,
            Some("AGE_RATING"),
            |row| row.get::<_, Option<i32>>(0),
        )
    }

    pub fn find_series_release_years(
        &self,
        ctx: &SearchContext,
        filter_by: Option<&FilterBy>,
        page: &PageRequest,
    ) -> Result<DtoPage<String>> {
        require_library_or_collection(filter_by);
        let restriction = content_restrictions_condition(&ctx.restrictions);

        let mut q = Query::new(
            "SELECT DISTINCT CAST(STRFTIME('%Y', BOOK_METADATA_AGGREGATION.RELEASE_DATE) AS INTEGER) \
             FROM BOOK_METADATA_AGGREGATION",
        );
        if restriction.joins.contains(&RequiredJoin::SeriesMetadata) {
            q.from
            .push_str(" INNER JOIN SERIES_METADATA ON BOOK_METADATA_AGGREGATION.SERIES_ID = SERIES_METADATA.SERIES_ID");
        }
        let library_join = ctx.library_ids.as_ref().is_some_and(|ids| !ids.is_empty())
            || filter_by.map(|f| f.type_) == Some(FilterByEntity::Library);
        if library_join {
            q.from
                .push_str(" LEFT JOIN SERIES ON BOOK_METADATA_AGGREGATION.SERIES_ID = SERIES.ID");
        }
        if filter_by.map(|f| f.type_) == Some(FilterByEntity::Collection) {
            q.from
            .push_str(" LEFT JOIN COLLECTION_SERIES ON BOOK_METADATA_AGGREGATION.SERIES_ID = COLLECTION_SERIES.SERIES_ID");
        }
        // unreachable from the v2 controller (only LIBRARY/COLLECTION filters are accepted),
        // kept for parity with the Kotlin query
        if filter_by.map(|f| f.type_) == Some(FilterByEntity::ReadList) {
            q.from.push_str(
                " LEFT JOIN BOOK ON BOOK_METADATA_AGGREGATION.SERIES_ID = BOOK.SERIES_ID \
                        LEFT JOIN READLIST_BOOK ON BOOK.ID = READLIST_BOOK.BOOK_ID",
            );
        }

        if !restriction.sql.is_empty() {
            q.wheres.push(restriction.sql);
            q.params.extend(restriction.params);
        }
        if let Some(ids) = &ctx.library_ids {
            let (sql, params) = in_clause("SERIES.LIBRARY_ID", ids);
            q.wheres.push(sql);
            q.params.extend(params);
        }
        if let Some(fb) = filter_by {
            let field = match fb.type_ {
                FilterByEntity::Library => "SERIES.LIBRARY_ID",
                FilterByEntity::Collection => "COLLECTION_SERIES.COLLECTION_ID",
                FilterByEntity::Series => "BOOK_METADATA_AGGREGATION.SERIES_ID",
                FilterByEntity::ReadList => "READLIST_BOOK.READLIST_ID",
            };
            let (sql, params) = in_clause(field, &fb.ids);
            q.wheres.push(sql);
            q.params.extend(params);
        }

        let (where_sql, where_params) = q.where_parts();
        let count_sql = format!("SELECT COUNT(*) FROM ({}{})", q.from, where_sql);
        let total = self.count(&count_sql, &where_params)?;

        q.order_by("BOOK_METADATA_AGGREGATION.RELEASE_DATE DESC");
        let (sql, params) = q.paged_sql(page);
        // NULL release dates are counted in the total but dropped from the items, as in komga
        let items = self.fetch_map(&sql, params, |row| row.get::<_, Option<i64>>(0))?;
        let items = items
            .into_iter()
            .flatten()
            .map(|year| year.to_string())
            .collect();

        Ok(DtoPage {
            items,
            total,
            sorted: true,
        })
    }

    /// `ReferentialDao.findGeneric`: DISTINCT select over a referential table with
    /// restriction/library/filter conditions resolved through BOOK / SERIES joins.
    #[allow(clippy::too_many_arguments)]
    fn find_generic<T>(
        &self,
        ctx: &SearchContext,
        search: Option<&str>,
        filter_by: Option<&FilterBy>,
        page: &PageRequest,
        table: &str,
        searchable_field: Option<&str>,
        series_id_field: Option<&str>,
        book_id_field: Option<&str>,
        extra_fields: &[&str],
        extra_condition: Option<(String, Vec<Value>)>,
        sort_field: Option<&str>,
        mut map: impl FnMut(&Row<'_>) -> rusqlite::Result<Option<T>>,
    ) -> Result<DtoPage<T>> {
        assert!(
            series_id_field.is_some() || book_id_field.is_some(),
            "at least one of series_id_field/book_id_field is required"
        );
        let restriction = content_restrictions_condition(&ctx.restrictions);

        let series_id_required = matches!(
            filter_by.map(|f| f.type_),
            Some(FilterByEntity::Series | FilterByEntity::Collection | FilterByEntity::Library)
        ) || restriction.joins.contains(&RequiredJoin::SeriesMetadata)
            || ctx.library_ids.as_ref().is_some_and(|ids| !ids.is_empty());
        let book_id_required = filter_by.map(|f| f.type_) == Some(FilterByEntity::ReadList);

        let effective_series_id_field = series_id_field.unwrap_or("BOOK.SERIES_ID");
        let effective_book_id_field = book_id_field.unwrap_or("BOOK.ID");

        let mut fields: Vec<&str> = Vec::new();
        if let Some(f) = searchable_field {
            fields.push(f);
        }
        fields.extend_from_slice(extra_fields);
        let mut q = Query::new(&format!(
            "SELECT DISTINCT {} FROM {table}",
            fields.join(", ")
        ));

        if series_id_required && series_id_field.is_none() {
            q.from.push_str(&format!(
                " INNER JOIN BOOK ON {effective_book_id_field} = BOOK.ID"
            ));
        }
        if book_id_required && book_id_field.is_none() {
            q.from.push_str(&format!(
                " INNER JOIN BOOK ON {} = BOOK.SERIES_ID",
                series_id_field.unwrap()
            ));
        }
        if restriction.joins.contains(&RequiredJoin::SeriesMetadata) && table != "SERIES_METADATA" {
            q.from
            .push_str(&format!(" INNER JOIN SERIES_METADATA ON {effective_series_id_field} = SERIES_METADATA.SERIES_ID"));
        }
        if ctx.library_ids.as_ref().is_some_and(|ids| !ids.is_empty())
            || filter_by.map(|f| f.type_) == Some(FilterByEntity::Library)
        {
            q.from.push_str(&format!(
                " LEFT JOIN SERIES ON {effective_series_id_field} = SERIES.ID"
            ));
        }
        if filter_by.map(|f| f.type_) == Some(FilterByEntity::Collection) {
            q.from
            .push_str(&format!(" LEFT JOIN COLLECTION_SERIES ON {effective_series_id_field} = COLLECTION_SERIES.SERIES_ID"));
        }
        if filter_by.map(|f| f.type_) == Some(FilterByEntity::ReadList) {
            q.from.push_str(&format!(
                " LEFT JOIN READLIST_BOOK ON {effective_book_id_field} = READLIST_BOOK.BOOK_ID"
            ));
        }

        if !restriction.sql.is_empty() {
            q.wheres.push(restriction.sql);
            q.params.extend(restriction.params);
        }
        if let Some((sql, params)) = extra_condition {
            q.wheres.push(sql);
            q.params.extend(params);
        }
        if let (Some(search), Some(field)) = (search, searchable_field) {
            q.where_contains(field, search);
        }
        if let Some(ids) = &ctx.library_ids {
            let (sql, params) = in_clause("SERIES.LIBRARY_ID", ids);
            q.wheres.push(sql);
            q.params.extend(params);
        }
        if let Some(fb) = filter_by {
            let field = match fb.type_ {
                FilterByEntity::Library => "SERIES.LIBRARY_ID",
                FilterByEntity::Collection => "COLLECTION_SERIES.COLLECTION_ID",
                FilterByEntity::Series => effective_series_id_field,
                FilterByEntity::ReadList => "READLIST_BOOK.READLIST_ID",
            };
            let (sql, params) = in_clause(field, &fb.ids);
            q.wheres.push(sql);
            q.params.extend(params);
        }

        let (where_sql, where_params) = q.where_parts();
        // lazily counted like komga 1.29's PageableExtension: unpaged queries skip the COUNT
        // and report the fetched size
        let total = if page.unpaged {
            None
        } else {
            let count_sql = format!("SELECT COUNT(*) FROM ({}{})", q.from, where_sql);
            Some(self.count(&count_sql, &where_params)?)
        };

        let order = sort_field
            .map(str::to_string)
            .or_else(|| searchable_field.map(|f| format!("{f} {U3}")));
        if let Some(order) = order {
            q.order_by(&order);
        }
        let (sql, params) = q.paged_sql(page);

        let mut items = Vec::new();
        let conn = self.db.ro()?;
        let mut stmt = conn.prepare(&sql)?;
        let mut rows = stmt.query(rusqlite::params_from_iter(params))?;
        while let Some(row) = rows.next()? {
            if let Some(item) = map(row)? {
                items.push(item);
            }
        }

        // every v2 caller passes an explicit Sort in komga, so the page is always sorted
        let total = total.unwrap_or(items.len() as i64);
        Ok(DtoPage {
            items,
            total,
            sorted: true,
        })
    }
}

/// Kotlin `require(filterBy.type in setOf(LIBRARY, COLLECTION))`: unreachable from the v2
/// controllers, which only ever build those two filter types.
fn require_library_or_collection(filter_by: Option<&FilterBy>) {
    assert!(
        filter_by.is_none()
            || matches!(
                filter_by.map(|f| f.type_),
                Some(FilterByEntity::Library | FilterByEntity::Collection)
            ),
        "filterBy type must be LIBRARY or COLLECTION"
    );
}

#[cfg(test)]
mod tests {
    use super::super::fixtures::*;
    use super::*;
    use crate::dto_dao::SortOrder;
    use kmrs_core::model::user::{AgeRestriction, AllowExclude, ContentRestrictions};
    use std::collections::BTreeSet;

    #[test]
    fn v2_authors_filters() {
        let db = db();
        seed(&db);
        let dao = ReferentialDao::new(db.clone());
        let ctx = ctx_all(None);

        let page = dao
            .find_authors(&ctx, None, None, None, &page_req())
            .unwrap();
        assert_eq!(page.total, 2);
        assert_eq!(
            page.items,
            vec![
                AuthorDto::from(&Author::new("Miura", "writer")),
                AuthorDto::from(&Author::new("Stan", "writer")),
            ]
        );

        // search on name (accent-stripped contains)
        let page = dao
            .find_authors(&ctx, Some("miu"), None, None, &page_req())
            .unwrap();
        assert_eq!(page.items.len(), 1);

        // role filter
        let page = dao
            .find_authors(&ctx, None, Some("colorist"), None, &page_req())
            .unwrap();
        assert_eq!(page.total, 0);

        // filter by series
        let fb = FilterBy {
            type_: FilterByEntity::Series,
            ids: ids(&["s1"]),
        };
        let page = dao
            .find_authors(&ctx, None, None, Some(&fb), &page_req())
            .unwrap();
        assert_eq!(
            page.items,
            vec![AuthorDto::from(&Author::new("Miura", "writer"))]
        );

        // filter by readlist (b1 + b3)
        let fb = FilterBy {
            type_: FilterByEntity::ReadList,
            ids: ids(&["r1"]),
        };
        let page = dao
            .find_authors(&ctx, None, None, Some(&fb), &page_req())
            .unwrap();
        assert_eq!(page.total, 2);

        // filter by collection
        let fb = FilterBy {
            type_: FilterByEntity::Collection,
            ids: ids(&["c1"]),
        };
        let page = dao
            .find_authors(&ctx, None, None, Some(&fb), &page_req())
            .unwrap();
        assert_eq!(
            page.items,
            vec![AuthorDto::from(&Author::new("Miura", "writer"))]
        );

        // names with role filter
        let page = dao
            .find_authors_names(&ctx, None, Some("writer"), None, &page_req())
            .unwrap();
        assert_eq!(page.items, vec!["Miura", "Stan"]);
        let page = dao
            .find_authors_names(&ctx, None, Some("artist"), None, &page_req())
            .unwrap();
        assert_eq!(page.total, 0);

        // roles
        let page = dao.find_authors_roles(&ctx, None, &page_req()).unwrap();
        assert_eq!(page.items, vec!["writer"]);
    }

    #[test]
    fn v2_genres_sharing_languages_publishers() {
        let db = db();
        seed(&db);
        let dao = ReferentialDao::new(db.clone());
        let ctx = ctx_all(None);

        let page = dao.find_genres(&ctx, None, None, &page_req()).unwrap();
        assert_eq!(page.items, vec!["action", "drama"]);

        let fb = FilterBy {
            type_: FilterByEntity::Library,
            ids: ids(&["l1"]),
        };
        let page = dao.find_genres(&ctx, None, Some(&fb), &page_req()).unwrap();
        assert_eq!(page.items, vec!["action"]);

        let fb = FilterBy {
            type_: FilterByEntity::Collection,
            ids: ids(&["c1"]),
        };
        let page = dao
            .find_sharing_labels(&ctx, None, Some(&fb), &page_req())
            .unwrap();
        assert_eq!(page.items, vec!["kid"]);

        let page = dao.find_languages(&ctx, None, None, &page_req()).unwrap();
        assert_eq!(page.items, vec!["en", "ja"]);
        let page = dao
            .find_languages(&ctx, Some("e"), None, &page_req())
            .unwrap();
        assert_eq!(page.items, vec!["en"]);

        let page = dao.find_publishers(&ctx, None, None, &page_req()).unwrap();
        assert_eq!(page.items, vec!["P1", "P2"]);
    }

    #[test]
    fn v2_tags_include_modes() {
        let db = db();
        seed(&db);
        let dao = ReferentialDao::new(db.clone());
        let ctx = ctx_all(None);

        let page = dao
            .find_tags(&ctx, None, None, FilterTags::Series, &page_req())
            .unwrap();
        assert_eq!(page.items, vec!["st1", "st2"]);

        let page = dao
            .find_tags(&ctx, None, None, FilterTags::Book, &page_req())
            .unwrap();
        assert_eq!(page.items, vec!["bt1", "bt2"]);

        // BOTH reads through the SERIES_AND_BOOK_TAG view (aggregation tags + series tags)
        let page = dao
            .find_tags(&ctx, None, None, FilterTags::Both, &page_req())
            .unwrap();
        assert_eq!(page.items, vec!["bt1", "bt2", "st1", "st2"]);

        // filter by readlist works only for the book side (series_id is resolved through BOOK)
        let fb = FilterBy {
            type_: FilterByEntity::ReadList,
            ids: ids(&["r1"]),
        };
        let page = dao
            .find_tags(&ctx, None, Some(&fb), FilterTags::Book, &page_req())
            .unwrap();
        assert_eq!(page.items, vec!["bt1", "bt2"]);
    }

    #[test]
    fn v2_release_years() {
        let db = db();
        seed(&db);
        let dao = ReferentialDao::new(db.clone());
        let ctx = ctx_all(None);

        let page = dao
            .find_series_release_years(&ctx, None, &page_req())
            .unwrap();
        assert_eq!(page.items, vec!["2023", "2021"]);
        assert_eq!(page.total, 2);

        let fb = FilterBy {
            type_: FilterByEntity::Library,
            ids: ids(&["l1"]),
        };
        let page = dao
            .find_series_release_years(&ctx, Some(&fb), &page_req())
            .unwrap();
        assert_eq!(page.items, vec!["2021"]);
    }

    #[test]
    fn v2_release_years_null_counts_but_is_not_listed() {
        let db = db();
        seed(&db);
        // a series with aggregation row but no release date
        series(&db, "s2-null", "l2");
        exec(
            &db,
            "INSERT INTO BOOK_METADATA_AGGREGATION (SERIES_ID) VALUES ('s2-null')",
            [],
        );
        let dao = ReferentialDao::new(db.clone());
        let ctx = ctx_all(None);

        let page = dao
            .find_series_release_years(&ctx, None, &page_req())
            .unwrap();
        assert_eq!(page.items, vec!["2023", "2021"]);
        // the NULL year is a distinct row: counted, not listed
        assert_eq!(page.total, 3);
    }

    #[test]
    fn v2_age_ratings() {
        let db = db();
        seed(&db);
        let dao = ReferentialDao::new(db.clone());
        let ctx = ctx_all(None);

        let page = dao.find_age_ratings(&ctx, None, &page_req()).unwrap();
        assert_eq!(page.items, vec![18]);
        // NULL is a distinct value: counted, not listed
        assert_eq!(page.total, 2);
    }

    #[test]
    fn v2_content_restrictions_apply() {
        let db = db();
        seed(&db);
        let dao = ReferentialDao::new(db.clone());

        // allow only age <= 12: s1 (18) is excluded, and s2 (no age rating) is not allowed either
        let ctx = SearchContext {
            user_id: None,
            restrictions: ContentRestrictions::new(
                Some(AgeRestriction {
                    age: 12,
                    restriction: AllowExclude::AllowOnly,
                }),
                BTreeSet::new(),
                BTreeSet::new(),
            ),
            library_ids: None,
        };
        assert_eq!(
            dao.find_genres(&ctx, None, None, &page_req())
                .unwrap()
                .total,
            0
        );

        // exclude age >= 15: s1 (18) is filtered out, s2 (no age rating) stays
        let ctx = SearchContext {
            user_id: None,
            restrictions: ContentRestrictions::new(
                Some(AgeRestriction {
                    age: 15,
                    restriction: AllowExclude::Exclude,
                }),
                BTreeSet::new(),
                BTreeSet::new(),
            ),
            library_ids: None,
        };
        let page = dao.find_genres(&ctx, None, None, &page_req()).unwrap();
        assert_eq!(page.items, vec!["drama"]);
        let page = dao.find_publishers(&ctx, None, None, &page_req()).unwrap();
        assert_eq!(page.items, vec!["P2"]);
        let page = dao
            .find_series_release_years(&ctx, None, &page_req())
            .unwrap();
        assert_eq!(page.items, vec!["2023"]);
    }

    #[test]
    fn v2_authorized_libraries_apply() {
        let db = db();
        seed(&db);
        let dao = ReferentialDao::new(db.clone());

        let mut ctx = ctx_all(None);
        ctx.library_ids = Some(ids(&["l2"]));
        let page = dao.find_genres(&ctx, None, None, &page_req()).unwrap();
        assert_eq!(page.items, vec!["drama"]);
        let page = dao
            .find_authors(&ctx, None, None, None, &page_req())
            .unwrap();
        assert_eq!(
            page.items,
            vec![AuthorDto::from(&Author::new("Stan", "writer"))]
        );

        // an empty authorization set matches nothing
        ctx.library_ids = Some(BTreeSet::new());
        let page = dao.find_genres(&ctx, None, None, &page_req()).unwrap();
        assert_eq!(page.total, 0);
    }

    #[test]
    fn v2_pagination() {
        let db = db();
        seed(&db);
        for i in 0..25 {
            exec(
                &db,
                "INSERT INTO BOOK_METADATA_AUTHOR (BOOK_ID, NAME, ROLE) VALUES ('b1', ?, 'writer')",
                [format!("Author{i:02}")],
            );
        }
        let dao = ReferentialDao::new(db.clone());
        let ctx = ctx_all(None);

        let paged = PageRequest {
            page: 1,
            size: 10,
            unpaged: false,
            sort: vec![SortOrder {
                property: "name".into(),
                descending: false,
            }],
        };
        let page = dao.find_authors(&ctx, None, None, None, &paged).unwrap();
        assert_eq!(page.total, 27);
        assert_eq!(page.items.len(), 10);
        assert_eq!(page.items[0].name, "Author10");
        assert!(page.sorted);

        // unpaged returns everything in one page
        let unpaged = PageRequest {
            page: 0,
            size: 10,
            unpaged: true,
            sort: vec![],
        };
        let page = dao.find_authors(&ctx, None, None, None, &unpaged).unwrap();
        assert_eq!(page.items.len(), 27);
    }
}
