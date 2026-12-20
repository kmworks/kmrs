//! The search results feed across series, books, collections and read lists.

use super::auth::require_auth;
use super::dto::{FeedDto, FeedGroupDto, FeedMetadataDto};
use super::feed::{book_dao, now_system, opds_json, series_dao};
use super::links::{collection_link, link_search, link_start, readlist_link, series_link};
use crate::auth::MaybeAuth;
use crate::error::ApiError;
use crate::http::base_url::base_url;
use crate::http::pagination::{QueryExt, QueryPageable};
use crate::webpub::to_opds_publication_dto;
use axum::extract::{Request, State};
use axum::response::{IntoResponse, Response};
use axum::Json;
use kmrs_core::search::{
    BookSearch, BooleanOp, SearchConditionBook, SearchConditionSeries, SearchContext, SeriesSearch,
    StringOp,
};
use kmrs_db::dto_dao::collection::CollectionDtoDao;
use kmrs_db::dto_dao::readlist::ReadListDtoDao;
use kmrs_db::dto_dao::{PageRequest, SortOrder};
use kmrs_media::detect;
use kmrs_service::state::AppState;

pub(super) async fn get_search_results(
    state: State<AppState>,
    auth: MaybeAuth,
    qp: QueryPageable,
    request: Request,
) -> Result<Response, ApiError> {
    let (parts, _body) = request.into_parts();
    let auth = match require_auth(&auth, &parts, &state) {
        Ok(a) => a,
        Err(r) => return Ok(*r),
    };
    let user = &auth.user;
    let base = base_url(&parts, &state.config);
    let ctx = SearchContext::of_user(user);
    let page = PageRequest {
        page: 0,
        size: 20,
        unpaged: false,
        sort: vec![SortOrder {
            property: "relevance".to_string(),
            descending: false,
        }],
    };

    let query = qp.params.first("query");
    let query_terms: Vec<&str> = query
        .map(|q| q.split_whitespace().collect())
        .unwrap_or_default();

    let mut series_conditions = vec![
        SearchConditionSeries::OneShot {
            operator: BooleanOp::IsFalse,
        },
        SearchConditionSeries::Deleted {
            deleted: BooleanOp::IsFalse,
        },
    ];
    for term in &query_terms {
        series_conditions.push(SearchConditionSeries::Title {
            title: StringOp::Contains {
                value: term.to_string(),
            },
        });
    }
    let results_series = series_dao(&state).find_all(
        &SeriesSearch {
            condition: Some(SearchConditionSeries::AllOf {
                conditions: series_conditions,
            }),
            full_text_search: None,
        },
        None,
        &ctx,
        &page,
    )?;

    let mut book_conditions = vec![SearchConditionBook::Deleted {
        deleted: BooleanOp::IsFalse,
    }];
    for term in &query_terms {
        book_conditions.push(SearchConditionBook::Title {
            title: StringOp::Contains {
                value: term.to_string(),
            },
        });
    }
    let results_books = book_dao(&state).find_all(
        &BookSearch {
            condition: Some(SearchConditionBook::AllOf {
                conditions: book_conditions,
            }),
            full_text_search: None,
        },
        &ctx,
        &page,
    )?;

    let authorized = user.get_authorized_library_ids(None);
    let results_collections = CollectionDtoDao::new(state.db.clone())
        .with_searcher(Some(kmrs_service::search_index::searcher(&state)))
        .find_all(
            authorized.as_ref(),
            authorized.as_ref(),
            query,
            &page,
            &user.restrictions,
        )?;
    let results_readlists = ReadListDtoDao::new(state.db.clone())
        .with_searcher(Some(kmrs_service::search_index::searcher(&state)))
        .find_all(
            authorized.as_ref(),
            authorized.as_ref(),
            query,
            &page,
            &user.restrictions,
        )?;

    let mut groups = vec![];
    if !results_series.items.is_empty() {
        groups.push(FeedGroupDto {
            metadata: FeedMetadataDto {
                title: "Series".to_string(),
                ..Default::default()
            },
            navigation: results_series
                .items
                .iter()
                .map(|s| series_link(&base, s))
                .collect(),
            ..Default::default()
        });
    }
    if !results_books.items.is_empty() {
        groups.push(FeedGroupDto {
            metadata: FeedMetadataDto {
                title: "Books".to_string(),
                ..Default::default()
            },
            publications: results_books
                .items
                .iter()
                .map(|b| to_opds_publication_dto(b, &base, detect::IMAGE_JPEG))
                .collect(),
            ..Default::default()
        });
    }
    if !results_collections.items.is_empty() {
        groups.push(FeedGroupDto {
            metadata: FeedMetadataDto {
                title: "Collections".to_string(),
                ..Default::default()
            },
            navigation: results_collections
                .items
                .iter()
                .map(|c| collection_link(&base, c))
                .collect(),
            ..Default::default()
        });
    }
    if !results_readlists.items.is_empty() {
        groups.push(FeedGroupDto {
            metadata: FeedMetadataDto {
                title: "Read Lists".to_string(),
                ..Default::default()
            },
            navigation: results_readlists
                .items
                .iter()
                .map(|r| readlist_link(&base, r))
                .collect(),
            ..Default::default()
        });
    }

    Ok(opds_json(
        Json(FeedDto {
            metadata: FeedMetadataDto {
                title: "Search results".to_string(),
                modified: Some(now_system()),
                ..Default::default()
            },
            links: vec![link_start(&base), link_search(&base)],
            groups,
            ..Default::default()
        })
        .into_response(),
    ))
}

