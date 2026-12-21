//! Running code on the Java main (UI) thread.
//!
//! The main thread runs the Java `Looper`; Rust code gets onto it by posting a generated
//! `org.oxycblt.auxio.rust.NativeRunnable` to a `Handler` of the main looper. Closures posted
//! from any thread are queued and drained by a single coalesced runnable, so posting many
//! closures in a burst costs one `Handler.post`.
//!
//! * [`run_on_main`]: run now if already on the main thread, else post.
//! * [`post_to_main`]: always post (runs after the current callback returns).
//! * [`post_local`]: post a `!Send` closure, from the main thread only.
//! * [`MainRunnable`]: a reusable runnable that can be posted with a delay and cancelled
//!   (`Handler.postDelayed` / `removeCallbacks`).

use std::cell::RefCell;
use std::collections::VecDeque;
use std::panic::AssertUnwindSafe;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use jni::JNIEnv;
use jni::objects::{GlobalRef, JFieldID, JMethodID, JObject, JValue};
use jni::signature::{Primitive, ReturnType};
use jni::sys::jvalue;

use super::handles::Registry;
use super::{JResult, guard, is_main_thread, new_object, with_env};

type Task = Box<dyn FnOnce() + Send>;

static HANDLER: OnceLock<GlobalRef> = OnceLock::new();
static HANDLER_METHODS: OnceLock<HandlerMethods> = OnceLock::new();
/// `NativeRunnable.nativeHandle`.
static RUNNABLE_HANDLE: OnceLock<JFieldID> = OnceLock::new();
static QUEUE: Mutex<VecDeque<Task>> = Mutex::new(VecDeque::new());
static DRAIN_POSTED: AtomicBool = AtomicBool::new(false);
static DRAIN: OnceLock<MainRunnable> = OnceLock::new();
/// Reusable runnables: handle → closure.
pub(crate) static RUNNABLES: Registry<dyn Fn() + Send + Sync> = Registry::new();

thread_local! {
    static LOCAL_QUEUE: RefCell<VecDeque<Box<dyn FnOnce()>>> = const { RefCell::new(VecDeque::new()) };
}

pub(crate) const RUNNABLE_CLASS: &str = "org/oxycblt/auxio/rust/NativeRunnable";

/// The `Handler` methods used for every animation step (looking them up by name costs more than
/// calling them). IDs stay valid as long as the class is loaded: forever for a framework class.
struct HandlerMethods {
    post: JMethodID,
    post_delayed: JMethodID,
    remove_callbacks: JMethodID,
}

/// Creates the main-looper `Handler` (called from `JNI_OnLoad`).
pub(crate) fn init(env: &mut JNIEnv) -> JResult<()> {
    let looper = env.call_static_method("android/os/Looper", "getMainLooper", "()Landroid/os/Looper;", &[])?.l()?;
    let handler = env.new_object("android/os/Handler", "(Landroid/os/Looper;)V", &[JValue::Object(&looper)])?;
    let class = env.get_object_class(&handler)?;
    let _ = HANDLER_METHODS.set(HandlerMethods {
        post: env.get_method_id(&class, "post", "(Ljava/lang/Runnable;)Z")?,
        post_delayed: env.get_method_id(&class, "postDelayed", "(Ljava/lang/Runnable;J)Z")?,
        remove_callbacks: env.get_method_id(&class, "removeCallbacks", "(Ljava/lang/Runnable;)V")?,
    });
    let _ = HANDLER.set(env.new_global_ref(handler)?);
    Ok(())
}

fn handler_methods() -> &'static HandlerMethods {
    HANDLER_METHODS.get().expect("main thread handler not initialized")
}

/// The main-looper `android.os.Handler` (for APIs that take a `Handler` to call back on).
pub fn main_handler() -> &'static GlobalRef {
    HANDLER.get().expect("main thread handler not initialized")
}

/// Runs `f` on the main thread: immediately if called from it, otherwise posted.
pub fn run_on_main(f: impl FnOnce() + Send + 'static) {
    if is_main_thread() {
        run_task(Box::new(f));
    } else {
        post_to_main(f);
    }
}

/// Posts `f` to run on the main thread after the current main-thread work (never inline).
pub fn post_to_main(f: impl FnOnce() + Send + 'static) {
    QUEUE.lock().unwrap().push_back(Box::new(f));
    schedule_drain();
}

/// Posts a `!Send` closure to run later on the main thread.
///
/// # Panics
/// If not called on the main thread.
pub fn post_local(f: impl FnOnce() + 'static) {
    assert!(is_main_thread(), "post_local must be called on the main thread");
    LOCAL_QUEUE.with(|q| q.borrow_mut().push_back(Box::new(f)));
    schedule_drain();
}

