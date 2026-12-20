//! Library-scoped catalog feeds (recommended and browse) and the library access and
//! navigation helpers the other library-scoped feeds share.

use super::auth::require_auth;
use super::dto::{FeedDto, FeedGroupDto, FeedMetadataDto};
use super::feed::{
    at_system_zone, book_dao, feed_metadata_page, now_system, opds_json, series_dao,
};
use super::links::{
    library_link, link_page, link_search, link_self_href, link_start, series_link, url_builder,
    wp_link,
};
use super::{rel, MEDIATYPE_OPDS_JSON};
use crate::auth::MaybeAuth;
use crate::error::ApiError;
use crate::http::base_url::base_url;
use crate::http::pagination::{QueryExt, QueryPageable};
use crate::webpub::{to_opds_publication_dto, WPLinkDto};
use axum::extract::{Path, Request, State};
use axum::response::{IntoResponse, Response};
use axum::Json;
use kmrs_core::model::library::Library;
use kmrs_core::model::media::MediaStatus;
use kmrs_core::model::user::KomgaUser;
use kmrs_core::search::{
    BookSearch, BooleanOp, Equality, ReadStatus, SearchConditionBook, SearchConditionSeries,
    SearchContext, SeriesSearch,
};
use kmrs_db::dao::library::LibraryDao;
use kmrs_db::dto_dao::collection::CollectionDtoDao;
use kmrs_db::dto_dao::readlist::ReadListDtoDao;
use kmrs_db::dto_dao::referential::ReferentialDao;
use kmrs_db::dto_dao::{PageRequest, SortOrder};
use kmrs_media::detect;
use kmrs_service::state::AppState;
use std::collections::BTreeSet;

const RECOMMENDED_ITEMS_NUMBER: u32 = 5;

pub(super) fn check_library_access(
    state: &AppState,
    user: &KomgaUser,
    library_id: Option<&str>,
) -> Result<(Option<Library>, Option<BTreeSet<String>>), ApiError> {
    let library = match library_id {
        Some(id) => {
            let Some(library) = LibraryDao::new(state.db.clone()).find_by_id(id)? else {
                return Err(ApiError::not_found(""));
            };
            if !user.can_access_library(&library.id) {
                return Err(ApiError::forbidden(""));
            }
            Some(library)
        }
        None => None,
    };
    let authorized = user.get_authorized_library_ids(
        library_id
            .map(|id| BTreeSet::from([id.to_string()]))
            .as_ref(),
    );
    Ok((library, authorized))
}

pub(super) fn get_library_navigation(
    state: &AppState,
    user: &KomgaUser,
    base: &str,
    library_id: Option<&str>,
) -> Result<Vec<WPLinkDto>, ApiError> {
    let uri = url_builder(
        base,
        &format!(
            "libraries{}",
            library_id.map(|id| format!("/{id}")).unwrap_or_default()
        ),
    );
    let probe = PageRequest {
        page: 0,
        size: 1,
        unpaged: false,
        sort: vec![],
    };
    let belongs = library_id.map(|id| BTreeSet::from([id.to_string()]));
    let collections = CollectionDtoDao::new(state.db.clone())
        .with_searcher(Some(kmrs_service::search_index::searcher(state)))
        .find_all(belongs.as_ref(), None, None, &probe, &user.restrictions)?;
    let readlists = ReadListDtoDao::new(state.db.clone())
        .with_searcher(Some(kmrs_service::search_index::searcher(state)))
        .find_all(belongs.as_ref(), None, None, &probe, &user.restrictions)?;
    let mut nav = vec![
        wp_link(
            "Recommended",
            rel::SUBSECTION,
            uri.clone(),
            MEDIATYPE_OPDS_JSON,
        ),
        wp_link(
            "Browse",
            rel::SUBSECTION,
            format!("{uri}/browse"),
            MEDIATYPE_OPDS_JSON,
        ),
    ];
    if !collections.items.is_empty() {
        nav.push(wp_link(
            "Collections",
            rel::SUBSECTION,
            format!("{uri}/collections"),
            MEDIATYPE_OPDS_JSON,
        ));
    }
    if !readlists.items.is_empty() {
        nav.push(wp_link(
            "Read lists",
            rel::SUBSECTION,
            format!("{uri}/readlists"),
            MEDIATYPE_OPDS_JSON,
        ));
    }
    // smart lists are global, not library-scoped, so they only appear on the root catalog
    if library_id.is_none() && kmrs_service::smart_list::any_visible(state, user)? {
        nav.push(wp_link(
            "Smart lists",
            rel::SUBSECTION,
            "smart-lists".to_string(),
            MEDIATYPE_OPDS_JSON,
        ));
    }
    Ok(nav)
}

