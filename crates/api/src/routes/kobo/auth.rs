//! Kobo authentication: the API key carried in the URL path, checked against USER_API_KEY and
//! recorded as authentication activity.

use crate::auth::sha512_hex;
use crate::error::ApiError;
use kmrs_core::model::user::{KomgaUser, UserRole};
use kmrs_db::dao::user::UserDao;
use kmrs_service::state::AppState;

/// The API key from the URL path segment (`/kobo/{authToken}/...`).
pub struct KoboAuth {
    pub user: KomgaUser,
    pub api_key_id: Option<String>,
    pub api_key_comment: Option<String>,
}

impl axum::extract::FromRequestParts<AppState> for KoboAuth {
    type Rejection = ApiError;

    async fn from_request_parts(
        parts: &mut axum::http::request::Parts,
        state: &AppState,
    ) -> Result<Self, Self::Rejection> {
        let token = parts
            .uri
            .path()
            .split('/')
            .nth(2)
            .filter(|s| !s.is_empty())
            .ok_or_else(ApiError::unauthorized)?;
        let hashed = sha512_hex(token);
        let dao = UserDao::new(state.db.clone());
        let Some((user, api_key)) = dao.find_by_api_key(&hashed)? else {
            let activity = crate::auth::ActivityDraft {
                user_id: None,
                email: None,
                api_key_id: None,
                // LoginListener.onFailure stores the masked key as apiKeyComment
                api_key_comment: Some(kmrs_media::hash::compute_hash_bytes(token.as_bytes())),
                success: false,
                error: Some("Bad credentials".into()),
                source: crate::auth::SOURCE_API_KEY.into(),
            };
            crate::auth::record_activity(state, &Some(activity), parts).await;
            return Err(ApiError::unauthorized());
        };
        if !user.roles.contains(&UserRole::KoboSync) {
            return Err(ApiError::forbidden(""));
        }
        let activity = crate::auth::ActivityDraft {
            user_id: Some(api_key.user_id.clone()),
            email: Some(user.email.clone()),
            api_key_id: Some(api_key.id.clone()),
            api_key_comment: Some(api_key.comment.clone()),
            success: true,
            error: None,
            source: crate::auth::SOURCE_API_KEY.into(),
        };
        crate::auth::record_activity(state, &Some(activity), parts).await;
        Ok(KoboAuth {
            user,
            api_key_id: Some(api_key.id),
            api_key_comment: Some(api_key.comment),
        })
    }
}

#[cfg(test)]
mod tests {

    use crate::routes::kobo::test_support::*;

    use axum::http::StatusCode;

    use kmrs_db::dao::user::UserDao;

    #[tokio::test]
    async fn invalid_api_key_is_rejected() {
        let state = test_state();
        seed_base(&state, "a@b.c");
        let app = test_router(state);

        let (status, _, _) = call(&app, "GET", "/kobo/wrongkey/v1/library/sync", None).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }

    /// Kobo devices sync with their key on every request: the success activity goes through
    /// the same per-key throttle as the REST middleware path.
    #[tokio::test]
    async fn success_activity_is_throttled_per_key() {
        let state = test_state();
        seed_base(&state, "a@b.c");
        let app = test_router(state.clone());

        for _ in 0..2 {
            let (status, _, _) = call(&app, "GET", "/kobo/kobokey/ping", None).await;
            assert_eq!(status, StatusCode::OK);
        }

        let dao = UserDao::new(state.db.clone());
        for _ in 0..100 {
            if dao.find_all_activities(None, 0).unwrap().1 >= 1 {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        let (rows, total) = dao.find_all_activities(None, 0).unwrap();
        assert_eq!(total, 1);
        assert!(rows[0].success);
        assert_eq!(rows[0].source.as_deref(), Some(crate::auth::SOURCE_API_KEY));
    }
}
