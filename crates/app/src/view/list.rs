//! Scrolling lists: the music lists with their fast scroller, and lists with rows to reorder and
//! swipe away. Only the rows on screen are built.

use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use coverture_ui::scene::{Paint, PathData};
use coverture_ui::{Axis, DragPhase, Model, ModelRc, Rect, Scroll, TextStyle};

use super::{Cx, Glide, shapes};
use crate::contract::{ListId, ListRow, RowKind};
use crate::handle::Globals;

const KINDS: [RowKind; 12] = [
    RowKind::Song,
    RowKind::Album,
    RowKind::Artist,
    RowKind::Genre,
    RowKind::Playlist,
    RowKind::AlbumSong,
    RowKind::Header,
    RowKind::SortHeader,
    RowKind::EditHeader,
    RowKind::DiscHeader,
    RowKind::Divider,
    RowKind::EditableSong,
];
/// The height of rows that can be moved.
const EDIT_ROW: f32 = 72.0;
const POPUP: f32 = 96.0;
const THUMB: f32 = 48.0;

/// Space around a list's rows.
#[derive(Clone, Copy)]
pub struct Room {
    /// Above the rows: the header, which scrolls with them.
    pub top: f32,
    /// Below them (floating button, playback bar).
    pub bottom: f32,
}

impl Cx<'_, '_> {
    /// Rows in `view`, in `columns` columns if they are all of one kind.
    #[allow(clippy::too_many_arguments)]
    pub fn music_list(
        &mut self,
        view: Rect,
        list: ListId,
        rows: &ModelRc<ListRow>,
        scroll: &Rc<Scroll>,
        columns: usize,
        fast: bool,
        room: Room,
        header: impl FnOnce(&mut Self, Rect),
    ) {
        self.ui.push_id(("list", list));
        let n = rows.row_count();
        let heights = KINDS.map(|k| self.row_height(k));
        let kind = |i: usize| rows.class(i).or_else(|| rows.row_data(i).map(|r| r.kind as u32));
        let height = |i: usize| kind(i).map_or(0.0, |k| heights[k as usize]);
        let columns = columns.max(1);
        let lines = n.div_ceil(columns);
        let even = (columns > 1 || rows.uniform()).then(|| if n > 0 { height(0) } else { 0.0 });
        let length = even.map_or_else(|| (0..n).map(height).sum(), |h| h * lines as f32);
        let id = self.ui.id("scroll");
        self.ui.begin_scroll(id, view, scroll, Axis::Y, room.top + length + room.bottom);
        if room.top > 0.0 {
            header(self, Rect::new(view.x, view.y, view.w, room.top));
        }
        let (from, to) = (view.y + scroll.offset(), view.y + scroll.offset() + view.h);
        let mut y = view.y + room.top;
        let mut line = 0;
        if let Some(h) = even.filter(|h| *h > 0.0) {
            line = ((from - y) / h).max(0.0) as usize;
            y += line as f32 * h;
        }
        let w = view.w / columns as f32;
        while line < lines && y < to {
            let h = even.unwrap_or_else(|| height(line));
            if y + h > from {
                for c in 0..columns {
                    let i = line * columns + c;
                    if let Some(item) = rows.row_data(i) {
                        let r = self.at(view, c as f32 * w, y - view.y, w, h);
                        self.music_row(r, list, i, &item);
                    }
                }
            }
            y += h;
            line += 1;
        }
        self.ui.end_scroll();
        if fast && n > 0 {
            self.fast_scroller(view, list, n, scroll, room.bottom);
        }
        self.ui.pop_id();
    }

