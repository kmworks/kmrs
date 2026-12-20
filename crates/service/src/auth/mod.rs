//! Credentials and sessions behind the request authentication: users' password checks,
//! the session store, remember-me tokens and the authentication-activity throttle.

mod login_throttle;
mod password;
mod password_cache;
pub mod remember_me;
pub mod session;

use kmrs_core::model::user::{KomgaUser, UserRole};
use sha2::{Digest, Sha512};

pub use password::{PasswordChecksBusy, UserAuthentication, UserStoreError};
pub use session::{SessionStore, SESSION_COOKIE_NAME, SESSION_HEADER_NAME};

/// One successful API-key activity row per key per window: upstream komga writes a row for
/// every API-key request, which floods the login-activity view for stateless clients that
/// send their key on each one. Successful password logins get the same window per user and
/// device (IP and user agent), for clients that send Basic on every request without the
/// session. Failures stay per-request — they are the brute-force signal.
const API_KEY_ACTIVITY_WINDOW: std::time::Duration = std::time::Duration::from_secs(3600);

/// LoginListener's source label for API-key authentications; persisted in
/// AUTHENTICATION_ACTIVITY, it must stay the Java value.
pub const SOURCE_API_KEY: &str = "ApiKey";

/// LoginListener's source label for password (Basic) authentications.
pub const SOURCE_PASSWORD: &str = "Password";

pub struct ApiKeyActivityThrottle {
    window: std::time::Duration,
    last: std::sync::Mutex<std::collections::HashMap<String, std::time::Instant>>,
}

impl ApiKeyActivityThrottle {
    pub fn new() -> Self {
        Self {
            window: API_KEY_ACTIVITY_WINDOW,
            last: std::sync::Mutex::new(std::collections::HashMap::new()),
        }
    }

    /// True when this success should be recorded: first sighting of the key, or the
    /// previous record is older than the throttle window. Recording drops the keys whose
    /// window has passed: password keys include the IP and user agent, so without that
    /// the map would only grow.
    pub fn should_record(&self, key: &str, now: std::time::Instant) -> bool {
        let mut last = self.last.lock().unwrap();
        if let Some(&t) = last.get(key) {
            if now.saturating_duration_since(t) < self.window {
                return false;
            }
        }
        last.retain(|_, &mut t| now.saturating_duration_since(t) < self.window);
        last.insert(key.to_string(), now);
        true
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn expire(&self, api_key_id: &str) {
        self.last.lock().unwrap().remove(api_key_id);
    }
}

impl Default for ApiKeyActivityThrottle {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthSource {
    Password,
    ApiKey,
    RememberMe,
    Session,
}

#[derive(Debug, Clone)]
pub struct Auth {
    pub user: KomgaUser,
    #[allow(dead_code)] // used by OPDS/Kobo/KOReader in M3+
    pub source: AuthSource,
    #[allow(dead_code)]
    pub api_key_id: Option<String>,
    /// The session the request authenticated with; lets endpoints mark the caller's own session.
    pub session_id: Option<String>,
}

impl Auth {
    pub fn is_admin(&self) -> bool {
        self.user.is_admin()
    }

    pub fn require_admin(&self) -> Result<(), Forbidden> {
        if self.is_admin() {
            Ok(())
        } else {
            Err(Forbidden)
        }
    }

    #[allow(dead_code)] // used by endpoints starting from M3
    pub fn require_role(&self, role: UserRole) -> Result<(), Forbidden> {
        if self.user.roles.contains(&role) || self.is_admin() {
            Ok(())
        } else {
            Err(Forbidden)
        }
    }
}

/// The admin or role check failed.
#[derive(Debug)]
pub struct Forbidden;

pub fn sha512_hex(input: &str) -> String {
    hex::encode(Sha512::digest(input.as_bytes()))
}

pub struct ActivityDraft {
    pub user_id: Option<String>,
    pub email: Option<String>,
    pub api_key_id: Option<String>,
    pub api_key_comment: Option<String>,
    pub success: bool,
    pub error: Option<String>,
    pub source: String,
}

/// What resolving a request's credentials found: who it is, a session to hand back,
/// and the activity row to record.
pub struct Outcome {
    pub auth: Option<Auth>,
    pub new_session_id: Option<String>,
    pub activity: Option<ActivityDraft>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn api_key_activity_throttle_collapses_within_window_per_key() {
        let throttle = ApiKeyActivityThrottle::new();
        let t0 = Instant::now();

        assert!(throttle.should_record("k1", t0));
        assert!(!throttle.should_record("k1", t0 + Duration::from_secs(3599)));
        // keys are throttled independently
        assert!(throttle.should_record("k2", t0 + Duration::from_secs(10)));
        assert!(throttle.should_record("k1", t0 + Duration::from_secs(3600)));
    }

    #[test]
    fn activity_throttle_drops_keys_past_the_window() {
        let throttle = ApiKeyActivityThrottle::new();
        let t0 = Instant::now();

        assert!(throttle.should_record("password:u1:10.0.0.1:reader", t0));
        assert!(throttle.should_record("password:u1:10.0.0.2:reader", t0 + Duration::from_secs(10)));
        assert!(throttle.should_record("k1", t0 + Duration::from_secs(3605)));
        // only the key recorded within the window is still tracked
        let last = throttle.last.lock().unwrap();
        assert_eq!(last.len(), 2);
        assert!(!last.contains_key("password:u1:10.0.0.1:reader"));
    }

    #[test]
    fn api_key_activity_throttle_expire_forgets_the_key() {
        let throttle = ApiKeyActivityThrottle::new();
        let t0 = Instant::now();

        assert!(throttle.should_record("k1", t0));
        throttle.expire("k1");
        assert!(throttle.should_record("k1", t0 + Duration::from_secs(1)));
    }
}
