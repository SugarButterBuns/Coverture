//! The main window: the current screen, the floating button, the player sheet with the queue
//! inside it, the snackbar and the dialogs, from back to front.

use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use coverture_ui::{Axis, Color, DragEvent, DragPhase, Model, Radii, Rect, Ui};

use super::basics::Kind;
use super::{Cx, Glide, icons};
use crate::contract::{DialogKind, HomeTabKind, Screen};
use crate::handle::Globals;
use crate::theme::BAR_PROGRESS_HEIGHT;

/// Height of the queue's handle.
const HANDLE: f32 = 64.0;

/// The transition between screens.
#[derive(Default)]
pub struct NavState {
    screen: Cell<Option<Screen>>,
    since: Cell<Duration>,
    /// This frame is the first one of a screen that was opened (not come back to). Widget state
    /// can't tell: it is forgotten while the open player hides the screen.
    pub fresh: Cell<bool>,
    /// Where the player sheet or the queue was when a finger took hold of it.
    held: Cell<f32>,
}

#[derive(Default)]
pub struct SnackState {
    serial: Cell<i32>,
    until: Cell<Duration>,
}

/// Opens (1) or closes (0) the player sheet.
pub fn set_sheet(g: &Globals, to: f32) {
    slide(g, &g.local.sheet, to);
    if to == 0.0 {
        set_queue(g, 0.0);
    }
}
/// Opens (1) or closes (0) the queue in the player.
pub fn set_queue(g: &Globals, to: f32) {
    slide(g, &g.local.queue, to);
}
fn slide(g: &Globals, sheet: &Glide, to: f32) {
    let way = (to - sheet.value.get()).abs();
    sheet.go(to, if g.theme.get_reduce_motion() || way == 0.0 { 0 } else { 180 + (way * 170.0) as u32 });
}

/// System back: closes whatever is open on top. Returns whether there was something.
pub fn handle_back(g: &Globals) -> bool {
    if g.nav.get_overflow_open() {
        g.nav.set_overflow_open(false);
    } else if g.nav.get_dialog() != DialogKind::None {
        super::dialogs::dismiss(g);
    } else if g.local.speed_dial_open.get() {
        g.local.speed_dial_open.set(false);
        coverture_ui::mark_dirty();
    } else if g.local.queue.target() > 0.0 {
        set_queue(g, 0.0);
    } else if g.local.sheet.target() > 0.0 {
        set_sheet(g, 0.0);
    } else if g.selection.get_count() > 0 {
        g.selection.invoke_clear();
    } else {
        return false;
    }
    true
}

/// Moves a sheet with the finger; `travel` is how far it goes from closed to open. When let go
/// it follows a flick, or else the way it was already moved.
fn drag_sheet(g: &Globals, sheet: &Glide, travel: f32, e: &DragEvent, settle: fn(&Globals, f32)) {
    let held = &g.local.nav.held;
    if e.phase == DragPhase::Start {
        held.set(sheet.value.get());
    }
    let from = held.get();
    let at = (from - (e.pos.y - e.start.y) / travel.max(1.0)).clamp(0.0, 1.0);
    match e.phase {
        DragPhase::Start | DragPhase::Move => sheet.hold(at),
        DragPhase::End | DragPhase::Cancel => {
            sheet.hold(at);
            let v = e.velocity.y;
            let open = if v.abs() > 300.0 {
                v < 0.0
            } else if from < 0.5 {
                at > 0.2
            } else {
                at > 0.8
            };
            settle(g, if open { 1.0 } else { 0.0 });
        }
    }
}

/// Keeps a sheet's position and its property in the contract the same.
fn sync(ui: &mut Ui, sheet: &Glide, property: &std::cell::RefCell<f32>) -> f32 {
    let set = *property.borrow();
    // Not what was last written there: somebody else set it.
    if set != sheet.written.get() {
        sheet.motion.set(None);
        sheet.value.set(set);
    }
    sheet.step(ui);
    let v = sheet.value.get();
    property.replace(v);
    sheet.written.set(v);
    v.clamp(0.0, 1.0)
}

/// Draws the main window.
pub fn window(ui: &mut Ui, g: &Rc<Globals>) {
    let mut cx = Cx::new(ui, g);
    cx.ui.set_background(cx.p.surface);
    cx.main();
}

