//! Storage: files by URI (`ParcelFileDescriptor`s), the Storage Access Framework and MediaStore
//! queries behind musikr's explorers, `StorageManager` volumes, and content observers.

use std::fs::File;
use std::io;
use std::os::fd::FromRawFd;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use coverture_core::platform::MediaOpener;
use jni::JNIEnv;
use jni::objects::{JObject, JValue};
use musikr::fs::mediastore::{MediaStoreProvider, MediaStoreRow, PathMode};
use musikr::fs::saf::{DocumentProvider, DocumentRow};
use musikr::fs::{Components, FileOpener, ReadSeek, Volume, VolumeKind, VolumeManager};
use playback::MediaSource;

use crate::callbacks::{ContentObserver, content_resolver, parse_uri};
use crate::main_thread::MainRunnable;
use crate::rt::{self, JResult, with_env};

use super::jx;

fn io_err(what: &str) -> impl FnOnce(jni::errors::Error) -> io::Error + '_ {
    move |e| io::Error::other(format!("{what}: {e}"))
}

/// Turns a JNI error into an `io::Error`, clearing (and describing) a pending Java exception.
fn java_io<T>(env: &mut JNIEnv, what: &str, r: JResult<T>) -> io::Result<T> {
    match r {
        Ok(v) => Ok(v),
        Err(e) => {
            let trace = rt::take_exception(env);
            let first = trace.as_deref().and_then(|t| t.lines().next()).unwrap_or_default().to_owned();
            let kind = if first.contains("FileNotFoundException") {
                io::ErrorKind::NotFound
            } else if first.contains("SecurityException") {
                io::ErrorKind::PermissionDenied
            } else {
                io::ErrorKind::Other
            };
            Err(io::Error::new(kind, format!("{what}: {}", if first.is_empty() { e.to_string() } else { first })))
        }
    }
}

/// Opens `uri` through `ContentResolver.openFileDescriptor(uri, mode)` (content:// and file://
/// URIs) or as a plain path, returning an owned `File`.
pub fn open_file(uri: &str, mode: &str) -> io::Result<File> {
    if uri.starts_with('/') {
        return match mode {
            "r" => File::open(uri),
            _ => std::fs::OpenOptions::new().write(true).create(true).truncate(true).open(uri),
        };
    }
    let fd = with_env(|env| {
        let r = (|| -> JResult<i32> {
            let resolver = content_resolver(env)?;
            let u = parse_uri(env, uri)?;
            let m = jx::js(env, mode)?;
            let pfd = env
                .call_method(
                    &resolver,
                    "openFileDescriptor",
                    "(Landroid/net/Uri;Ljava/lang/String;)Landroid/os/ParcelFileDescriptor;",
                    &[JValue::Object(&u), JValue::Object(&m)],
                )?
                .l()?;
            if pfd.is_null() {
                return Ok(-1);
            }
            env.call_method(&pfd, "detachFd", "()I", &[])?.i()
        })();
        Ok(java_io(env, "openFileDescriptor", r))
    })
    .map_err(io_err("JNI"))??;
    if fd < 0 {
        return Err(io::Error::new(io::ErrorKind::NotFound, format!("no file descriptor for {uri}")));
    }
    // SAFETY: detachFd transferred ownership of the descriptor to us.
    Ok(unsafe { File::from_raw_fd(fd) })
}

/// [`FileOpener`] + [`MediaOpener`] over [`open_file`].
#[derive(Clone, Copy, Debug, Default)]
pub struct AndroidFileOpener;

impl FileOpener for AndroidFileOpener {
    fn open(&self, uri: &str) -> io::Result<Box<dyn ReadSeek>> {
        Ok(Box::new(open_file(uri, "r")?))
    }

    fn create(&self, uri: &str) -> io::Result<Box<dyn io::Write + Send>> {
        // "wt": truncate what was there (SAF documents support it; "w" may not truncate).
        let f = open_file(uri, "wt").or_else(|_| open_file(uri, "w"))?;
        Ok(Box::new(f))
    }
}

impl MediaOpener for AndroidFileOpener {
    fn open_media(&self, uri: &str) -> io::Result<Box<dyn MediaSource>> {
        Ok(Box::new(open_file(uri, "r")?))
    }
}

// ---------------------------------------------------------------------------------------------
// Cursors
// ---------------------------------------------------------------------------------------------

