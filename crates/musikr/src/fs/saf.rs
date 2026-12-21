//! Storage Access Framework exploration (`SAF.kt`).
//!
//! The platform implements [`DocumentProvider`] (a thin wrapper over
//! `ContentResolver.query(buildChildDocumentsUriUsingTree(...))`); [`SafExplorer`] does the
//! recursive walk, hidden-file and exclusion filtering, and directory bookkeeping for folder
//! covers.

use std::collections::VecDeque;
use std::io;
use std::sync::{Arc, Condvar, Mutex};

use super::documents;
use super::{AddedMs, DeviceFile, Directory, DirectoryChild, ExploreSink, Explorer, MIME_TYPE_DIR, Path};

/// One row of a child-documents query (the `COLUMN_*` values of `DocumentsContract.Document`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DocumentRow {
    /// `COLUMN_DOCUMENT_ID`.
    pub document_id: String,
    /// `COLUMN_DISPLAY_NAME`.
    pub display_name: String,
    /// `COLUMN_MIME_TYPE` ([`MIME_TYPE_DIR`] for directories).
    pub mime_type: String,
    /// `COLUMN_SIZE` in bytes.
    pub size: i64,
    /// `COLUMN_LAST_MODIFIED` in milliseconds.
    pub last_modified: i64,
}

/// Access to a document tree, implemented by the platform.
pub trait DocumentProvider: Send + Sync + 'static {
    /// List the children of `document_id` inside the tree `tree_uri`.
    fn list_children(&self, tree_uri: &str, document_id: &str) -> io::Result<Vec<DocumentRow>>;

    /// The root document ID of a tree URI (`DocumentsContract.getTreeDocumentId`).
    fn tree_document_id(&self, tree_uri: &str) -> Option<String> {
        documents::tree_document_id(tree_uri)
    }

    /// The URI of a document in a tree (`buildDocumentUriUsingTree`).
    fn document_uri(&self, tree_uri: &str, document_id: &str) -> String {
        documents::build_document_uri_using_tree(tree_uri, document_id).unwrap_or_default()
    }

    /// The URI identifying a directory listing (`buildChildDocumentsUriUsingTree`).
    fn children_uri(&self, tree_uri: &str, document_id: &str) -> Option<String> {
        documents::build_child_documents_uri_using_tree(tree_uri, document_id)
    }

    /// When a document was added, in milliseconds. On Android ≥ 10 the original asked MediaStore
    /// (`MediaStore.getMediaUri` + `DATE_ADDED * 1000`); return `None` where unavailable. Called
    /// lazily, only for files that need metadata extraction.
    fn added_ms(&self, document_uri: &str) -> Option<i64> {
        let _ = document_uri;
        None
    }
}

/// An opened SAF location: a document tree URI and the path it maps to.
#[derive(Clone, Debug)]
pub struct SafLocation {
    /// The tree URI.
    pub tree_uri: String,
    /// The path of the tree root (see [`documents::DocumentPaths::location_path`]).
    pub path: Path,
}

/// What to explore (`SAF.Query`).
#[derive(Clone, Debug)]
pub struct SafQuery {
    /// Music folders.
    pub sources: Vec<SafLocation>,
    /// Folders (or files) to skip, by exact path.
    pub exclude: Vec<Path>,
    /// Whether to include files and folders whose names start with `.`.
    pub with_hidden: bool,
    /// Whether to list directories in parallel.
    pub multithread: bool,
}

/// Explores SAF document trees.
pub struct SafExplorer<P: DocumentProvider> {
    provider: Arc<P>,
    query: SafQuery,
}

impl<P: DocumentProvider> SafExplorer<P> {
    /// Create an explorer.
    pub fn new(provider: Arc<P>, query: SafQuery) -> Self {
        SafExplorer { provider, query }
    }
}

struct Job {
    tree_uri: Arc<str>,
    document_id: String,
    path: Path,
}

struct WalkState {
    queue: VecDeque<Job>,
    active: usize,
    error: Option<io::Error>,
}

impl<P: DocumentProvider> SafExplorer<P> {
    fn process(&self, job: Job, sink: &dyn ExploreSink, push: &mut dyn FnMut(Job)) -> io::Result<()> {
        let rows = self.provider.list_children(&job.tree_uri, &job.document_id)?;
        let mut children = Vec::new();
        let mut files = Vec::new();
        for row in rows {
            if !self.query.with_hidden && row.display_name.starts_with('.') {
                continue;
            }
            let new_path = job.path.file(&row.display_name);
            if self.query.exclude.contains(&new_path) {
                continue;
            }
            if row.mime_type == MIME_TYPE_DIR {
                push(Job { tree_uri: job.tree_uri.clone(), document_id: row.document_id, path: new_path });
            } else {
                let uri = self.provider.document_uri(&job.tree_uri, &row.document_id);
                children.push(DirectoryChild {
                    uri: uri.clone(),
                    path: new_path.clone(),
                    mime_type: row.mime_type.clone(),
                });
                files.push((uri, new_path, row));
            }
        }
        let directory = Arc::new(Directory {
            uri: self.provider.children_uri(&job.tree_uri, &job.document_id),
            path: job.path,
            children,
        });
        for (uri, path, row) in files {
            if sink.is_cancelled() {
                return Ok(());
            }
            let provider = self.provider.clone();
            let lazy_uri = uri.clone();
            sink.file(DeviceFile {
                uri,
                path,
                added_ms: AddedMs::Lazy(Arc::new(move || provider.added_ms(&lazy_uri))),
                modified_ms: row.last_modified,
                mime_type: row.mime_type,
                size: row.size,
                parent: Some(directory.clone()),
            });
        }
        Ok(())
    }
}

impl<P: DocumentProvider> Explorer for SafExplorer<P> {
    fn explore(&self, sink: &dyn ExploreSink) -> io::Result<()> {
        let mut initial = VecDeque::new();
        for loc in &self.query.sources {
            let id = self.provider.tree_document_id(&loc.tree_uri).ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidInput, format!("not a tree URI: {}", loc.tree_uri))
            })?;
            initial.push_back(Job { tree_uri: Arc::from(loc.tree_uri.as_str()), document_id: id, path: loc.path.clone() });
        }
        let state = Mutex::new(WalkState { queue: initial, active: 0, error: None });
        let cond = Condvar::new();
        let workers = if self.query.multithread {
            std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4).clamp(2, 8)
        } else {
            1
        };
        let worker = || {
            loop {
                let job = {
                    let mut st = state.lock().unwrap();
                    loop {
                        if st.error.is_some() || sink.is_cancelled() {
                            cond.notify_all();
                            return;
                        }
                        if let Some(job) = st.queue.pop_back() {
                            st.active += 1;
                            break job;
                        }
                        if st.active == 0 {
                            cond.notify_all();
                            return;
                        }
                        st = cond.wait(st).unwrap();
                    }
                };
                let mut pushed = Vec::new();
                let result = self.process(job, sink, &mut |j| pushed.push(j));
                let mut st = state.lock().unwrap();
                st.active -= 1;
                // Keep listing order for subdirectories (the queue is a stack).
                st.queue.extend(pushed.into_iter().rev());
                if let Err(e) = result {
                    st.error.get_or_insert(e);
                }
                cond.notify_all();
            }
        };
        if workers == 1 {
            worker();
        } else {
            std::thread::scope(|s| {
                for _ in 0..workers {
                    s.spawn(worker);
                }
            });
        }
        match state.into_inner().unwrap().error {
            Some(e) => Err(e),
            None => Ok(()),
        }
    }
}