impl Cx<'_, '_> {
    fn main(&mut self) {
        let g = self.g.clone();
        let e = sync(self.ui, &g.local.sheet, &g.nav.sheet_expansion);
        let q = sync(self.ui, &g.local.queue, &g.nav.queue_expansion);
        let bar_h = self.ty.bar_height() + BAR_PROGRESS_HEIGHT;
        let shown = g.nav.get_sheet_visible();
        // What the closed player covers.
        let covered = if shown { bar_h + self.inset.bottom } else { self.inset.bottom };

        // Under the fully open player nothing has to be drawn.
        if e < 1.0 || !shown {
            self.content(covered);
            self.floating(covered);
        }
        self.snackbar(covered);
        if shown {
            self.player(e, q, bar_h);
        }
        self.dialogs();
    }

    /// The current screen, sliding in after a change.
    fn content(&mut self, covered: f32) {
        let g = self.g.clone();
        let win = self.win;
        let screen = g.nav.get_screen();
        let nav = &g.local.nav;
        let was = nav.screen.replace(Some(screen));
        nav.fresh.set(was != Some(screen) && g.nav.get_direction() > 0);
        if was.is_some_and(|was| was != screen) {
            nav.since.set(self.ui.now().max(Duration::from_millis(1)));
        }
        let mut t = 1.0;
        if !self.still() && !nav.since.get().is_zero() {
            t = self.ui.now().saturating_sub(nav.since.get()).as_secs_f32() * 1000.0 / self.medium as f32;
            if t < 1.0 {
                self.ui.keep_animating();
            }
            t = coverture_ui::Ease::Out.at(t);
        }
        let mirror = if self.rtl { -1.0 } else { 1.0 };
        let shift = g.nav.get_direction() as f32 * (1.0 - t) * 30.0 * mirror;
        let r = Rect::new(self.inset.left, 0.0, win.w - self.inset.left - self.inset.right, win.h);
        self.ui.push_offset(shift, 0.0);
        self.ui.push_alpha(t);
        self.ui.push_id(screen);
        match screen {
            Screen::Home => {
                let wide = win.w > win.h;
                let columns = if win.w >= 840.0 && wide { 3 } else if win.w >= 640.0 { 2 } else { 1 };
                let button = if win.w >= 600.0 && !wide { 128.0 } else { 88.0 };
                self.home(r, covered + button, columns);
                self.home_overflow(r);
            }
            Screen::Search => self.search(r, covered),
            Screen::Detail => self.detail(r, covered),
            Screen::About => self.about(r, covered),
            page => self.settings(r, page, covered),
        }
        self.ui.pop_id();
        self.ui.pop_alpha();
        self.ui.pop_offset();
    }

    /// Whether the home screen shows its floating button, and if so whether it is the one of
    /// the playlists tab.
    fn floating_kind(&self) -> Option<bool> {
        let (g, h) = (self.g, &self.g.home);
        let tab = h.get_tabs().row_data(h.get_current_tab().max(0) as usize);
        let playlists = tab == Some(HomeTabKind::Playlists);
        let home = g.nav.get_screen() == Screen::Home && g.selection.get_count() == 0 && h.get_indexing().state == 0;
        (home && (playlists || !h.get_no_music())).then_some(playlists)
    }

    fn floating(&mut self, covered: f32) {
        let win = self.win;
        let open = &self.g.local.speed_dial_open;
        let kind = self.floating_kind();
        if kind != Some(true) {
            open.set(false);
        }
        let Some(playlists) = kind else { return };
        if open.get() {
            let id = self.ui.id("dial scrim");
            self.ui.rect(win, 0.0, self.p.surface.fade(0.75));
            self.click(id, win, |g| {
                g.local.speed_dial_open.set(false);
                coverture_ui::mark_dirty();
            })
            .opaque();
        }
        let x = if self.rtl { 16.0 + self.inset.left } else { win.w - 72.0 - self.inset.right };
        let r = Rect::new(x, win.h - covered - 72.0, 56.0, 56.0);
        if playlists {
            self.speed_dial(r, &[
                (&icons::IMPORT_24, "lbl_imported_playlist", |g| g.home.invoke_import_playlist()),
                (&icons::PLAYLIST_24, "lbl_empty_playlist", |g| g.home.invoke_new_playlist()),
            ]);
        } else {
            self.fab(r, &icons::SHUFFLE_OFF_24, 0.0, |g| g.home.invoke_shuffle_all());
        }
    }