/// `ContentResolver.query(uri, projection, selection, args, sort)`; null cursor → `None`.
fn query<'l>(
    env: &mut JNIEnv<'l>,
    uri: &JObject,
    projection: &[&str],
    selection: Option<&str>,
    args: &[String],
) -> JResult<Option<JObject<'l>>> {
    let resolver = content_resolver(env)?;
    let proj = rt::new_string_array(env, projection)?;
    let sel = match selection {
        Some(s) => jx::js(env, s)?,
        None => JObject::null(),
    };
    let arg_refs: Vec<&str> = args.iter().map(String::as_str).collect();
    let a = if args.is_empty() { JObject::null() } else { rt::new_string_array(env, &arg_refs)?.into() };
    let c = env
        .call_method(
            &resolver,
            "query",
            "(Landroid/net/Uri;[Ljava/lang/String;Ljava/lang/String;[Ljava/lang/String;Ljava/lang/String;)Landroid/database/Cursor;",
            &[JValue::Object(uri), JValue::Object(&proj), JValue::Object(&sel), JValue::Object(&a), JValue::Object(&JObject::null())],
        )?
        .l()?;
    Ok(if c.is_null() { None } else { Some(c) })
}

fn column(env: &mut JNIEnv, cursor: &JObject, name: &str) -> JResult<i32> {
    let n = jx::js(env, name)?;
    env.call_method(cursor, "getColumnIndex", "(Ljava/lang/String;)I", &[JValue::Object(&n)])?.i()
}

fn get_str(env: &mut JNIEnv, cursor: &JObject, col: i32) -> JResult<Option<String>> {
    if col < 0 || env.call_method(cursor, "isNull", "(I)Z", &[JValue::Int(col)])?.z()? {
        return Ok(None);
    }
    let s = env.call_method(cursor, "getString", "(I)Ljava/lang/String;", &[JValue::Int(col)])?.l()?;
    let r = rt::opt_jstring(env, &s);
    env.delete_local_ref(s)?;
    r
}

fn get_long(env: &mut JNIEnv, cursor: &JObject, col: i32) -> JResult<i64> {
    if col < 0 || env.call_method(cursor, "isNull", "(I)Z", &[JValue::Int(col)])?.z()? {
        return Ok(0);
    }
    env.call_method(cursor, "getLong", "(I)J", &[JValue::Int(col)])?.j()
}

fn next(env: &mut JNIEnv, cursor: &JObject) -> JResult<bool> {
    env.call_method(cursor, "moveToNext", "()Z", &[])?.z()
}

fn close(env: &mut JNIEnv, cursor: &JObject) {
    let _ = env.call_method(cursor, "close", "()V", &[]);
    let _ = rt::take_exception(env);
}

/// `OpenableColumns.DISPLAY_NAME` and `SIZE` of a URI.
pub fn query_openable(uri: &str) -> Option<(String, i64)> {
    rt::try_with_env(|env| {
        let u = parse_uri(env, uri)?;
        let r = jx::try_java(env, "query openable", |env| {
            let Some(c) = query(env, &u, &["_display_name", "_size"], None, &[])? else { return Ok(None) };
            let r = (|| -> JResult<Option<(String, i64)>> {
                if !next(env, &c)? {
                    return Ok(None);
                }
                let name_col = column(env, &c, "_display_name")?;
                let size_col = column(env, &c, "_size")?;
                let name = get_str(env, &c, name_col)?.unwrap_or_default();
                let size = get_long(env, &c, size_col)?;
                Ok(Some((name, size)))
            })();
            close(env, &c);
            r
        });
        Ok(r.flatten())
    })
    .flatten()
}

// ---------------------------------------------------------------------------------------------
// SAF
// ---------------------------------------------------------------------------------------------

/// [`DocumentProvider`] on `DocumentsContract` child-document queries.
#[derive(Clone, Copy, Debug, Default)]
pub struct SafProvider;

const DOC_PROJECTION: &[&str] = &["document_id", "_display_name", "mime_type", "_size", "last_modified"];

