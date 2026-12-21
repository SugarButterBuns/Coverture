//! Cover loading for the UI: covers are decoded by the core [`ImageService`] on background
//! threads (newest request first, stale requests dropped while fast-scrolling) and turned into
//! `slint::Image`s on the UI thread, with a byte-bounded cache. Rows ask for their cover in
//! `row_data` and are re-notified (`row_changed`) when it arrives; single images (headers, the
//! playback panel) re-sync their screen through a [`Pending`] flag.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::{Rc, Weak};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};

use coverture_core::image::{CoverRequest, ImageService, ImageStyle};
use musikr::uid::Uuid;
use slint::{Image, Rgba8Pixel, SharedPixelBuffer};

use super::Pending;
use super::rows::RowModel;

/// Cover sizes (pixels on the longest side).
pub const SMALL: u32 = 160;
/// Headers, panel, menu.
pub const LARGE: u32 = 1024;
/// Lockscreen backdrop (stretched, which blurs it).
pub const BACKDROP: u32 = 24;

const CACHE_BYTES: usize = 48 << 20;
const MAX_QUEUED: usize = 96;

#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub(crate) struct Key {
    request: CoverRequest,
    size: u32,
    square: bool,
}

/// Who wants a cover.
pub(crate) enum Waiter {
    /// Re-notify a list row (index and the UID it showed, to find it again if the list
    /// changed meanwhile).
    Row(Weak<RowModel>, usize, Option<musikr::Uid>),
    /// Mark a UI instance dirty.
    Flag(Arc<Pending>, u32),
}

impl Waiter {
    /// The cover arrived (or was dropped): the waiter renders again, re-requesting it if needed.
    fn notify(self) {
        match self {
            Waiter::Row(m, i, uid) => {
                if let Some(m) = m.upgrade() {
                    m.cover_ready(i, uid);
                }
            }
            Waiter::Flag(p, bits) => p.mark(bits),
        }
    }
}

struct Job {
    key: Key,
    style: ImageStyle,
    generation: u64,
}

struct Jobs {
    stack: Mutex<Vec<Job>>,
    cv: Condvar,
    busy: AtomicUsize,
}

struct Entry {
    image: Image,
    bytes: usize,
    tick: u64,
}

/// The per-UI-thread cover cache and loader.
pub(crate) struct Covers {
    service: RefCell<Option<ImageService>>,
    background: Cell<[u8; 4]>,
    force_square: Cell<bool>,
    revision: Cell<Option<Uuid>>,
    cache: RefCell<HashMap<Key, Entry>>,
    bytes: Cell<usize>,
    tick: Cell<u64>,
    waiting: RefCell<HashMap<Key, Vec<Waiter>>>,
    jobs: Arc<Jobs>,
    generation: Arc<AtomicUsize>,
    started: Cell<bool>,
}

thread_local! {
    static COVERS: Rc<Covers> = Rc::new(Covers {
        service: RefCell::new(None),
        background: Cell::new([255, 255, 255, 255]),
        force_square: Cell::new(false),
        revision: Cell::new(None),
        cache: RefCell::default(),
        bytes: Cell::new(0),
        tick: Cell::new(0),
        waiting: RefCell::default(),
        jobs: Arc::new(Jobs { stack: Mutex::new(Vec::new()), cv: Condvar::new(), busy: AtomicUsize::new(0) }),
        generation: Arc::new(AtomicUsize::new(0)),
        started: Cell::new(false),
    });
}

/// The UI thread's cover loader.
pub(crate) fn covers() -> Rc<Covers> {
    COVERS.with(Rc::clone)
}

impl Covers {
    /// Use the runtime's image service (decoding + RGBA cache).
    pub fn install(&self, service: &ImageService) {
        *self.service.borrow_mut() = Some(service.clone());
    }

    /// Background colour of compositions, and the "force square covers" setting. Changing them
    /// drops the cache.
    pub fn set_style(&self, background: [u8; 4], force_square: bool) {
        if self.background.get() != background || self.force_square.get() != force_square {
            self.background.set(background);
            self.force_square.set(force_square);
            self.clear();
        }
    }

    /// The covers' revision in the current library. A full rescan stores every cover under a new
    /// one: the images cached under the old one can never be asked for again, so drop them
    /// instead of letting them fill the cache. A plain refresh keeps the revision and the cache.
    pub fn set_revision(&self, revision: Option<Uuid>) {
        if self.revision.replace(revision) != revision {
            self.clear();
        }
    }

    /// Number of cached images.
    #[cfg(all(test, not(target_os = "android")))]
    pub fn cached(&self) -> usize {
        self.cache.borrow().len()
    }

    /// Drop every cached image (covers stored anew, image settings changed).
    pub fn clear(&self) {
        self.generation.fetch_add(1, Ordering::SeqCst);
        self.cache.borrow_mut().clear();
        self.bytes.set(0);
        self.jobs.stack.lock().unwrap().clear();
        // Waiters re-request when they render again; flags must still fire so single images
        // reload.
        let waiting = std::mem::take(&mut *self.waiting.borrow_mut());
        for w in waiting.into_values().flatten() {
            w.notify();
        }
    }

