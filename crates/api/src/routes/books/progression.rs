//! Readium positions and progression (`BookLifecycle.markProgression`), shared with the
//! Kobo and KOReader sync endpoints.

use super::response::{last_modified_millis, not_modified_response, set_last_modified};
use super::{book_dao, media_dao, read_progress_dao, require_media};
use crate::auth::RequireAuth;
use crate::error::ApiError;
use crate::http::headers::check_not_modified;
use crate::routes::restriction;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use kmrs_core::dto::progression::{R2Locator, R2Positions, R2Progression};
use kmrs_core::model::book::Book;
use kmrs_core::model::media::Media;
use kmrs_core::model::read_progress::ReadProgress;
use kmrs_core::model::user::KomgaUser;
use kmrs_core::search::MediaProfile;
use kmrs_core::time_codec;
use kmrs_media::container;
use kmrs_service::state::AppState;
use std::io::Read;

const MEDIATYPE_PROGRESSION_JSON: &str = "application/vnd.readium.progression+json";
const MEDIATYPE_POSITION_LIST_JSON: &str = "application/vnd.readium.position-list+json";

/// `BookController.getBookPositions`: the Positions API (Readium), with Last-Modified/304.
pub(super) async fn get_book_positions(
    State(state): State<AppState>,
    auth: RequireAuth,
    Path(book_id): Path<String>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let Some(book) = book_dao(&state).find_by_id(&book_id)? else {
        return Err(ApiError::not_found(""));
    };
    let media = media_dao(&state)
        .find_by_id(&book_id)?
        .ok_or_else(|| ApiError::Internal(format!("no media for book {book_id}")))?;
    if check_not_modified(last_modified_millis(&media), &headers) {
        return Ok(not_modified_response(&media));
    }
    restriction::check_book(&state, &auth.0.user, &book)?;
    let extension = decode_epub_extension(&media).map_err(|_| ApiError::not_found(""))?;
    let total = extension.positions.len() as i32;
    let mut response = Json(R2Positions {
        total,
        positions: extension.positions,
    })
    .into_response();
    response.headers_mut().insert(
        axum::http::header::CONTENT_TYPE,
        HeaderValue::from_static(MEDIATYPE_POSITION_LIST_JSON),
    );
    set_last_modified(&mut response, &media);
    Ok(response)
}

pub(super) async fn get_book_progression(
    State(state): State<AppState>,
    auth: RequireAuth,
    Path(book_id): Path<String>,
) -> Result<Response, ApiError> {
    let Some(book) = book_dao(&state).find_by_id(&book_id)? else {
        return Err(ApiError::not_found(""));
    };
    restriction::check_book(&state, &auth.0.user, &book)?;
    let Some(progress) =
        read_progress_dao(&state).find_by_book_and_user(&book_id, &auth.0.user.id)?
    else {
        return Ok(StatusCode::NO_CONTENT.into_response());
    };
    let mut response = Json(R2Progression::from(&progress)).into_response();
    response.headers_mut().insert(
        axum::http::header::CONTENT_TYPE,
        HeaderValue::from_static(MEDIATYPE_PROGRESSION_JSON),
    );
    Ok(response)
}

/// `BookLifecycle.markProgression`
pub(super) async fn update_book_progression(
    State(state): State<AppState>,
    auth: RequireAuth,
    Path(book_id): Path<String>,
    Json(progression): Json<R2Progression>,
) -> Result<StatusCode, ApiError> {
    let Some(book) = book_dao(&state).find_by_id(&book_id)? else {
        return Err(ApiError::not_found(""));
    };
    restriction::check_book(&state, &auth.0.user, &book)?;
    mark_progression(&state, &auth.0.user, &book, &progression)?;
    Ok(StatusCode::NO_CONTENT)
}

/// `URLDecoder.decode(s, UTF_8)`: percent-escapes to bytes (UTF-8 lossy), `+` to space
fn url_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'%' if i + 2 < bytes.len() => {
                let hex = |b: u8| (b as char).to_digit(16);
                match (hex(bytes[i + 1]), hex(bytes[i + 2])) {
                    (Some(h), Some(l)) => {
                        out.push((h * 16 + l) as u8);
                        i += 3;
                    }
                    _ => {
                        out.push(bytes[i]);
                        i += 1;
                    }
                }
            }
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

