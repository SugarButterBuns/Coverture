//! The `MediaBrowserService` side of `AuxioService` (`MusicServiceFragment`, `MusicBrowser`,
//! `MediaItemTranslation`): framework `MediaBrowser.MediaItem`s built from
//! [`coverture_core::vm::auto::MediaItem`].

use coverture_core::runtime::AppRuntime;
use coverture_core::vm::auto::{self, MediaItem, MediaSessionUid, MusicBrowser, TabNode};
use jni::JNIEnv;
use jni::objects::{GlobalRef, JObject, JValue};

use crate::rt::{self, JResult};

use super::{jx, res};

/// `MediaConstants.DESCRIPTION_EXTRAS_KEY_CONTENT_STYLE_GROUP_TITLE`.
const KEY_GROUP_TITLE: &str = "android.media.browse.CONTENT_STYLE_GROUP_TITLE_HINT";
/// `MediaConstants.DESCRIPTION_EXTRAS_KEY_CONTENT_STYLE_SINGLE_ITEM`.
const KEY_SINGLE_ITEM_STYLE: &str = "android.media.browse.CONTENT_STYLE_SINGLE_ITEM_HINT";
/// `MediaConstants.DESCRIPTION_EXTRAS_VALUE_CONTENT_STYLE_CATEGORY_LIST_ITEM`.
const STYLE_CATEGORY_LIST_ITEM: i32 = 3;
/// `MediaConstants.BROWSER_ROOT_HINTS_KEY_ROOT_CHILDREN_LIMIT`.
const KEY_ROOT_CHILDREN_LIMIT: &str = "androidx.media.MediaBrowserCompat.Extras.KEY_ROOT_CHILDREN_LIMIT";

const FLAG_BROWSABLE: i32 = 1;
const FLAG_PLAYABLE: i32 = 2;

/// `MusicServiceFragment.getRoot`: `BrowserRoot(<root id>, Bundle())`.
pub fn root<'l>(env: &mut JNIEnv<'l>) -> JResult<JObject<'l>> {
    let id = jx::js(env, &MusicBrowser::root_id())?;
    let extras = jx::bundle(env)?;
    env.new_object(
        "android/service/media/MediaBrowserService$BrowserRoot",
        "(Ljava/lang/String;Landroid/os/Bundle;)V",
        &[JValue::Object(&id), JValue::Object(&extras)],
    )
}

pub struct Browser {
    rt: AppRuntime,
    browser: MusicBrowser,
}

impl Browser {
    pub fn new(rt: &AppRuntime) -> Browser {
        Browser { rt: rt.clone(), browser: MusicBrowser::new(rt) }
    }

    /// `onLoadChildren`.
    pub fn load_children(&self, env: &mut JNIEnv, service: &JObject, parent_id: &str, result: &JObject) -> bool {
        let max_tabs = root_children_limit(env, service);
        let items = self.browser.children(parent_id, max_tabs);
        match &items {
            Some(i) => log::debug!("browser: {} children for {parent_id} (root limit {max_tabs})", i.len()),
            None => log::warn!("browser: no children for {parent_id}"),
        }
        send_list(env, &self.rt, items.as_deref(), result);
        true
    }

    /// `onLoadItem`.
    pub fn load_item(&self, env: &mut JNIEnv, item_id: &str, result: &JObject) -> bool {
        let item = self.browser.item(item_id);
        log::debug!("browser: item {item_id}: {}", if item.is_some() { "found" } else { "unknown" });
        let sent = jx::try_java(env, "sending a media item", |env| {
            let obj = match &item {
                Some(i) => media_item(env, &self.rt, i)?,
                None => JObject::null(),
            };
            env.call_method(result, "sendResult", "(Ljava/lang/Object;)V", &[JValue::Object(&obj)])?;
            Ok(())
        });
        sent.is_some()
    }

    /// `MusicBrowser.Invalidator`: the library changed, so the tabs and every list might have.
    pub fn invalidate(&self, env: &mut JNIEnv, service: &JObject) {
        let mut ids = vec![MediaSessionUid::Tab(TabNode::Root).to_string(), MediaSessionUid::Tab(TabNode::More).to_string()];
        for t in [
            coverture_core::model::MusicType::Songs,
            coverture_core::model::MusicType::Albums,
            coverture_core::model::MusicType::Artists,
            coverture_core::model::MusicType::Genres,
            coverture_core::model::MusicType::Playlists,
        ] {
            ids.push(MediaSessionUid::Tab(TabNode::Home(t)).to_string());
        }
        jx::try_java(env, "notifyChildrenChanged", |env| {
            for id in ids {
                let s = jx::js(env, &id)?;
                env.call_method(service, "notifyChildrenChanged", "(Ljava/lang/String;)V", &[JValue::Object(&s)])?;
            }
            Ok(())
        });
    }
}

/// `browserRootHints.getInt(KEY_ROOT_CHILDREN_LIMIT, 4)`.
fn root_children_limit(env: &mut JNIEnv, service: &JObject) -> usize {
    jx::try_java(env, "reading the root hints", |env| {
        let hints = env.call_method(service, "getBrowserRootHints", "()Landroid/os/Bundle;", &[])?.l()?;
        if hints.is_null() {
            return Ok(4);
        }
        jx::bundle_int(env, &hints, KEY_ROOT_CHILDREN_LIMIT, 4)
    })
    .unwrap_or(4)
    .max(1) as usize
}

