//! The binding layer: connects the Slint UI contract (`ui/contract.slint`) to the core view
//! models (`coverture_core::vm`).
//!
//! * [`MainUi`] owns an [`AppWindow`] bound to an [`AppRuntime`]: view model state is pushed
//!   into the window's globals, every callback is routed to the view models, one-shot events
//!   (navigation, menus, dialogs, pickers, toasts) are handled, and lists are lazy, diffed
//!   models with covers loaded off the UI thread.
//! * [`LockscreenUi`] does the same for the [`LockscreenWindow`] (playback controls only).
//!
//! View model notifications arrive on arbitrary threads; they only set dirty bits and post one
//! `slint::invoke_from_event_loop` per batch, so all UI work happens on the UI thread and the
//! playback/indexing threads never block on it.
//!
//! The API is toolkit-level and platform-neutral: hosts (the Android activities, the desktop
//! shell, the screenshot harness) feed it system state (dark mode, dynamic colours, locale,
//! insets) and forward back presses / launch actions.

mod bind;
pub(crate) mod covers;
mod lockscreen;
pub(crate) mod rows;
mod sync;
// The UI tests drive the desktop shell and test library, which Android builds leave out.
#[cfg(all(test, not(target_os = "android")))]
mod tests;

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

use coverture_core::runtime::{AppRuntime, LaunchAction};
use coverture_core::text::Text;
use coverture_core::util::Subscription;
use coverture_core::vm::ViewModels;
use coverture_core::vm::about::SettingsViewModel;
use slint::{ComponentHandle, ModelRc, Timer};

use crate::support::{self, ThemeConfig, ThemeMode};
use crate::{Anim, AppWindow, Snackbar};

pub use lockscreen::LockscreenUi;

// ---------------------------------------------------------------------------------------------
// Dirty flags

pub(crate) mod dirty {
    pub const HOME: u32 = 1 << 0;
    pub const LIST: u32 = 1 << 1;
    pub const DETAIL: u32 = 1 << 2;
    pub const PLAYBACK: u32 = 1 << 3;
    pub const QUEUE: u32 = 1 << 4;
    pub const SEARCH: u32 = 1 << 5;
    pub const MUSIC: u32 = 1 << 6;
    pub const PICKER: u32 = 1 << 7;
    pub const SETTINGS: u32 = 1 << 8;
    pub const THEME: u32 = 1 << 9;
    /// A header / panel / menu cover arrived.
    pub const COVERS: u32 = 1 << 10;
    /// The library was reloaded (covers dropped).
    pub const LIBRARY: u32 = 1 << 11;
    /// Choice dialogs (artist / genre pickers).
    pub const CHOICES: u32 = 1 << 12;
    pub const ALL: u32 = u32::MAX;
}

/// Dirty bits of one UI instance, settable from any thread. The first mark of a batch posts a
/// flush to the UI event loop.
pub(crate) struct Pending {
    id: u64,
    bits: AtomicU32,
    scheduled: AtomicBool,
}

impl Pending {
    fn new(id: u64) -> Arc<Pending> {
        Arc::new(Pending { id, bits: AtomicU32::new(0), scheduled: AtomicBool::new(false) })
    }

    /// Mark areas dirty.
    pub fn mark(&self, bits: u32) {
        self.bits.fetch_or(bits, Ordering::SeqCst);
        if !self.scheduled.swap(true, Ordering::SeqCst) {
            let id = self.id;
            if slint::invoke_from_event_loop(move || flush(id)).is_err() {
                // No event loop (yet): flushed by the next explicit `flush`.
                self.scheduled.store(false, Ordering::SeqCst);
            }
        }
    }

    fn take(&self) -> u32 {
        self.scheduled.store(false, Ordering::SeqCst);
        self.bits.swap(0, Ordering::SeqCst)
    }
}

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

thread_local! {
    static INSTANCES: RefCell<HashMap<u64, Weak<dyn Flush>>> = RefCell::new(HashMap::new());
}

pub(crate) trait Flush {
    fn flush(&self);
}

fn register(id: u64, f: Weak<dyn Flush>) {
    INSTANCES.with(|i| i.borrow_mut().insert(id, f));
}

