//! Href and zip path resolution with Java `Path` semantics, for the EPUB readers.

/// `Opf.kt#normalizeHref` decoding semantics: the fragment is split off
/// FIRST, then base and fragment are percent-decoded separately (`%23` in the path stays
/// a path character), and the base is resolved against `opf_dir` keeping the fragment.
pub(super) fn normalize_href(opf_dir: Option<&str>, href: &str) -> String {
    let (base, anchor) = match href.find('#') {
        Some(i) => (&href[..i], &href[i + 1..]),
        None => (href, ""),
    };
    let base = percent_decode(base);
    let resolved = match opf_dir {
        Some(dir) => normalize_zip_path(&join_path(dir, &base)),
        // Kotlin does not normalize when opfDir is null (root-level OPF)
        None => base,
    };
    if anchor.is_empty() {
        resolved
    } else {
        format!("{resolved}#{}", percent_decode(anchor))
    }
}

/// Java `Path.resolve`: an absolute `base` wins
fn join_path(dir: &str, base: &str) -> String {
    if base.starts_with('/') || dir.is_empty() {
        base.to_string()
    } else {
        format!("{dir}/{base}")
    }
}

/// Java `Path.normalize` over forward-slash zip paths
pub fn normalize_zip_path(path: &str) -> String {
    let path = path.replace('\\', "/");
    let mut segments: Vec<&str> = vec![];
    for seg in path.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                if matches!(segments.last(), Some(s) if *s != "..") {
                    segments.pop();
                } else {
                    segments.push(seg);
                }
            }
            s => segments.push(s),
        }
    }
    segments.join("/")
}

/// Normalized hrefs may carry a leading '/' (root-level OPF with an
/// absolute href) while zip entry names never do; compare leading-slash-insensitively.
pub(super) fn entry_matches(href: &str, entry_name: &str) -> bool {
    href == entry_name || href.trim_start_matches('/') == entry_name
}

/// `(Path(pagePath).parent ?: Path("")).resolve(src).normalize()` in Kotlin terms
pub(super) fn resolve_relative(page_path: &str, src: &str) -> String {
    let base = match page_path.rfind('/') {
        Some(i) => &page_path[..i + 1],
        None => "",
    };
    if src.starts_with('/') {
        normalize_zip_path(src)
    } else {
        normalize_zip_path(&format!("{base}{src}"))
    }
}

/// Java `Path.getParent`: None for a single-element path
pub(super) fn parent_dir(path: &str) -> Option<String> {
    match path.rfind('/') {
        Some(i) if i > 0 => Some(path[..i].to_string()),
        _ => None,
    }
}

/// `percent_decode` semantics: `%XX` → byte, `+` stays a literal path
/// character (IRI, not form encoding); if the decoded bytes are not valid UTF-8 the
/// original string is returned unchanged.
pub(super) fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let hex = |b: u8| -> Option<u8> {
        match b {
            b'0'..=b'9' => Some(b - b'0'),
            b'a'..=b'f' => Some(b - b'a' + 10),
            b'A'..=b'F' => Some(b - b'A' + 10),
            _ => None,
        }
    };
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(h), Some(l)) = (hex(bytes[i + 1]), hex(bytes[i + 2])) {
                out.push(h << 4 | l);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8(out).unwrap_or_else(|_| s.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn href_normalization() {
        assert_eq!(
            normalize_href(Some("OEBPS"), "Text/ch1.xhtml"),
            "OEBPS/Text/ch1.xhtml"
        );
        assert_eq!(normalize_href(None, "Text/ch1.xhtml"), "Text/ch1.xhtml");
        assert_eq!(normalize_href(Some("OEBPS"), "../ch1.xhtml"), "ch1.xhtml");
        assert_eq!(
            normalize_href(Some("OEBPS"), "ch1.xhtml#frag"),
            "OEBPS/ch1.xhtml#frag"
        );
        assert_eq!(normalize_href(None, "ch1.xhtml#frag"), "ch1.xhtml#frag");
    }

    #[test]
    fn zip_path_normalization() {
        assert_eq!(normalize_zip_path("a/./b/../c"), "a/c");
        assert_eq!(normalize_zip_path("a//b"), "a/b");
        assert_eq!(normalize_zip_path("../a/b"), "../a/b");
        assert_eq!(normalize_zip_path("a/b/"), "a/b");
        // backslashes are normalized
        assert_eq!(
            normalize_zip_path(r"OPS\text\chapter.xhtml"),
            "OPS/text/chapter.xhtml"
        );
        assert_eq!(normalize_zip_path("a/b\\c"), "a/b/c");
        assert_eq!(
            resolve_relative("OEBPS/page.xhtml", "img/p1.png"),
            "OEBPS/img/p1.png"
        );
        assert_eq!(
            resolve_relative("page.xhtml", "../img/p1.png"),
            "../img/p1.png"
        );
        // leading-slash-insensitive zip entry matching
        assert!(entry_matches("/page.xhtml", "page.xhtml"));
        assert!(entry_matches("page.xhtml", "page.xhtml"));
        assert!(!entry_matches("other.xhtml", "page.xhtml"));
    }

    #[test]
    fn percent_decoding() {
        assert_eq!(percent_decode("chapter%20027.xhtml"), "chapter 027.xhtml");
        assert_eq!(percent_decode("a+b"), "a+b");
        assert_eq!(percent_decode("%E3%83%9A"), "ペ");
        assert_eq!(percent_decode("100%"), "100%");
        // invalid UTF-8 falls back to the original string, '+' is never converted
        assert_eq!(percent_decode("%FF"), "%FF");
        assert_eq!(
            normalize_href(Some("OEBPS"), "img/caf%C3%A9.png"),
            "OEBPS/img/café.png"
        );
        assert_eq!(normalize_href(None, "chapter+1.xhtml"), "chapter+1.xhtml");
    }
}
