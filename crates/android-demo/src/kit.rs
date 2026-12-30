//! The few controls the on-device test apps need, stacked from top to bottom.

use std::rc::Rc;

use coverture_ui::text::Wrap;
use coverture_ui::{Align, Axis, Color, FieldSpec, Rect, Scroll, SharedString, TextStyle, Ui};

pub const BODY: TextStyle = TextStyle::new(14.0, 400);
pub const TITLE: TextStyle = TextStyle::new(16.0, 400);
pub const HEADING: TextStyle = TextStyle::new(22.0, 700);
const GAP: f32 = 8.0;

/// Colours for the system's light or dark mode.
#[derive(Clone, Copy)]
pub struct Colors {
    pub back: Color,
    pub text: Color,
    pub dim: Color,
    pub button: Color,
    pub held: Color,
}

pub fn colors(dark: bool) -> Colors {
    let grey = |v: u8| Color { r: v, g: v, b: v, a: 255 };
    let (back, text, button, held) = if dark { (18, 235, 50, 80) } else { (250, 20, 225, 195) };
    Colors { back: grey(back), text: grey(text), dim: grey(text).fade(0.7), button: grey(button), held: grey(held) }
}

/// What is left of the window below the controls placed so far.
pub struct Column {
    pub rest: Rect,
    pub c: Colors,
}

impl Column {
    /// Fills the window with the background and keeps clear of the system bars and the keyboard.
    pub fn new(ui: &mut Ui, dark: bool) -> Self {
        let c = colors(dark);
        ui.set_background(c.back);
        let (w, h) = ui.size();
        let safe = ui.safe_area();
        let below = safe.bottom.max(ui.keyboard_height());
        let rest = Rect::new(safe.left, safe.top, w - safe.left - safe.right, h - safe.top - below).inset(GAP, GAP);
        Column { rest, c }
    }

    pub fn take(&mut self, height: f32) -> Rect {
        let r = self.rest.cut_top(height);
        self.rest.cut_top(GAP);
        r
    }

    pub fn text(&mut self, ui: &mut Ui, text: &str, style: &TextStyle, color: Color) {
        let text = SharedString::from(text);
        let layout = ui.layout(&text, style, Wrap::Words(self.rest.w, Align::Left));
        let r = self.take(ui.text_height(&text, style, self.rest.w));
        ui.draw_layout(r, layout, Align::Left, color);
    }

    /// A row of equally wide buttons.
    pub fn buttons(&mut self, ui: &mut Ui, buttons: &[(&str, Rc<dyn Fn()>)]) {
        let row = self.take(44.0);
        let w = (row.w + GAP) / buttons.len() as f32;
        for (i, (label, click)) in buttons.iter().enumerate() {
            let r = Rect::new(row.x + i as f32 * w, row.y, w - GAP, row.h);
            let id = ui.id(("button", *label));
            let click = click.clone();
            ui.touch(id, r).click(move || click());
            let fill = if ui.pressed(id) { self.c.held } else { self.c.button };
            ui.rect(r, 8.0, fill);
            ui.text(r, &(*label).into(), &BODY, Align::Center, self.c.text);
        }
    }

    #[allow(dead_code)]
    pub fn field(&mut self, ui: &mut Ui, value: &SharedString, on_edit: impl Fn(SharedString) + 'static) {
        let r = self.take(44.0);
        ui.rect(r, 8.0, self.c.button);
        let id = ui.id("field");
        ui.text_field(id, r.inset(12.0, 0.0), FieldSpec {
            value,
            style: TITLE,
            color: self.c.text,
            cursor: self.c.text,
            selection: self.c.dim.fade(0.4),
            align: Align::Left,
            read_only: false,
            number: false,
            on_edit: Rc::new(on_edit),
            on_accept: Rc::new(|_| {}),
        });
    }

    /// The rest of the window as a list. Only rows in view are built.
    pub fn list(&mut self, ui: &mut Ui, scroll: &Rc<Scroll>, count: usize, height: f32, click: Rc<dyn Fn(usize)>, row: impl Fn(&mut Ui, usize, Rect)) {
        let view = self.rest;
        let id = ui.id("list");
        ui.begin_scroll(id, view, scroll, Axis::Y, count as f32 * height);
        let first = (scroll.offset() / height).max(0.0) as usize;
        let last = ((scroll.offset() + view.h) / height).max(0.0).ceil() as usize;
        for i in first..last.min(count) {
            let r = Rect::new(view.x, view.y + i as f32 * height, view.w, height);
            let id = ui.id(("row", i));
            let click = click.clone();
            ui.touch(id, r).click(move || click(i));
            if ui.pressed(id) {
                ui.rect(r, 8.0, self.c.button);
            }
            row(ui, i, r);
        }
        ui.end_scroll();
    }
}
