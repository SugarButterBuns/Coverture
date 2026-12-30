//! The lock screen player: time and date, the cover, a frosted card with the controls, over a
//! blurred backdrop.

use std::rc::Rc;

use coverture_ui::{Align, Axis, Color, DragPhase, Family, Rect, TextStyle, Ui};

use super::playback::SEEK_BAR;
use super::{Cx, icons};
use crate::handle::Globals;

/// Draws the lock screen window.
pub fn window(ui: &mut Ui, g: &Rc<Globals>) {
    let mut cx = Cx::new(ui, g);
    cx.ui.set_background(Color::BLACK);
    cx.lockscreen();
}

impl Cx<'_, '_> {
    fn lockscreen(&mut self) {
        let g = self.g.clone();
        let (s, lock) = (&g.playback, &g.lockscreen);
        let (win, inset, ty) = (self.win, self.inset, self.ty);
        let white = Color::WHITE;
        self.ui.image(win, &lock.get_backdrop(), 0.0);
        self.ui.rect(win, 0.0, Color::rgba(0, 0, 0, 0x8C));

        // Swiping up anywhere unlocks.
        let id = self.ui.id("unlock swipe");
        let unlock = self.g.clone();
        self.ui
            .touch(id, win)
            .drag(Axis::Y, move |e| {
                let dy = e.pos.y - e.start.y;
                if e.phase == DragPhase::End && (dy < -80.0 || (dy < -16.0 && e.velocity.y < -300.0)) {
                    unlock.lockscreen.invoke_unlock();
                }
            })
            .accept(|_, dy| dy < 0.0);

        let mut col = Rect::new(
            24.0 + inset.left,
            inset.top,
            win.w - 48.0 - inset.left - inset.right,
            win.h - inset.top - inset.bottom,
        );

        // ---- time and date, below each other when they do not fit on one line
        col.cut_top(24.0);
        // The system font, like the original's clock.
        let clock = TextStyle { size: ty.s22, weight: 700, spacing: 0.0, line: ty.s22 * 1.3, family: Family::Named("Roboto") };
        let (time, date) = (lock.get_time(), lock.get_date());
        let (tw, dw) = (self.ui.text_width(&time, &clock), self.ui.text_width(&date, &clock));
        let h = self.line_h(&clock);
        let faded = Color::rgba(255, 255, 255, 0xCC);
        if tw + 16.0 + dw > col.w {
            self.txt_center(col.cut_top(h), &time, clock, white);
            self.txt_center(col.cut_top(h), &date, clock, faded);
        } else {
            let mut row = col.cut_top(h).center(tw + 16.0 + dw, h);
            self.ui.text(Rect { w: tw, ..row }, &time, &clock, Align::Left, white);
            row.x += tw + 16.0;
            self.ui.text(Rect { w: dw, ..row }, &date, &clock, Align::Left, faded);
        }

        // ---- from the bottom: unlock, card
        let label = self.tr("lbl_lockscreen_unlock");
        let style = ty.label_medium;
        let (uw, uh) = (self.ui.text_width(&label, &style) + 16.0, self.line_h(&style) + 16.0);
        let row = col.cut_bottom(uh + 32.0);
        let button = row.center(uw, uh);
        self.txt_center(button, &label, style, Color::rgba(255, 255, 255, 0xB3));
        let id = self.ui.id("unlock");
        self.click(id, button, |g| g.lockscreen.invoke_unlock());

        let title = TextStyle { weight: 700, ..ty.label_large_em };
        let artist = ty.body_small;
        let card = col.cut_bottom(16.0 + title.line + artist.line + 4.0 + SEEK_BAR + 96.0 + 8.0);
        self.ui.rect(card, 28.0, Color::rgba(255, 255, 255, 0x2E));
        self.ui.border(card, 28.0, 1.0, Color::rgba(255, 255, 255, 0x1F));
        let mut inner = card.inset(16.0, 0.0);
        inner.cut_top(16.0);
        self.marquee("title", inner.cut_top(title.line), &s.get_title(), title, Align::Center, white);
        self.marquee("artist", inner.cut_top(artist.line), &s.get_artist(), artist, Align::Center, faded);
        inner.cut_top(4.0);
        self.seek_bar(inner.cut_top(SEEK_BAR));
        self.controls(inner.cut_top(96.0), 16.0, false);

        // ---- the whole cover in what is left
        let area = col.center(col.w, (col.h - 48.0).max(0.0));
        let cover = s.get_cover();
        if cover.is_empty() {
            self.ui.icon(area.center(48.0, 48.0), &icons::SONG_48, Color::BLACK);
        } else {
            let size = cover.size();
            self.ui.image(area.fit(size.width as f32, size.height as f32), &cover, 16.0);
        }
    }
}
