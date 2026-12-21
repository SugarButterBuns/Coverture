//! The lockscreen player window (`LockscreenActivity`): cover, title, seek bar and transport
//! controls bound to the playback view model, plus a clock and an unlock request.

use std::cell::RefCell;
use std::rc::{Rc, Weak};
use std::sync::Arc;

use coverture_core::runtime::AppRuntime;
use coverture_core::util::Subscription;
use coverture_core::vm::PlaybackViewModel;
use musikr::Uid;
use slint::{ComponentHandle, Image, Timer};

use super::covers::{self, Waiter};
use super::sync::{fill_playback, fill_position};
use super::{Flush, Pending, SystemTheme, dirty, next_id, register, unregister};
use crate::support::{self, ThemeConfig, ThemeMode};
use crate::{Anim, LockscreenState, LockscreenWindow, PlaybackState};

type Clock = Box<dyn Fn() -> (String, String)>;

struct Inner {
    id: u64,
    rt: AppRuntime,
    playback: PlaybackViewModel,
    ui: slint::Weak<LockscreenWindow>,
    pending: Arc<Pending>,
    _subs: Vec<Subscription>,
    /// Host-prepared (cover, backdrop) and the song it was made for.
    host_art: RefCell<Option<(Image, Image, Option<Uid>)>>,
    clock: RefCell<Clock>,
    on_unlock: RefCell<Option<Box<dyn Fn()>>>,
    ticker: Timer,
}

impl Flush for Inner {
    fn flush(&self) {
        let _ = self.pending.take();
        if let Some(ui) = self.ui.upgrade() {
            self.sync(&ui);
        }
    }
}

impl Drop for Inner {
    fn drop(&mut self) {
        unregister(self.id);
    }
}

impl Inner {
    fn sync(&self, ui: &LockscreenWindow) {
        let p = self.pending.clone();
        fill_playback(ui, &self.playback, || Waiter::Flag(p.clone(), dirty::COVERS));
        let ls = ui.global::<LockscreenState>();
        // Art made for another song is stale (the host reloads it after a song change): show
        // our own until the new art arrives, not the previous song's.
        let song = self.current_song();
        let art = {
            let mut art = self.host_art.borrow_mut();
            if art.as_ref().is_some_and(|(_, _, for_song)| *for_song != song) {
                *art = None;
            }
            art.as_ref().map(|(c, b, _)| (c.clone(), b.clone()))
        };
        if let Some((cover, backdrop)) = art {
            ui.global::<PlaybackState>().set_cover(cover);
            ls.set_backdrop(backdrop);
        } else {
            // A tiny copy of the cover, stretched over the screen, is the blurred backdrop.
            let backdrop = self
                .playback
                .now_playing()
                .and_then(|n| n.cover)
                .map(|r| covers::covers().get(&r, covers::BACKDROP, true, Waiter::Flag(self.pending.clone(), dirty::COVERS)))
                .unwrap_or_default();
            ls.set_backdrop(backdrop);
        }
        self.tick(ui);
    }

    fn current_song(&self) -> Option<Uid> {
        self.rt.playback().current_song().map(|s| s.music_uid())
    }

    fn tick(&self, ui: &LockscreenWindow) {
        self.tick_clock(ui);
        fill_position(&ui.global::<PlaybackState>(), &self.playback);
    }

    fn tick_clock(&self, ui: &LockscreenWindow) {
        let (time, date) = (self.clock.borrow())();
        let ls = ui.global::<LockscreenState>();
        ls.set_time(time.into());
        ls.set_date(date.into());
    }
}

/// The lockscreen player UI.
pub struct LockscreenUi {
    window: LockscreenWindow,
    inner: Rc<Inner>,
}

/// The default clock: UTC `HH:MM` and `YYYY-MM-DD` (hosts pass a localized one).
fn utc_clock() -> (String, String) {
    let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let (days, rem) = ((secs / 86_400) as i64, secs % 86_400);
    // Civil from days (H. Hinnant).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    (format!("{:02}:{:02}", rem / 3600, (rem / 60) % 60), format!("{y:04}-{m:02}-{d:02}"))
}

