//! The opened EPUB package: archive access, OPF manifest and spine, and the resource list.

use super::href::{normalize_href, parent_dir};
use super::io::{open_book_file, read_full};
use crate::error::{MediaError, Result};
use crate::zip as zip_utils;
use kmrs_core::model::media::{MediaFile, MediaFileSubType};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io::Read;
use std::path::Path;

/// roxmltree rejects DTDs by default; jsoup (the Kotlin parser) tolerates them (NCX has one)
pub(super) fn parse_xml(
    content: &str,
) -> std::result::Result<roxmltree::Document<'_>, roxmltree::Error> {
    roxmltree::Document::parse_with_options(
        content,
        roxmltree::ParsingOptions {
            allow_dtd: true,
            ..Default::default()
        },
    )
}

pub(super) struct EpubPackage {
    archive: zip::ZipArchive<std::fs::File>,
    pub(super) opf_content: String,
    pub(super) opf_dir: Option<String>,
    /// manifest items in document order (Kotlin's LinkedHashMap)
    pub(super) manifest: Vec<ManifestItem>,
    manifest_by_id: HashMap<String, usize>,
    entry_metas_cache: Option<Vec<ZipEntryMeta>>,
}

#[derive(Debug, Clone, PartialEq)]
pub(super) struct ManifestItem {
    pub(super) id: String,
    pub(super) href: String,
    pub(super) media_type: String,
    pub(super) properties: BTreeSet<String>,
}

#[derive(Clone)]
pub(super) struct ZipEntryMeta {
    pub(super) name: String,
    pub(super) size: i64,
    pub(super) compressed_size: i64,
}

impl EpubPackage {
    pub(super) fn manifest_item(&self, id: &str) -> Option<&ManifestItem> {
        self.manifest_by_id.get(id).map(|&i| &self.manifest[i])
    }

    /// One lazy full-directory scan, cached for the whole analysis (a scan walks every
    /// entry and touches each local header, so it should happen at most once per book).
    pub(super) fn entry_metas(&mut self) -> Vec<ZipEntryMeta> {
        if let Some(cache) = &self.entry_metas_cache {
            return cache.clone();
        }
        let mut out = vec![];
        for i in 0..self.archive.len() {
            if let Ok(e) = self.archive.by_index(i) {
                out.push(ZipEntryMeta {
                    name: zip_utils::java_entry_name(e.name_raw()),
                    size: e.size() as i64,
                    compressed_size: e.compressed_size() as i64,
                });
            }
        }
        self.entry_metas_cache = Some(out.clone());
        out
    }

    pub(super) fn read_entry_string(&mut self, name: &str) -> Option<String> {
        let trimmed = name.trim_start_matches('/');
        for candidate in std::iter::once(name).chain((trimmed != name).then_some(trimmed)) {
            if let Ok(mut entry) = zip_utils::by_name_decoded(&mut self.archive, candidate) {
                let mut content = String::new();
                entry.read_to_string(&mut content).ok()?;
                return Some(content);
            }
        }
        None
    }

    pub(super) fn read_entry_bytes(&mut self, name: &str) -> Result<Vec<u8>> {
        let trimmed = name.trim_start_matches('/');
        for candidate in std::iter::once(name).chain((trimmed != name).then_some(trimmed)) {
            let mut entry = match zip_utils::by_name_decoded(&mut self.archive, candidate) {
                Ok(entry) => entry,
                Err(zip::result::ZipError::FileNotFound) => continue,
                Err(error) => return Err(MediaError::Other(error.into())),
            };
            let mut buf = Vec::with_capacity(entry.size() as usize);
            entry
                .read_to_end(&mut buf)
                .map_err(|error| MediaError::Other(error.into()))?;
            return Ok(buf);
        }
        Err(MediaError::EntryNotFound(name.to_string()))
    }

    pub(super) fn read_entry_head(&mut self, name: &str, max: usize) -> Option<Vec<u8>> {
        let mut entry = zip_utils::by_name_decoded(&mut self.archive, name).ok()?;
        let mut buf = vec![0u8; max.min(entry.size() as usize)];
        let n = read_full(&mut entry, &mut buf).ok()?;
        buf.truncate(n);
        Some(buf)
    }
}

/// `Path.epub {}`: opens the zip, locates the OPF via META-INF/container.xml, parses the manifest
pub(super) fn open_epub(book_path: &Path) -> Result<EpubPackage> {
    let file = open_book_file(book_path)?;
    let mut archive = zip::ZipArchive::new(file)
        .map_err(|e| MediaError::unsupported(format!("could not open epub archive: {e}")))?;

    let opf_path = {
        let container = archive
            .by_name("META-INF/container.xml")
            .ok()
            .and_then(|mut e| {
                let mut s = String::new();
                e.read_to_string(&mut s).ok().map(|_| s)
            })
            .ok_or_else(|| {
                MediaError::unsupported("META-INF/container.xml does not contain rootfile tag")
            })?;
        let doc = parse_xml(&container)
            .map_err(|e| MediaError::unsupported(format!("could not parse container.xml: {e}")))?;
        doc.descendants()
            .find(|n| n.is_element() && n.tag_name().name() == "rootfile")
            .and_then(|n| n.attribute("full-path"))
            .map(|s| s.to_string())
            .ok_or_else(|| {
                MediaError::unsupported("META-INF/container.xml does not contain rootfile tag")
            })?
    };

    let opf_content = {
        let mut entry = zip_utils::by_name_decoded(&mut archive, &opf_path)
            .map_err(|_| MediaError::unsupported("Could not open OPF resource"))?;
        let mut content = String::new();
        entry
            .read_to_string(&mut content)
            .map_err(|_| MediaError::unsupported("Could not open OPF resource"))?;
        content
    };

    let (manifest, manifest_by_id) = parse_manifest(&opf_content)?;
    let opf_dir = parent_dir(&opf_path);
    Ok(EpubPackage {
        archive,
        opf_content,
        opf_dir,
        manifest,
        manifest_by_id,
        entry_metas_cache: None,
    })
}

