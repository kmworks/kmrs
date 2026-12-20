//! Smart list feeds (a kmrs extension), scoped to the lists visible to the user.

use super::atom::{atom_response, write_feed, AtomLink, Entry, EntryNav, Feed};
use super::feed::{
    at_zone, entries_with_series_title, link_page, link_start, now_zoned, page_request,
    series_entry_nav,
};
use super::urls::uri;
use crate::auth::RequireAuth;
use crate::error::ApiError;
use crate::http::base_url::base_url_from_headers;
use crate::http::pagination::QueryPageable;
use axum::extract::{Path, State};
use axum::http::HeaderMap;
use axum::response::Response;
use kmrs_core::search::*;
use kmrs_db::dto_dao::book::BookDtoDao;
use kmrs_db::dto_dao::series::SeriesDtoDao;
use kmrs_db::dto_dao::{DtoPage, SortOrder as DbSortOrder};
use kmrs_service::state::AppState;

pub(super) async fn get_smart_lists(
    State(state): State<AppState>,
    auth: RequireAuth,
    headers: HeaderMap,
    query: QueryPageable,
) -> Result<Response, ApiError> {
    let base = base_url_from_headers(&headers, &state.config);
    let user = &auth.0.user;
    let lists = kmrs_service::smart_list::find_visible_lists(&state, user)?;

    // in-memory paging like the list API: the count of lists stays small
    let total = lists.len() as i64;
    let size = query.pageable.size.max(1) as usize;
    let offset = (query.pageable.page as usize) * size;
    let items: Vec<kmrs_core::model::smart_list::SmartList> =
        lists.into_iter().skip(offset).take(size).collect();

    let builder = uri(&base, "/smart-lists");
    let page = DtoPage {
        items: items.clone(),
        total,
        sorted: true,
    };
    let mut links = vec![AtomLink::nav("self", builder.clone()), link_start(&base)];
    links.extend(link_page(
        &builder,
        &page,
        query.pageable.page,
        query.pageable.size,
    ));

    Ok(atom_response(write_feed(&Feed {
        id: "allSmartLists".to_string(),
        title: "Smart lists".to_string(),
        updated: now_zoned(),
        entries: items
            .iter()
            .map(|l| smart_list_entry_nav(l, &base))
            .collect(),
        links,
    })))
}

fn smart_list_entry_nav(smart_list: &kmrs_core::model::smart_list::SmartList, base: &str) -> Entry {
    Entry::Nav(EntryNav {
        title: smart_list.name.clone(),
        updated: at_zone(smart_list.last_modified_date),
        id: smart_list.id.clone(),
        content: format!(
            "{} smart list{}",
            smart_list.target.as_str(),
            if smart_list.summary.is_empty() {
                String::new()
            } else {
                format!(" — {}", smart_list.summary)
            },
        ),
        link: AtomLink::nav(
            "subsection",
            uri(base, &format!("/smart-lists/{}", smart_list.id)),
        ),
    })
}

pub(super) async fn get_one_smart_list(
    State(state): State<AppState>,
    auth: RequireAuth,
    headers: HeaderMap,
    Path(id): Path<String>,
    query: QueryPageable,
) -> Result<Response, ApiError> {
    let base = base_url_from_headers(&headers, &state.config);
    let user = &auth.0.user;
    let smart_list = kmrs_service::smart_list::find_visible(&state, user, &id)?
        .ok_or_else(|| ApiError::not_found(""))?;
    let ctx = SearchContext::of_user(user);
    let searcher = Some(kmrs_service::search_index::searcher(&state));
    // the sort property is target-specific: the series DAO drops unknown keys, which
    // would leave SERIES feeds unordered and pagination unstable
    let page = page_request(
        query.pageable.page,
        query.pageable.size,
        vec![DbSortOrder {
            property: kmrs_service::smart_list::opds_sort_property(smart_list.target).into(),
            descending: false,
        }],
    );

    let (entries, total) = match smart_list.target {
        kmrs_core::model::smart_list::SmartListTarget::Book => {
            let search = kmrs_service::smart_list::opds_book_search(&smart_list)?;
            let books_page = BookDtoDao::new(state.db.clone())
                .with_searcher(searcher)
                .find_all(&search, &ctx, &page)?;
            let total = books_page.total;
            (
                entries_with_series_title(&state, &books_page.items, &base)?,
                total,
            )
        }
        kmrs_core::model::smart_list::SmartListTarget::Series => {
            let search = kmrs_service::smart_list::opds_series_search(&smart_list)?;
            let series_page = SeriesDtoDao::new(state.db.clone())
                .with_searcher(searcher)
                .find_all(&search, None, &ctx, &page)?;
            let total = series_page.total;
            (
                series_page
                    .items
                    .iter()
                    .map(|s| series_entry_nav(s, &base))
                    .collect(),
                total,
            )
        }
    };

    let builder = uri(&base, &format!("/smart-lists/{id}"));
    // link_page only reads the total
    let page_info = DtoPage::<()> {
        items: vec![],
        total,
        sorted: true,
    };
    let mut links = vec![AtomLink::nav("self", builder.clone()), link_start(&base)];
    links.extend(link_page(
        &builder,
        &page_info,
        query.pageable.page,
        query.pageable.size,
    ));

    Ok(atom_response(write_feed(&Feed {
        id: smart_list.id.clone(),
        title: smart_list.name.clone(),
        updated: at_zone(smart_list.last_modified_date),
        entries,
        links,
    })))
}