fn unregister(id: u64) {
    INSTANCES.with(|i| i.borrow_mut().remove(&id));
}

fn flush(id: u64) {
    let target = INSTANCES.with(|i| i.borrow().get(&id).and_then(Weak::upgrade));
    if let Some(t) = target {
        t.flush();
    }
}

fn next_id() -> u64 {
    NEXT_ID.fetch_add(1, Ordering::SeqCst)
}

// ---------------------------------------------------------------------------------------------
// Toasts

thread_local! {
    static TOAST_TARGETS: RefCell<Vec<Weak<Binding>>> = const { RefCell::new(Vec::new()) };
}

/// Show a platform toast as a snackbar in every live main window (any thread). The desktop
/// platform routes `Platform::show_toast` here.
pub fn post_toast(text: Text) {
    let _ = slint::invoke_from_event_loop(move || {
        TOAST_TARGETS.with(|t| {
            t.borrow_mut().retain(|w| w.strong_count() > 0);
            if let Some(b) = t.borrow().iter().rev().find_map(Weak::upgrade) {
                b.snackbar(&text);
            }
        })
    });
}

// ---------------------------------------------------------------------------------------------
// Host inputs

/// System appearance supplied by the host.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SystemTheme {
    /// The system is in dark mode (used by the "automatic" theme). `None`: follow the window's
    /// color scheme (the backend's / OS's).
    pub dark: Option<bool>,
    /// Material You schemes (light, dark) when the platform has dynamic colour.
    pub dynamic: Option<DynamicColors>,
}

/// Options for [`MainUi::with_options`].
#[derive(Clone, Debug)]
pub struct UiOptions {
    /// The version shown in "About".
    pub version: String,
    /// The locale tag (BCP-47 / Android); `None`: the runtime platform's locale.
    pub locale: Option<String>,
    /// System appearance.
    pub system: SystemTheme,
    /// Whether an equalizer can be opened (shows the panel menu entry).
    pub has_equalizer: bool,
    /// Poll interval of the playback position while playing.
    pub position_interval_ms: u64,
}

impl Default for UiOptions {
    fn default() -> Self {
        UiOptions {
            version: env!("CARGO_PKG_VERSION").to_owned(),
            locale: None,
            system: SystemTheme::default(),
            has_equalizer: cfg!(target_os = "android"),
            position_interval_ms: 200,
        }
    }
}

// ---------------------------------------------------------------------------------------------
// The main window binding

/// A navigation stack entry.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct NavEntry {
    pub screen: crate::Screen,
    pub detail: Option<(coverture_core::vm::detail::DetailKind, musikr::Uid)>,
}

/// What the generic "choices" dialog chooses for.
pub(crate) enum Choice {
    /// Add songs to a playlist.
    AddToPlaylist,
    /// Show one of several artists.
    Artist(coverture_core::vm::DetailPickerViewModel),
    /// Play from an artist / genre.
    Play(coverture_core::vm::PlaybackPickerViewModel),
}

/// What the sort sheet sorts.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum SortTarget {
    Home(coverture_core::model::MusicType),
    Detail(coverture_core::vm::detail::DetailKind),
}

#[derive(Default)]
pub(crate) struct State {
    pub nav: Vec<NavEntry>,
    pub menu: Option<coverture_core::vm::MenuViewModel>,
    pub sort: Option<(SortTarget, coverture_core::sort::SortDialogState)>,
    pub choice: Option<Choice>,
    /// Keeps `choice` refreshed. It lives here, not in [`Binding::subs`], so it goes away with
    /// the dialog instead of piling up for as long as the window exists.
    pub choice_sub: Option<Subscription>,
    pub renaming: bool,
    pub locations: Option<coverture_core::vm::dialogs::LocationsDialog>,
    pub error: Option<coverture_core::vm::dialogs::ErrorDetailsDialog>,
    pub theme: ThemeConfig,
    pub system_dark_override: Option<bool>,
    pub locale: String,
    pub version: String,
    pub detail_uid: Option<musikr::Uid>,
    pub song_detail: bool,
    pub tabs: Vec<coverture_core::model::MusicType>,
    pub now_playing: Option<musikr::Uid>,
}

