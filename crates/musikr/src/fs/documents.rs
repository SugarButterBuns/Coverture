//! Pure-Rust equivalents of the Android `Uri`/`DocumentsContract` helpers musikr relies on, and
//! the document-ID → [`Path`] mapping of `DocumentPathFactory.kt`.
//!
//! These are deterministic string manipulations, so the Android layer does not need to call into
//! the framework for them (it may still do so; the results are identical).

use std::sync::Arc;

use super::{Components, Path, VolumeKind, VolumeManager};

const UNRESERVED: &[u8] = b"_-!.~'()*";

/// `android.net.Uri.encode(s)`: percent-encode everything except ASCII alphanumerics and
/// `_-!.~'()*`, using uppercase hex over UTF-8 bytes.
pub fn uri_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for &b in s.as_bytes() {
        if b.is_ascii_alphanumeric() || UNRESERVED.contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// `android.net.Uri.decode(s)`: decode `%XX` escapes (invalid escapes are kept literally, and
/// invalid UTF-8 is replaced).
pub fn uri_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).ok();
            if let Some(v) = hex.and_then(|h| u8::from_str_radix(h, 16).ok()) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Split a `content://authority/seg/seg?query` URI into (authority, decoded path segments).
pub fn parse_content_uri(uri: &str) -> Option<(String, Vec<String>)> {
    let rest = uri.split_once("://")?.1;
    let rest = rest.split(['?', '#']).next().unwrap_or("");
    let (authority, path) = rest.split_once('/').unwrap_or((rest, ""));
    let segments = path.split('/').filter(|s| !s.is_empty()).map(uri_decode).collect();
    Some((authority.to_owned(), segments))
}

/// `DocumentsContract.isTreeUri`.
pub fn is_tree_uri(uri: &str) -> bool {
    parse_content_uri(uri).is_some_and(|(_, s)| s.len() >= 2 && s[0] == "tree")
}

/// `DocumentsContract.getTreeDocumentId`.
pub fn tree_document_id(uri: &str) -> Option<String> {
    let (_, s) = parse_content_uri(uri)?;
    (s.len() >= 2 && s[0] == "tree").then(|| s[1].clone())
}

/// `DocumentsContract.getDocumentId`.
pub fn document_id(uri: &str) -> Option<String> {
    let (_, s) = parse_content_uri(uri)?;
    if s.len() >= 2 && s[0] == "document" {
        return Some(s[1].clone());
    }
    if s.len() >= 4 && s[0] == "tree" && s[2] == "document" {
        return Some(s[3].clone());
    }
    None
}

/// `DocumentsContract.buildDocumentUriUsingTree(treeUri, documentId)`.
pub fn build_document_uri_using_tree(tree_uri: &str, document_id: &str) -> Option<String> {
    let (authority, _) = parse_content_uri(tree_uri)?;
    let tree = tree_document_id(tree_uri)?;
    Some(format!(
        "content://{authority}/tree/{}/document/{}",
        uri_encode(&tree),
        uri_encode(document_id)
    ))
}

/// `DocumentsContract.buildChildDocumentsUriUsingTree(treeUri, parentDocumentId)`.
pub fn build_child_documents_uri_using_tree(tree_uri: &str, document_id: &str) -> Option<String> {
    build_document_uri_using_tree(tree_uri, document_id).map(|u| format!("{u}/children"))
}

/// Interpret a storage document ID (`primary:Music/Album` or `1234-ABCD:Music`) as a path
/// (`DocumentPathFactory.fromDocumentId`). `None` if the volume is unknown or the ID has no
/// relative part.
pub fn path_from_document_id(volumes: &dyn VolumeManager, document_id: &str) -> Option<Path> {
    let (volume_name, relative) = document_id.split_once(':')?;
    let volume = if volume_name == "primary" {
        Some(volumes.internal_volume())
    } else {
        volumes.volumes().into_iter().find(|v| {
            matches!(&v.kind, VolumeKind::External { id: Some(id) } if id == volume_name)
        })
    }?;
    Some(Path::new(volume, Components::parse_unix(relative)))
}

/// Maps document URIs to paths (`DocumentPathFactory.kt`).
pub struct DocumentPaths {
    volumes: Arc<dyn VolumeManager>,
    numeric_lookup: Option<Box<dyn Fn(i64) -> Option<Path> + Send + Sync>>,
}

