//! Change notification primitives.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};

type Callback<E> = Arc<dyn Fn(&E) + Send + Sync>;

struct BusInner<E> {
    listeners: Mutex<Vec<(u64, Callback<E>)>>,
    next: AtomicU64,
}

/// A list of listeners for events of type `E`. Listeners are called synchronously on the thread
/// that emits; UI front ends should hop to their UI thread.
pub struct EventBus<E> {
    inner: Arc<BusInner<E>>,
}

impl<E> Clone for EventBus<E> {
    fn clone(&self) -> Self {
        EventBus { inner: self.inner.clone() }
    }
}

impl<E: 'static> Default for EventBus<E> {
    fn default() -> Self {
        Self::new()
    }
}

impl<E: 'static> EventBus<E> {
    /// An empty bus.
    pub fn new() -> Self {
        EventBus { inner: Arc::new(BusInner { listeners: Mutex::new(Vec::new()), next: AtomicU64::new(1) }) }
    }

    /// Add a listener; it is removed when the returned [`Subscription`] is dropped.
    #[must_use = "the listener is removed when the subscription is dropped"]
    pub fn subscribe(&self, f: impl Fn(&E) + Send + Sync + 'static) -> Subscription {
        let id = self.inner.next.fetch_add(1, Ordering::Relaxed);
        self.inner.listeners.lock().unwrap().push((id, Arc::new(f)));
        let weak: Weak<BusInner<E>> = Arc::downgrade(&self.inner);
        Subscription {
            unsubscribe: Some(Box::new(move || {
                if let Some(inner) = weak.upgrade() {
                    inner.listeners.lock().unwrap().retain(|(i, _)| *i != id);
                }
            })),
        }
    }

    /// Call every listener.
    pub fn emit(&self, event: &E) {
        let listeners: Vec<Callback<E>> =
            self.inner.listeners.lock().unwrap().iter().map(|(_, l)| l.clone()).collect();
        for l in listeners {
            l(event);
        }
    }

    /// Number of listeners.
    pub fn len(&self) -> usize {
        self.inner.listeners.lock().unwrap().len()
    }

    /// Whether there are no listeners.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// Removes a listener when dropped.
pub struct Subscription {
    unsubscribe: Option<Box<dyn FnOnce() + Send + Sync>>,
}

impl Subscription {
    /// A subscription that does nothing.
    pub fn none() -> Self {
        Subscription { unsubscribe: None }
    }

    /// Keep the listener registered forever.
    pub fn detach(mut self) {
        self.unsubscribe = None;
    }
}

impl Drop for Subscription {
    fn drop(&mut self) {
        if let Some(f) = self.unsubscribe.take() {
            f();
        }
    }
}

impl std::fmt::Debug for Subscription {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Subscription")
    }
}

/// Change notification for a view model: a revision counter plus listeners called after each
/// change. UIs either poll [`Notifier::revision`] or subscribe.
#[derive(Clone, Default)]
pub struct Notifier {
    revision: Arc<AtomicU64>,
    bus: EventBus<u64>,
}

impl Notifier {
    /// A new notifier at revision 0.
    pub fn new() -> Self {
        Self::default()
    }

    /// The current revision (incremented on each change).
    pub fn revision(&self) -> u64 {
        self.revision.load(Ordering::SeqCst)
    }

    /// Signal a change.
    pub fn notify(&self) {
        let rev = self.revision.fetch_add(1, Ordering::SeqCst) + 1;
        self.bus.emit(&rev);
    }

    /// Call `f` with the new revision after every change.
    #[must_use = "the listener is removed when the subscription is dropped"]
    pub fn subscribe(&self, f: impl Fn(u64) + Send + Sync + 'static) -> Subscription {
        self.bus.subscribe(move |rev| f(*rev))
    }
}

impl std::fmt::Debug for Notifier {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Notifier(rev={})", self.revision())
    }
}

/// A one-shot event slot (the original's `MutableEvent`): set by the view model, consumed by
/// the UI.
#[derive(Debug)]
pub struct Event<T>(Mutex<Option<T>>);

impl<T> Default for Event<T> {
    fn default() -> Self {
        Event(Mutex::new(None))
    }
}

impl<T: Clone> Event<T> {
    /// Set the pending value.
    pub fn put(&self, value: T) {
        *self.0.lock().unwrap() = Some(value);
    }
    /// Peek at the pending value.
    pub fn peek(&self) -> Option<T> {
        self.0.lock().unwrap().clone()
    }
    /// Take the pending value.
    pub fn consume(&self) -> Option<T> {
        self.0.lock().unwrap().take()
    }
}