/// `Document.getManifest()`: id → ManifestItem, in document order
fn parse_manifest(opf_content: &str) -> Result<(Vec<ManifestItem>, HashMap<String, usize>)> {
    let doc = parse_xml(opf_content)
        .map_err(|e| MediaError::unsupported(format!("Could not open OPF resource: {e}")))?;
    let mut manifest = vec![];
    let mut by_id = HashMap::new();
    for item in doc
        .descendants()
        .filter(|n| n.is_element() && n.tag_name().name() == "manifest")
        .flat_map(|m| {
            m.children()
                .filter(|c| c.is_element() && c.tag_name().name() == "item")
        })
    {
        let id = item.attribute("id").unwrap_or_default().to_string();
        let properties = item
            .attribute("properties")
            .map(|p| p.split_ascii_whitespace().map(|s| s.to_string()).collect())
            .unwrap_or_default();
        by_id.insert(id.clone(), manifest.len());
        manifest.push(ManifestItem {
            id,
            href: item.attribute("href").unwrap_or_default().to_string(),
            media_type: item.attribute("media-type").unwrap_or_default().to_string(),
            properties,
        });
    }
    Ok((manifest, by_id))
}

pub(super) fn spine_idrefs(opf_content: &str) -> Vec<String> {
    parse_xml(opf_content)
        .ok()
        .and_then(|doc| {
            doc.descendants()
                .find(|n| n.is_element() && n.tag_name().name() == "spine")
                .map(|s| {
                    s.children()
                        .filter(|c| c.is_element() && c.tag_name().name() == "itemref")
                        .map(|c| c.attribute("idref").unwrap_or_default().to_string())
                        .collect()
                })
        })
        .unwrap_or_default()
}

/// `EpubExtractor.getResources`
pub(super) fn get_resources(pkg: &mut EpubPackage) -> Vec<MediaFile> {
    let idrefs = spine_idrefs(&pkg.opf_content);
    let spine_items: Vec<&ManifestItem> = idrefs
        .iter()
        .filter_map(|idref| pkg.manifest_item(idref))
        .collect();
    let pages: Vec<MediaFile> = spine_items
        .iter()
        .map(|item| MediaFile {
            file_name: normalize_href(pkg.opf_dir.as_deref(), &item.href),
            media_type: Some(item.media_type.clone()),
            sub_type: Some(MediaFileSubType::EpubPage),
            file_size: None,
        })
        .collect();
    let assets: Vec<MediaFile> = pkg
        .manifest
        .iter()
        .filter(|item| !spine_items.contains(item))
        .map(|item| MediaFile {
            file_name: normalize_href(pkg.opf_dir.as_deref(), &item.href),
            media_type: Some(item.media_type.clone()),
            sub_type: Some(MediaFileSubType::EpubAsset),
            file_size: None,
        })
        .collect();
    let sizes: BTreeMap<String, i64> = pkg
        .entry_metas()
        .into_iter()
        .map(|m| (m.name, m.size))
        .collect();
    pages
        .into_iter()
        .chain(assets)
        .map(|mut r| {
            r.file_size = sizes
                .get(&r.file_name)
                .or_else(|| sizes.get(r.file_name.trim_start_matches('/')))
                .copied();
            r
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analyzer::test_support::{analyzer, tmpdir, write_epub};
    use kmrs_core::model::media::MediaStatus;

    #[test]
    fn analyze_epub_absolute_leading_slash_href() {
        let dir = tmpdir("epub-leading-slash");
        let opf = r#"<?xml version="1.0" encoding="UTF-8"?>
<package xmlns="http://www.idpf.org/2007/opf" version="3.0">
  <metadata><dc:title xmlns:dc="http://purl.org/dc/elements/1.1/">t</dc:title></metadata>
  <manifest>
    <item id="page" href="/page.xhtml" media-type="application/xhtml+xml"/>
  </manifest>
  <spine><itemref idref="page"/></spine>
</package>"#;
        let page = format!(
            "<html><body><p>{}</p></body></html>",
            "lorem ipsum ".repeat(400)
        );
        let path = write_epub(
            &dir,
            "leading-slash.epub",
            opf,
            &[("page.xhtml", page.as_bytes())],
        );

        // reading tolerates the leading slash
        let mut pkg = open_epub(&path).unwrap();
        assert!(pkg.read_entry_string("/page.xhtml").is_some());

        let analysis = analyzer().analyze(&path, false);
        let media = &analysis.media;
        assert_eq!(media.status, MediaStatus::Ready);
        assert_eq!(
            media.comment, None,
            "no ERR_1033: resource sizes must resolve despite the leading slash"
        );
        assert!(media.page_count >= 1);
        let page_file = media
            .files
            .iter()
            .find(|f| f.file_name.ends_with("page.xhtml"))
            .expect("spine page resource");
        assert!(page_file.file_size.is_some());
    }
}