    /// The thumb at the edge while a list moves; dragging it shows where in the list one is.
    fn fast_scroller(&mut self, view: Rect, list: ListId, rows: usize, scroll: &Rc<Scroll>, bottom: f32) {
        struct Thumb {
            last: f32,
            until: Duration,
            /// The thumb's place when the finger went down.
            held: Option<f32>,
        }
        let id = self.ui.id("thumb");
        let now = self.ui.now();
        let offset = scroll.offset();
        let state = self.ui.state(id, || Thumb { last: offset, until: Duration::ZERO, held: None });
        let track = view.h - bottom - THUMB - 8.0;
        if scroll.max() < 1.0 || track <= 0.0 {
            state.borrow_mut().last = offset;
            return;
        }
        let (held, shown) = {
            let mut s = state.borrow_mut();
            if s.last != offset {
                s.last = offset;
                s.until = now + Duration::from_millis(1500);
            }
            (s.held.is_some(), s.held.is_some() || now < s.until)
        };
        if shown && !held {
            let left = state.borrow().until - now;
            self.ui.wake_after(left);
        }
        let frac = (offset / scroll.max()).clamp(0.0, 1.0);
        let y = 4.0 + track * frac;
        let alpha = self.anim(id.with("alpha"), if shown { 1.0 } else { 0.0 }, self.short);
        if alpha > 0.0 {
            let at = self.at(view, view.w - 8.0, y, 4.0, THUMB);
            self.ui.rect(at, 2.0, self.p.secondary.fade(alpha));
        }
        if shown {
            let at = self.at(view, view.w - THUMB, y, THUMB, THUMB);
            let scroll = scroll.clone();
            let state = state.clone();
            // Any direction: once held, the thumb never turns into a scroll or a swipe.
            self.ui.touch(id, at).grab(Axis::Both, move |e| {
                let mut s = state.borrow_mut();
                match e.phase {
                    DragPhase::Start => s.held = Some(y),
                    DragPhase::Move => {
                        if let Some(from) = s.held {
                            let to = (from + e.pos.y - e.start.y - 4.0).clamp(0.0, track);
                            scroll.set(to / track * scroll.max());
                        }
                    }
                    DragPhase::End | DragPhase::Cancel => {
                        s.held = None;
                        s.until = coverture_ui::now() + Duration::from_millis(1500);
                    }
                }
            });
        }
        if held {
            let index = ((frac * rows as f32) as usize).min(rows - 1) as i32;
            let text = match list {
                ListId::Detail => self.g.detail.invoke_popup_text(index),
                _ => self.g.home.invoke_popup_text(list, index),
            };
            let py = (y + THUMB / 2.0 - POPUP / 2.0).clamp(0.0, (view.h - POPUP).max(0.0));
            let at = self.at(view, view.w - 24.0 - POPUP, py, POPUP, POPUP);
            let burst = PathData::Static(shapes::SOFT_BURST);
            self.ui.path(at, 100.0, burst, Paint::Fill, self.p.secondary, 0.0);
            let size = if text.chars().count() > 2 { 22.0 } else { 32.0 };
            self.txt_center(at, &text, TextStyle::new(size, 600), self.p.on_secondary);
        }
    }

    /// Rows that can be dragged by their handle and swiped away.
    #[allow(clippy::too_many_arguments)]
    pub fn reorder_list(
        &mut self,
        view: Rect,
        rows: &ModelRc<ListRow>,
        scroll: &Rc<Scroll>,
        ops: Ops,
        room: Room,
        header: impl FnOnce(&mut Self, Rect),
        look: impl Fn(usize, &mut ListRow),
    ) {
        let n = rows.row_count();
        let editable = |k: RowKind| matches!(k, RowKind::Song | RowKind::EditableSong);
        let height = |i: usize| {
            let kind = rows.class(i).or_else(|| rows.row_data(i).map(|r| r.kind as u32));
            if kind.is_some_and(|k| editable(KINDS[k as usize])) { EDIT_ROW } else { 48.0 }
        };
        let g = self.g.clone();
        let state = (ops.state)(&g);
        state.settle(self, n);
        let drag = state.drag.get().filter(|(i, _)| *i < n);
        let target = drag.map(|(i, dy)| landing(i, dy, n));

        let length: f32 = (0..n).map(height).sum();
        let id = self.ui.id("scroll");
        self.ui.begin_scroll(id, view, scroll, Axis::Y, room.top + length + room.bottom);
        if room.top > 0.0 {
            header(self, Rect::new(view.x, view.y, view.w, room.top));
        }
        let (from, to) = (view.y + scroll.offset(), view.y + scroll.offset() + view.h);
        let mut y = view.y + room.top;
        let mut lifted = None;
        for i in 0..n {
            let h = height(i);
            // One row more on each side: they may be sliding in.
            if y + h + EDIT_ROW > from
                && y - EDIT_ROW < to
                && let Some(mut item) = rows.row_data(i)
            {
                let r = Rect::new(view.x, y, view.w, h);
                look(i, &mut item);
                if !editable(item.kind) {
                    self.header_text(r, &super::fmt::title(&item));
                } else if drag.is_some_and(|d| d.0 == i) {
                    lifted = Some((r, item));
                } else {
                    let shift = match (drag, target) {
                        (Some((d, _)), Some(t)) if i > d && i <= t => -EDIT_ROW,
                        (Some((d, _)), Some(t)) if i < d && i >= t => EDIT_ROW,
                        _ => 0.0,
                    };
                    // Neighbours glide while a row passes; on drop everything is in place at once.
                    let ms = if drag.is_some() { self.short } else { 0 };
                    let id = self.ui.id(("shift", i));
                    let shift = self.anim(id, shift, ms);
                    self.editable_row(r.translate(0.0, shift), i, &item, ops, false);
                }
            }
            y += h;
            if y - EDIT_ROW > to {
                break;
            }
        }
        if let (Some((r, item)), Some((i, dy))) = (lifted, drag) {
            self.editable_row(r.translate(0.0, dy), i, &item, ops, true);
        }
        self.ui.end_scroll();
    }
}

