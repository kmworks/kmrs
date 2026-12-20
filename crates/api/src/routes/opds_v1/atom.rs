//! The Atom document model and its hand-written XML serialization (feeds and the
//! OpenSearch description).

use axum::response::{IntoResponse, Response};
use time::OffsetDateTime;

const ATOM_NS: &str = "http://www.w3.org/2005/Atom";

const PSE_NS: &str = "http://vaemendis.net/opds-pse/ns";

const TYPE_NAV: &str = "application/atom+xml;profile=opds-catalog;kind=navigation";

const TYPE_ACQ: &str = "application/atom+xml;profile=opds-catalog;kind=acquisition";

const REL_IMAGE: &str = "http://opds-spec.org/image";

const REL_IMAGE_THUMBNAIL: &str = "http://opds-spec.org/image/thumbnail";

const REL_ACQUISITION: &str = "http://opds-spec.org/acquisition";

const REL_PAGE_STREAMING: &str = "http://vaemendis.net/opds-pse/stream";

pub(super) struct AtomLink {
    type_: String,
    rel: String,
    href: String,
    pse_count: Option<i32>,
    pse_last_read: Option<i32>,
    pse_last_read_date: Option<OffsetDateTime>,
}

impl AtomLink {
    pub(super) fn plain(type_: &str, rel: &str, href: String) -> Self {
        Self {
            type_: type_.to_string(),
            rel: rel.to_string(),
            href,
            pse_count: None,
            pse_last_read: None,
            pse_last_read_date: None,
        }
    }

    pub(super) fn nav(rel: &str, href: String) -> Self {
        Self::plain(TYPE_NAV, rel, href)
    }

    pub(super) fn image(media_type: &str, href: String) -> Self {
        Self::plain(media_type, REL_IMAGE, href)
    }

    pub(super) fn image_thumbnail(media_type: &str, href: String) -> Self {
        Self::plain(media_type, REL_IMAGE_THUMBNAIL, href)
    }

    pub(super) fn file_acquisition(media_type: Option<&str>, href: String) -> Self {
        Self::plain(
            media_type.unwrap_or("application/octet-stream"),
            REL_ACQUISITION,
            href,
        )
    }

    pub(super) fn page_streaming(
        media_type: &str,
        href: String,
        count: i32,
        last_read: Option<i32>,
        last_read_date: Option<OffsetDateTime>,
    ) -> Self {
        Self {
            type_: media_type.to_string(),
            rel: REL_PAGE_STREAMING.to_string(),
            href,
            pse_count: Some(count),
            pse_last_read: last_read,
            pse_last_read_date: last_read_date,
        }
    }
}

pub(super) struct EntryNav {
    pub(super) title: String,
    pub(super) updated: OffsetDateTime,
    pub(super) id: String,
    pub(super) content: String,
    pub(super) link: AtomLink,
}

pub(super) struct EntryAcq {
    pub(super) title: String,
    pub(super) updated: OffsetDateTime,
    pub(super) id: String,
    pub(super) content: String,
    pub(super) authors: Vec<String>,
    pub(super) links: Vec<AtomLink>,
}

pub(super) enum Entry {
    Nav(EntryNav),
    Acq(EntryAcq),
}

pub(super) struct Feed {
    pub(super) id: String,
    pub(super) title: String,
    pub(super) updated: OffsetDateTime,
    pub(super) entries: Vec<Entry>,
    pub(super) links: Vec<AtomLink>,
}