impl DocumentProvider for SafProvider {
    fn list_children(&self, tree_uri: &str, document_id: &str) -> io::Result<Vec<DocumentRow>> {
        let children = musikr::fs::documents::build_child_documents_uri_using_tree(tree_uri, document_id)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, format!("not a tree URI: {tree_uri}")))?;
        with_env(|env| {
            let r = (|| -> JResult<Vec<DocumentRow>> {
                let u = parse_uri(env, &children)?;
                let Some(c) = query(env, &u, DOC_PROJECTION, None, &[])? else { return Ok(Vec::new()) };
                let r = (|| -> JResult<Vec<DocumentRow>> {
                    let cols: Vec<i32> = DOC_PROJECTION.iter().map(|n| column(env, &c, n)).collect::<JResult<_>>()?;
                    let mut rows = Vec::new();
                    while next(env, &c)? {
                        rows.push(DocumentRow {
                            document_id: get_str(env, &c, cols[0])?.unwrap_or_default(),
                            display_name: get_str(env, &c, cols[1])?.unwrap_or_default(),
                            mime_type: get_str(env, &c, cols[2])?.unwrap_or_default(),
                            size: get_long(env, &c, cols[3])?,
                            last_modified: get_long(env, &c, cols[4])?,
                        });
                    }
                    Ok(rows)
                })();
                close(env, &c);
                r
            })();
            Ok(java_io(env, "listing documents", r))
        })
        .map_err(io_err("JNI"))?
    }

    fn added_ms(&self, document_uri: &str) -> Option<i64> {
        if rt::sdk_int() < 29 {
            return None;
        }
        rt::try_with_env(|env| {
            Ok(jx::try_java(env, "MediaStore.getMediaUri", |env| {
                let u = parse_uri(env, document_uri)?;
                let media = env
                    .call_static_method(
                        "android/provider/MediaStore",
                        "getMediaUri",
                        "(Landroid/content/Context;Landroid/net/Uri;)Landroid/net/Uri;",
                        &[JValue::Object(rt::context()?), JValue::Object(&u)],
                    )?
                    .l()?;
                if media.is_null() {
                    return Ok(None);
                }
                let Some(c) = query(env, &media, &["date_added"], None, &[])? else { return Ok(None) };
                let r = (|| -> JResult<Option<i64>> {
                    if !next(env, &c)? {
                        return Ok(None);
                    }
                    let col = column(env, &c, "date_added")?;
                    Ok(Some(get_long(env, &c, col)? * 1000))
                })();
                close(env, &c);
                r
            })
            .flatten())
        })
        .flatten()
    }
}

/// Whether we hold a persisted read+write grant for `uri` (`Location.isUnopened`).
pub fn has_persisted_access(uri: &str) -> bool {
    rt::try_with_env(|env| {
        Ok(jx::try_java(env, "getPersistedUriPermissions", |env| {
            let resolver = content_resolver(env)?;
            let list = env.call_method(&resolver, "getPersistedUriPermissions", "()Ljava/util/List;", &[])?.l()?;
            let n = env.call_method(&list, "size", "()I", &[])?.i()?;
            for i in 0..n {
                // A local frame per entry: every call below creates local references (the uri
                // string included), and API 24/25 abort past 512 live locals.
                let matches = env.with_local_frame(8, |env| -> JResult<bool> {
                    let p = env.call_method(&list, "get", "(I)Ljava/lang/Object;", &[JValue::Int(i)])?.l()?;
                    let u = env.call_method(&p, "getUri", "()Landroid/net/Uri;", &[])?.l()?;
                    let s = jx::uri_string(env, &u)?;
                    let read = env.call_method(&p, "isReadPermission", "()Z", &[])?.z()?;
                    let write = env.call_method(&p, "isWritePermission", "()Z", &[])?.z()?;
                    Ok(s == uri && read && write)
                })?;
                if matches {
                    return Ok(true);
                }
            }
            Ok(false)
        })
        .unwrap_or(false))
    })
    .unwrap_or(false)
}

/// `Location.Unopened.open`: take a persistable read+write grant on a picked tree.
pub fn take_persisted_access(uri: &str) -> bool {
    if has_persisted_access(uri) {
        return true;
    }
    let taken = rt::try_with_env(|env| {
        Ok(jx::try_java(env, "takePersistableUriPermission", |env| {
            let resolver = content_resolver(env)?;
            let u = parse_uri(env, uri)?;
            env.call_method(
                &resolver,
                "takePersistableUriPermission",
                "(Landroid/net/Uri;I)V",
                &[JValue::Object(&u), JValue::Int(jx::FLAG_GRANT_READ_URI_PERMISSION | jx::FLAG_GRANT_WRITE_URI_PERMISSION)],
            )?;
            Ok(())
        })
        .is_some())
    })
    .unwrap_or(false);
    taken && has_persisted_access(uri)
}

/// The display name of a (tree) document, for locations without a file system path.
pub fn document_display_name(uri: &str) -> Option<String> {
    let doc = if musikr::fs::documents::is_tree_uri(uri) {
        let id = musikr::fs::documents::tree_document_id(uri)?;
        musikr::fs::documents::build_document_uri_using_tree(uri, &id)?
    } else {
        uri.to_owned()
    };
    query_openable(&doc).map(|(n, _)| n).filter(|n| !n.is_empty())
}

