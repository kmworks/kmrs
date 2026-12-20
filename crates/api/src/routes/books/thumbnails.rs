//! Book posters: serving the selected or a given thumbnail (with `BookLifecycle`
//! housekeeping), and uploading, selecting and deleting user-uploaded ones.

use super::{book_dao, thumbnail_dao};
use crate::auth::RequireAuth;
use crate::error::ApiError;
use crate::routes::restriction;
use axum::extract::{Multipart, Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::Json;
use kmrs_core::dto::thumbnail::ThumbnailBookDto;
use kmrs_core::dto::url_to_file_path;
use kmrs_core::model::thumbnail::{Dimension, ThumbnailBook, ThumbnailType};
use kmrs_core::time_codec;
use kmrs_media::detect;
use kmrs_media::image::get_dimension;
use kmrs_service::book::{
    add_thumbnail_for_book, delete_thumbnail_for_book, MarkSelectedPreference,
};
use kmrs_service::state::AppState;

/// `ThumbnailBook.exists()`: blob present, or the sidecar file is on disk
fn thumbnail_exists(thumbnail: &ThumbnailBook) -> bool {
    thumbnail.thumbnail.is_some()
        || thumbnail
            .url
            .as_deref()
            .is_some_and(|url| std::path::Path::new(&url_to_file_path(url)).exists())
}

/// `BookLifecycle.thumbnailsHouseKeeping`: drop entries whose bytes are gone, then ensure
/// exactly one thumbnail is selected
fn thumbnails_house_keeping(state: &AppState, book_id: &str) -> Result<(), ApiError> {
    let dao = thumbnail_dao(state);
    let mut all = vec![];
    for thumbnail in dao.find_all_by_book_id(book_id)? {
        if thumbnail_exists(&thumbnail) {
            all.push(thumbnail);
        } else {
            tracing::warn!("Thumbnail doesn't exist, removing entry");
            dao.delete(&thumbnail.id)?;
        }
    }
    let selected: Vec<&ThumbnailBook> = all.iter().filter(|t| t.selected).collect();
    if selected.len() > 1 {
        dao.mark_selected(selected[0])?;
    } else if selected.is_empty() {
        if let Some(first) = all.first() {
            dao.mark_selected(first)?;
        }
    }
    Ok(())
}

/// `BookLifecycle.getThumbnail`
fn get_thumbnail(state: &AppState, book_id: &str) -> Result<Option<ThumbnailBook>, ApiError> {
    let dao = thumbnail_dao(state);
    let selected = dao.find_selected_by_book_id(book_id)?;
    let needs_housekeeping = match &selected {
        Some(t) => !thumbnail_exists(t),
        None => true,
    };
    if needs_housekeeping {
        thumbnails_house_keeping(state, book_id)?;
        return Ok(dao.find_selected_by_book_id(book_id)?);
    }
    Ok(selected)
}

/// `BookLifecycle.getBytesFromThumbnailBook`: blob first, then sidecar file
fn bytes_from_thumbnail(thumbnail: &ThumbnailBook) -> Result<Option<Vec<u8>>, ApiError> {
    if let Some(bytes) = &thumbnail.thumbnail {
        return Ok(Some(bytes.clone()));
    }
    if let Some(url) = &thumbnail.url {
        let path = url_to_file_path(url);
        return Ok(std::fs::read(path).ok());
    }
    Ok(None)
}

pub(super) async fn get_book_thumbnail(
    State(state): State<AppState>,
    auth: RequireAuth,
    Path(book_id): Path<String>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    restriction::check_book_by_id(&state, &auth.0.user, &book_id)?;
    let Some(thumbnail) = get_thumbnail(&state, &book_id)? else {
        return Err(ApiError::not_found(""));
    };
    crate::http::etag::stored_thumbnail_response(
        state.config.thumbnail_deep_etag,
        &headers,
        &thumbnail.id,
        thumbnail.file_size,
        thumbnail.thumbnail.is_some(),
        thumbnail.url.as_deref(),
        || bytes_from_thumbnail(&thumbnail),
    )
}

pub(super) async fn get_book_thumbnails(
    State(state): State<AppState>,
    auth: RequireAuth,
    Path(book_id): Path<String>,
) -> Result<Json<Vec<ThumbnailBookDto>>, ApiError> {
    restriction::check_book_by_id(&state, &auth.0.user, &book_id)?;
    let thumbnails = thumbnail_dao(&state).find_all_by_book_id(&book_id)?;
    Ok(Json(
        thumbnails.iter().map(ThumbnailBookDto::from).collect(),
    ))
}

pub(super) async fn get_book_thumbnail_by_id(
    State(state): State<AppState>,
    auth: RequireAuth,
    Path((book_id, thumbnail_id)): Path<(String, String)>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    restriction::check_book_by_id(&state, &auth.0.user, &book_id)?;
    restriction::check_book_thumbnail(&state, &auth.0.user, &thumbnail_id)?;
    let Some(thumbnail) = thumbnail_dao(&state).find_by_id(&thumbnail_id)? else {
        return Err(ApiError::not_found(""));
    };
    crate::http::etag::stored_thumbnail_response(
        state.config.thumbnail_deep_etag,
        &headers,
        &thumbnail.id,
        thumbnail.file_size,
        thumbnail.thumbnail.is_some(),
        thumbnail.url.as_deref(),
        || bytes_from_thumbnail(&thumbnail),
    )
}

/// Multipart parsing for the poster upload endpoints: the `file` part is required, `selected`
/// defaults to true.
pub(crate) async fn parse_thumbnail_upload(
    mut multipart: Multipart,
) -> Result<(Vec<u8>, bool), ApiError> {
    let mut file: Option<Vec<u8>> = None;
    let mut selected = true;
    while let Some(field) = multipart
        .next_field()
        .await
        .map_err(crate::http::body_limit::multipart_error)?
    {
        match field.name() {
            Some("file") => {
                file = Some(crate::http::body_limit::file_bytes(field).await?);
            }
            Some("selected") => {
                let text = field
                    .text()
                    .await
                    .map_err(crate::http::body_limit::multipart_error)?;
                selected = text.trim().eq_ignore_ascii_case("true");
            }
            _ => {}
        }
    }
    let bytes =
        file.ok_or_else(|| ApiError::bad_request("Required request part 'file' is not present"))?;
    Ok((bytes, selected))
}

pub(super) async fn add_user_uploaded_book_thumbnail(
    State(state): State<AppState>,
    auth: RequireAuth,
    Path(book_id): Path<String>,
    multipart: Multipart,
) -> Result<Json<ThumbnailBookDto>, ApiError> {
    auth.0.require_admin()?;
    let book = book_dao(&state)
        .find_by_id(&book_id)?
        .ok_or_else(|| ApiError::not_found(""))?;
    let (bytes, selected) = parse_thumbnail_upload(multipart).await?;
    let media_type = detect::detect_media_type(&bytes);
    if !detect::is_image(&media_type) {
        return Err(ApiError::unsupported_media_type(""));
    }
    let (width, height) = get_dimension(&bytes).unwrap_or((0, 0));
    let thumbnail = ThumbnailBook {
        id: String::new(),
        book_id: book.id.clone(),
        thumbnail: Some(bytes.clone()),
        url: None,
        selected: false,
        type_: ThumbnailType::UserUploaded,
        media_type,
        file_size: bytes.len() as i64,
        dimension: Dimension {
            width: width as i32,
            height: height as i32,
        },
        created_date: time_codec::now_utc(),
        last_modified_date: time_codec::now_utc(),
    };
    let added = add_thumbnail_for_book(
        &state,
        thumbnail,
        if selected {
            MarkSelectedPreference::Yes
        } else {
            MarkSelectedPreference::No
        },
    )?;
    Ok(Json(ThumbnailBookDto::from(&added)))
}

pub(super) async fn mark_book_thumbnail_selected(
    State(state): State<AppState>,
    auth: RequireAuth,
    Path((book_id, thumbnail_id)): Path<(String, String)>,
) -> Result<StatusCode, ApiError> {
    auth.0.require_admin()?;
    let book = book_dao(&state)
        .find_by_id(&book_id)?
        .ok_or_else(|| ApiError::not_found(""))?;
    let dao = thumbnail_dao(&state);
    let Some(poster) = dao.find_by_id(&thumbnail_id)? else {
        return Err(ApiError::not_found(""));
    };
    if poster.book_id != book.id {
        return Err(ApiError::bad_request(""));
    }
    dao.mark_selected(&poster)?;
    let _ = state
        .events
        .send(kmrs_service::events::DomainEvent::ThumbnailBookAdded(
            ThumbnailBook {
                selected: true,
                ..poster
            },
        ));
    Ok(StatusCode::ACCEPTED)
}

pub(super) async fn delete_user_uploaded_book_thumbnail(
    State(state): State<AppState>,
    auth: RequireAuth,
    Path((book_id, thumbnail_id)): Path<(String, String)>,
) -> Result<StatusCode, ApiError> {
    auth.0.require_admin()?;
    let book = book_dao(&state)
        .find_by_id(&book_id)?
        .ok_or_else(|| ApiError::not_found(""))?;
    let dao = thumbnail_dao(&state);
    let Some(poster) = dao.find_by_id(&thumbnail_id)? else {
        return Err(ApiError::not_found(""));
    };
    if poster.book_id != book.id {
        return Err(ApiError::bad_request(""));
    }
    if poster.type_ != ThumbnailType::UserUploaded {
        // BookController maps the lifecycle's IllegalArgumentException to 400 with this message
        return Err(ApiError::bad_request(
            "Only uploaded thumbnails can be deleted",
        ));
    }
    delete_thumbnail_for_book(&state, &poster)?;
    Ok(StatusCode::ACCEPTED)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::routes::books::test_support::*;

    use axum::body::Body;

    use axum::Router;

    use kmrs_db::dao::thumbnail::ThumbnailBookDao;

    use kmrs_db::pool::Database;

    use std::sync::Arc;
    use tower::ServiceExt;

    fn seed_thumbnail(db: &Database, id: &str, book_id: &str, selected: bool) {
        let now = time_codec::now_utc();
        thumbnail_dao_for(db)
            .insert(&ThumbnailBook {
                id: id.to_string(),
                book_id: book_id.to_string(),
                thumbnail: Some(PNG_1X1.to_vec()),
                url: None,
                selected,
                type_: ThumbnailType::Generated,
                media_type: "image/jpeg".into(),
                file_size: PNG_1X1.len() as i64,
                dimension: Dimension {
                    width: 1,
                    height: 1,
                },
                created_date: now,
                last_modified_date: now,
            })
            .unwrap();
    }

    fn thumbnail_dao_for(db: &Database) -> ThumbnailBookDao {
        ThumbnailBookDao::new(db.clone())
    }

    #[tokio::test]
    async fn book_thumbnail_selected_and_missing() {
        let state = test_state_with_settings();
        let db = state.db.clone();
        seed_library(&db, "l1");
        seed_series(&db, "s1", "l1");
        seed_book(&db, "b1", "s1", "l1", "file:/data/b1.cbz");
        seed_book(&db, "b2", "s1", "l1", "file:/data/b2.cbz");
        seed_thumbnail(&db, "t1", "b1", true);
        seed_user(&db, "admin@example.org", "pw", true);
        let app = test_router(state.clone());

        let (status, headers, body) = call(
            &app,
            "GET",
            "/api/v1/books/b1/thumbnail",
            Some(&basic("admin@example.org", "pw")),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(headers["content-type"], "image/jpeg");
        assert_eq!(body, PNG_1X1);

        // no thumbnail: 404
        let (status, _, _) = call(
            &app,
            "GET",
            "/api/v1/books/b2/thumbnail",
            Some(&basic("admin@example.org", "pw")),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);

        // list + by id
        let (status, _, body) = call(
            &app,
            "GET",
            "/api/v1/books/b1/thumbnails",
            Some(&basic("admin@example.org", "pw")),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let list = json(&body);
        assert_eq!(list.as_array().unwrap().len(), 1);
        assert_eq!(list[0]["id"], "t1");
        assert_eq!(list[0]["selected"], true);

        let (status, _, body) = call(
            &app,
            "GET",
            "/api/v1/books/b1/thumbnails/t1",
            Some(&basic("admin@example.org", "pw")),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body, PNG_1X1);

        let (status, _, _) = call(
            &app,
            "GET",
            "/api/v1/books/b1/thumbnails/nope",
            Some(&basic("admin@example.org", "pw")),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn book_thumbnail_deep_etag_short_circuits_revalidation() {
        let state = test_state_with_settings();
        let db = state.db.clone();
        seed_library(&db, "l1");
        seed_series(&db, "s1", "l1");
        seed_book(&db, "b1", "s1", "l1", "file:/data/b1.cbz");
        seed_thumbnail(&db, "t1", "b1", true);
        seed_user(&db, "admin@example.org", "pw", true);
        let app = test_router(state.clone());
        let auth = basic("admin@example.org", "pw");
        let inm = |uri: &str, etag: &str| {
            axum::http::Request::builder()
                .method("GET")
                .uri(uri)
                .header("authorization", &auth)
                .header("if-none-match", etag)
                .body(Body::empty())
                .unwrap()
        };
        let oneshot = |request: axum::http::Request<Body>| {
            let app = app.clone();
            async move {
                let response = app.oneshot(request).await.unwrap();
                let status = response.status();
                let headers = response.headers().clone();
                let body = axum::body::to_bytes(response.into_body(), usize::MAX)
                    .await
                    .unwrap()
                    .to_vec();
                (status, headers, body)
            }
        };

        // a handler-computed deep etag keyed by the thumbnail row, not the body MD5
        let (status, headers, body) =
            call(&app, "GET", "/api/v1/books/b1/thumbnail", Some(&auth), None).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body, PNG_1X1);
        let etag = headers["etag"].to_str().unwrap().to_string();
        assert_eq!(etag, format!("\"krs-b:t1:{}\"", PNG_1X1.len()));

        // matching If-None-Match: 304, empty body, etag survives the middleware
        let (status, headers, body) = oneshot(inm("/api/v1/books/b1/thumbnail", &etag)).await;
        assert_eq!(status, StatusCode::NOT_MODIFIED);
        assert_eq!(headers["etag"], etag);
        assert!(body.is_empty());

        // a stale etag gets the full body again
        let (status, _, body) = oneshot(inm("/api/v1/books/b1/thumbnail", "\"krs-b:t1:1\"")).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body, PNG_1X1);

        // the by-id endpoint revalidates the same way
        let (status, headers, _) = call(
            &app,
            "GET",
            "/api/v1/books/b1/thumbnails/t1",
            Some(&auth),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let etag = headers["etag"].to_str().unwrap().to_string();
        let (status, _, body) = oneshot(inm("/api/v1/books/b1/thumbnails/t1", &etag)).await;
        assert_eq!(status, StatusCode::NOT_MODIFIED);
        assert!(body.is_empty());
    }

    #[tokio::test]
    async fn book_thumbnail_deep_etag_disabled_falls_back_to_body_hash() {
        let state = test_state_with_settings();
        let db = state.db.clone();
        seed_library(&db, "l1");
        seed_series(&db, "s1", "l1");
        seed_book(&db, "b1", "s1", "l1", "file:/data/b1.cbz");
        seed_thumbnail(&db, "t1", "b1", true);
        seed_user(&db, "admin@example.org", "pw", true);
        let state = AppState {
            config: Arc::new(kmrs_service::config::ServerConfig {
                thumbnail_deep_etag: false,
                ..(*state.config).clone()
            }),
            ..state
        };
        let app = test_router(state.clone());

        // the middleware's shallow body-hash etag takes over, like the Java version
        let (status, headers, body) = call(
            &app,
            "GET",
            "/api/v1/books/b1/thumbnail",
            Some(&basic("admin@example.org", "pw")),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body, PNG_1X1);
        let etag = headers["etag"].to_str().unwrap().to_string();
        assert_eq!(etag, format!("\"0{:x}\"", md5::compute(PNG_1X1)));

        let request = axum::http::Request::builder()
            .method("GET")
            .uri("/api/v1/books/b1/thumbnail")
            .header("authorization", basic("admin@example.org", "pw"))
            .header("if-none-match", &etag)
            .body(Body::empty())
            .unwrap();
        let response = app.oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::NOT_MODIFIED);
    }

    fn tiny_png() -> Vec<u8> {
        let img = image::RgbImage::from_pixel(12, 8, image::Rgb([10, 30, 200]));
        let mut out = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgb8(img)
            .write_to(&mut out, image::ImageFormat::Png)
            .unwrap();
        out.into_inner()
    }

    fn multipart_body(bytes: &[u8], selected: Option<&str>) -> (String, Vec<u8>) {
        let boundary = "----komgatestboundary";
        let mut body = Vec::new();
        body.extend_from_slice(
            format!("--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"cover.png\"\r\nContent-Type: image/png\r\n\r\n")
                .as_bytes(),
        );
        body.extend_from_slice(bytes);
        body.extend_from_slice(b"\r\n");
        if let Some(selected) = selected {
            body.extend_from_slice(
                format!("--{boundary}\r\nContent-Disposition: form-data; name=\"selected\"\r\n\r\n{selected}\r\n")
                    .as_bytes(),
            );
        }
        body.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
        (format!("multipart/form-data; boundary={boundary}"), body)
    }

    async fn call_multipart(
        app: &Router,
        method: &str,
        uri: &str,
        auth: &str,
        content_type: &str,
        body: Vec<u8>,
    ) -> (StatusCode, HeaderMap, Vec<u8>) {
        let request = axum::http::Request::builder()
            .method(method)
            .uri(uri)
            .header("authorization", auth)
            .header("content-type", content_type)
            .body(Body::from(body))
            .unwrap();
        let response = app.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let headers = response.headers().clone();
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap()
            .to_vec();
        (status, headers, bytes)
    }

    /// Through the server's own router, every way an upload can be too large is refused
    /// as too large and not as a malformed request.
    #[tokio::test]
    async fn book_thumbnail_upload_over_the_size_limit_is_refused() {
        use crate::http::body_limit::testing::{
            assert_upload_too_large, send_to_server, send_to_server_in_frames,
        };
        let limit = crate::http::body_limit::MAX_UPLOAD_FILE_SIZE;
        let state = test_state_with_settings();
        seed_library(&state.db, "lib1");
        seed_series(&state.db, "s1", "lib1");
        seed_book(&state.db, "b1", "s1", "lib1", "file:/data/b1.cbz");
        seed_user(&state.db, "admin@example.org", "pw", true);
        let upload = |file: &[u8], selected: Option<&str>| {
            let (content_type, body) = multipart_body(file, selected);
            axum::http::Request::builder()
                .method("POST")
                .uri("/api/v1/books/b1/thumbnails")
                .header("authorization", basic("admin@example.org", "pw"))
                .header("content-type", content_type)
                .body(Body::from(body))
                .unwrap()
        };
        let cover = |size: usize| {
            let mut image = tiny_png();
            image.resize(size, 0);
            image
        };

        // a cover one byte over the limit, in a body that is within the body limit
        let (status, body) = send_to_server(&state, upload(&cover(limit + 1), None)).await;
        assert_upload_too_large(status, &body);
        // a cover over the body limit that is there all at once
        let (status, body) = send_to_server(&state, upload(&cover(3 * limit), None)).await;
        assert_upload_too_large(status, &body);
        // a small cover next to a part that crosses the body limit while it is read
        let other_part = "x".repeat(2 * limit);
        let request = upload(&tiny_png(), Some(&other_part));
        let (status, body) = send_to_server_in_frames(&state, request).await;
        assert_upload_too_large(status, &body);
    }

    #[tokio::test]
    async fn book_thumbnail_upload_select_and_delete() {
        let state = test_state_with_settings();
        seed_library(&state.db, "lib1");
        seed_series(&state.db, "s1", "lib1");
        seed_book(&state.db, "b1", "s1", "lib1", "file:/data/b1.cbz");
        seed_user(&state.db, "admin@example.org", "pw", true);
        let mut events = state.events.subscribe();
        let app = test_router(state.clone());

        // upload (default selected=true)
        let (content_type, body) = multipart_body(&tiny_png(), None);
        let (status, _, resp) = call_multipart(
            &app,
            "POST",
            "/api/v1/books/b1/thumbnails",
            &basic("admin@example.org", "pw"),
            &content_type,
            body,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let dto = json(&resp);
        assert_eq!(dto["type"], "USER_UPLOADED");
        assert_eq!(dto["selected"], true);
        assert_eq!(dto["mediaType"], "image/png");
        assert_eq!(dto["width"], 12);
        assert_eq!(dto["height"], 8);
        let thumbnail_id = dto["id"].as_str().unwrap().to_string();

        let dao = thumbnail_dao(&state);
        assert!(dao.find_by_id(&thumbnail_id).unwrap().is_some());
        assert!(matches!(
            events.try_recv().unwrap(),
            kmrs_service::events::DomainEvent::ThumbnailBookAdded(_)
        ));

        // upload with selected=false
        let (content_type, body) = multipart_body(&tiny_png(), Some("false"));
        let (status, _, resp) = call_multipart(
            &app,
            "POST",
            "/api/v1/books/b1/thumbnails",
            &basic("admin@example.org", "pw"),
            &content_type,
            body,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let second_id = json(&resp)["id"].as_str().unwrap().to_string();
        assert!(matches!(
            events.try_recv().unwrap(),
            kmrs_service::events::DomainEvent::ThumbnailBookAdded(ref t) if !t.selected
        ));

        // mark the second one selected
        let (status, _, _) = call(
            &app,
            "PUT",
            &format!("/api/v1/books/b1/thumbnails/{second_id}/selected"),
            Some(&basic("admin@example.org", "pw")),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::ACCEPTED);
        assert!(dao.find_by_id(&second_id).unwrap().unwrap().selected);
        assert!(!dao.find_by_id(&thumbnail_id).unwrap().unwrap().selected);
        assert!(matches!(
            events.try_recv().unwrap(),
            kmrs_service::events::DomainEvent::ThumbnailBookAdded(ref t) if t.selected
        ));

        // delete it
        let (status, _, _) = call(
            &app,
            "DELETE",
            &format!("/api/v1/books/b1/thumbnails/{second_id}"),
            Some(&basic("admin@example.org", "pw")),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::ACCEPTED);
        assert!(dao.find_by_id(&second_id).unwrap().is_none());
        assert!(matches!(
            events.try_recv().unwrap(),
            kmrs_service::events::DomainEvent::ThumbnailBookDeleted(_)
        ));
    }

    #[tokio::test]
    async fn book_thumbnail_write_rejections() {
        let state = test_state_with_settings();
        seed_library(&state.db, "lib1");
        seed_series(&state.db, "s1", "lib1");
        seed_book(&state.db, "b1", "s1", "lib1", "file:/data/b1.cbz");
        seed_thumbnail(&state.db, "t1", "b1", true);
        seed_user(&state.db, "admin@example.org", "pw", true);
        let app = test_router(state.clone());

        // non-image upload: 415
        let (content_type, body) = multipart_body(b"not an image", None);
        let (status, _, _) = call_multipart(
            &app,
            "POST",
            "/api/v1/books/b1/thumbnails",
            &basic("admin@example.org", "pw"),
            &content_type,
            body,
        )
        .await;
        assert_eq!(status, StatusCode::UNSUPPORTED_MEDIA_TYPE);

        // delete a GENERATED thumbnail: 400 with the lifecycle message
        let (status, _, resp) = call(
            &app,
            "DELETE",
            "/api/v1/books/b1/thumbnails/t1",
            Some(&basic("admin@example.org", "pw")),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(
            json(&resp)["message"],
            "400 BAD_REQUEST \"Only uploaded thumbnails can be deleted\""
        );

        // thumbnail of another book: 400
        seed_book(&state.db, "b2", "s1", "lib1", "file:/data/b2.cbz");
        seed_thumbnail(&state.db, "t2", "b2", true);
        let (status, _, _) = call(
            &app,
            "PUT",
            "/api/v1/books/b1/thumbnails/t2/selected",
            Some(&basic("admin@example.org", "pw")),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
    }
}
