//! App resources by name (`Resources.getIdentifier`, cached), display metrics and the default
//! localizer.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

use coverture_core::text::{EnglishLocalizer, Localizer};
use jni::JNIEnv;
use jni::objects::{JObject, JValue};

use crate::rt::{self, JResult};

use super::jx;

static IDS: Mutex<Option<HashMap<(&'static str, String), i32>>> = Mutex::new(None);

fn resources<'l>(env: &mut JNIEnv<'l>) -> JResult<JObject<'l>> {
    env.call_method(rt::context()?, "getResources", "()Landroid/content/res/Resources;", &[])?.l()
}

/// The id of resource `name` of `kind` ("drawable", "string", "layout", "id", ...) in our
/// package; 0 if missing.
pub fn id(env: &mut JNIEnv, kind: &'static str, name: &str) -> i32 {
    if let Some(i) = IDS.lock().unwrap().as_ref().and_then(|m| m.get(&(kind, name.to_owned()))) {
        return *i;
    }
    let r = (|| -> JResult<i32> {
        let res = resources(env)?;
        let n = jx::js(env, name)?;
        let k = jx::js(env, kind)?;
        let p = jx::js(env, jx::package())?;
        env.call_method(
            &res,
            "getIdentifier",
            "(Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;)I",
            &[JValue::Object(&n), JValue::Object(&k), JValue::Object(&p)],
        )?
        .i()
    })();
    let id = match r {
        Ok(i) => i,
        Err(e) => {
            rt::log_error(env, "getIdentifier", &e);
            0
        }
    };
    if id == 0 && kind != "string" && kind != "plurals" {
        log::warn!("missing resource {kind}/{name}");
    }
    IDS.lock().unwrap().get_or_insert_with(HashMap::new).insert((kind, name.to_owned()), id);
    id
}

/// `R.drawable.<name>`.
pub fn drawable(env: &mut JNIEnv, name: &str) -> i32 {
    id(env, "drawable", name)
}

/// `R.id.<name>`.
pub fn view_id(env: &mut JNIEnv, name: &str) -> i32 {
    id(env, "id", name)
}

/// `R.layout.<name>`.
pub fn layout(env: &mut JNIEnv, name: &str) -> i32 {
    id(env, "layout", name)
}

static DENSITY: OnceLock<f32> = OnceLock::new();

/// `displayMetrics.density`.
pub fn density() -> f32 {
    *DENSITY.get_or_init(|| {
        rt::try_with_env(|env| {
            let res = resources(env)?;
            let dm = env.call_method(&res, "getDisplayMetrics", "()Landroid/util/DisplayMetrics;", &[])?.l()?;
            env.get_field(&dm, "density", "F")?.f()
        })
        .unwrap_or(2.0)
    })
}

/// `dp` in pixels.
pub fn dp(dp: f32) -> f32 {
    dp * density()
}

/// A framework dimension (`android.R.dimen.<name>`) in pixels, if it exists.
pub fn android_dimen(env: &mut JNIEnv, name: &str) -> Option<f32> {
    jx::try_java(env, "android dimen", |env| {
        let res = resources(env)?;
        let n = jx::js(env, name)?;
        let k = jx::js(env, "dimen")?;
        let p = jx::js(env, "android")?;
        let id = env
            .call_method(
                &res,
                "getIdentifier",
                "(Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;)I",
                &[JValue::Object(&n), JValue::Object(&k), JValue::Object(&p)],
            )?
            .i()?;
        if id == 0 {
            return Ok(None);
        }
        Ok(Some(env.call_method(&res, "getDimension", "(I)F", &[JValue::Int(id)])?.f()?))
    })
    .flatten()
}

/// Strings from `android/res` (`Context.getString` by name, translated by the system for the
/// current locale), falling back to the original English strings for keys not packaged there.
#[derive(Default)]
pub struct AndroidLocalizer {
    cache: Mutex<HashMap<String, Option<String>>>,
}

impl AndroidLocalizer {
    fn lookup(&self, kind: &'static str, key: &str, count: Option<i64>) -> Option<String> {
        let cache_key = match count {
            Some(c) => format!("{key}#{}", if c == 1 { 1 } else { 2 }),
            None => key.to_owned(),
        };
        if count.is_none() {
            if let Some(v) = self.cache.lock().unwrap().get(&cache_key) {
                return v.clone();
            }
        }
        let v = rt::try_with_env(|env| {
            let rid = id(env, kind, key);
            if rid == 0 {
                return Ok(None);
            }
            let res = resources(env)?;
            let s = match count {
                None => env.call_method(&res, "getString", "(I)Ljava/lang/String;", &[JValue::Int(rid)])?.l()?,
                Some(c) => env
                    .call_method(&res, "getQuantityString", "(II)Ljava/lang/String;", &[JValue::Int(rid), JValue::Int(c as i32)])?
                    .l()?,
            };
            rt::opt_jstring(env, &s)
        })
        .flatten();
        if count.is_none() {
            self.cache.lock().unwrap().insert(cache_key, v.clone());
        }
        v
    }
}

impl Localizer for AndroidLocalizer {
    fn string(&self, key: &str) -> Option<String> {
        if rt::app_context().is_some() {
            if let Some(s) = self.lookup("string", key, None) {
                return Some(s);
            }
        }
        EnglishLocalizer.string(key)
    }

    fn plural(&self, key: &str, count: i64) -> Option<String> {
        if rt::app_context().is_some() {
            if let Some(s) = self.lookup("plurals", key, Some(count)) {
                return Some(s);
            }
        }
        EnglishLocalizer.plural(key, count)
    }
}