// ---------------------------------------------------------------------------------------------
// MediaStore
// ---------------------------------------------------------------------------------------------

const EXTERNAL_AUDIO_URI: &str = "content://media/external/audio/media";

/// [`MediaStoreProvider`] on `MediaStore.Audio.Media.EXTERNAL_CONTENT_URI`.
#[derive(Clone, Copy, Debug, Default)]
pub struct AndroidMediaStore;

impl MediaStoreProvider for AndroidMediaStore {
    fn path_mode(&self) -> PathMode {
        // MediaStorePathInterpreter.Factory: Huawei violates the API docs and prevents
        // accessing the new path fields without first granting access to them through SAF.
        let huawei = rt::try_with_env(|env| {
            let m = env.get_static_field("android/os/Build", "MANUFACTURER", "Ljava/lang/String;")?.l()?;
            rt::jstring(env, &m)
        })
        .is_some_and(|m| m.eq_ignore_ascii_case("huawei"));
        if rt::sdk_int() >= 29 && !huawei { PathMode::Volume } else { PathMode::Data }
    }

    fn query_audio(&self, projection: &[&str], selection: &str, args: &[String]) -> io::Result<Vec<MediaStoreRow>> {
        with_env(|env| {
            let r = (|| -> JResult<Vec<MediaStoreRow>> {
                let u = parse_uri(env, EXTERNAL_AUDIO_URI)?;
                let sel = if selection.is_empty() { None } else { Some(selection) };
                let Some(c) = query(env, &u, projection, sel, args)? else { return Ok(Vec::new()) };
                let r = (|| -> JResult<Vec<MediaStoreRow>> {
                    let col = |env: &mut JNIEnv, n: &str| column(env, &c, n);
                    let id = col(env, "_id")?;
                    let added = col(env, "date_added")?;
                    let modified = col(env, "date_modified")?;
                    let size = col(env, "_size")?;
                    let mime = col(env, "mime_type")?;
                    let name = col(env, "_display_name")?;
                    let data = col(env, "_data")?;
                    let volume = col(env, "volume_name")?;
                    let rel = col(env, "relative_path")?;
                    let mut rows = Vec::new();
                    while next(env, &c)? {
                        rows.push(MediaStoreRow {
                            id: get_long(env, &c, id)?,
                            date_added_secs: get_long(env, &c, added)?,
                            date_modified_secs: get_long(env, &c, modified)?,
                            size: get_long(env, &c, size)?,
                            mime_type: get_str(env, &c, mime)?,
                            display_name: get_str(env, &c, name)?,
                            data: get_str(env, &c, data)?,
                            volume_name: get_str(env, &c, volume)?,
                            relative_path: get_str(env, &c, rel)?,
                        });
                    }
                    Ok(rows)
                })();
                close(env, &c);
                r
            })();
            Ok(java_io(env, "querying MediaStore", r))
        })
        .map_err(io_err("JNI"))?
    }
}

// ---------------------------------------------------------------------------------------------
// Volumes
// ---------------------------------------------------------------------------------------------

/// [`VolumeManager`] on `StorageManager` (cached for a few seconds: path resolution asks for
/// the volumes once per document).
#[derive(Default)]
pub struct AndroidVolumes {
    cache: Mutex<Option<CachedVolumes>>,
}

/// When the volumes were read, the primary volume, and all volumes.
type CachedVolumes = (Instant, Arc<Volume>, Vec<Arc<Volume>>);

impl AndroidVolumes {
    fn load(&self) -> (Arc<Volume>, Vec<Arc<Volume>>) {
        let mut c = self.cache.lock().unwrap();
        if let Some((at, internal, all)) = c.as_ref() {
            if at.elapsed() < Duration::from_secs(5) {
                return (internal.clone(), all.clone());
            }
        }
        let loaded = rt::try_with_env(|env| {
            let sm = rt::system_service(env, "storage")?;
            let primary = env.call_method(&sm, "getPrimaryStorageVolume", "()Landroid/os/storage/StorageVolume;", &[])?.l()?;
            let internal = volume_of(env, &primary, true)?;
            let list = env.call_method(&sm, "getStorageVolumes", "()Ljava/util/List;", &[])?.l()?;
            let n = env.call_method(&list, "size", "()I", &[])?.i()?;
            let mut all = Vec::new();
            for i in 0..n {
                let v = env.call_method(&list, "get", "(I)Ljava/lang/Object;", &[JValue::Int(i)])?.l()?;
                let primary = env.call_method(&v, "isPrimary", "()Z", &[])?.z()?;
                let emulated = env.call_method(&v, "isEmulated", "()Z", &[])?.z()?;
                all.push(volume_of(env, &v, primary && emulated)?);
                env.delete_local_ref(v)?;
            }
            Ok((Arc::new(internal), all.into_iter().map(Arc::new).collect::<Vec<_>>()))
        });
        let (internal, all) = loaded.unwrap_or_else(|| {
            let v = Arc::new(Volume {
                kind: VolumeKind::Internal,
                media_store_name: Some("external_primary".into()),
                components: Some(Components::parse_unix("/storage/emulated/0")),
                description: "Internal shared storage".into(),
            });
            (v.clone(), vec![v])
        });
        // Reuse the same Arc for the internal volume so paths compare cheaply.
        let all: Vec<Arc<Volume>> = all.into_iter().map(|v| if *v == *internal { internal.clone() } else { v }).collect();
        *c = Some((Instant::now(), internal.clone(), all.clone()));
        (internal, all)
    }
}