/// The shared core of [`MainUi`].
pub(crate) struct Binding {
    pub id: u64,
    pub rt: AppRuntime,
    pub vms: ViewModels,
    pub settings: SettingsViewModel,
    pub ui: slint::Weak<AppWindow>,
    pub pending: Arc<Pending>,
    pub home_rows: [Rc<rows::RowModel>; 5],
    pub detail_rows: Rc<rows::RowModel>,
    pub search_rows: Rc<rows::RowModel>,
    pub queue_rows: Rc<rows::RowModel>,
    pub choice_rows: Rc<rows::RowModel>,
    pub st: RefCell<State>,
    pub subs: RefCell<Vec<Subscription>>,
    pub ticker: Timer,
    pub flushing: Cell<bool>,
}

impl Flush for Binding {
    fn flush(&self) {
        if self.flushing.replace(true) {
            // Re-entrant (a sync triggered a nested event loop iteration): retry later.
            self.pending.mark(0);
            return;
        }
        let bits = self.pending.take();
        if bits != 0
            && let Some(ui) = self.ui.upgrade()
        {
            self.sync(&ui, bits);
        }
        self.flushing.set(false);
    }
}

impl Drop for Binding {
    fn drop(&mut self) {
        unregister(self.id);
    }
}

/// The main UI: an [`AppWindow`] driven by the runtime's view models.
///
/// Create it on the UI thread after the Slint platform is set up. Keep it alive as long as the
/// window is shown; the window can be re-attached to new host surfaces (Android activity
/// recreation) without losing state.
pub struct MainUi {
    window: AppWindow,
    binding: Rc<Binding>,
}

impl MainUi {
    /// Bind a new main window to `runtime`.
    pub fn new(runtime: &AppRuntime) -> Result<MainUi, slint::PlatformError> {
        Self::with_options(runtime, UiOptions::default())
    }

    /// Bind a new main window with explicit options.
    pub fn with_options(runtime: &AppRuntime, options: UiOptions) -> Result<MainUi, slint::PlatformError> {
        let window = AppWindow::new()?;
        let id = next_id();
        let pending = Pending::new(id);
        covers::covers().install(runtime.images());
        let binding = Rc::new(Binding {
            id,
            rt: runtime.clone(),
            vms: ViewModels::new(runtime),
            settings: SettingsViewModel::new(runtime),
            ui: window.as_weak(),
            pending,
            home_rows: std::array::from_fn(|_| rows::RowModel::new()),
            detail_rows: rows::RowModel::new(),
            search_rows: rows::RowModel::new(),
            queue_rows: rows::RowModel::new(),
            choice_rows: rows::RowModel::new(),
            st: RefCell::new(State {
                nav: vec![NavEntry { screen: crate::Screen::Home, detail: None }],
                version: options.version.clone(),
                system_dark_override: options.system.dark,
                ..Default::default()
            }),
            subs: RefCell::default(),
            ticker: Timer::default(),
            flushing: Cell::new(false),
        });
        register(id, Rc::downgrade(&binding) as Weak<dyn Flush>);
        TOAST_TARGETS.with(|t| t.borrow_mut().push(Rc::downgrade(&binding)));
        {
            let mut st = binding.st.borrow_mut();
            st.theme.dynamic = options.system.dynamic;
            st.theme.system_dark = options.system.dark.unwrap_or_else(|| window.get_system_dark());
        }
        window.global::<crate::PlaybackState>().set_has_equalizer(options.has_equalizer);
        binding.install(&window);
        binding.subscribe();
        let locale = options.locale.unwrap_or_else(|| runtime.platform().locale());
        binding.apply_locale(&window, &locale);
        binding.start_ticker(options.position_interval_ms);
        binding.sync(&window, dirty::ALL);
        Ok(MainUi { window, binding })
    }

    /// The window component (show it / hand its `window()` to the host).
    pub fn window(&self) -> &AppWindow {
        &self.window
    }

    /// Handle a system back press: closes dialogs, panels, the selection, then navigates up.
    /// Returns `false` at the root (the host should leave the app).
    pub fn handle_back(&self) -> bool {
        self.binding.back()
    }

