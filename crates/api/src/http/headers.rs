//! Shared HTTP helpers for endpoints: `ContentDisposition` encoding, Last-Modified/304
//! negotiation, HTTP-date codecs, and the `author` / `search_regex` query parameter parsers.

use axum::http::HeaderMap;
use kmrs_core::model::common::Author;
pub use kmrs_core::time_codec::{format_http_date, parse_http_date};

/// Spring `ContentDisposition` with a UTF-8 filename, as built by
/// `ContentDisposition.builder(kind).filename(name, UTF_8)`: both the RFC 2047 Q-encoded
/// `filename="=?UTF-8?Q?…?="` fallback and the `filename*=UTF-8''…` form are emitted.
pub fn content_disposition(kind: &str, filename: &str) -> String {
    // RFC 2047 Q-encoding: space -> '_'; printable ASCII (33-126) except " = ? _ passes;
    // everything else as =XX uppercase hex
    let mut qp = String::with_capacity(filename.len() * 2);
    for &b in filename.as_bytes() {
        match b {
            32 => qp.push('_'),
            33..=126 if !matches!(b, b'"' | b'=' | b'?' | b'_') => qp.push(b as char),
            _ => qp.push_str(&format!("={b:02X}")),
        }
    }
    // RFC 5987: attr-chars pass through, the rest is percent-encoded
    let mut encoded = String::with_capacity(filename.len() * 2);
    for &b in filename.as_bytes() {
        let c = b as char;
        let attr_char = c.is_ascii_alphanumeric()
            || matches!(
                c,
                '!' | '#' | '$' | '&' | '+' | '-' | '.' | '^' | '_' | '`' | '|' | '~'
            );
        if attr_char {
            encoded.push(c);
        } else {
            encoded.push_str(&format!("%{b:02X}"));
        }
    }
    format!("{kind}; filename=\"=?UTF-8?Q?{qp}?=\"; filename*=UTF-8''{encoded}")
}

/// Spring `WebRequest.checkNotModified(lastModifiedTimestamp)`: true when the resource was not
/// modified since `If-Modified-Since` (millisecond timestamp truncated to seconds).
pub fn check_not_modified(last_modified_millis: i64, headers: &HeaderMap) -> bool {
    let Some(if_modified_since) = headers
        .get(axum::http::header::IF_MODIFIED_SINCE)
        .and_then(|v| v.to_str().ok())
        .and_then(parse_http_date)
    else {
        return false;
    };
    if_modified_since >= last_modified_millis / 1000
}

/// `AuthorsHandlerMethodArgumentResolver`: `author=name,role` (last-comma split); entries without
/// a comma are dropped; a single blank parameter means "no filter".
pub fn parse_authors(values: &[String]) -> Vec<Author> {
    if values.len() == 1 && values[0].trim().is_empty() {
        return vec![];
    }
    values
        .iter()
        .filter(|v| v.contains(','))
        .map(|v| Author {
            name: v
                .rsplit_once(',')
                .map(|(n, _)| n.to_string())
                .unwrap_or_default(),
            role: v
                .rsplit_once(',')
                .map(|(_, r)| r.to_string())
                .unwrap_or_default(),
        })
        .collect()
}

/// `DelimitedPairHandlerMethodArgumentResolver`: first value, last-comma split; absent/blank or
/// comma-less yields None.
pub fn parse_delimited_pair(values: &[String]) -> Option<(String, String)> {
    let first = values.first()?;
    if values.len() == 1 && first.trim().is_empty() {
        return None;
    }
    first
        .rsplit_once(',')
        .map(|(a, b)| (a.to_string(), b.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn content_disposition_encodes_like_spring() {
        assert_eq!(
            content_disposition("attachment", "Berserk v01.cbz"),
            "attachment; filename=\"=?UTF-8?Q?Berserk_v01.cbz?=\"; filename*=UTF-8''Berserk%20v01.cbz"
        );
        assert_eq!(
            content_disposition("inline", "ページ-1.jpeg"),
            "inline; filename=\"=?UTF-8?Q?=E3=83=9A=E3=83=BC=E3=82=B8-1.jpeg?=\"; filename*=UTF-8''%E3%83%9A%E3%83%BC%E3%82%B8-1.jpeg"
        );
    }

    #[test]
    fn not_modified_semantics() {
        let mut headers = HeaderMap::new();
        // last modified 1994-11-06 08:49:37.500 UTC -> truncated to 784111777
        headers.insert(
            axum::http::header::IF_MODIFIED_SINCE,
            "Sun, 06 Nov 1994 08:49:37 GMT".parse().unwrap(),
        );
        assert!(check_not_modified(784_111_777_500, &headers));
        // one second earlier: modified
        assert!(!check_not_modified(784_111_778_500, &headers));
        assert!(!check_not_modified(784_111_777_500, &HeaderMap::new()));
    }

    #[test]
    fn authors_parsing() {
        let parsed = parse_authors(&["Kentaro Miura,writer".to_string(), "no-comma".to_string()]);
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].name, "Kentaro Miura");
        assert_eq!(parsed[0].role, "writer");
        assert!(parse_authors(&["".to_string()]).is_empty());
        // last-comma split keeps commas in the name
        let parsed = parse_authors(&["Doe, John,writer".to_string()]);
        assert_eq!(parsed[0].name, "Doe, John");
    }

    #[test]
    fn delimited_pair_parsing() {
        assert_eq!(
            parse_delimited_pair(&["^ber,title".to_string()]),
            Some(("^ber".to_string(), "title".to_string()))
        );
        assert_eq!(parse_delimited_pair(&["nocomma".to_string()]), None);
        assert_eq!(parse_delimited_pair(&["".to_string()]), None);
        assert_eq!(parse_delimited_pair(&[]), None);
    }
}