fn schedule_drain() {
    if DRAIN_POSTED.swap(true, Ordering::AcqRel) {
        return;
    }
    let drain = match DRAIN.get() {
        Some(d) => d,
        None => match MainRunnable::new(drain_queue) {
            // Another thread may have won the race: then ours is dropped (and unregistered).
            Ok(r) => DRAIN.get_or_init(|| r),
            Err(e) => {
                // Don't leave DRAIN_POSTED set (that would stop every later post from
                // scheduling a drain); the queued tasks run with the next successful post.
                DRAIN_POSTED.store(false, Ordering::Release);
                log::error!("creating the main-thread drain runnable: {e}");
                return;
            }
        },
    };
    if !drain.post() {
        DRAIN_POSTED.store(false, Ordering::Release);
    }
}

fn drain_queue() {
    DRAIN_POSTED.store(false, Ordering::Release);
    // Bound the work per drain so a flood of posts cannot starve the looper; the rest is
    // re-posted.
    for _ in 0..256 {
        let task = QUEUE.lock().unwrap().pop_front();
        let local = if task.is_none() { LOCAL_QUEUE.with(|q| q.borrow_mut().pop_front()) } else { None };
        match (task, local) {
            (Some(t), _) => run_task(t),
            (None, Some(l)) => {
                if std::panic::catch_unwind(AssertUnwindSafe(l)).is_err() {
                    log::error!("a main-thread task panicked");
                }
            }
            (None, None) => return,
        }
    }
    schedule_drain();
}

fn run_task(t: Task) {
    if std::panic::catch_unwind(AssertUnwindSafe(t)).is_err() {
        log::error!("a main-thread task panicked");
    }
}

/// A reusable `Runnable` backed by a Rust closure, postable to the main thread with a delay.
///
/// Dropping it cancels a pending post. The closure runs on the main thread.
pub struct MainRunnable {
    id: i64,
    runnable: GlobalRef,
}

impl MainRunnable {
    /// Creates the runnable (any thread).
    pub fn new(f: impl Fn() + Send + Sync + 'static) -> JResult<Self> {
        let id = RUNNABLES.insert(Arc::new(f));
        let runnable = with_env(|env| {
            let r = new_object(env, RUNNABLE_CLASS, "(J)V", &[JValue::Long(id)])?;
            env.new_global_ref(r)
        });
        match runnable {
            Ok(runnable) => Ok(Self { id, runnable }),
            Err(e) => {
                RUNNABLES.remove(id);
                Err(e)
            }
        }
    }

    /// The Java `Runnable` (e.g. to pass to `View.post` or an `Executor`).
    pub fn as_obj(&self) -> &JObject<'static> {
        self.runnable.as_obj()
    }

    /// Posts it to run as soon as possible. Returns whether the handler accepted it.
    pub fn post(&self) -> bool {
        // SAFETY: the method and its signature match (see `HandlerMethods`).
        with_env(|env| unsafe {
            let args = [jvalue { l: self.as_obj().as_raw() }];
            env.call_method_unchecked(main_handler(), handler_methods().post, ReturnType::Primitive(Primitive::Boolean), &args)?.z()
        })
        .unwrap_or(false)
    }

    /// Cancels a pending post, then posts it to run after `delay`.
    pub fn post_delayed(&self, delay: Duration) -> bool {
        let ms = delay.as_millis().min(i64::MAX as u128) as i64;
        with_env(|env| {
            self.remove_callbacks(env)?;
            let args = [jvalue { l: self.as_obj().as_raw() }, jvalue { j: ms }];
            // SAFETY: the method and its signature match (see `HandlerMethods`).
            unsafe {
                env.call_method_unchecked(
                    main_handler(),
                    handler_methods().post_delayed,
                    ReturnType::Primitive(Primitive::Boolean),
                    &args,
                )?
                .z()
            }
        })
        .unwrap_or(false)
    }

    /// Cancels a pending post.
    pub fn cancel(&self) {
        let _ = with_env(|env| self.remove_callbacks(env));
    }

    fn remove_callbacks(&self, env: &mut JNIEnv) -> JResult<()> {
        let args = [jvalue { l: self.as_obj().as_raw() }];
        // SAFETY: the method and its signature match (see `HandlerMethods`).
        unsafe {
            env.call_method_unchecked(
                main_handler(),
                handler_methods().remove_callbacks,
                ReturnType::Primitive(Primitive::Void),
                &args,
            )
        }
        .map(|_| ())
    }
}

impl Drop for MainRunnable {
    fn drop(&mut self) {
        if super::is_initialized() {
            self.cancel();
        }
        RUNNABLES.remove(self.id);
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_org_oxycblt_auxio_rust_NativeRunnable_run<'l>(mut env: JNIEnv<'l>, this: JObject<'l>) {
    guard(&mut env, "NativeRunnable.run", (), |env| {
        let field = match RUNNABLE_HANDLE.get() {
            Some(f) => *f,
            None => {
                let class = env.get_object_class(&this)?;
                let f = env.get_field_id(&class, crate::HANDLE_FIELD, "J")?;
                *RUNNABLE_HANDLE.get_or_init(|| f)
            }
        };
        let id = env.get_field_unchecked(&this, field, ReturnType::Primitive(Primitive::Long))?.j()?;
        if let Some(f) = RUNNABLES.get(id) {
            f();
        }
        Ok(())
    })
}