pub(crate) struct EpubExtension {
    pub positions: Vec<R2Locator>,
    pub is_fixed_layout: bool,
}

/// `mediaRepository.findExtensionByIdOrNull(bookId) as? MediaExtensionEpub`
pub(crate) fn decode_epub_extension(media: &Media) -> Result<EpubExtension, ApiError> {
    let not_found = || ApiError::bad_request("Epub extension not found");
    let Some(blob) = &media.extension_value else {
        return Err(not_found());
    };
    let mut json = vec![];
    if flate2::read::GzDecoder::new(blob.as_slice())
        .read_to_end(&mut json)
        .is_err()
    {
        return Err(not_found());
    }
    let value: serde_json::Value = serde_json::from_slice(&json).map_err(|_| not_found())?;
    let positions = value
        .get("positions")
        .cloned()
        .and_then(|v| serde_json::from_value(v).ok())
        .ok_or_else(not_found)?;
    let is_fixed_layout = value
        .get("isFixedLayout")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    Ok(EpubExtension {
        positions,
        is_fixed_layout,
    })
}

pub(crate) fn mark_progression(
    state: &AppState,
    user: &KomgaUser,
    book: &Book,
    new: &R2Progression,
) -> Result<(), ApiError> {
    let dao = read_progress_dao(state);
    if let Some(saved) = dao.find_by_book_and_user(&book.id, &user.id)? {
        if new.modified <= saved.read_date {
            return Err(ApiError::conflict("Progression is older than existing"));
        }
    }

    let media = require_media(state, &book.id)?;
    let Some(profile) = container::media_profile(media.media_type.as_deref()) else {
        return Err(ApiError::bad_request("Media has no profile"));
    };
    // Java converts to the system-default zone before storing; komga runs in UTC
    let read_date = new.modified.to_offset(time::UtcOffset::UTC);

    let progress = match profile {
        MediaProfile::Divina | MediaProfile::Pdf => {
            let position = new.locator.locations.as_ref().and_then(|l| l.position);
            let in_range = position.is_some_and(|p| p >= 1 && p <= media.page_count);
            if !in_range {
                return Err(ApiError::bad_request(format!(
                    "Page argument ({}) must be within 1 and book page count ({})",
                    position
                        .map(|p| p.to_string())
                        .unwrap_or_else(|| "null".into()),
                    media.page_count
                )));
            }
            let position = position.unwrap();
            ReadProgress {
                book_id: book.id.clone(),
                user_id: user.id.clone(),
                page: position,
                completed: position == media.page_count,
                read_date,
                device_id: new.device.id.clone(),
                device_name: new.device.name.clone(),
                locator: Some(serde_json::to_value(&new.locator).unwrap()),
                created_date: time_codec::now_utc(),
                last_modified_date: time_codec::now_utc(),
            }
        }
        MediaProfile::Epub => {
            let href = {
                let raw = &new.locator.href;
                let stripped = match raw.find('#') {
                    Some(index) => &raw[..index],
                    None => raw.as_str(),
                };
                url_decode(stripped)
            };
            if !media.files.iter().any(|f| f.file_name == href) {
                return Err(ApiError::bad_request(format!(
                    "Resource does not exist in book: {href}"
                )));
            }
            let Some(new_progression) = new.locator.locations.as_ref().and_then(|l| l.progression)
            else {
                return Err(ApiError::bad_request("location.progression is required"));
            };

            let extension = decode_epub_extension(&media)?;
            let matching: Vec<&R2Locator> = extension
                .positions
                .iter()
                .filter(|p| p.href == href)
                .collect();
            let matched = if extension.is_fixed_layout && matching.len() == 1 {
                matching[0]
            } else {
                match matching.iter().find(|p| {
                    p.locations.as_ref().and_then(|l| l.progression) == Some(new_progression)
                }) {
                    Some(m) => m,
                    None => {
                        let before = matching
                            .iter()
                            .filter(|p| {
                                p.locations
                                    .as_ref()
                                    .and_then(|l| l.progression)
                                    .is_some_and(|prog| prog < new_progression)
                            })
                            .max_by_key(|p| {
                                p.locations.as_ref().and_then(|l| l.position).unwrap_or(0)
                            });
                        let after = matching
                            .iter()
                            .filter(|p| {
                                p.locations
                                    .as_ref()
                                    .and_then(|l| l.progression)
                                    .is_some_and(|prog| prog > new_progression)
                            })
                            .min_by_key(|p| {
                                p.locations.as_ref().and_then(|l| l.position).unwrap_or(0)
                            });
                        let (Some(before), Some(after)) = (before, after) else {
                            return Err(ApiError::bad_request("Invalid progression"));
                        };
                        let before_pos = before
                            .locations
                            .as_ref()
                            .and_then(|l| l.position)
                            .expect("position");
                        let after_pos = after
                            .locations
                            .as_ref()
                            .and_then(|l| l.position)
                            .expect("position");
                        if before_pos > after_pos {
                            return Err(ApiError::bad_request("Invalid progression"));
                        }
                        before
                    }
                }
            };

            let total_progression = matched.locations.as_ref().and_then(|l| l.total_progression);
            let page = total_progression
                .map(|tp| (media.page_count as f32 * tp + 0.5).floor() as i32)
                .unwrap_or(0);
            let completed = total_progression.is_some_and(|tp| tp >= 0.99);
            let locator = {
                let mut value = serde_json::to_value(&new.locator).unwrap();
                value["type"] = serde_json::Value::String(matched.type_.clone());
                if value.get("koboSpan").is_none_or(|v| v.is_null()) {
                    if let Some(kobo_span) = &matched.kobo_span {
                        value["koboSpan"] = serde_json::Value::String(kobo_span.clone());
                    }
                }
                if let Some(locations) = value.get_mut("locations") {
                    match total_progression {
                        Some(tp) => {
                            locations["totalProgression"] = serde_json::Value::from(tp);
                        }
                        None => {
                            if let Some(map) = locations.as_object_mut() {
                                map.remove("totalProgression");
                            }
                        }
                    }
                }
                value
            };
            ReadProgress {
                book_id: book.id.clone(),
                user_id: user.id.clone(),
                page,
                completed,
                read_date,
                device_id: new.device.id.clone(),
                device_name: new.device.name.clone(),
                locator: Some(locator),
                created_date: time_codec::now_utc(),
                last_modified_date: time_codec::now_utc(),
            }
        }
    };

    dao.insert_or_update(&progress)?;
    let _ = state
        .events
        .send(kmrs_service::events::DomainEvent::ReadProgressChanged(
            progress,
        ));
    Ok(())
}