/// Where a row dragged by `dy` would land.
fn landing(index: usize, dy: f32, rows: usize) -> usize {
    (index as i32 + (dy / EDIT_ROW).round() as i32).clamp(0, rows as i32 - 1) as usize
}

/// What the rows of a [`Cx::reorder_list`] do.
#[derive(Clone, Copy)]
pub struct Ops {
    pub state: fn(&Globals) -> &Reorder,
    pub len: fn(&Globals) -> usize,
    pub click: fn(&Globals, i32),
    pub remove: fn(&Globals, i32),
    pub shift: fn(&Globals, i32, i32),
}

/// The gesture going on in a list with movable rows.
#[derive(Default)]
pub struct Reorder {
    /// The row held by its handle, and how far it was moved.
    drag: Cell<Option<(usize, f32)>>,
    /// The row swiped sideways, and by how much.
    swipe: Cell<Option<usize>>,
    x: Glide,
    /// A row was swiped away: the number of rows then. It stays out of sight until the list
    /// has caught up.
    removed: Cell<Option<(usize, Duration)>>,
}

impl Reorder {
    pub fn is_dragging(&self) -> bool {
        self.drag.get().is_some()
    }

    fn settle(&self, cx: &mut Cx, rows: usize) {
        let back = self.x.step(cx.ui) && self.x.value.get() == 0.0;
        if let Some((n, until)) = self.removed.get() {
            if rows != n || cx.ui.now() >= until {
                self.removed.set(None);
                self.swipe.set(None);
                self.x.value.set(0.0);
            } else {
                let left = until - cx.ui.now();
                cx.ui.wake_after(left);
            }
        } else if back {
            self.swipe.set(None);
        }
    }

    /// The sideways offset of row `i`.
    pub fn offset(&self, i: usize) -> f32 {
        if self.swipe.get() == Some(i) { self.x.value.get() } else { 0.0 }
    }

    pub fn on_handle(g: &Globals, ops: Ops, i: usize, rows: usize, phase: DragPhase, dy: f32) {
        let s = (ops.state)(g);
        match phase {
            DragPhase::Start => s.drag.set(Some((i, 0.0))),
            DragPhase::Move => s.drag.set(Some((i, dy))),
            DragPhase::Cancel => s.drag.set(None),
            DragPhase::End => {
                if s.drag.take().is_some() {
                    let to = landing(i, dy, rows);
                    if to != i {
                        (ops.shift)(g, i as i32, to as i32);
                    }
                }
            }
        }
        coverture_ui::mark_dirty();
    }

    #[allow(clippy::too_many_arguments)]
    pub fn on_swipe(g: &Globals, ops: Ops, i: usize, rows: usize, w: f32, phase: DragPhase, dx: f32, vx: f32) {
        let s = (ops.state)(g);
        if s.removed.get().is_some() {
            return;
        }
        let settle = |to: f32| s.x.go(to, if g.theme.get_reduce_motion() { 0 } else { 200 });
        match phase {
            DragPhase::Start | DragPhase::Move => {
                s.swipe.set(Some(i));
                s.x.hold(dx);
            }
            DragPhase::End if dx.abs() > w * 0.4 || (vx.abs() > 1000.0 && vx * dx > 0.0 && dx.abs() > 24.0) => {
                s.removed.set(Some((rows, coverture_ui::now() + Duration::from_millis(400))));
                settle(w.copysign(dx));
                (ops.remove)(g, i as i32);
            }
            _ => settle(0.0),
        }
    }
}
