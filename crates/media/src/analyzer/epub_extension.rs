//! The EPUB media extension stored in `MEDIA.EXTENSION_VALUE_BLOB`: its serialized shape and
//! its gzip+JSON encoding.

use crate::error::{MediaError, Result};
use kmrs_core::dto::progression::R2Locator;
use serde::{Deserialize, Serialize};

/// `org.gotson.komga.domain.model.MediaExtensionEpub` (EXTENSION_CLASS for EPUB media)
pub const EPUB_EXTENSION_CLASS: &str = "org.gotson.komga.domain.model.MediaExtensionEpub";

/// `MediaExtensionEpub.kt`. All fields are always serialized (Jackson default inclusion),
/// including null `href`s inside `EpubTocEntry`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MediaExtensionEpub {
    #[serde(default)]
    pub toc: Vec<EpubTocEntry>,
    #[serde(default)]
    pub landmarks: Vec<EpubTocEntry>,
    #[serde(default)]
    pub page_list: Vec<EpubTocEntry>,
    #[serde(default)]
    pub is_fixed_layout: bool,
    #[serde(default)]
    pub positions: Vec<R2Locator>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EpubTocEntry {
    pub title: String,
    // Jackson's default inclusion keeps the null in the stored extension JSON
    pub href: Option<String>,
    #[serde(default)]
    pub children: Vec<EpubTocEntry>,
}

/// gzip+JSON encoding of the extension, for `MEDIA.EXTENSION_VALUE_BLOB`
/// (`ObjectMapper.serializeJsonGz`).
pub fn encode_epub_extension_gz(extension: &MediaExtensionEpub) -> Result<Vec<u8>> {
    use std::io::Write;
    let json = serde_json::to_vec(extension).expect("extension serialization cannot fail");
    let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    encoder
        .write_all(&json)
        .map_err(|e| MediaError::Other(e.into()))?;
    encoder.finish().map_err(|e| MediaError::Other(e.into()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analyzer::test_support::{analyzer, fixtures};

    #[test]
    fn extension_gzip_json_roundtrip() {
        let analysis = analyzer().analyze(&fixtures().join("archives/epub3.epub"), false);
        let ext = analysis.epub_extension.as_ref().unwrap();
        let gz = encode_epub_extension_gz(ext).unwrap();
        let mut decoder = flate2::read::GzDecoder::new(gz.as_slice());
        let mut json = String::new();
        std::io::Read::read_to_string(&mut decoder, &mut json).unwrap();
        assert!(json.contains("\"isFixedLayout\":true"));
        assert!(json.contains("\"pageList\":[]"));
        assert!(json.contains("\"koboSpan\":\"kobo.1.1\""));
        let decoded: MediaExtensionEpub = serde_json::from_str(&json).unwrap();
        assert_eq!(&decoded, ext);
    }
}
