//! The series detail feed with its tag facets.

use super::auth::require_auth;
use super::dto::{FacetDto, FeedDto, FeedMetadataDto};
use super::feed::{book_dao, non_empty, opds_json, series_dao, utc_to_system_zone};
use super::links::{link_page, link_search, link_self_href, link_start, url_builder};
use super::{rel, MEDIATYPE_OPDS_JSON};
use crate::auth::MaybeAuth;
use crate::error::ApiError;
use crate::http::base_url::base_url;
use crate::http::pagination::{QueryExt, QueryPageable};
use crate::routes::restriction;
use crate::webpub::{to_opds_publication_dto, WPLinkDto};
use axum::extract::{Path, Request, State};
use axum::response::{IntoResponse, Response};
use axum::Json;
use kmrs_core::model::media::MediaStatus;
use kmrs_core::search::{BookSearch, BooleanOp, Equality, SearchConditionBook, SearchContext};
use kmrs_db::dto_dao::referential::ReferentialDao;
use kmrs_db::dto_dao::{PageRequest, SortOrder};
use kmrs_media::detect;
use kmrs_service::state::AppState;

pub(super) async fn get_one_series(
    state: State<AppState>,
    auth: MaybeAuth,
    qp: QueryPageable,
    Path(id): Path<String>,
    request: Request,
) -> Result<Response, ApiError> {
    let (parts, _body) = request.into_parts();
    let auth = match require_auth(&auth, &parts, &state) {
        Ok(a) => a,
        Err(r) => return Ok(*r),
    };
    let user = &auth.user;
    let base = base_url(&parts, &state.config);
    let Some(series) = series_dao(&state).find_by_id(&id, &user.id)? else {
        return Err(ApiError::not_found(""));
    };
    restriction::check_series_dto(user, &series)?;

    let tag = qp.params.first("tag");
    let mut conditions = vec![
        SearchConditionBook::SeriesId {
            operator: Equality::Is {
                value: series.id.clone(),
            },
        },
        SearchConditionBook::MediaStatus {
            operator: Equality::Is {
                value: MediaStatus::Ready,
            },
        },
        SearchConditionBook::Deleted {
            deleted: BooleanOp::IsFalse,
        },
    ];
    if let Some(tag) = tag {
        conditions.push(SearchConditionBook::Tag {
            tag: kmrs_core::search::EqualityNullable::Is {
                value: tag.to_string(),
            },
        });
    }
    let page = PageRequest {
        page: qp.pageable.page,
        size: qp.pageable.size,
        unpaged: false,
        sort: vec![SortOrder {
            property: "metadata.numberSort".to_string(),
            descending: false,
        }],
    };
    let entries = book_dao(&state).find_all(
        &BookSearch {
            condition: Some(SearchConditionBook::AllOf { conditions }),
            full_text_search: None,
        },
        &SearchContext::of_user(user),
        &page,
    )?;

    let uri = url_builder(&base, &format!("series/{id}"));
    let tag_links: Vec<WPLinkDto> = ReferentialDao::new(state.db.clone())
        .find_all_book_tags_by_series(&series.id, None)?
        .into_iter()
        .map(|t| {
            let is_current = tag == Some(t.as_str());
            WPLinkDto {
                title: Some(t.clone()),
                href: Some(format!("{uri}?tag={t}")),
                type_: Some(MEDIATYPE_OPDS_JSON.to_string()),
                rel: is_current.then(|| rel::SELF.to_string()),
                ..Default::default()
            }
        })
        .collect();
    let facets = if tag_links.is_empty() {
        vec![]
    } else {
        vec![FacetDto {
            metadata: FeedMetadataDto {
                title: "Tag".to_string(),
                ..Default::default()
            },
            links: tag_links,
        }]
    };

    let description = {
        let s = series.metadata.summary.trim();
        if s.is_empty() {
            non_empty(series.books_metadata.summary.clone())
        } else {
            Some(series.metadata.summary.clone())
        }
    };

    let mut links = vec![
        link_self_href(uri.clone()),
        link_start(&base),
        link_search(&base),
    ];
    links.extend(link_page(&uri, &page, entries.total));

    Ok(opds_json(
        Json(FeedDto {
            metadata: FeedMetadataDto {
                title: series.metadata.title.clone(),
                modified: Some(utc_to_system_zone(series.last_modified)),
                description,
                items_per_page: Some(page.size),
                current_page: Some(page.page + 1),
                number_of_items: Some(entries.total),
                ..Default::default()
            },
            links,
            publications: entries
                .items
                .iter()
                .map(|b| to_opds_publication_dto(b, &base, detect::IMAGE_JPEG))
                .collect(),
            facets,
            ..Default::default()
        })
        .into_response(),
    ))
}

#[cfg(test)]
mod tests {

    use crate::routes::collections::tests::{call, exec, get, seed_base, test_state, ADMIN_KEY};
    use crate::routes::opds_v2::router;
    use crate::routes::opds_v2::test_support::{json, seed_tag};
    use axum::http::StatusCode;

    #[tokio::test]
    async fn series_detail_facets_and_publications() {
        let state = test_state();
        seed_base(&state.db);
        seed_tag(&state.db, "b1", "seinen");
        exec(
            &state.db,
            "UPDATE BOOK_METADATA_AGGREGATION SET SUMMARY = 'agg summary' WHERE SERIES_ID = 's1'",
            [],
        );
        let (status, _, body) = call(&state, router(), get("/opds/v2/series/s1", ADMIN_KEY)).await;
        assert_eq!(status, StatusCode::OK);
        let feed = json(&body);
        assert_eq!(feed["metadata"]["title"], "Alpha");
        // metadata.summary is blank -> aggregated books summary
        assert_eq!(feed["metadata"]["description"], "agg summary");
        assert_eq!(feed["metadata"]["numberOfItems"], 2);
        assert_eq!(feed["facets"][0]["metadata"]["title"], "Tag");
        assert_eq!(feed["facets"][0]["links"][0]["title"], "seinen");
        assert_eq!(
            feed["facets"][0]["links"][0]["href"],
            "http://localhost/opds/v2/series/s1?tag=seinen"
        );
        assert!(feed["facets"][0]["links"][0]["rel"].is_null());

        let publication = &feed["publications"][0];
        assert_eq!(publication["metadata"]["numberOfPages"], 10);
        assert_eq!(
            publication["metadata"]["belongsTo"]["series"][0]["name"],
            "Alpha"
        );
        assert_eq!(
            publication["metadata"]["belongsTo"]["series"][0]["position"],
            1.0
        );
        assert_eq!(publication["images"][0]["type"], "image/jpeg");
        let links = publication["links"].as_array().unwrap();
        let self_link = links.iter().find(|l| l["rel"] == "self").unwrap();
        assert_eq!(self_link["type"], "application/divina+json");
        let acquisition = links
            .iter()
            .find(|l| l["rel"] == "http://opds-spec.org/acquisition")
            .unwrap();
        assert_eq!(acquisition["type"], "application/vnd.comicbook+zip");
        let progression = links
            .iter()
            .find(|l| l["rel"] == "http://www.cantook.com/api/progression")
            .unwrap();
        assert_eq!(
            progression["type"],
            "application/vnd.readium.progression+json"
        );
        assert_eq!(
            progression["properties"]["authenticate"]["href"],
            "http://localhost/opds/v2/auth"
        );
    }
}