#[cfg(test)]
mod tests {
    use crate::routes::opds_v1::test_support::{
        admin, authed, body_string, seed_book, seed_library, seed_series, seed_user, test_app,
        test_state, ADMIN_KEY,
    };
    use axum::http::StatusCode;
    use kmrs_core::time_codec::now_utc;
    use tower::ServiceExt;

    #[tokio::test]
    async fn smart_lists_feeds_follow_visibility() {
        use kmrs_core::model::smart_list::{SmartList, SmartListTarget, SmartListVisibility};

        let state = test_state();
        let admin_user = admin(&state);
        let user = seed_user(&state, "user@komga.org", &[], "user-key");
        let user3 = seed_user(&state, "u3@komga.org", &[], "u3-key");
        seed_user(&state, "u4@komga.org", &[], "u4-key");
        seed_library(&state, "lib1", "Library One");
        seed_series(&state, "s1", "lib1", "Berserk");
        seed_series(&state, "s2", "lib1", "Naruto");
        seed_book(&state, "b1", "s1", "lib1", "Berserk v1");
        seed_book(&state, "b2", "s2", "lib1", "Naruto v1");
        state
            .db
            .rw()
            .unwrap()
            .execute(
                "INSERT INTO BOOK_METADATA_TAG (TAG, BOOK_ID) VALUES ('manga', 'b1')",
                [],
            )
            .unwrap();

        let make_list = |owner: &kmrs_core::model::user::KomgaUser,
                         name: &str,
                         visibility: SmartListVisibility,
                         target: SmartListTarget,
                         search_json: &str| {
            kmrs_service::smart_list::add_smart_list(
                &state,
                SmartList {
                    id: String::new(),
                    name: name.into(),
                    summary: String::new(),
                    owner_user_id: owner.id.clone(),
                    target,
                    visibility,
                    search_json: search_json.into(),
                    created_date: now_utc(),
                    last_modified_date: now_utc(),
                },
                &[],
            )
            .unwrap()
        };
        let manga_filter = r#"{"condition":{"tag":{"operator":"is","value":"manga"}}}"#;
        let private_list = make_list(
            &user,
            "priv",
            SmartListVisibility::Private,
            SmartListTarget::Book,
            manga_filter,
        );
        let public_list = make_list(
            &admin_user,
            "pub",
            SmartListVisibility::Public,
            SmartListTarget::Book,
            manga_filter,
        );
        let series_list = make_list(
            &user,
            "all-series",
            SmartListVisibility::Private,
            SmartListTarget::Series,
            r#"{"condition":null}"#,
        );

        // release dates make the default ordering observable: b2 (2020) sorts before b1 (2021)
        let conn = state.db.rw().unwrap();
        conn.execute(
            "UPDATE BOOK_METADATA SET RELEASE_DATE = '2021-01-01' WHERE BOOK_ID = 'b1'",
            [],
        )
        .unwrap();
        conn.execute(
            "UPDATE BOOK_METADATA SET RELEASE_DATE = '2020-01-01' WHERE BOOK_ID = 'b2'",
            [],
        )
        .unwrap();
        // series ordering reads the aggregated release date, maintained by the
        // metadata aggregation service — seed it directly here
        conn.execute(
            "UPDATE BOOK_METADATA_AGGREGATION SET RELEASE_DATE = '2021-01-01' WHERE SERIES_ID = 's1'",
            [],
        )
        .unwrap();
        conn.execute(
            "UPDATE BOOK_METADATA_AGGREGATION SET RELEASE_DATE = '2020-01-01' WHERE SERIES_ID = 's2'",
            [],
        )
        .unwrap();
        drop(conn);

        // an admin-private list: must never show up for the regular user
        let admin_private = make_list(
            &admin_user,
            "admin-secret",
            SmartListVisibility::Private,
            SmartListTarget::Book,
            manga_filter,
        );
        let all_books = make_list(
            &user,
            "all-books",
            SmartListVisibility::Private,
            SmartListTarget::Book,
            r#"{"condition":null}"#,
        );
        // a SHARED list is visible to its share targets through OPDS as well
        let shared_list = make_list(
            &user,
            "shared-with-u3",
            SmartListVisibility::Shared,
            SmartListTarget::Book,
            manga_filter,
        );
        kmrs_service::smart_list::dao(&state)
            .set_shares(&shared_list.id, std::slice::from_ref(&user3.id))
            .unwrap();
        let app = test_app(&state);

        // the root catalog advertises the smart lists section
        let xml = body_string(
            app.clone()
                .oneshot(authed("/opds/v1.2/catalog", "user-key"))
                .await
                .unwrap(),
        )
        .await;
        assert!(xml.contains("/opds/v1.2/smart-lists"));

        // nav feed: own private list and the admin's public list; the admin's
        // private list is filtered out (real visibility filtering, not just presence)
        let xml = body_string(
            app.clone()
                .oneshot(authed("/opds/v1.2/smart-lists", "user-key"))
                .await
                .unwrap(),
        )
        .await;
        assert!(xml.contains("<title>priv</title>"));
        assert!(xml.contains("<title>pub</title>"));
        assert!(!xml.contains("admin-secret"));

        // BOOK feed serves the matched, ready, non-deleted books
        let xml = body_string(
            app.clone()
                .oneshot(authed(
                    &format!("/opds/v1.2/smart-lists/{}", private_list.id),
                    "user-key",
                ))
                .await
                .unwrap(),
        )
        .await;
        assert!(xml.contains("Berserk v1"));
        assert!(!xml.contains("Naruto v1"));

        // ordering is pinned: release-date ascending, b2 (2020) before b1 (2021)
        let xml = body_string(
            app.clone()
                .oneshot(authed(
                    &format!("/opds/v1.2/smart-lists/{}", all_books.id),
                    "user-key",
                ))
                .await
                .unwrap(),
        )
        .await;
        let pos_b2 = xml.find("Naruto v1").unwrap();
        let pos_b1 = xml.find("Berserk v1").unwrap();
        assert!(pos_b2 < pos_b1, "expected release-date ascending order");

        // SERIES feed navigates into series, ordered by aggregated release date
        // (s2's book is 2020, s1's is 2021)
        let xml = body_string(
            app.clone()
                .oneshot(authed(
                    &format!("/opds/v1.2/smart-lists/{}", series_list.id),
                    "user-key",
                ))
                .await
                .unwrap(),
        )
        .await;
        assert!(xml.contains("<title>Berserk</title>"));
        assert!(xml.contains("<title>Naruto</title>"));
        let pos_s2 = xml.find("<title>Naruto</title>").unwrap();
        let pos_s1 = xml.find("<title>Berserk</title>").unwrap();
        assert!(pos_s2 < pos_s1, "expected series ordered by release date");

        // unknown lists 404; admins may open any list; other users' private lists 404
        let response = app
            .clone()
            .oneshot(authed("/opds/v1.2/smart-lists/nope", "user-key"))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        let response = app
            .clone()
            .oneshot(authed(
                &format!("/opds/v1.2/smart-lists/{}", private_list.id),
                ADMIN_KEY,
            ))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let response = app
            .clone()
            .oneshot(authed(
                &format!("/opds/v1.2/smart-lists/{}", admin_private.id),
                "user-key",
            ))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NOT_FOUND);

        // the share target sees the list in the nav feed and may open it;
        // a user outside the share scope gets neither
        let xml = body_string(
            app.clone()
                .oneshot(authed("/opds/v1.2/smart-lists", "u3-key"))
                .await
                .unwrap(),
        )
        .await;
        assert!(xml.contains("<title>shared-with-u3</title>"));
        let response = app
            .clone()
            .oneshot(authed(
                &format!("/opds/v1.2/smart-lists/{}", shared_list.id),
                "u3-key",
            ))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let xml = body_string(
            app.clone()
                .oneshot(authed("/opds/v1.2/smart-lists", "u4-key"))
                .await
                .unwrap(),
        )
        .await;
        assert!(!xml.contains("shared-with-u3"));
        let response = app
            .oneshot(authed(
                &format!("/opds/v1.2/smart-lists/{}", shared_list.id),
                "u4-key",
            ))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        let _ = public_list;
    }
}