fn volume_of(env: &mut JNIEnv, v: &JObject, internal: bool) -> JResult<Volume> {
    let sdk = rt::sdk_int();
    let primary = env.call_method(v, "isPrimary", "()Z", &[])?.z()?;
    let uuid = {
        let u = env.call_method(v, "getUuid", "()Ljava/lang/String;", &[])?.l()?;
        rt::opt_jstring(env, &u)?
    };
    let media_store_name = if sdk >= 30 {
        let n = env.call_method(v, "getMediaStoreVolumeName", "()Ljava/lang/String;", &[])?.l()?;
        rt::opt_jstring(env, &n)?
    } else if primary {
        Some("external_primary".to_owned())
    } else {
        uuid.as_ref().map(|u| u.to_lowercase())
    };
    let directory = if sdk >= 30 {
        let f = env.call_method(v, "getDirectory", "()Ljava/io/File;", &[])?.l()?;
        if f.is_null() {
            None
        } else {
            let p = env.call_method(&f, "getAbsolutePath", "()Ljava/lang/String;", &[])?.l()?;
            rt::opt_jstring(env, &p)?
        }
    } else {
        let state = env.call_method(v, "getState", "()Ljava/lang/String;", &[])?.l()?;
        let state = rt::jstring(env, &state)?;
        if state == "mounted" || state == "mounted_ro" {
            // The hidden StorageVolume.getPath() (VolumeCompat's API 21-29 path).
            jx::try_java(env, "StorageVolume.getPath", |env| {
                let p = env.call_method(v, "getPath", "()Ljava/lang/String;", &[])?.l()?;
                rt::opt_jstring(env, &p)
            })
            .flatten()
        } else {
            None
        }
    };
    let description = {
        let d = env.call_method(v, "getDescription", "(Landroid/content/Context;)Ljava/lang/String;", &[JValue::Object(rt::context()?)])?.l()?;
        rt::jstring(env, &d)?
    };
    Ok(Volume {
        kind: if internal { VolumeKind::Internal } else { VolumeKind::External { id: uuid } },
        media_store_name,
        components: directory.map(|d| Components::parse_unix(&d)),
        description,
    })
}

impl VolumeManager for AndroidVolumes {
    fn internal_volume(&self) -> Arc<Volume> {
        self.load().0
    }
    fn volumes(&self) -> Vec<Arc<Volume>> {
        self.load().1
    }
}

// ---------------------------------------------------------------------------------------------
// Watching
// ---------------------------------------------------------------------------------------------

/// Content observers on the music locations (`LocationObserver`): changes are batched into one
/// callback 500 ms after the last one.
pub struct MusicWatch {
    _observers: Vec<ContentObserver>,
    _runnable: Arc<MainRunnable>,
}

impl MusicWatch {
    pub fn new(uris: &[String], on_change: Arc<dyn Fn() + Send + Sync>) -> Option<MusicWatch> {
        let runnable = Arc::new(MainRunnable::new(move || on_change()).ok()?);
        let mut observers = Vec::new();
        for uri in uris {
            let weak = Arc::downgrade(&runnable);
            let r = with_env(|env| {
                ContentObserver::register(env, uri, true, move |_, _| {
                    if let Some(r) = weak.upgrade() {
                        r.post_delayed(Duration::from_millis(500));
                    }
                })
            });
            match r {
                Ok(o) => observers.push(o),
                Err(e) => log::warn!("cannot observe {uri}: {e}"),
            }
        }
        Some(MusicWatch { _observers: observers, _runnable: runnable })
    }
}

/// The MediaStore audio URI observed in MediaStore mode.
pub const MEDIA_STORE_WATCH_URI: &str = EXTERNAL_AUDIO_URI;
