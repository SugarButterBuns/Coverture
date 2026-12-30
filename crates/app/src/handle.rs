//! The two windows of the app ([`AppWindow`], [`LockscreenWindow`]) and the state each one has.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::marker::PhantomData;
use std::rc::Rc;

use coverture_ui::window::Modifiers;
use coverture_ui::{Key, PlatformError, Window};

use crate::contract::*;
use crate::theme::Theme;
use crate::view::{self, Local};

macro_rules! group {
    ($($field:ident: $ty:ident,)*) => {
        /// All state of one window. The binding layer writes it; the views read it.
        #[derive(Default)]
        pub struct Globals {
            $(pub $field: $ty,)*
            /// State only the interface itself knows (scroll positions, open menus, motion).
            pub(crate) local: Local,
        }
        $(impl Global for $ty {
            fn of(g: &Globals) -> &Self { &g.$field }
        })*
    };
}

/// A state group of a window, found by type: `ui.global::<HomeState>()`.
pub trait Global: 'static {
    fn of(g: &Globals) -> &Self;
}

group! {
    theme: Theme,
    nav: Nav,
    snackbar: Snackbar,
    home: HomeState,
    selection: Selection,
    detail: DetailState,
    search: SearchState,
    playback: PlaybackState,
    queue: QueueState,
    menu: MenuState,
    sort: SortState,
    playlist: PlaylistDialogState,
    song_detail: SongDetailState,
    message: MessageState,
    error: ErrorState,
    settings: SettingsState,
    about: AboutState,
    lockscreen: LockscreenState,
}

/// What a window handle points to.
pub struct Shell {
    id: u64,
    window: Window,
    globals: Rc<Globals>,
}

thread_local! {
    static SHELLS: RefCell<HashMap<u64, std::rc::Weak<Shell>>> = RefCell::default();
    static NEXT_ID: Cell<u64> = const { Cell::new(1) };
}

impl Drop for Shell {
    fn drop(&mut self) {
        let _ = SHELLS.try_with(|s| s.borrow_mut().remove(&self.id));
    }
}

impl Shell {
    fn new() -> Result<Rc<Shell>, PlatformError> {
        let window = Window::new()?;
        thread_local! { static LOADED: Cell<bool> = const { Cell::new(false) }; }
        if !LOADED.replace(true) {
            coverture_ui::text::register_font(include_bytes!("../ui/fonts/inter_regular.otf"));
            coverture_ui::text::register_font(include_bytes!("../ui/fonts/inter_semibold.otf"));
            coverture_ui::text::set_ui_family("Inter");
        }
        let id = NEXT_ID.replace(NEXT_ID.get() + 1);
        let shell = Rc::new(Shell { id, window, globals: Rc::default() });
        SHELLS.with(|s| s.borrow_mut().insert(id, Rc::downgrade(&shell)));
        Ok(shell)
    }
}

/// What both windows can do. Handles are cheap to clone; the window closes with the last one.
pub trait ComponentHandle: Clone + 'static {
    #[doc(hidden)]
    fn shell(&self) -> &Rc<Shell>;
    #[doc(hidden)]
    fn from_shell(s: Rc<Shell>) -> Self;

    fn global<G: Global>(&self) -> &G {
        G::of(&self.shell().globals)
    }
    fn globals(&self) -> &Rc<Globals> {
        &self.shell().globals
    }
    fn window(&self) -> &Window {
        &self.shell().window
    }
    fn as_weak(&self) -> Weak<Self> {
        Weak { id: self.shell().id, kind: PhantomData }
    }
    fn show(&self) -> Result<(), PlatformError> {
        self.window().show();
        Ok(())
    }
    fn hide(&self) -> Result<(), PlatformError> {
        self.window().hide();
        Ok(())
    }
    /// Shows the window and runs the event loop (desktop).
    fn run(&self) -> Result<(), PlatformError> {
        self.show()?;
        coverture_ui::runtime::run_event_loop()
    }
}

/// A handle that does not keep the window alive. It may be sent to other threads, but only the
/// interface thread can [`upgrade`](Weak::upgrade) it: it is a number that this thread looks up.
pub struct Weak<C> {
    id: u64,
    kind: PhantomData<fn() -> C>,
}

impl<C> Clone for Weak<C> {
    fn clone(&self) -> Self {
        Weak { id: self.id, kind: PhantomData }
    }
}
impl<C> Default for Weak<C> {
    fn default() -> Self {
        Weak { id: 0, kind: PhantomData }
    }
}

impl<C: ComponentHandle> Weak<C> {
    pub fn upgrade(&self) -> Option<C> {
        SHELLS.try_with(|s| s.borrow().get(&self.id).and_then(std::rc::Weak::upgrade)).ok().flatten().map(C::from_shell)
    }
    /// Like `upgrade`, for a window that must still be there.
    pub fn unwrap(&self) -> C {
        self.upgrade().expect("the window is gone or this is not the interface thread")
    }
}

/// The main window (MainActivity + MainFragment).
#[derive(Clone)]
pub struct AppWindow(Rc<Shell>);

/// The lock screen player (LockscreenActivity).
#[derive(Clone)]
pub struct LockscreenWindow(Rc<Shell>);

impl ComponentHandle for AppWindow {
    fn shell(&self) -> &Rc<Shell> {
        &self.0
    }
    fn from_shell(s: Rc<Shell>) -> Self {
        AppWindow(s)
    }
}
impl ComponentHandle for LockscreenWindow {
    fn shell(&self) -> &Rc<Shell> {
        &self.0
    }
    fn from_shell(s: Rc<Shell>) -> Self {
        LockscreenWindow(s)
    }
}

impl AppWindow {
    pub fn new() -> Result<Self, PlatformError> {
        let s = Shell::new()?;
        let g = s.globals.clone();
        s.window.set_view(move |ui| view::app::window(ui, &g));
        let g = s.globals.clone();
        s.window.set_key_handler(move |key: &Key, _: Modifiers| {
            *key == Key::Escape && {
                if !view::app::handle_back(&g) {
                    g.nav.invoke_back();
                }
                true
            }
        });
        Ok(AppWindow(s))
    }
    /// System back: closes whatever is open on top. Returns whether there was something.
    pub fn invoke_handle_back(&self) -> bool {
        view::app::handle_back(&self.0.globals)
    }
    pub fn invoke_expand_sheet(&self) {
        view::app::set_sheet(&self.0.globals, 1.0);
    }
    pub fn invoke_collapse_sheet(&self) {
        view::app::set_sheet(&self.0.globals, 0.0);
    }
    pub fn invoke_expand_queue(&self) {
        view::app::set_sheet(&self.0.globals, 1.0);
        view::app::set_queue(&self.0.globals, 1.0);
    }
    /// Opens the dialog of a preference with a list of values.
    pub fn open_list_preference(&self, key: &str) {
        view::open_list(&self.0.globals, key);
    }
    pub fn set_speed_dial_open(&self, open: bool) {
        self.0.globals.local.speed_dial_open.set(open);
        self.0.window.request_redraw();
    }
}

impl LockscreenWindow {
    pub fn new() -> Result<Self, PlatformError> {
        let s = Shell::new()?;
        let g = s.globals.clone();
        s.window.set_view(move |ui| view::lockscreen::window(ui, &g));
        Ok(LockscreenWindow(s))
    }
}