fn send_list(env: &mut JNIEnv, rt: &AppRuntime, items: Option<&[MediaItem]>, result: &JObject) {
    jx::try_java(env, "sending media items", |env| {
        let list = match items {
            Some(items) => {
                let list = jx::array_list(env)?;
                for i in items {
                    env.with_local_frame(16, |env| -> JResult<()> {
                        let obj = media_item(env, rt, i)?;
                        jx::list_add(env, &list, &obj)
                    })?;
                }
                list
            }
            None => JObject::null(),
        };
        env.call_method(result, "sendResult", "(Ljava/lang/Object;)V", &[JValue::Object(&list)])?;
        Ok(())
    });
}

/// The content URI a cover is served at by the [`CoverProvider`](super::provider).
pub fn cover_uri(cover_id: &str) -> String {
    format!("content://{}/covers/{cover_id}", super::provider::cover_authority())
}

thread_local! {
    /// Decoded category bitmaps (`BitmapFactory.decodeResource`), by drawable name.
    static ICONS: std::cell::RefCell<std::collections::HashMap<&'static str, GlobalRef>> = Default::default();
}

fn icon_bitmap<'l>(env: &mut JNIEnv<'l>, name: &'static str) -> JResult<JObject<'l>> {
    if let Some(g) = ICONS.with(|c| c.borrow().get(name).cloned()) {
        return env.new_local_ref(g.as_obj());
    }
    let id = res::drawable(env, name);
    let resources = env.call_method(rt::context()?, "getResources", "()Landroid/content/res/Resources;", &[])?.l()?;
    let bm = env
        .call_static_method(
            "android/graphics/BitmapFactory",
            "decodeResource",
            "(Landroid/content/res/Resources;I)Landroid/graphics/Bitmap;",
            &[JValue::Object(&resources), JValue::Int(id)],
        )?
        .l()?;
    if !bm.is_null() {
        let g = env.new_global_ref(&bm)?;
        ICONS.with(|c| c.borrow_mut().insert(name, g));
    }
    Ok(bm)
}

/// `toMediaItem`.
pub fn media_item<'l>(env: &mut JNIEnv<'l>, rt: &AppRuntime, item: &MediaItem) -> JResult<JObject<'l>> {
    let d = env.new_object("android/media/MediaDescription$Builder", "()V", &[])?;
    let set = |env: &mut JNIEnv, m: &str, sig: &str, v: &JObject| -> JResult<()> {
        env.call_method(&d, m, format!("({sig})Landroid/media/MediaDescription$Builder;"), &[JValue::Object(v)])?;
        Ok(())
    };
    let id = jx::js(env, &item.id.to_string())?;
    set(env, "setMediaId", "Ljava/lang/String;", &id)?;
    let title = jx::js(env, &rt.resolve(&item.title))?;
    set(env, "setTitle", "Ljava/lang/CharSequence;", &title)?;
    if let Some(s) = &item.subtitle {
        let s = jx::js(env, &rt.resolve(s))?;
        set(env, "setSubtitle", "Ljava/lang/CharSequence;", &s)?;
    }
    if let Some(s) = &item.description {
        let s = jx::js(env, &rt.resolve(s))?;
        set(env, "setDescription", "Ljava/lang/CharSequence;", &s)?;
    }
    if let Some(c) = &item.cover_id {
        let u = crate::callbacks::parse_uri(env, &cover_uri(c))?;
        set(env, "setIconUri", "Landroid/net/Uri;", &u)?;
    }
    if let Some(u) = &item.media_uri {
        let u = crate::callbacks::parse_uri(env, u)?;
        set(env, "setMediaUri", "Landroid/net/Uri;", &u)?;
    }
    if let Some(icon) = item.icon {
        let bm = icon_bitmap(env, icon)?;
        if !bm.is_null() {
            set(env, "setIconBitmap", "Landroid/graphics/Bitmap;", &bm)?;
        }
    }
    let extras = jx::bundle(env)?;
    if item.category_list_style {
        jx::bundle_put_int(env, &extras, KEY_SINGLE_ITEM_STYLE, STYLE_CATEGORY_LIST_ITEM)?;
    }
    if let Some(g) = &item.group_title {
        jx::bundle_put_str(env, &extras, KEY_GROUP_TITLE, &rt.resolve(g))?;
    }
    if let Some(c) = &item.child_of {
        jx::bundle_put_str(env, &extras, auto::KEY_CHILD_OF, &c.to_string())?;
    }
    set(env, "setExtras", "Landroid/os/Bundle;", &extras)?;
    let desc = env.call_method(&d, "build", "()Landroid/media/MediaDescription;", &[])?.l()?;
    let flags = if item.playable { FLAG_PLAYABLE } else { FLAG_BROWSABLE };
    env.new_object(
        "android/media/browse/MediaBrowser$MediaItem",
        "(Landroid/media/MediaDescription;I)V",
        &[JValue::Object(&desc), JValue::Int(flags)],
    )
}
