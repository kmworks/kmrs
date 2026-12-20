//! Catalog URL building with Spring's `UriComponentsBuilder` encoding rules.

use crate::http::base_url::path_segment;

/// RFC 3986 `pchar` plus `/` (Spring's `UriComponentsBuilder.path`, which preserves slashes).
fn encode_path(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    for c in path.chars() {
        let pchar = c.is_ascii_alphanumeric()
            || matches!(
                c,
                '-' | '.'
                    | '_'
                    | '~'
                    | '!'
                    | '$'
                    | '&'
                    | '\''
                    | '('
                    | ')'
                    | '*'
                    | '+'
                    | ','
                    | ';'
                    | '='
                    | ':'
                    | '@'
            );
        if pchar || c == '/' {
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

/// Spring's `UriUtils.encodeQueryParam`: `pchar` minus `&` and `=`.
pub(super) fn encode_query_param(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for c in value.chars() {
        let pchar = c.is_ascii_alphanumeric()
            || matches!(
                c,
                '-' | '.'
                    | '_'
                    | '~'
                    | '!'
                    | '$'
                    | '\''
                    | '('
                    | ')'
                    | '*'
                    | '+'
                    | ','
                    | ';'
                    | ':'
                    | '@'
                    | '?'
                    | '/'
            );
        if pchar {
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

/// `uriBuilder(path)` = `fromCurrentContextPath().pathSegment("opds", "v1.2").path(path)`
pub(super) fn uri(base: &str, path: &str) -> String {
    let mut url = base.to_string();
    path_segment(&mut url, &["opds", "v1.2"]);
    url.push_str(&encode_path(path));
    url
}

pub(super) fn with_query(url: &str, params: &[(&str, &str)]) -> String {
    let mut out = url.to_string();
    for (i, (key, value)) in params.iter().enumerate() {
        out.push(if i == 0 { '?' } else { '&' });
        out.push_str(key);
        out.push('=');
        out.push_str(&encode_query_param(value));
    }
    out
}

pub(super) fn sanitize(file_name: &str) -> String {
    file_name.replace(';', "")
}

pub(super) fn file_name_of(url: &str) -> &str {
    url.rsplit(['/', '\\']).next().unwrap_or(url)
}

pub(super) fn extension_of(url: &str) -> &str {
    let name = file_name_of(url);
    name.rsplit_once('.').map(|(_, e)| e).unwrap_or("")
}
