//! The root catalog and the OpenSearch description.

use super::atom::{atom_response, write_feed, write_open_search, AtomLink, Entry, EntryNav, Feed};
use super::feed::{link_start, now_zoned};
use super::urls::uri;
use crate::auth::RequireAuth;
use crate::http::base_url::{base_url_from_headers, path_segment};
use axum::extract::State;
use axum::http::HeaderMap;
use axum::response::Response;
use kmrs_service::state::AppState;

pub(super) async fn get_catalog(
    State(state): State<AppState>,
    _auth: RequireAuth,
    headers: HeaderMap,
) -> Response {
    let base = base_url_from_headers(&headers, &state.config);
    catalog_feed(&base)
}

/// Catalog entries; takes the request base (tests call it directly).
fn catalog_feed(base: &str) -> Response {
    let now = now_zoned();
    let entries = [
        (
            "Keep Reading",
            "keepReading",
            "Continue reading your in progress books",
            "/keep-reading",
        ),
        ("On Deck", "ondeck", "Browse what to read next", "/ondeck"),
        ("All series", "allSeries", "Browse by series", "/series"),
        (
            "Latest series",
            "latestSeries",
            "Browse latest series",
            "/series/latest",
        ),
        (
            "Latest books",
            "latestBooks",
            "Browse latest books",
            "/books/latest",
        ),
        (
            "All libraries",
            "allLibraries",
            "Browse by library",
            "/libraries",
        ),
        (
            "All collections",
            "allCollections",
            "Browse by collection",
            "/collections",
        ),
        (
            "All read lists",
            "allReadLists",
            "Browse by read lists",
            "/readlists",
        ),
        (
            "Smart lists",
            "allSmartLists",
            "Browse by smart lists",
            "/smart-lists",
        ),
        (
            "All publishers",
            "allPublishers",
            "Browse by publishers",
            "/publishers",
        ),
    ]
    .into_iter()
    .map(|(title, id, content, path)| {
        Entry::Nav(EntryNav {
            title: title.to_string(),
            updated: now,
            id: id.to_string(),
            content: content.to_string(),
            link: AtomLink::nav("subsection", uri(base, path)),
        })
    })
    .collect();

    let feed = Feed {
        id: "root".to_string(),
        title: "Komga OPDS catalog".to_string(),
        updated: now,
        entries,
        links: vec![
            AtomLink::nav("self", uri(base, "/catalog")),
            link_start(base),
            AtomLink::plain(
                "application/opensearchdescription+xml",
                "search",
                uri(base, "/search"),
            ),
            AtomLink::plain("application/opds+json", "alternate", {
                let mut url = base.to_string();
                path_segment(&mut url, &["opds", "v2", "catalog"]);
                url
            }),
        ],
    };
    atom_response(write_feed(&feed))
}

pub(super) async fn get_search(
    State(state): State<AppState>,
    _auth: RequireAuth,
    headers: HeaderMap,
) -> Response {
    let base = base_url_from_headers(&headers, &state.config);
    atom_response(write_open_search(
        &(uri(&base, "/series") + "?search={searchTerms}"),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::routes::opds_v1::test_support::{
        admin, authed, body_string, test_app, test_state, ADMIN_KEY,
    };
    use axum::body::Body;
    use axum::http::{Request, StatusCode};
    use tower::ServiceExt;

    #[tokio::test]
    async fn catalog_feed_xml_shape() {
        let response = catalog_feed("http://localhost:25600");
        let xml = body_string(response).await;

        // no XML declaration; navigation-only feed has no pse declaration
        assert!(xml.starts_with("<feed xmlns=\"http://www.w3.org/2005/Atom\">"));
        assert!(!xml.contains("xmlns:pse"));
        assert!(xml.contains("<id>root</id>"));
        assert!(xml.contains("<title>Komga OPDS catalog</title>"));
        assert!(xml.contains(
            "<author><name>Komga</name><uri>https://github.com/gotson/komga</uri></author>"
        ));
        assert!(xml.contains("<link type=\"application/atom+xml;profile=opds-catalog;kind=navigation\" rel=\"self\" href=\"http://localhost:25600/opds/v1.2/catalog\"/>"));
        assert!(xml.contains("<link type=\"application/atom+xml;profile=opds-catalog;kind=navigation\" rel=\"start\" href=\"http://localhost:25600/opds/v1.2/catalog\"/>"));
        assert!(xml.contains("<link type=\"application/opensearchdescription+xml\" rel=\"search\" href=\"http://localhost:25600/opds/v1.2/search\"/>"));
        assert!(xml.contains("<link type=\"application/opds+json\" rel=\"alternate\" href=\"http://localhost:25600/opds/v2/catalog\"/>"));
        // 9 komga sections + the kmrs smart lists extension
        assert_eq!(xml.matches("<entry>").count(), 10);
        assert!(xml.contains("<id>keepReading</id>"));
        assert!(xml.contains("<id>allPublishers</id>"));
        assert!(xml.contains("<id>allSmartLists</id>"));
        assert!(xml.contains("<content>Continue reading your in progress books</content>"));

        // `ZonedDateTime.now()` renders in the system zone
        let offset = kmrs_core::time_codec::system_offset_at(kmrs_core::time_codec::now_utc());
        let offset_str = if offset.is_utc() {
            "Z".to_string()
        } else {
            let total = offset.whole_seconds();
            let sign = if total < 0 { '-' } else { '+' };
            let abs = total.unsigned_abs();
            format!("{sign}{:02}:{:02}", abs / 3600, (abs % 3600) / 60)
        };
        let updated = xml
            .split("<updated>")
            .nth(1)
            .unwrap()
            .split("</updated>")
            .next()
            .unwrap();
        assert!(
            updated.ends_with(&offset_str),
            "updated {updated} should end with system offset {offset_str}"
        );
    }

    #[tokio::test]
    async fn catalog_endpoint() {
        let state = test_state();
        admin(&state);
        let app = test_app(&state);
        let response = app
            .oneshot(authed("/opds/v1.2/catalog", ADMIN_KEY))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response
                .headers()
                .get(axum::http::header::CONTENT_TYPE)
                .unwrap(),
            "application/atom+xml"
        );
        let xml = body_string(response).await;
        assert!(xml.contains("<title>Komga OPDS catalog</title>"));
    }

    #[tokio::test]
    async fn unauthenticated_is_401() {
        let state = test_state();
        let app = test_app(&state);
        let response = app
            .oneshot(
                Request::builder()
                    .uri("/opds/v1.2/catalog")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
        // OPDS readers discover basic auth from the challenge
        assert_eq!(
            response
                .headers()
                .get(axum::http::header::WWW_AUTHENTICATE)
                .unwrap(),
            "Basic realm=\"Realm\""
        );
    }
}