#[cfg(test)]
mod tests {

    use crate::routes::books::test_support::*;

    use axum::http::StatusCode;

    use kmrs_core::model::media::MediaStatus;

    use kmrs_media::detect;

    use kmrs_core::model::media::BookPage;

    #[tokio::test]
    async fn progression_get_and_put() {
        let state = test_state_with_settings();
        let db = state.db.clone();
        seed_library(&db, "l1");
        seed_series(&db, "s1", "l1");
        seed_book(&db, "b1", "s1", "l1", "file:/data/b1.cbz");
        let mut pages = zip_pages();
        pages.push(BookPage {
            file_name: "p2.png".into(),
            media_type: "image/png".into(),
            width: None,
            height: None,
            file_hash: String::new(),
            file_size: None,
        });
        pages.push(BookPage {
            file_name: "p3.png".into(),
            media_type: "image/png".into(),
            width: None,
            height: None,
            file_hash: String::new(),
            file_size: None,
        });
        seed_media(
            &db,
            "b1",
            MediaStatus::Ready,
            detect::APPLICATION_ZIP,
            pages,
        );
        seed_user(&db, "admin@example.org", "pw", true);
        let app = test_router(state.clone());

        // no progress yet: 204
        let (status, _, _) = call(
            &app,
            "GET",
            "/api/v1/books/b1/progression",
            Some(&basic("admin@example.org", "pw")),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::NO_CONTENT);

        // put progression
        let body = r#"{"modified":"2024-01-02T03:04:05Z","device":{"id":"dev1","name":"Tablet"},"locator":{"href":"b1.cbz","type":"application/zip","locations":{"position":2}}}"#;
        let (status, _, _) = call(
            &app,
            "PUT",
            "/api/v1/books/b1/progression",
            Some(&basic("admin@example.org", "pw")),
            Some(body.into()),
        )
        .await;
        assert_eq!(status, StatusCode::NO_CONTENT);

        let progress = read_progress_dao_for(&db)
            .find_by_book_and_user("b1", &user_id_of(&db, "admin@example.org"))
            .unwrap()
            .expect("progress missing");
        assert_eq!(progress.page, 2);
        assert!(!progress.completed);
        assert_eq!(progress.device_id, "dev1");

        // get progression
        let (status, headers, body) = call(
            &app,
            "GET",
            "/api/v1/books/b1/progression",
            Some(&basic("admin@example.org", "pw")),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            headers["content-type"],
            "application/vnd.readium.progression+json"
        );
        let progression = json(&body);
        assert_eq!(progression["device"]["id"], "dev1");
        assert_eq!(progression["modified"], "2024-01-02T03:04:05Z");

        // older progression -> 409
        let older = r#"{"modified":"2024-01-01T03:04:05Z","device":{"id":"dev1","name":"Tablet"},"locator":{"href":"b1.cbz","type":"application/zip","locations":{"position":3}}}"#;
        let (status, _, body) = call(
            &app,
            "PUT",
            "/api/v1/books/b1/progression",
            Some(&basic("admin@example.org", "pw")),
            Some(older.into()),
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(
            json(&body)["message"],
            "409 CONFLICT \"Progression is older than existing\""
        );

        // out-of-range position -> 400
        let bad = r#"{"modified":"2024-02-02T03:04:05Z","device":{"id":"dev1","name":"Tablet"},"locator":{"href":"b1.cbz","type":"application/zip","locations":{"position":99}}}"#;
        let (status, _, body) = call(
            &app,
            "PUT",
            "/api/v1/books/b1/progression",
            Some(&basic("admin@example.org", "pw")),
            Some(bad.into()),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(
            json(&body)["message"],
            "400 BAD_REQUEST \"Page argument (99) must be within 1 and book page count (3)\""
        );
    }

    #[tokio::test]
    async fn progression_served_on_opds_v2_path() {
        let state = test_state_with_settings();
        let db = state.db.clone();
        seed_library(&db, "l1");
        seed_series(&db, "s1", "l1");
        seed_book(&db, "b1", "s1", "l1", "file:/data/b1.cbz");
        seed_media(
            &db,
            "b1",
            MediaStatus::Ready,
            detect::APPLICATION_ZIP,
            zip_pages(),
        );
        seed_user(&db, "admin@example.org", "pw", true);
        let app = test_router(state.clone());
        let auth = basic("admin@example.org", "pw");

        // no progress yet: 204
        let (status, _, _) = call(
            &app,
            "GET",
            "/opds/v2/books/b1/progression",
            Some(&auth),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::NO_CONTENT);

        let body = r#"{"modified":"2024-01-02T03:04:05Z","device":{"id":"dev1","name":"Tablet"},"locator":{"href":"b1.cbz","type":"application/zip","locations":{"position":1}}}"#;
        let (status, _, _) = call(
            &app,
            "PUT",
            "/opds/v2/books/b1/progression",
            Some(&auth),
            Some(body.into()),
        )
        .await;
        assert_eq!(status, StatusCode::NO_CONTENT);

        let (status, headers, body) = call(
            &app,
            "GET",
            "/opds/v2/books/b1/progression",
            Some(&auth),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            headers["content-type"],
            "application/vnd.readium.progression+json"
        );
        assert_eq!(json(&body)["device"]["id"], "dev1");
    }
}