#[cfg(test)]
mod tests {

    use crate::routes::collections::tests::{call, exec, get, seed_base, test_state, ADMIN_KEY};
    use crate::routes::opds_v2::router;
    use crate::routes::opds_v2::test_support::{json, seed_readlist};
    use axum::http::StatusCode;

    #[tokio::test]
    async fn search_results_groups() {
        let state = test_state();
        seed_base(&state.db);
        seed_readlist(&state.db, "r1", "My List", true, &["b1"]);
        exec(
            &state.db,
            "UPDATE BOOK_METADATA SET TITLE = 'Alpha book' WHERE BOOK_ID = 'b1'",
            [],
        );
        // lucene search drives collections/readlists
        state
            .search_index
            .add_documents(vec![
                kmrs_search::EntityDoc {
                    entity: kmrs_core::task::LuceneEntity::Collection,
                    id: "c2".to_string(),
                    fields: vec![("name".to_string(), "another".to_string())],
                },
                kmrs_search::EntityDoc {
                    entity: kmrs_core::task::LuceneEntity::ReadList,
                    id: "r1".to_string(),
                    fields: vec![("name".to_string(), "My List".to_string())],
                },
            ])
            .unwrap();
        state.search_index.commit().unwrap();

        let (status, _, body) = call(
            &state,
            router(),
            get("/opds/v2/search?query=alpha", ADMIN_KEY),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let feed = json(&body);
        assert_eq!(feed["metadata"]["title"], "Search results");
        let group_titles: Vec<&str> = feed["groups"]
            .as_array()
            .unwrap()
            .iter()
            .map(|g| g["metadata"]["title"].as_str().unwrap())
            .collect();
        assert_eq!(group_titles, ["Series", "Books"]);
        // no self link on the search feed
        assert!(!feed["links"]
            .as_array()
            .unwrap()
            .iter()
            .any(|l| l["rel"] == "self"));

        let (status, _, body) = call(
            &state,
            router(),
            get("/opds/v2/search?query=another", ADMIN_KEY),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let feed = json(&body);
        let group_titles: Vec<&str> = feed["groups"]
            .as_array()
            .unwrap()
            .iter()
            .map(|g| g["metadata"]["title"].as_str().unwrap())
            .collect();
        assert_eq!(group_titles, ["Collections"]);

        let (status, _, body) = call(
            &state,
            router(),
            get("/opds/v2/search?query=list", ADMIN_KEY),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let feed = json(&body);
        let group_titles: Vec<&str> = feed["groups"]
            .as_array()
            .unwrap()
            .iter()
            .map(|g| g["metadata"]["title"].as_str().unwrap())
            .collect();
        assert_eq!(group_titles, ["Read Lists"]);
    }
}
