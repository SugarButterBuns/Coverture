//! `CoverProvider` (covers for the media session, Android Auto and other apps) and
//! `MediaButtonReceiver` (media buttons while the service is gone; also Tasker's
//! `FIRE_SETTING`, which is routed to the same manifest receiver).

use std::sync::{Arc, OnceLock};

use jni::JNIEnv;
use jni::objects::{JObject, JValue};
use musikr::covers::{CoverSource, Covers};

use crate::components::{ProviderHooks, ReceiverHooks};
use crate::rt::{self, JResult};

use super::{jx, service, tasker};

/// `CoverProvider.AUTHORITY`.
pub fn cover_authority() -> String {
    format!("{}.image.CoverProvider", jx::package())
}

/// Tasker / Locale plugin "fire" action.
pub const ACTION_FIRE_SETTING: &str = "com.twofortyfouram.locale.intent.action.FIRE_SETTING";

pub struct CoverProvider;

/// `SettingCovers.immutable(context)`.
fn covers() -> Option<Arc<dyn Covers>> {
    static COVERS: OnceLock<Option<Arc<dyn Covers>>> = OnceLock::new();
    COVERS
        .get_or_init(|| {
            let files = rt::with_env(rt::files_dir).ok()?;
            let dir = musikr::covers::settings::covers_dir(&files);
            match musikr::covers::settings::immutable_covers(&dir, Arc::new(super::storage::AndroidFileOpener)) {
                Ok(c) => Some(c),
                Err(e) => {
                    log::error!("cover storage unavailable: {e}");
                    None
                }
            }
        })
        .clone()
}

/// The `covers/<id>` id of a provider URI (`UriMatcher` `covers/*`).
fn cover_id(env: &mut JNIEnv, uri: &JObject) -> JResult<Option<String>> {
    let authority = env.call_method(uri, "getAuthority", "()Ljava/lang/String;", &[])?.l()?;
    let authority = rt::opt_jstring(env, &authority)?;
    if authority.as_deref() != Some(cover_authority().as_str()) {
        return Ok(None);
    }
    let segments = env.call_method(uri, "getPathSegments", "()Ljava/util/List;", &[])?.l()?;
    let n = env.call_method(&segments, "size", "()I", &[])?.i()?;
    if n != 2 {
        return Ok(None);
    }
    let first = env.call_method(&segments, "get", "(I)Ljava/lang/Object;", &[JValue::Int(0)])?.l()?;
    let second = env.call_method(&segments, "get", "(I)Ljava/lang/Object;", &[JValue::Int(1)])?.l()?;
    if rt::jstring(env, &first)? != "covers" {
        return Ok(None);
    }
    Ok(Some(rt::jstring(env, &second)?))
}

impl ProviderHooks for CoverProvider {
    fn get_type<'l>(&self, env: &mut JNIEnv<'l>, _provider: &JObject<'l>, uri: &JObject<'l>) -> JResult<JObject<'l>> {
        if cover_id(env, uri)?.is_none() {
            let s = jx::uri_string(env, uri)?;
            env.throw_new("java/lang/IllegalStateException", format!("Unknown URI: {s}"))?;
            return Ok(JObject::null());
        }
        jx::js(env, "image/*")
    }

    fn query<'l>(
        &self,
        env: &mut JNIEnv<'l>,
        _provider: &JObject<'l>,
        _uri: &JObject<'l>,
        _projection: &JObject<'l>,
        _selection: &JObject<'l>,
        _selection_args: &JObject<'l>,
        _sort_order: &JObject<'l>,
    ) -> JResult<JObject<'l>> {
        env.throw_new("java/lang/UnsupportedOperationException", "")?;
        Ok(JObject::null())
    }

    fn open_file<'l>(&self, env: &mut JNIEnv<'l>, _provider: &JObject<'l>, uri: &JObject<'l>, mode: &str) -> JResult<Option<JObject<'l>>> {
        if mode != "r" {
            return Ok(Some(JObject::null()));
        }
        let Some(id) = cover_id(env, uri)? else { return Ok(Some(JObject::null())) };
        let Some(cover) = covers().and_then(|c| c.obtain(&id)) else {
            log::debug!("no cover {id}");
            return Ok(Some(JObject::null()));
        };
        let file = match cover.source() {
            CoverSource::File(path) => std::fs::File::open(path),
            CoverSource::Uri { uri, .. } => super::storage::open_file(uri, "r"),
            _ => return Ok(Some(JObject::null())),
        };
        let file = match file {
            Ok(f) => f,
            Err(e) => {
                log::warn!("opening cover {id}: {e}");
                return Ok(Some(JObject::null()));
            }
        };
        use std::os::fd::IntoRawFd;
        let fd = file.into_raw_fd();
        let pfd = env
            .call_static_method("android/os/ParcelFileDescriptor", "adoptFd", "(I)Landroid/os/ParcelFileDescriptor;", &[JValue::Int(fd)])?
            .l()?;
        Ok(Some(pfd))
    }
}

pub struct MediaButtonReceiver;

impl ReceiverHooks for MediaButtonReceiver {
    fn on_receive(&self, env: &mut JNIEnv, ctx: &JObject, intent: &JObject) {
        let action = jx::action(env, intent).ok().flatten();
        if action.as_deref() == Some(ACTION_FIRE_SETTING) {
            // Tasker "start playback" (`StartActionRunner`).
            start_service(env, ctx, None, service::START_ID_TASKER);
            tasker::finish_when_foreground(env, intent);
            return;
        }
        let Some(rt) = super::runtime() else { return };
        if rt.playback().current_song().is_some() {
            // We have a song, so the service will go foreground with it.
            log::debug!("delivering a media button intent to the service");
            start_service(env, ctx, Some(intent), service::START_ID_MEDIA_BUTTON);
        }
    }
}

/// `ContextCompat.startForegroundService(Intent(...).setComponent(AuxioService))`.
pub fn start_service(env: &mut JNIEnv, ctx: &JObject, base: Option<&JObject>, start_id: i32) {
    jx::try_java(env, "starting the service", |env| {
        let intent = match base {
            Some(i) => {
                let cn = jx::component_name(env, jx::SERVICE)?;
                env.call_method(i, "setComponent", "(Landroid/content/ComponentName;)Landroid/content/Intent;", &[JValue::Object(&cn)])?;
                env.new_local_ref(i)?
            }
            None => jx::component_intent(env, jx::SERVICE, Some(&service::action_start()))?,
        };
        jx::put_extra_int(env, &intent, &service::key_start_id(), start_id)?;
        service::start_service_intent(env, ctx, &intent)
    });
}
