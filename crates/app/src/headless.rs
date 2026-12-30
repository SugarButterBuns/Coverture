//! A platform without a screen, for tests and screenshots: windows are drawn into memory when
//! asked, and the clock moves by hand or follows the real one.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use coverture_ui::runtime::EventLoopProxy;
use coverture_ui::{EventLoopError, ImeRequest, Platform, PlatformError, Scene, WeakWindow, Window, WindowAdapter, update_timers};

type OnFrame = Box<dyn FnMut(Scene)>;
type Queue = Arc<Mutex<Vec<Box<dyn FnOnce() + Send>>>>;

/// The platform of the thread it was installed on.
pub struct Headless {
    start: Instant,
    /// The hand-moved time; `None` follows the real clock.
    time: Cell<Option<Duration>>,
    queue: Queue,
    windows: RefCell<Vec<WeakWindow>>,
    /// Whether a text field asks for the on-screen keyboard.
    pub keyboard: Rc<Cell<bool>>,
    /// Sees every frame that [`pump`](Headless::pump) builds.
    pub on_frame: RefCell<Option<OnFrame>>,
}

struct Proxy(Queue);
impl EventLoopProxy for Proxy {
    fn invoke(&self, f: Box<dyn FnOnce() + Send>) -> Result<(), EventLoopError> {
        self.0.lock().unwrap().push(f);
        Ok(())
    }
}

struct Handle(Rc<Headless>);
impl Platform for Handle {
    fn create_window(&self, w: &Window) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
        struct Adapter(Rc<Cell<bool>>);
        impl WindowAdapter for Adapter {
            fn request_redraw(&self) {}
            fn ime_request(&self, request: ImeRequest) {
                match request {
                    ImeRequest::Enable(_) => self.0.set(true),
                    ImeRequest::Disable => self.0.set(false),
                    _ => {}
                }
            }
        }
        self.0.windows.borrow_mut().push(w.downgrade());
        Ok(Rc::new(Adapter(self.0.keyboard.clone())))
    }
    fn now(&self) -> Duration {
        self.0.time.get().unwrap_or_else(|| self.0.start.elapsed())
    }
}

impl Headless {
    /// Installs the platform on this thread. `by_hand`: time only moves with [`advance`](Self::advance).
    pub fn install(by_hand: bool) -> Rc<Headless> {
        let h = Rc::new(Headless {
            start: Instant::now(),
            time: Cell::new(by_hand.then_some(Duration::from_millis(1))),
            queue: Queue::default(),
            windows: RefCell::default(),
            keyboard: Rc::default(),
            on_frame: RefCell::default(),
        });
        coverture_ui::set_platform(Rc::new(Handle(h.clone())), Some(Box::new(Proxy(h.queue.clone()))))
            .expect("a platform is already installed on this thread");
        h
    }

    /// One turn of the event loop: runs what other threads posted and due timers, then builds
    /// the frames that windows ask for.
    pub fn pump(&self) {
        loop {
            // The lock is released before the jobs run: they may post more.
            let jobs = std::mem::take(&mut *self.queue.lock().unwrap());
            if jobs.is_empty() {
                break;
            }
            jobs.into_iter().for_each(|j| j());
        }
        update_timers();
        let windows: Vec<Window> = self.windows.borrow().iter().filter_map(WeakWindow::upgrade).collect();
        for w in windows.iter().filter(|w| w.is_dirty()) {
            let scene = w.build();
            if let Some(f) = &mut *self.on_frame.borrow_mut() {
                f(scene);
            }
        }
    }

    /// Moves the clock on in steps of 16 ms, with one turn of the event loop each.
    pub fn advance(&self, ms: u64) {
        for _ in 0..(ms / 16).max(1) {
            if let Some(t) = self.time.get() {
                self.time.set(Some(t + Duration::from_millis(16)));
            }
            self.pump();
        }
    }
}
