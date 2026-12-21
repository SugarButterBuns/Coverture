//! Maps the `long nativeHandle` of the generated helper objects to Rust objects.
//!
//! Handles are never reused (a process-wide counter), so a Java object outliving its Rust
//! owner (e.g. a listener the framework still calls after we dropped it) just finds nothing and
//! its callback becomes a no-op instead of touching freed memory.

use std::collections::HashMap;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex};

use jni::JNIEnv;
use jni::objects::JObject;

use super::JResult;

static NEXT: AtomicI64 = AtomicI64::new(1);

/// A new unique handle.
pub(crate) fn next_handle() -> i64 {
    NEXT.fetch_add(1, Ordering::Relaxed)
}

/// Reads `this.nativeHandle`.
pub(crate) fn handle_of(env: &mut JNIEnv, this: &JObject) -> JResult<i64> {
    env.get_field(this, crate::HANDLE_FIELD, "J")?.j()
}

/// A thread-safe handle → object map.
pub(crate) struct Registry<T: ?Sized> {
    map: Mutex<Option<HashMap<i64, Arc<T>>>>,
}

impl<T: ?Sized> Registry<T> {
    pub(crate) const fn new() -> Self {
        Self { map: Mutex::new(None) }
    }

    pub(crate) fn insert(&self, value: Arc<T>) -> i64 {
        let id = next_handle();
        self.map.lock().unwrap().get_or_insert_with(HashMap::new).insert(id, value);
        id
    }

    pub(crate) fn get(&self, id: i64) -> Option<Arc<T>> {
        self.map.lock().unwrap().as_ref().and_then(|m| m.get(&id).cloned())
    }

    pub(crate) fn remove(&self, id: i64) -> Option<Arc<T>> {
        self.map.lock().unwrap().as_mut().and_then(|m| m.remove(&id))
    }
}
