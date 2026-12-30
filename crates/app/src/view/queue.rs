//! The queue: songs before the current one are dimmed, rows can be moved and swiped away.

use std::cell::Cell;
use std::rc::Rc;

use coverture_ui::{Model, Rect, Scroll};

use super::Cx;
use super::list::{Ops, Reorder, Room};

#[derive(Default)]
pub struct QueueLocal {
    scroll: Rc<Scroll>,
    reorder: Reorder,
    serial: Cell<i32>,
}

const ROW: f32 = 72.0;

impl Cx<'_, '_> {
    pub fn queue_list(&mut self, view: Rect, bottom: f32) {
        let g = self.g.clone();
        let (s, local) = (&g.queue, &g.local.queue_list);
        self.ui.push_id("queue");
        let rows = s.get_rows();
        let current = s.get_current_index();
        let id = self.ui.id("open");
        let fresh = self.ui.state(id, || true).replace(false);
        let serial = s.get_scroll_serial();
        if fresh {
            // Opens at the current song.
            local.scroll.set_unbounded(current.max(0) as f32 * ROW);
            local.serial.set(serial);
        } else if local.serial.replace(serial) != serial && !local.reorder.is_dragging() {
            // Follow the current song only if it is not fully in view.
            let top = s.get_scroll_index() as f32 * ROW;
            let at = local.scroll.offset();
            if top >= 0.0 && (top < at || top + ROW > at + view.h) {
                let max = rows.row_count() as f32 * ROW + bottom - view.h;
                local.scroll.set_unbounded(top.min(max.max(0.0)));
            }
        }
        let ops = Ops {
            state: |g| &g.local.queue_list.reorder,
            len: |g| g.queue.get_rows().row_count(),
            click: |g, i| g.queue.invoke_item_clicked(i),
            remove: |g, i| g.queue.invoke_remove_row(i),
            shift: |g, from, to| g.queue.invoke_move_row(from, to),
        };
        self.reorder_list(view, &rows, &local.scroll, ops, Room { top: 0.0, bottom }, |_, _| {}, |i, item| {
            item.active = i as i32 == current;
            item.dimmed = (i as i32) < current;
        });
        self.ui.pop_id();
    }

    /// The queue sheet's handle: a drag bar and "Queue".
    pub fn queue_handle(&mut self, r: Rect) {
        let p = self.p;
        self.ui.rect(Rect::new(r.cx() - 16.0, r.y + 14.0, 32.0, 4.0), 2.0, p.on_surface_variant);
        let at = Rect::new(r.x, r.y + 22.0, r.w, 32.0);
        self.txt_center(at, &self.tr("lbl_queue"), self.ty.label_large_em, p.on_surface_variant);
    }
}