impl DocumentPaths {
    /// Create a mapper. `numeric_lookup` resolves the numeric document IDs used by the downloads
    /// provider (the original queried `content://downloads/public_downloads/<id>` and
    /// `content://downloads/my_downloads/<id>` through MediaStore); pass `None` if unavailable.
    pub fn new(
        volumes: Arc<dyn VolumeManager>,
        numeric_lookup: Option<Box<dyn Fn(i64) -> Option<Path> + Send + Sync>>,
    ) -> Self {
        DocumentPaths { volumes, numeric_lookup }
    }

    /// `unpackDocumentUri`: the path of a single document URI.
    pub fn unpack_document_uri(&self, uri: &str) -> Option<Path> {
        let id = document_id(uri)?;
        if let Ok(numeric) = id.parse::<i64>() {
            return self.numeric_lookup.as_ref().and_then(|f| f(numeric));
        }
        path_from_document_id(self.volumes.as_ref(), &id)
    }

    /// `unpackDocumentTreeUri`: the path of a document tree URI.
    pub fn unpack_document_tree_uri(&self, uri: &str) -> Option<Path> {
        let id = tree_document_id(uri)?;
        path_from_document_id(self.volumes.as_ref(), &id)
    }

    /// The path for a location URI, or a [`super::Volume::third_party`] root if it cannot be
    /// mapped (`Location.Unopened.from`).
    pub fn location_path(&self, tree_uri: &str) -> Path {
        self.unpack_document_tree_uri(tree_uri).unwrap_or_else(|| {
            Path::new(Arc::new(super::Volume::third_party(tree_uri)), Components::root())
        })
    }

    /// The path for a single document URI, or a third-party root (used by playlist import and
    /// export).
    pub fn document_path(&self, uri: &str) -> Path {
        self.unpack_document_uri(uri).unwrap_or_else(|| {
            Path::new(Arc::new(super::Volume::third_party(uri)), Components::root())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fs::{StaticVolumes, Volume};

    fn volumes() -> StaticVolumes {
        let internal = Arc::new(Volume {
            kind: VolumeKind::Internal,
            media_store_name: Some("external_primary".into()),
            components: Some(Components::parse_unix("/storage/emulated/0")),
            description: "Internal shared storage".into(),
        });
        let sd = Arc::new(Volume {
            kind: VolumeKind::External { id: Some("1234-abcd".into()) },
            media_store_name: Some("1234-abcd".into()),
            components: Some(Components::parse_unix("/storage/1234-ABCD")),
            description: "SD card".into(),
        });
        StaticVolumes { internal: internal.clone(), all: vec![internal, sd] }
    }

    #[test]
    fn encoding() {
        assert_eq!(uri_encode("primary:Music/A b"), "primary%3AMusic%2FA%20b");
        assert_eq!(uri_decode("primary%3AMusic%2FA%20b"), "primary:Music/A b");
        assert_eq!(uri_encode("é"), "%C3%A9");
        assert_eq!(uri_decode("%"), "%");
        assert_eq!(uri_decode("100%"), "100%");
    }

    #[test]
    fn tree_uris() {
        let tree = "content://com.android.externalstorage.documents/tree/primary%3AMusic";
        assert!(is_tree_uri(tree));
        assert_eq!(tree_document_id(tree).as_deref(), Some("primary:Music"));
        let doc = build_document_uri_using_tree(tree, "primary:Music/a.mp3").unwrap();
        assert_eq!(
            doc,
            "content://com.android.externalstorage.documents/tree/primary%3AMusic/document/primary%3AMusic%2Fa.mp3"
        );
        assert_eq!(document_id(&doc).as_deref(), Some("primary:Music/a.mp3"));
        assert!(build_child_documents_uri_using_tree(tree, "primary:Music").unwrap().ends_with("/children"));
    }

    #[test]
    fn document_paths() {
        let v = volumes();
        let p = path_from_document_id(&v, "primary:Music/Album").unwrap();
        assert_eq!(p.volume.kind, VolumeKind::Internal);
        assert_eq!(p.components.unix_string(), "Music/Album");
        let p = path_from_document_id(&v, "1234-abcd:Music").unwrap();
        assert_eq!(p.volume.id(), Some("1234-abcd"));
        assert!(path_from_document_id(&v, "9999-0000:Music").is_none());
        assert!(path_from_document_id(&v, "primary").is_none());
        let paths = DocumentPaths::new(Arc::new(v), None);
        let loc = paths.location_path("content://x/tree/primary%3A");
        assert!(loc.components.is_empty());
        let third = paths.document_path("content://com.example/document/42");
        assert!(matches!(third.volume.kind, VolumeKind::ThirdParty { .. }));
    }
}
