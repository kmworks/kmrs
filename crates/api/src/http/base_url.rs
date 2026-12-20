//! Base URL construction for OPDS/WebPub links, mirroring
//! `ServletUriComponentsBuilder.fromCurrentContextPath()` with `forward-headers-strategy:
//! framework`: X-Forwarded-Proto/Host take precedence over the request's own scheme and Host;
//! the optional `server.context-path` config property is appended.

use axum::http::request::Parts;
use kmrs_service::config::ServerConfig;

/// `{proto}://{host}[/prefix]` without a trailing slash.
pub fn base_url(parts: &Parts, config: &ServerConfig) -> String {
    base_url_from_headers(&parts.headers, config)
}

/// Header-only variant for handlers that extract `HeaderMap` instead of the request parts.
pub fn base_url_from_headers(headers: &axum::http::HeaderMap, config: &ServerConfig) -> String {
    let proto = first_header(headers, "x-forwarded-proto")
        .map(|v| v.split(',').next().unwrap().trim().to_string())
        .unwrap_or_else(|| "http".to_string());
    let host = first_header(headers, "x-forwarded-host")
        .map(|v| v.split(',').next().unwrap().trim().to_string())
        .or_else(|| first_header(headers, axum::http::header::HOST.as_str()))
        .unwrap_or_else(|| "localhost".to_string());
    let prefix = config.server_context_path.as_deref().unwrap_or_default();
    let prefix = prefix.trim_matches('/');
    if prefix.is_empty() {
        format!("{proto}://{host}")
    } else {
        format!("{proto}://{host}/{prefix}")
    }
}

/// Whether the request came in over TLS. kmrs only listens on plain HTTP, so this
/// is X-Forwarded-Proto from the TLS-terminating reverse proxy (the same header the
/// framework forward-headers strategy maps onto `request.isSecure()`).
pub fn request_is_secure(headers: &axum::http::HeaderMap) -> bool {
    first_header(headers, "x-forwarded-proto").is_some_and(|v| {
        v.split(',')
            .next()
            .unwrap()
            .trim()
            .eq_ignore_ascii_case("https")
    })
}

fn first_header(headers: &axum::http::HeaderMap, name: &str) -> Option<String> {
    headers
        .get(name)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string)
        .filter(|v| !v.is_empty())
}

/// Appends path segments (Spring's `pathSegment`): each segment is percent-encoded.
pub fn path_segment(url: &mut String, segments: &[&str]) {
    for segment in segments {
        if segment.is_empty() {
            continue;
        }
        url.push('/');
        url.push_str(&encode_path_segment(segment));
    }
}

/// Spring's `UriUtils.encodePathSegment`: RFC 3986 path-segment rules (space as %20).
pub fn encode_path_segment(segment: &str) -> String {
    let mut out = String::with_capacity(segment.len());
    for c in segment.chars() {
        let unreserved = c.is_ascii_alphanumeric() || matches!(c, '-' | '.' | '_' | '~');
        let sub_delim = matches!(
            c,
            '!' | '$' | '&' | '\'' | '(' | ')' | '*' | '+' | ',' | ';' | '='
        );
        if unreserved || sub_delim || c == ':' || c == '@' {
            out.push(c);
        } else {
            let mut buf = [0u8; 4];
            for b in c.encode_utf8(&mut buf).as_bytes() {
                out.push_str(&format!("%{b:02X}"));
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn path_segments_encoding() {
        let mut url = "http://h".to_string();
        path_segment(&mut url, &["opds", "v2", "series/a b", "page#1"]);
        assert_eq!(url, "http://h/opds/v2/series%2Fa%20b/page%231");
    }
}