fn esc_text(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn esc_attr(s: &str) -> String {
    esc_text(s)
        .replace('"', "&quot;")
        .replace('\n', "&#xA;")
        .replace('\r', "&#xD;")
        .replace('\t', "&#x9;")
}

/// Jackson `ISO_OFFSET_DATE_TIME` (delegates to `time_codec::format_offset_date_time`).
fn format_updated(dt: OffsetDateTime) -> String {
    kmrs_core::time_codec::format_offset_date_time(dt)
}

fn push_el(out: &mut String, name: &str, value: &str) {
    // StAX writes start+characters+end, so even empty elements render as <name></name>
    out.push_str(&format!("<{name}>{}</{name}>", esc_text(value)));
}

fn write_link(out: &mut String, link: &AtomLink) {
    if let Some(count) = link.pse_count {
        // Jackson XML declares the pse namespace inline on the link, not on the feed root;
        // attribute order is href, xmlns:pse, pse:*, type, rel (verified against Java komga)
        out.push_str(&format!(
            "<link href=\"{}\" xmlns:pse=\"{PSE_NS}\" pse:count=\"{count}\"",
            esc_attr(&link.href)
        ));
        if let Some(last_read) = link.pse_last_read {
            out.push_str(&format!(" pse:lastRead=\"{last_read}\""));
        }
        if let Some(date) = link.pse_last_read_date {
            out.push_str(&format!(
                " pse:lastReadDate=\"{}\"",
                format_pse_last_read_date(date)
            ));
        }
        out.push_str(&format!(
            " type=\"{}\" rel=\"{}\"/>",
            esc_attr(&link.type_),
            esc_attr(&link.rel)
        ));
        return;
    }
    out.push_str("<link");
    out.push_str(&format!(" type=\"{}\"", esc_attr(&link.type_)));
    out.push_str(&format!(" rel=\"{}\"", esc_attr(&link.rel)));
    out.push_str(&format!(" href=\"{}\"", esc_attr(&link.href)));
    out.push_str("/>");
}

/// `yyyy-MM-dd'T'HH:mm:ss'Z'` from the `@JsonFormat` on `OpdsLinkPageStreaming.lastReadDate`:
/// second precision, literal Z (the value is a UTC LocalDateTime).
fn format_pse_last_read_date(dt: OffsetDateTime) -> String {
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}Z",
        dt.year(),
        dt.month() as u8,
        dt.day(),
        dt.hour(),
        dt.minute(),
        dt.second(),
    )
}

pub(super) fn write_feed(feed: &Feed) -> String {
    let mut out = String::with_capacity(2048);
    out.push_str(&format!("<feed xmlns=\"{ATOM_NS}\">"));
    push_el(&mut out, "id", &feed.id);
    push_el(&mut out, "title", &feed.title);
    push_el(&mut out, "updated", &format_updated(feed.updated));
    out.push_str("<author><name>Komga</name><uri>https://github.com/gotson/komga</uri></author>");
    for link in &feed.links {
        write_link(&mut out, link);
    }
    for entry in &feed.entries {
        match entry {
            Entry::Nav(e) => {
                out.push_str("<entry>");
                push_el(&mut out, "title", &e.title);
                push_el(&mut out, "updated", &format_updated(e.updated));
                push_el(&mut out, "id", &e.id);
                push_el(&mut out, "content", &e.content);
                write_link(&mut out, &e.link);
                out.push_str("</entry>");
            }
            Entry::Acq(e) => {
                out.push_str("<entry>");
                push_el(&mut out, "title", &e.title);
                push_el(&mut out, "updated", &format_updated(e.updated));
                push_el(&mut out, "id", &e.id);
                push_el(&mut out, "content", &e.content);
                for author in &e.authors {
                    out.push_str("<author>");
                    push_el(&mut out, "name", author);
                    out.push_str("</author>");
                }
                for link in &e.links {
                    write_link(&mut out, link);
                }
                out.push_str("</entry>");
            }
        }
    }
    out.push_str("</feed>");
    out
}

pub(super) fn write_open_search(template: &str) -> String {
    format!(
        "<OpenSearchDescription xmlns=\"http://a9.com/-/spec/opensearch/1.1/\">\
         <ShortName>Search</ShortName>\
         <Description>Search for series</Description>\
         <InputEncoding>UTF-8</InputEncoding>\
         <OutputEncoding>UTF-8</OutputEncoding>\
         <Url template=\"{}\" type=\"{TYPE_ACQ}\"/>\
         </OpenSearchDescription>",
        esc_attr(template)
    )
}

pub(super) fn atom_response(xml: String) -> Response {
    (
        [(axum::http::header::CONTENT_TYPE, "application/atom+xml")],
        xml,
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::routes::opds_v1::test_support::body_string;

    #[tokio::test]
    async fn open_search_xml_shape() {
        let response = atom_response(write_open_search(
            "http://localhost:25600/opds/v1.2/series?search={searchTerms}",
        ));
        let xml = body_string(response).await;

        assert!(xml
            .starts_with("<OpenSearchDescription xmlns=\"http://a9.com/-/spec/opensearch/1.1/\">"));
        assert!(!xml.contains("xmlns:pse"));
        assert!(xml.contains("<ShortName>Search</ShortName>"));
        assert!(xml.contains("<Description>Search for series</Description>"));
        assert!(xml.contains("<InputEncoding>UTF-8</InputEncoding>"));
        assert!(xml.contains("<OutputEncoding>UTF-8</OutputEncoding>"));
        assert!(xml.contains("<Url template=\"http://localhost:25600/opds/v1.2/series?search={searchTerms}\" type=\"application/atom+xml;profile=opds-catalog;kind=acquisition\"/>"));
    }
}