    fn snackbar(&mut self, covered: f32) {
        let g = self.g.clone();
        let (s, local) = (&g.snackbar, &g.local.snackbar);
        let now = self.ui.now();
        let serial = s.get_serial();
        if local.serial.replace(serial) != serial {
            // Serial 0 takes the message away.
            let shown_for = if serial > 0 { s.get_length().max(0) as u64 } else { 0 };
            local.until.set(now + Duration::from_millis(shown_for));
        }
        let shown = now < local.until.get();
        if shown {
            self.ui.wake_after(local.until.get() - now);
        }
        let id = self.ui.id("snackbar");
        let a = self.anim(id, if shown { 1.0 } else { 0.0 }, self.short);
        if a == 0.0 {
            return;
        }
        let p = self.p;
        let w = (self.win.w - 16.0 - self.inset.left - self.inset.right).min(600.0);
        let above = if self.floating_kind().is_some() { 72.0 } else { 0.0 };
        let r = Rect::new(8.0 + self.inset.left, self.win.h - covered - 56.0 - above, w, 48.0);
        if shown {
            self.ui.surface(r);
        }
        self.ui.push_alpha(a);
        self.ui.shadow(r, 4.0, 6.0, 0.0, Color::rgba(0, 0, 0, 0x40));
        self.ui.rect(r, 4.0, p.inverse_surface);
        let action = s.get_action_label();
        let bw = if action.is_empty() { 0.0 } else { self.button_width(&action, Kind::Text, false) };
        let at = self.at(r, 16.0, 0.0, r.w - 32.0 - bw, r.h);
        self.txt(at, &s.get_message(), self.ty.body_medium, p.inverse_on_surface);
        if bw > 0.0 && shown {
            let at = self.at(r, r.w - bw - 8.0, 4.0, bw, 40.0);
            self.button("snack action", at, &action, None, Kind::Text, true, None, |g| {
                g.local.snackbar.until.set(Duration::ZERO);
                coverture_ui::mark_dirty();
                g.snackbar.invoke_action();
            });
        }
        self.ui.pop_alpha();
    }

    /// The player: a bar at the bottom that is pulled up into the full panel. `e` is how far it
    /// is open, `q` the same for the queue inside.
    fn player(&mut self, e: f32, q: f32, bar_h: f32) {
        let (p, win, inset) = (self.p, self.win, self.inset);
        let travel = win.h - bar_h - inset.bottom;
        let y = travel * (1.0 - e);
        let sheet = Rect::new(0.0, y, win.w, win.h - y);
        self.ui.push_id("player");

        // Everything on the sheet, down to the strip behind the system's navigation bar, belongs
        // to it: no touch gets to the list below, and a swipe that starts anywhere moves it.
        self.ui.surface(sheet);
        let id = self.ui.id("drag");
        let g = self.g.clone();
        self.ui
            .touch(id, sheet)
            .drag(Axis::Y, move |ev| drag_sheet(&g, &g.local.sheet, travel, ev, set_sheet));

        let radius = self.corner(20.0) * (1.0 - e);
        if e < 1.0 {
            let edge = Rect { h: sheet.h.min(48.0), ..sheet };
            self.ui.shadow(edge, radius, 8.0, -1.0, Color::rgba(0, 0, 0, 0x30));
        }
        self.ui.rect(sheet, Radii::top(radius), self.raised(p.surface_container_low));
        self.sheet_edge(sheet, radius, 1.0 - e);
        let wide = win.w >= 720.0;
        let inner = Rect::new(inset.left, y, win.w - inset.left - inset.right, win.h);
        if e > 0.0 {
            self.ui.push_alpha((e - 0.3) / 0.7);
            // Below the fading bar the panel's buttons are not there yet.
            let touchable = self.ui.set_touchable(e > 0.5);
            if wide {
                self.wide_panel(inner);
            } else {
                if q < 1.0 {
                    let panel = Rect::new(inner.x, y + inset.top, inner.w, win.h - inset.top);
                    self.playback_panel(panel, HANDLE + inset.bottom);
                }
                self.queue_sheet(y, q, bar_h);
            }
            self.ui.set_touchable(touchable);
            self.ui.pop_alpha();
        }
        // The bar: at the bottom while closed, and again above the open queue.
        let (a, bar) = if e >= 1.0 {
            (q, Rect::new(inner.x, inset.top, inner.w, bar_h))
        } else {
            (1.0 - e * 3.0, Rect::new(inner.x, y, inner.w, bar_h))
        };
        if a > 0.0 && !(wide && e >= 1.0) {
            let touchable = self.ui.set_touchable(a > 0.5);
            self.ui.push_alpha(a);
            let id = self.ui.id("bar");
            if e >= 1.0 {
                self.ui.surface(bar);
                self.ui.rect(bar, 0.0, self.raised(p.surface_container_high));
                self.ink(id, bar, 0.0, p.on_surface);
                let way = self.queue_travel(bar_h);
                let g = self.g.clone();
                self.click(id, bar, |g| set_queue(g, 0.0))
                    .drag(Axis::Y, move |ev| drag_sheet(&g, &g.local.queue, way, ev, set_queue));
            } else {
                // The tap area includes the strip below the bar.
                self.ink(id, bar, Radii::top(radius), p.on_surface);
                self.click(id, sheet, |g| set_sheet(g, 1.0));
            }
            self.playback_bar(bar);
            self.ui.pop_alpha();
            self.ui.set_touchable(touchable);
        }
        self.ui.pop_id();
    }

