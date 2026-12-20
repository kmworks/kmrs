//! `cors.allowed-origins` validation, done at config load so a bad list fails startup.

use axum::http::HeaderValue;

/// Spring trims a trailing slash before comparing origins; the trim must happen
/// before validation, not after — `"*/"` trimmed down to `"*"` would otherwise
/// pass the wildcard check and panic tower-http's `AllowOrigin::list`.
pub fn parse_cors_origins(origins: &[String]) -> anyhow::Result<Vec<HeaderValue>> {
    origins
        .iter()
        .map(|raw| {
            let origin = raw.strip_suffix('/').unwrap_or(raw);
            anyhow::ensure!(
                origin != "*",
                "cors.allowed-origins: the wildcard '*' cannot be combined with credentialed requests; list origins explicitly"
            );
            anyhow::ensure!(
                !origin.is_empty(),
                "cors.allowed-origins: {raw:?} is not a valid origin"
            );
            HeaderValue::from_str(origin)
                .map_err(|_| anyhow::anyhow!("cors.allowed-origins: {raw:?} is not a valid origin"))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wildcard_origin_is_rejected() {
        assert!(parse_cors_origins(&["*".to_string()]).is_err());
        assert!(parse_cors_origins(&["https://a.example".to_string(), "*".to_string()]).is_err());
        // a wildcard smuggled past the check by a trailing slash panics tower-http
        assert!(parse_cors_origins(&["*/".to_string()]).is_err());
    }

    #[test]
    fn invalid_origin_is_rejected() {
        assert!(parse_cors_origins(&["https://a.example".to_string()]).is_ok());
        assert!(parse_cors_origins(&[String::new()]).is_err());
        assert!(parse_cors_origins(&["/".to_string()]).is_err());
        assert!(parse_cors_origins(&["bad\norigin".to_string()]).is_err());
    }
}