    /// Switch the UI and core strings to a locale tag (`"de-DE"`, `"ar"`, `"zh-Hant-TW"`).
    pub fn set_locale(&self, tag: &str) {
        self.binding.apply_locale(&self.window, tag);
    }

    /// Update the system appearance (night mode change, new wallpaper colours).
    pub fn set_system_theme(&self, system: SystemTheme) {
        {
            let mut st = self.binding.st.borrow_mut();
            st.system_dark_override = system.dark;
            st.theme.system_dark = system.dark.unwrap_or_else(|| self.window.get_system_dark());
            st.theme.dynamic = system.dynamic;
        }
        self.binding.pending.mark(dirty::THEME);
    }

    /// Text sizes for the system font size (see [`support::apply_text_sizes`]).
    pub fn set_text_sizes(&self, px: [f32; 9]) {
        support::apply_text_sizes(&self.window, px);
    }

    /// Hold still what moves on its own (wave seek bar, scrolling titles, playing indicator,
    /// spinners), for the system's reduced-motion setting. Transitions follow it by themselves.
    pub fn set_reduce_motion(&self, on: bool) {
        self.window.global::<crate::Theme>().set_reduce_motion(on);
    }

    /// Set the safe-area and keyboard insets (logical pixels). Hosts whose windows report
    /// `safe-area-insets` (Android) don't need this.
    pub fn set_insets(&self, top: f32, bottom: f32, left: f32, right: f32, ime: f32) {
        support::apply_insets(&self.window, top, bottom, left, right, ime);
    }

    /// A launch action was performed by the runtime (opened file, shuffle shortcut): show the
    /// playback panel like the original's `MainActivity`.
    pub fn on_launch(&self, action: &LaunchAction) {
        if matches!(action, LaunchAction::Open(_) | LaunchAction::ShuffleAll) {
            self.window.invoke_expand_sheet();
        }
    }

    /// Show a message in the snackbar.
    pub fn show_message(&self, text: &Text) {
        self.binding.snackbar(text);
    }

    /// The window went on / off screen (Android: `onStart` / `onStop`). While hidden, the
    /// playback position ticker and the looping animation timers (playing indicator, marquee,
    /// seek bar wave) stop, so a backgrounded app doesn't keep waking the UI thread.
    pub fn set_shown(&self, shown: bool) {
        let theme = self.window.global::<crate::Theme>();
        theme.set_shown(shown);
        if shown {
            theme.set_shown_count(theme.get_shown_count().wrapping_add(1));
        }
        if shown {
            self.binding.sync_position(&self.window);
            self.binding.ticker.restart();
        } else {
            self.binding.ticker.stop();
        }
    }

    /// Process pending view model changes now (normally done from the event loop).
    pub fn flush(&self) {
        self.binding.pending.mark(0);
        Flush::flush(&*self.binding);
    }

    /// The view models (for hosts and tests).
    pub fn view_models(&self) -> &ViewModels {
        &self.binding.vms
    }

    /// Whether every queued cover load has finished (tests / screenshots).
    pub fn covers_idle(&self) -> bool {
        covers::covers().idle()
    }
}

impl Binding {
    pub(crate) fn subscribe(self: &Rc<Self>) {
        use coverture_core::music::MusicEvent;
        use coverture_core::runtime::AppEvent;
        use coverture_core::settings::SettingChange;
        let mut subs = self.subs.borrow_mut();
        let p = self.pending.clone();
        let mut on = |n: &coverture_core::util::Notifier, bits: u32| {
            let p = p.clone();
            subs.push(n.subscribe(move |_| p.mark(bits)));
        };
        let v = &self.vms;
        on(v.home.notifier(), dirty::HOME);
        on(v.list.notifier(), dirty::LIST);
        on(v.detail.notifier(), dirty::DETAIL);
        on(v.playback.notifier(), dirty::PLAYBACK);
        on(v.queue.notifier(), dirty::QUEUE);
        on(v.search.notifier(), dirty::SEARCH);
        on(v.music.notifier(), dirty::MUSIC);
        on(v.picker.notifier(), dirty::PICKER);
        let p = self.pending.clone();
        subs.push(self.rt.subscribe(move |e| match e {
            AppEvent::Setting { change, .. } => p.mark(match change {
                SettingChange::Theme | SettingChange::RoundMode => dirty::SETTINGS | dirty::THEME,
                SettingChange::ImageSettings => dirty::SETTINGS | dirty::LIBRARY,
                _ => dirty::SETTINGS,
            }),
            AppEvent::Music(MusicEvent::LibraryChanged(_)) => p.mark(dirty::LIBRARY | dirty::MUSIC),
            _ => {}
        }));
    }