    fn queue_travel(&self, bar_h: f32) -> f32 {
        self.win.h - HANDLE - self.inset.bottom - self.inset.top - bar_h
    }

    /// The queue: peeks out below the panel and is pulled up to just below the bar.
    fn queue_sheet(&mut self, top: f32, q: f32, bar_h: f32) {
        let (win, inset) = (self.win, self.inset);
        let travel = self.queue_travel(bar_h);
        let y = top + inset.top + bar_h + travel * (1.0 - q);
        let r = Rect::new(0.0, y, win.w, win.h + top - y);
        self.ui.surface(r);
        let radius = 28.0 * (1.0 - q * 0.3);
        self.ui.rect(r, Radii::top(radius), self.raised(self.p.surface_container_high));
        self.sheet_edge(r, radius, 1.0);
        let handle = Rect { h: HANDLE, ..r };
        let id = self.ui.id("queue");
        let g = self.g.clone();
        // The whole sheet moves it, the strip below the handle included.
        self.ui.touch(id, r).drag(Axis::Y, move |ev| drag_sheet(&g, &g.local.queue, travel, ev, set_queue));
        let id = self.ui.id("handle");
        self.click(id, if q > 0.0 { handle } else { r }, |g| {
            set_queue(g, if g.local.queue.target() > 0.5 { 0.0 } else { 1.0 })
        });
        self.queue_handle(handle);
        if q > 0.0 {
            self.ui.push_alpha(q);
            let list = Rect::new(inset.left, r.y + HANDLE, win.w - inset.left - inset.right, r.h - HANDLE);
            self.queue_list(list, inset.bottom);
            self.ui.pop_alpha();
        }
    }

    /// On wide windows: the panel, and the queue beside it.
    fn wide_panel(&mut self, r: Rect) {
        let inset = self.inset;
        let half = r.w / 2.0;
        let panel = self.at(r, 0.0, inset.top, half, r.h - inset.top - inset.bottom);
        self.playback_panel(panel, 0.0);
        let mut queue = self.at(r, half, inset.top, half, r.h - inset.top);
        self.ui.surface(queue);
        self.ui.rect(queue, 0.0, self.raised(self.p.surface_container_high));
        let title = queue.cut_top(HANDLE);
        self.txt(title.inset(16.0, 0.0), &self.tr("lbl_queue"), self.ty.title_medium, self.p.on_surface);
        self.ui.rect(queue, 0.0, self.p.surface);
        self.queue_list(queue, inset.bottom);
    }
}