    /// Whether no load is queued or running.
    pub fn idle(&self) -> bool {
        self.jobs.stack.lock().unwrap().is_empty() && self.jobs.busy.load(Ordering::SeqCst) == 0
    }

    /// The cover for `request`, or an empty image (placeholder) while it loads; `waiter` is
    /// notified when it arrives. `circular` covers are square-cropped.
    pub fn get(&self, request: &CoverRequest, size: u32, circular: bool, waiter: Waiter) -> Image {
        let key = Key { request: request.clone(), size, square: circular || self.force_square.get() };
        if let Some(img) = self.lookup(&key) {
            return img;
        }
        let mut waiting = self.waiting.borrow_mut();
        if let Some(list) = waiting.get_mut(&key) {
            list.push(waiter);
            return Image::default();
        }
        waiting.insert(key.clone(), vec![waiter]);
        drop(waiting);
        self.enqueue(key);
        Image::default()
    }

    /// A cached cover, without loading.
    pub fn peek(&self, request: &CoverRequest, size: u32, circular: bool) -> Option<Image> {
        self.lookup(&Key { request: request.clone(), size, square: circular || self.force_square.get() })
    }

    fn lookup(&self, key: &Key) -> Option<Image> {
        let mut cache = self.cache.borrow_mut();
        let e = cache.get_mut(key)?;
        let t = self.tick.get() + 1;
        self.tick.set(t);
        e.tick = t;
        Some(e.image.clone())
    }

    fn enqueue(&self, key: Key) {
        let Some(service) = self.service.borrow().clone() else { return };
        self.start_workers(service);
        let style = ImageStyle { corner_radius_ratio: 0.0, background: self.background.get(), square: key.square };
        let generation = self.generation.load(Ordering::SeqCst) as u64;
        let dropped = {
            let mut stack = self.jobs.stack.lock().unwrap();
            stack.push(Job { key, style, generation });
            if stack.len() > MAX_QUEUED { Some(stack.remove(0).key) } else { None }
        };
        self.jobs.cv.notify_one();
        if let Some(k) = dropped {
            // Tell its waiters, so whatever is still on screen asks again (single images would
            // otherwise stay blank). Deferred: this runs inside `get`, i.e. while a view reads
            // a model, which must not be re-notified from there.
            let waiters = self.waiting.borrow_mut().remove(&k).unwrap_or_default();
            if !waiters.is_empty() {
                slint::Timer::single_shot(std::time::Duration::ZERO, move || {
                    for w in waiters {
                        w.notify();
                    }
                });
            }
        }
    }

    fn start_workers(&self, service: ImageService) {
        if self.started.replace(true) {
            return;
        }
        for i in 0..2 {
            let jobs = self.jobs.clone();
            let service = service.clone();
            let generation = self.generation.clone();
            let spawn = std::thread::Builder::new().name(format!("coverture-ui-covers-{i}")).spawn(move || {
                loop {
                    let job = {
                        let mut stack = jobs.stack.lock().unwrap();
                        loop {
                            if let Some(j) = stack.pop() {
                                jobs.busy.fetch_add(1, Ordering::SeqCst);
                                break j;
                            }
                            stack = jobs.cv.wait(stack).unwrap();
                        }
                    };
                    let buffer = if job.generation == generation.load(Ordering::SeqCst) as u64 {
                        service.load(&job.key.request, job.key.size, &job.style).map(|img| {
                            SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(&img.rgba, img.width, img.height)
                        })
                    } else {
                        None
                    };
                    let (key, generation_) = (job.key, job.generation);
                    let posted = slint::invoke_from_event_loop(move || covers().complete(key, generation_, buffer));
                    if posted.is_err() {
                        log::warn!("cover loaded but the UI event loop is gone");
                    }
                    jobs.busy.fetch_sub(1, Ordering::SeqCst);
                }
            });
            if let Err(e) = spawn {
                log::error!("cannot start cover thread: {e}");
            }
        }
    }

    fn complete(&self, key: Key, generation: u64, buffer: Option<SharedPixelBuffer<Rgba8Pixel>>) {
        if generation != self.generation.load(Ordering::SeqCst) as u64 {
            return;
        }
        let bytes = buffer.as_ref().map_or(0, |b| (b.width() * b.height() * 4) as usize);
        let image = buffer.map(Image::from_rgba8).unwrap_or_default();
        let t = self.tick.get() + 1;
        self.tick.set(t);
        {
            let mut cache = self.cache.borrow_mut();
            cache.insert(key.clone(), Entry { image, bytes, tick: t });
            self.bytes.set(self.bytes.get() + bytes);
            while self.bytes.get() > CACHE_BYTES && cache.len() > 1 {
                let Some(oldest) = cache.iter().min_by_key(|(_, e)| e.tick).map(|(k, _)| k.clone()) else { break };
                if let Some(e) = cache.remove(&oldest) {
                    self.bytes.set(self.bytes.get() - e.bytes);
                }
            }
        }
        let waiters = self.waiting.borrow_mut().remove(&key).unwrap_or_default();
        for w in waiters {
            w.notify();
        }
    }
}