    /// The position ticker for when the animation clock is stopped (reduced motion): while it
    /// runs, the clock updates the position itself (`position-tick`), in frames drawn anyway.
    fn start_ticker(self: &Rc<Self>, interval_ms: u64) {
        let weak = Rc::downgrade(self);
        let last_tick = Cell::new(-1);
        self.ticker.start(slint::TimerMode::Repeated, std::time::Duration::from_millis(interval_ms.max(16)), move || {
            if let Some(b) = weak.upgrade()
                && let Some(ui) = b.ui.upgrade()
                && b.vms.playback.is_playing()
            {
                let tick = ui.global::<Anim>().get_tick();
                if last_tick.replace(tick) != tick {
                    return;
                }
                b.sync_position(&ui);
            }
        });
    }

    /// Show a snackbar message.
    pub(crate) fn snackbar(&self, text: &Text) {
        let Some(ui) = self.ui.upgrade() else { return };
        let sb = ui.global::<Snackbar>();
        sb.set_message(self.rt_resolve(text).into());
        sb.set_action_label("".into());
        sb.set_serial(sb.get_serial() + 1);
    }

    /// Resolve with the app localizer (follows runtime locale switches).
    pub(crate) fn rt_resolve(&self, text: &Text) -> String {
        text.resolve(&*crate::i18n::localizer())
    }

    pub(crate) fn apply_locale(&self, ui: &AppWindow, tag: &str) {
        crate::i18n::set_language(tag);
        support::apply_locale(ui, tag);
        self.st.borrow_mut().locale = tag.to_owned();
        for m in self.home_rows.iter().chain([&self.detail_rows, &self.search_rows, &self.queue_rows, &self.choice_rows]) {
            m.reset();
        }
        self.pending.mark(dirty::ALL);
    }

    pub(crate) fn theme_config(&self) -> ThemeConfig {
        let s = self.rt.settings();
        let mut cfg = self.st.borrow().theme.clone();
        cfg.mode = match s.theme() {
            1 => ThemeMode::Light,
            2 => ThemeMode::Dark,
            _ => ThemeMode::Auto,
        };
        cfg.accent = s.accent().0.max(0) as usize;
        cfg.black = s.black_theme();
        cfg.round = s.round_mode();
        cfg
    }

    pub(crate) fn models(&self) -> [&Rc<rows::RowModel>; 9] {
        let h = &self.home_rows;
        [&h[0], &h[1], &h[2], &h[3], &h[4], &self.detail_rows, &self.search_rows, &self.queue_rows, &self.choice_rows]
    }

    pub(crate) fn set_models(&self, ui: &AppWindow) {
        let hs = ui.global::<crate::HomeState>();
        hs.set_songs(ModelRc::from(self.home_rows[0].clone()));
        hs.set_albums(ModelRc::from(self.home_rows[1].clone()));
        hs.set_artists(ModelRc::from(self.home_rows[2].clone()));
        hs.set_genres(ModelRc::from(self.home_rows[3].clone()));
        hs.set_playlists(ModelRc::from(self.home_rows[4].clone()));
        ui.global::<crate::DetailState>().set_rows(ModelRc::from(self.detail_rows.clone()));
        ui.global::<crate::SearchState>().set_rows(ModelRc::from(self.search_rows.clone()));
        ui.global::<crate::QueueState>().set_rows(ModelRc::from(self.queue_rows.clone()));
        ui.global::<crate::PlaylistDialogState>().set_choices(ModelRc::from(self.choice_rows.clone()));
    }
}

/// Re-exported for hosts: build a [`SystemTheme`] dynamic pair from Android's
/// `system_accent*/system_neutral*` tonal palettes.
pub use sync::{DynamicColors, dynamic_colors};