impl LockscreenUi {
    /// Bind a new lockscreen window to `runtime`.
    pub fn new(runtime: &AppRuntime) -> Result<LockscreenUi, slint::PlatformError> {
        let window = LockscreenWindow::new()?;
        let id = next_id();
        let pending = Pending::new(id);
        covers::covers().install(runtime.images());
        let playback = PlaybackViewModel::new(runtime);
        let p = pending.clone();
        let subs = vec![playback.notifier().subscribe(move |_| p.mark(dirty::PLAYBACK))];
        let inner = Rc::new(Inner {
            id,
            rt: runtime.clone(),
            playback,
            ui: window.as_weak(),
            pending,
            _subs: subs,
            host_art: RefCell::new(None),
            clock: RefCell::new(Box::new(utc_clock)),
            on_unlock: RefCell::new(None),
            ticker: Timer::default(),
        });
        register(id, Rc::downgrade(&inner) as Weak<dyn Flush>);
        let ps = window.global::<PlaybackState>();
        let pb = inner.playback.clone();
        ps.on_play_pause(move || pb.toggle_playing());
        let pb = inner.playback.clone();
        ps.on_next(move || pb.next());
        let pb = inner.playback.clone();
        ps.on_prev(move || pb.prev());
        let w = Rc::downgrade(&inner);
        ps.on_seek(move |ds| {
            if let Some(i) = w.upgrade() {
                i.playback.seek_to(ds.max(0) as i64);
                if let Some(ui) = i.ui.upgrade() {
                    i.tick(&ui);
                }
            }
        });
        ps.on_format_ds(|ds| coverture_core::format::duration_ds(ds as i64, true).into());
        let w = Rc::downgrade(&inner);
        ps.on_position_tick(move || {
            if let Some(i) = w.upgrade()
                && let Some(ui) = i.ui.upgrade()
            {
                fill_position(&ui.global::<PlaybackState>(), &i.playback);
            }
        });
        let w = Rc::downgrade(&inner);
        window.global::<LockscreenState>().on_unlock(move || {
            if let Some(i) = w.upgrade()
                && let Some(f) = i.on_unlock.borrow().as_ref()
            {
                f();
            }
        });
        // The clock, and the position while the animation clock is stopped (reduced motion,
        // paused): while it runs, it updates the position itself (`position-tick`).
        let w = Rc::downgrade(&inner);
        let last_tick = std::cell::Cell::new(-1);
        inner.ticker.start(slint::TimerMode::Repeated, std::time::Duration::from_millis(500), move || {
            if let Some(i) = w.upgrade()
                && let Some(ui) = i.ui.upgrade()
            {
                let tick = ui.global::<Anim>().get_tick();
                if last_tick.replace(tick) == tick { i.tick(&ui) } else { i.tick_clock(&ui) }
            }
        });
        let ui = LockscreenUi { window, inner };
        let locale = crate::i18n::localizer().locale();
        support::apply_locale(&ui.window, &locale);
        ui.set_system_theme(SystemTheme::default());
        ui.inner.sync(&ui.window);
        Ok(ui)
    }

    /// The window component.
    pub fn window(&self) -> &LockscreenWindow {
        &self.window
    }

    /// Called when the user asks to unlock (swipe up / button). Android: `Lockscreen::request_unlock`.
    pub fn on_unlock(&self, f: impl Fn() + 'static) {
        *self.inner.on_unlock.borrow_mut() = Some(Box::new(f));
    }

    /// Use host-prepared art (Android blurs the backdrop natively) instead of loading it.
    /// The art is taken to be the current song's; it is dropped when the song changes.
    pub fn set_art(&self, art: Option<(Image, Image)>) {
        let song = self.inner.current_song();
        *self.inner.host_art.borrow_mut() = art.map(|(c, b)| (c, b, song));
        self.inner.sync(&self.window);
    }

    /// Text sizes for the system font size (see [`support::apply_text_sizes`]).
    pub fn set_text_sizes(&self, px: [f32; 9]) {
        support::apply_text_sizes(&self.window, px);
    }

    /// Hold still what moves on its own, for the system's reduced-motion setting.
    pub fn set_reduce_motion(&self, on: bool) {
        self.window.global::<crate::Theme>().set_reduce_motion(on);
    }

    /// The window went on / off screen: pauses the clock / position ticker and the animation
    /// timers while hidden.
    pub fn set_shown(&self, shown: bool) {
        let theme = self.window.global::<crate::Theme>();
        theme.set_shown(shown);
        if shown {
            theme.set_shown_count(theme.get_shown_count().wrapping_add(1));
        }
        if shown {
            self.inner.tick(&self.window);
            self.inner.ticker.restart();
        } else {
            self.inner.ticker.stop();
        }
    }

    /// The clock text source (`(time, date)`), polled twice a second.
    pub fn set_clock(&self, clock: impl Fn() -> (String, String) + 'static) {
        *self.inner.clock.borrow_mut() = Box::new(clock);
        self.inner.tick(&self.window);
    }

    /// The accent's black theme, whatever the app's own theme is: like the system lock screen,
    /// this player is always dark.
    pub fn set_system_theme(&self, system: SystemTheme) {
        let s = self.inner.rt.settings();
        let cfg = ThemeConfig {
            mode: ThemeMode::Dark,
            accent: s.accent().0.max(0) as usize,
            black: true,
            round: s.round_mode(),
            system_dark: true,
            dynamic: system.dynamic,
        };
        support::apply_theme(&self.window, &cfg);
    }

    /// Switch the locale.
    pub fn set_locale(&self, tag: &str) {
        support::apply_locale(&self.window, tag);
        self.inner.sync(&self.window);
    }

    /// Process pending changes now.
    pub fn flush(&self) {
        Flush::flush(&*self.inner);
    }
}