fn libraries_feed_group(
    state: &AppState,
    user: &KomgaUser,
    base: &str,
) -> Result<FeedGroupDto, ApiError> {
    let dao = LibraryDao::new(state.db.clone());
    let libraries = if user.can_access_all_libraries() {
        dao.find_all()?
    } else {
        dao.find_all()?
            .into_iter()
            .filter(|l| user.shared_libraries_ids.contains(&l.id))
            .collect()
    };
    Ok(FeedGroupDto {
        metadata: FeedMetadataDto {
            title: "Libraries".to_string(),
            ..Default::default()
        },
        links: vec![link_self_href(url_builder(base, "libraries"))],
        navigation: libraries.iter().map(|l| library_link(base, l)).collect(),
        ..Default::default()
    })
}

pub(super) async fn get_libraries_recommended_root(
    state: State<AppState>,
    auth: MaybeAuth,
    request: Request,
) -> Result<Response, ApiError> {
    libraries_recommended(state.0, auth, request, None).await
}

pub(super) async fn get_libraries_recommended(
    state: State<AppState>,
    auth: MaybeAuth,
    Path(id): Path<String>,
    request: Request,
) -> Result<Response, ApiError> {
    libraries_recommended(state.0, auth, request, Some(id)).await
}

async fn libraries_recommended(
    state: AppState,
    auth: MaybeAuth,
    request: Request,
    library_id: Option<String>,
) -> Result<Response, ApiError> {
    let (parts, _body) = request.into_parts();
    let auth = match require_auth(&auth, &parts, &state) {
        Ok(a) => a,
        Err(r) => return Ok(*r),
    };
    let user = &auth.user;
    let base = base_url(&parts, &state.config);
    let (library, authorized) = check_library_access(&state, user, library_id.as_deref())?;
    let ctx = SearchContext::of_user(user);
    let page_5 = PageRequest {
        page: 0,
        size: RECOMMENDED_ITEMS_NUMBER,
        unpaged: false,
        sort: vec![],
    };

    let library_book_condition = |conditions: &mut Vec<SearchConditionBook>| {
        if let Some(l) = &library {
            conditions.insert(
                0,
                SearchConditionBook::LibraryId {
                    operator: Equality::Is {
                        value: l.id.clone(),
                    },
                },
            );
        }
    };

    let mut conditions = vec![
        SearchConditionBook::ReadStatus {
            operator: Equality::Is {
                value: ReadStatus::InProgress,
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
    library_book_condition(&mut conditions);
    let keep_reading = book_dao(&state).find_all(
        &BookSearch {
            condition: Some(SearchConditionBook::AllOf { conditions }),
            full_text_search: None,
        },
        &ctx,
        &PageRequest {
            sort: vec![SortOrder {
                property: "readProgress.readDate".to_string(),
                descending: true,
            }],
            ..page_5.clone()
        },
    )?;

    let on_deck = book_dao(&state).find_all_on_deck(
        &user.id,
        authorized.as_ref(),
        &user.restrictions,
        state.settings.get().recent_reading_since(),
        &page_5,
    )?;

    let mut conditions = vec![
        SearchConditionBook::MediaStatus {
            operator: Equality::Is {
                value: MediaStatus::Ready,
            },
        },
        SearchConditionBook::Deleted {
            deleted: BooleanOp::IsFalse,
        },
    ];
    library_book_condition(&mut conditions);
    let latest_books = book_dao(&state).find_all(
        &BookSearch {
            condition: Some(SearchConditionBook::AllOf { conditions }),
            full_text_search: None,
        },
        &ctx,
        &PageRequest {
            sort: vec![SortOrder {
                property: "createdDate".to_string(),
                descending: true,
            }],
            ..page_5.clone()
        },
    )?;

    let mut series_conditions = vec![
        SearchConditionSeries::Deleted {
            deleted: BooleanOp::IsFalse,
        },
        SearchConditionSeries::OneShot {
            operator: BooleanOp::IsFalse,
        },
    ];
    if let Some(l) = &library {
        series_conditions.insert(
            0,
            SearchConditionSeries::LibraryId {
                operator: Equality::Is {
                    value: l.id.clone(),
                },
            },
        );
    }
    let latest_series = series_dao(&state).find_all(
        &SeriesSearch {
            condition: Some(SearchConditionSeries::AllOf {
                conditions: series_conditions,
            }),
            full_text_search: None,
        },
        None,
        &ctx,
        &PageRequest {
            sort: vec![SortOrder {
                property: "lastModified".to_string(),
                descending: true,
            }],
            ..page_5.clone()
        },
    )?;

    let uri = url_builder(
        &base,
        &format!(
            "libraries{}",
            library
                .as_ref()
                .map(|l| format!("/{}", l.id))
                .unwrap_or_default()
        ),
    );
    let navigation = get_library_navigation(&state, user, &base, library_id.as_deref())?;

    let mut groups = vec![];
    if library.is_none() {
        groups.push(libraries_feed_group(&state, user, &base)?);
    }
    if !keep_reading.items.is_empty() {
        groups.push(FeedGroupDto {
            metadata: feed_metadata_page("Keep Reading", &page_5, keep_reading.total),
            links: vec![wp_link(
                "Keep Reading",
                rel::SELF,
                format!("{uri}/keep-reading"),
                MEDIATYPE_OPDS_JSON,
            )],
            publications: keep_reading
                .items
                .iter()
                .map(|b| to_opds_publication_dto(b, &base, detect::IMAGE_JPEG))
                .collect(),
            ..Default::default()
        });
    }
    if !on_deck.items.is_empty() {
        groups.push(FeedGroupDto {
            metadata: feed_metadata_page("On Deck", &page_5, on_deck.total),
            links: vec![wp_link(
                "On Deck",
                rel::SELF,
                format!("{uri}/on-deck"),
                MEDIATYPE_OPDS_JSON,
            )],
            publications: on_deck
                .items
                .iter()
                .map(|b| to_opds_publication_dto(b, &base, detect::IMAGE_JPEG))
                .collect(),
            ..Default::default()
        });
    }
    if !latest_books.items.is_empty() {
        groups.push(FeedGroupDto {
            metadata: feed_metadata_page("Latest Books", &page_5, latest_books.total),
            links: vec![wp_link(
                "Latest Books",
                rel::SELF,
                format!("{uri}/books/latest"),
                MEDIATYPE_OPDS_JSON,
            )],
            publications: latest_books
                .items
                .iter()
                .map(|b| to_opds_publication_dto(b, &base, detect::IMAGE_JPEG))
                .collect(),
            ..Default::default()
        });
    }
    if !latest_series.items.is_empty() {
        groups.push(FeedGroupDto {
            metadata: feed_metadata_page("Latest Series", &page_5, latest_series.total),
            links: vec![wp_link(
                "Latest Series",
                rel::SELF,
                format!("{uri}/series/latest"),
                MEDIATYPE_OPDS_JSON,
            )],
            navigation: latest_series
                .items
                .iter()
                .map(|s| series_link(&base, s))
                .collect(),
            ..Default::default()
        });
    }

    let feed = FeedDto {
        metadata: FeedMetadataDto {
            title: format!(
                "{} - Recommended",
                library
                    .as_ref()
                    .map(|l| l.name.clone())
                    .unwrap_or_else(|| "All libraries".to_string())
            ),
            modified: Some(
                library
                    .as_ref()
                    .map(|l| at_system_zone(l.last_modified_date))
                    .unwrap_or_else(now_system),
            ),
            ..Default::default()
        },
        links: vec![link_self_href(uri), link_start(&base), link_search(&base)],
        navigation,
        groups,
        ..Default::default()
    };
    Ok(opds_json(Json(feed).into_response()))
}

pub(super) async fn get_libraries_browse_root(
    state: State<AppState>,
    auth: MaybeAuth,
    qp: QueryPageable,
    request: Request,
) -> Result<Response, ApiError> {
    libraries_browse(state.0, auth, request, qp, None).await
}

pub(super) async fn get_libraries_browse(
    state: State<AppState>,
    auth: MaybeAuth,
    qp: QueryPageable,
    Path(id): Path<String>,
    request: Request,
) -> Result<Response, ApiError> {
    libraries_browse(state.0, auth, request, qp, Some(id)).await
}

async fn libraries_browse(
    state: AppState,
    auth: MaybeAuth,
    request: Request,
    qp: QueryPageable,
    library_id: Option<String>,
) -> Result<Response, ApiError> {
    let (parts, _body) = request.into_parts();
    let auth = match require_auth(&auth, &parts, &state) {
        Ok(a) => a,
        Err(r) => return Ok(*r),
    };
    let user = &auth.user;
    let base = base_url(&parts, &state.config);
    let (library, authorized) = check_library_access(&state, user, library_id.as_deref())?;
    let ctx = SearchContext::of_user(user);
    let page = PageRequest {
        page: qp.pageable.page,
        size: qp.pageable.size,
        unpaged: false,
        sort: vec![SortOrder {
            property: "metadata.titleSort".to_string(),
            descending: false,
        }],
    };

    let publishers = qp.params.all("publisher");
    let mut conditions = vec![];
    if let Some(l) = &library {
        conditions.push(SearchConditionSeries::LibraryId {
            operator: Equality::Is {
                value: l.id.clone(),
            },
        });
    }
    if !publishers.is_empty() {
        conditions.push(SearchConditionSeries::AllOf {
            conditions: publishers
                .iter()
                .map(|p| SearchConditionSeries::Publisher {
                    publisher: Equality::Is { value: p.clone() },
                })
                .collect(),
        });
    }
    conditions.push(SearchConditionSeries::Deleted {
        deleted: BooleanOp::IsFalse,
    });

    let entries = series_dao(&state).find_all(
        &SeriesSearch {
            condition: Some(SearchConditionSeries::AllOf { conditions }),
            full_text_search: None,
        },
        None,
        &ctx,
        &page,
    )?;

    let uri = url_builder(
        &base,
        &format!(
            "libraries{}/browse",
            library
                .as_ref()
                .map(|l| format!("/{}", l.id))
                .unwrap_or_default()
        ),
    );
    let navigation = get_library_navigation(&state, user, &base, library_id.as_deref())?;

    let publisher_links: Vec<WPLinkDto> = ReferentialDao::new(state.db.clone())
        .find_all_publishers(authorized.as_ref())?
        .into_iter()
        .map(|p| WPLinkDto {
            title: Some(p.clone()),
            href: Some(format!("{uri}?publisher={p}")),
            type_: Some(MEDIATYPE_OPDS_JSON.to_string()),
            ..Default::default()
        })
        .collect();

    let mut groups = vec![FeedGroupDto {
        metadata: FeedMetadataDto {
            title: "Series".to_string(),
            ..Default::default()
        },
        navigation: entries
            .items
            .iter()
            .map(|s| series_link(&base, s))
            .collect(),
        ..Default::default()
    }];
    if !publisher_links.is_empty() {
        groups.push(FeedGroupDto {
            metadata: FeedMetadataDto {
                title: "Publisher".to_string(),
                ..Default::default()
            },
            navigation: publisher_links,
            ..Default::default()
        });
    }

    let mut links = vec![
        link_self_href(uri.clone()),
        link_start(&base),
        link_search(&base),
    ];
    links.extend(link_page(&uri, &page, entries.total));

    Ok(opds_json(
        Json(FeedDto {
            metadata: FeedMetadataDto {
                title: library
                    .as_ref()
                    .map(|l| l.name.clone())
                    .unwrap_or_else(|| "All libraries".to_string()),
                modified: Some(
                    library
                        .as_ref()
                        .map(|l| at_system_zone(l.last_modified_date))
                        .unwrap_or_else(now_system),
                ),
                items_per_page: Some(page.size),
                current_page: Some(page.page + 1),
                number_of_items: Some(entries.total),
                ..Default::default()
            },
            links,
            navigation,
            groups,
            ..Default::default()
        })
        .into_response(),
    ))
}

#[cfg(test)]
mod tests {

    use crate::routes::collections::tests::{
        call, get, seed_base, test_state, ADMIN_KEY, USER_KEY,
    };
    use crate::routes::opds_v2::router;
    use crate::routes::opds_v2::test_support::{admin_id, json, seed_read_progress, seed_rps};
    use axum::http::{header, StatusCode};

    #[tokio::test]
    async fn catalog_feed_groups() {
        let state = test_state();
        seed_base(&state.db);
        let admin = admin_id(&state.db);
        // s1: b1 read, b2 unread -> on deck b2; s2: b3 in progress -> keep reading b3
        seed_read_progress(&state.db, "b1", &admin, 10, true);
        seed_rps(&state.db, "s1", &admin, 1, 0);
        seed_read_progress(&state.db, "b3", &admin, 3, false);
        seed_rps(&state.db, "s2", &admin, 0, 1);

        let (status, headers, body) =
            call(&state, router(), get("/opds/v2/catalog", ADMIN_KEY)).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            headers[header::CONTENT_TYPE].to_str().unwrap(),
            "application/opds+json"
        );
        let feed = json(&body);
        assert_eq!(feed["metadata"]["title"], "All libraries - Recommended");
        assert!(feed["metadata"]["modified"].is_string());
        assert_eq!(feed["links"][0]["rel"], "self");
        assert_eq!(feed["links"][1]["rel"], "start");
        assert_eq!(feed["links"][2]["rel"], "search");
        assert_eq!(feed["links"][2]["templated"], true);
        assert_eq!(
            feed["links"][2]["href"],
            "http://localhost/opds/v2/search{?query}"
        );
        let nav_titles: Vec<&str> = feed["navigation"]
            .as_array()
            .unwrap()
            .iter()
            .map(|l| l["title"].as_str().unwrap())
            .collect();
        assert_eq!(nav_titles, ["Recommended", "Browse", "Collections"]);

        let group_titles: Vec<&str> = feed["groups"]
            .as_array()
            .unwrap()
            .iter()
            .map(|g| g["metadata"]["title"].as_str().unwrap())
            .collect();
        assert_eq!(
            group_titles,
            [
                "Libraries",
                "Keep Reading",
                "On Deck",
                "Latest Books",
                "Latest Series"
            ]
        );
        let groups = feed["groups"].as_array().unwrap();
        assert_eq!(groups[0]["links"][0]["rel"], "self");
        assert_eq!(
            groups[0]["links"][0]["href"],
            "http://localhost/opds/v2/libraries"
        );
        assert_eq!(groups[0]["navigation"].as_array().unwrap().len(), 2);

        assert_eq!(groups[1]["metadata"]["itemsPerPage"], 5);
        assert_eq!(groups[1]["metadata"]["currentPage"], 1);
        assert_eq!(groups[1]["metadata"]["numberOfItems"], 1);
        assert_eq!(groups[1]["publications"].as_array().unwrap().len(), 1);
        assert_eq!(groups[2]["metadata"]["numberOfItems"], 1);
        assert_eq!(groups[3]["metadata"]["numberOfItems"], 4);
        assert_eq!(groups[4]["navigation"].as_array().unwrap().len(), 3);

        // publications carry images and the progression link
        let publication = &groups[1]["publications"][0];
        assert_eq!(publication["images"][0]["type"], "image/jpeg");
        assert_eq!(
            publication["images"][0]["properties"]["authenticate"]["type"],
            "application/opds-authentication+json"
        );
        let link_rels: Vec<Option<&str>> = publication["links"]
            .as_array()
            .unwrap()
            .iter()
            .map(|l| l["rel"].as_str())
            .collect();
        assert!(link_rels.contains(&Some("self")));
        assert!(link_rels.contains(&Some("http://opds-spec.org/acquisition")));
        assert!(link_rels.contains(&Some("http://www.cantook.com/api/progression")));
    }

    #[tokio::test]
    async fn library_recommended_scoped() {
        let state = test_state();
        seed_base(&state.db);
        let (status, _, body) =
            call(&state, router(), get("/opds/v2/libraries/l1", ADMIN_KEY)).await;
        assert_eq!(status, StatusCode::OK);
        let feed = json(&body);
        assert_eq!(feed["metadata"]["title"], "l1 - Recommended");
        let group_titles: Vec<&str> = feed["groups"]
            .as_array()
            .unwrap()
            .iter()
            .map(|g| g["metadata"]["title"].as_str().unwrap())
            .collect();
        assert!(!group_titles.contains(&"Libraries"));
        // latest series is scoped to l1
        let latest = feed["groups"]
            .as_array()
            .unwrap()
            .iter()
            .find(|g| g["metadata"]["title"] == "Latest Series")
            .unwrap();
        assert_eq!(latest["navigation"].as_array().unwrap().len(), 2);
    }

    #[tokio::test]
    async fn browse_feed_publisher_group() {
        let state = test_state();
        seed_base(&state.db);
        let (status, _, body) = call(
            &state,
            router(),
            get("/opds/v2/libraries/browse", ADMIN_KEY),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let feed = json(&body);
        assert_eq!(feed["metadata"]["title"], "All libraries");
        let series_group = &feed["groups"][0];
        assert_eq!(series_group["metadata"]["title"], "Series");
        let series_titles: Vec<&str> = series_group["navigation"]
            .as_array()
            .unwrap()
            .iter()
            .map(|l| l["title"].as_str().unwrap())
            .collect();
        assert_eq!(series_titles, ["Alpha", "beta", "Gamma"]);
        let publisher_group = &feed["groups"][1];
        assert_eq!(publisher_group["metadata"]["title"], "Publisher");
        assert_eq!(publisher_group["navigation"].as_array().unwrap().len(), 3);
        assert_eq!(
            publisher_group["navigation"][0]["href"],
            "http://localhost/opds/v2/libraries/browse?publisher=pub-s1"
        );
        // publisher filter narrows the series list
        let (status, _, body) = call(
            &state,
            router(),
            get("/opds/v2/libraries/browse?publisher=pub-s1", ADMIN_KEY),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let feed = json(&body);
        assert_eq!(feed["groups"][0]["navigation"].as_array().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn libraries_feed_group_for_limited_user() {
        let state = test_state();
        seed_base(&state.db);
        let (status, _, body) = call(&state, router(), get("/opds/v2/catalog", USER_KEY)).await;
        assert_eq!(status, StatusCode::OK);
        let feed = json(&body);
        let libraries_group = &feed["groups"][0];
        assert_eq!(libraries_group["metadata"]["title"], "Libraries");
        assert_eq!(libraries_group["navigation"].as_array().unwrap().len(), 1);
        assert_eq!(libraries_group["navigation"][0]["title"], "l1");
    }
}
