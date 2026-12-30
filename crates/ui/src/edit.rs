//! Text fields: editing (parley's `PlainEditor`), drawing, and the on-screen keyboard's view of
//! them.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use parley::PlainEditor;

use crate::scene::Cmd;
use crate::text::{self, Align, TextLayout, TextStyle};
use crate::types::{Color, Point, Radii, Rect, SharedString};
use crate::ui::{Id, Ui};
use crate::window::{ImeRequest, ImeState, Key, Modifiers, WindowInner};

const BLINK: Duration = Duration::from_millis(500);

type OnText = Rc<dyn Fn(SharedString)>;

/// How a text field looks and what it reports.
pub struct FieldSpec<'a> {
    pub value: &'a SharedString,
    pub style: TextStyle,
    pub color: Color,
    pub cursor: Color,
    pub selection: Color,
    /// Where a text shorter than the field sits.
    pub align: Align,
    pub read_only: bool,
    pub number: bool,
    /// Every change by the user, composed text included.
    pub on_edit: OnText,
    /// Enter, or the keyboard's action button.
    pub on_accept: OnText,
}

struct Field {
    editor: PlainEditor<()>,
    /// Where the text is on screen, and how far it is scrolled (physical pixels).
    rect: Rect,
    origin: f32,
    scroll: f32,
    scale: f32,
    /// The value last taken from or reported to the program.
    last: SharedString,
    ime: ImeState,
    read_only: bool,
    number: bool,
    on_edit: OnText,
    on_accept: OnText,
    /// When the cursor last moved: it is solid right after.
    solid: Duration,
}

impl Field {
    fn new() -> Self {
        let mut editor = PlainEditor::new(16.0);
        editor.set_quantize(false);
        Field {
            editor,
            rect: Rect::default(),
            origin: 0.0,
            scroll: 0.0,
            scale: 1.0,
            last: SharedString::default(),
            ime: ImeState::default(),
            read_only: false,
            number: false,
            on_edit: Rc::new(|_| {}),
            on_accept: Rc::new(|_| {}),
            solid: Duration::ZERO,
        }
    }
    fn ime_state(&self) -> ImeState {
        ImeState {
            text: self.editor.raw_text().to_owned(),
            selection: self.editor.raw_selection().text_range(),
            compose: self.editor.raw_compose().clone(),
            single_line: true,
            number: self.number,
        }
    }
    fn drive<R>(&mut self, f: impl FnOnce(&mut parley::PlainEditorDriver<'_, ()>) -> R) -> R {
        self.solid = crate::now();
        text::with_system(|s| {
            let mut d = self.editor.driver(&mut s.fonts, &mut s.layouts);
            // Lay out before moving a cursor through the text.
            d.refresh_layout();
            f(&mut d)
        })
    }
    /// The program's own text goes in, with the cursor at its end.
    fn replace(&mut self, value: &SharedString) {
        self.editor.set_text(value);
        self.last = value.clone();
        self.drive(|d| d.move_to_text_end());
    }
}

fn field(w: &WindowInner, id: Id) -> Option<Rc<RefCell<Field>>> {
    w.states.borrow().get(&id.with("field")).and_then(|(s, _)| s.clone().downcast().ok())
}

/// Tells the keyboard about a change that did not come from it.
fn sync_ime(w: &WindowInner, id: Id, f: &RefCell<Field>) {
    let update = {
        let mut f = f.borrow_mut();
        let s = f.ime_state();
        (w.focus.get() == Some(id) && f.ime != s).then(|| {
            f.ime = s.clone();
            s
        })
    };
    if let (Some(s), Some(a)) = (update, w.adapter()) {
        a.ime_request(ImeRequest::Update(s));
    }
}

/// Reports the text if it changed.
fn report(f: &RefCell<Field>) {
    let change = {
        let mut f = f.borrow_mut();
        let now = f.editor.raw_text();
        (f.last != *now).then(|| SharedString::from(now)).map(|t| {
            f.last = t.clone();
            (t, f.on_edit.clone())
        })
    };
    // Called with the field released: the program may react by changing it.
    if let Some((t, on_edit)) = change {
        on_edit(t);
    }
}

pub(crate) enum PointAction {
    Place,
    Word,
    Extend,
}

/// Puts the cursor or selection at a place in the window.
pub(crate) fn point(w: &WindowInner, id: Id, pos: Point, action: PointAction) {
    let Some(f) = field(w, id) else { return };
    {
        let mut f = f.borrow_mut();
        let x = (pos.x * f.scale) - f.origin;
        f.drive(|d| {
            if d.editor.is_composing() {
                d.finish_compose();
            }
            match action {
                PointAction::Place => d.move_to_point(x, 0.0),
                PointAction::Word => d.select_word_at_point(x, 0.0),
                PointAction::Extend => d.extend_selection_to_point(x, 0.0),
            }
        });
    }
    sync_ime(w, id, &f);
}

/// The field got the focus.
pub(crate) fn focused(w: &WindowInner, id: Id) {
    let Some(f) = field(w, id) else { return };
    let state = {
        let mut f = f.borrow_mut();
        f.solid = crate::now();
        if f.read_only {
            return;
        }
        f.ime = f.ime_state();
        f.ime.clone()
    };
    if let Some(a) = w.adapter() {
        a.ime_request(ImeRequest::Enable(state));
    }
}

/// The keyboard's edit.
pub(crate) fn set_ime_state(w: &WindowInner, id: Id, s: ImeState) {
    let Some(f) = field(w, id) else { return };
    {
        let mut f = f.borrow_mut();
        if f.read_only {
            return;
        }
        if f.editor.raw_text() != s.text {
            f.editor.set_text(&s.text);
        }
        f.drive(|d| {
            d.clear_compose_region();
            d.select_byte_range(s.selection.start, s.selection.end);
            if let Some(c) = s.compose.clone().filter(|c| !c.is_empty()) {
                d.set_compose_byte_range(c.start, c.end);
            }
        });
        f.ime = f.ime_state();
    }
    report(&f);
}

/// `PlainEditorDriver` has no way to end composing that keeps the text and does nothing when
/// there is no composition.
trait ClearCompose {
    fn clear_compose_region(&mut self);
}
impl ClearCompose for parley::PlainEditorDriver<'_, ()> {
    fn clear_compose_region(&mut self) {
        if self.editor.is_composing() {
            self.finish_compose();
        }
    }
}

/// A key for the focused field. Returns whether it was used.
pub(crate) fn key(w: &WindowInner, id: Id, key: &Key, m: Modifiers) -> bool {
    let Some(f) = field(w, id) else { return false };
    if *key == Key::Enter {
        let (t, accept) = {
            let f = f.borrow();
            (f.last.clone(), f.on_accept.clone())
        };
        accept(t);
        return true;
    }
    let platform = crate::runtime::platform();
    let used = {
        let mut f = f.borrow_mut();
        let ro = f.read_only;
        f.drive(|d| {
            match key {
                Key::Text(t) if m.ctrl => match t.to_ascii_lowercase().as_str() {
                    "a" => d.select_all(),
                    k @ ("c" | "x") => {
                        if let (Some(t), Some(p)) = (d.editor.selected_text(), &platform) {
                            p.set_clipboard(t);
                            if k == "x" && !ro {
                                d.delete_selection();
                            }
                        }
                    }
                    "v" if !ro => {
                        if let Some(t) = platform.as_ref().and_then(|p| p.clipboard()) {
                            d.insert_or_replace_selection(&t.replace(['\r', '\n'], " "));
                        }
                    }
                    _ => return false,
                },
                Key::Text(t) if !ro => d.insert_or_replace_selection(t),
                Key::Backspace if !ro => if m.ctrl { d.backdelete_word() } else { d.backdelete() },
                Key::Delete if !ro => if m.ctrl { d.delete_word() } else { d.delete() },
                Key::Left => match (m.shift, m.ctrl) {
                    (false, false) => d.move_left(),
                    (true, false) => d.select_left(),
                    (false, true) => d.move_word_left(),
                    (true, true) => d.select_word_left(),
                },
                Key::Right => match (m.shift, m.ctrl) {
                    (false, false) => d.move_right(),
                    (true, false) => d.select_right(),
                    (false, true) => d.move_word_right(),
                    (true, true) => d.select_word_right(),
                },
                Key::Home => if m.shift { d.select_to_text_start() } else { d.move_to_text_start() },
                Key::End => if m.shift { d.select_to_text_end() } else { d.move_to_text_end() },
                _ => return false,
            }
            true
        })
    };
    report(&f);
    sync_ime(w, id, &f);
    used
}

impl Ui<'_> {
    pub fn focused(&self, id: Id) -> bool {
        self.win.focus.get() == Some(id)
    }

    /// A one-line text field filling `r` (text centred vertically). Draws text, selection and
    /// cursor only; frame and label are up to the caller.
    pub fn text_field(&mut self, id: Id, r: Rect, spec: FieldSpec) {
        let state = self.state(id.with("field"), Field::new);
        let focused = self.focused(id);
        let scale = self.scale();
        let mut f = state.borrow_mut();
        f.rect = self.to_window(r);
        f.read_only = spec.read_only;
        f.number = spec.number;
        f.on_edit = spec.on_edit;
        f.on_accept = spec.on_accept;
        f.scale = scale;
        f.editor.set_scale(scale);
        text::with_system(|s| {
            let props = s.properties(&spec.style);
            let styles = f.editor.edit_styles();
            for p in props {
                styles.insert(p);
            }
        });
        let outside_change = f.last != *spec.value;
        if outside_change {
            f.replace(spec.value);
        }
        let (runs, w, h) = text::with_system(|s| {
            let l = f.editor.layout(&mut s.fonts, &mut s.layouts);
            (text::glyph_runs(l), l.full_width(), l.height())
        });
        let caret = f.editor.cursor_geometry(2.0 * scale);
        // Keep the cursor in view; a short text sits at its alignment.
        let width = r.w * scale;
        let slack = width - w;
        if slack >= 0.0 {
            f.scroll = match spec.align {
                Align::Left => 0.0,
                Align::Center => -slack / 2.0,
                Align::Right => -slack,
            };
        } else {
            let room = 2.0 * scale;
            if focused && let Some(c) = &caret {
                f.scroll = f.scroll.clamp(c.x1 as f32 - width, c.x0 as f32);
            }
            f.scroll = f.scroll.clamp(0.0, w + room - width);
        }
        let shift = f.scroll / scale;
        let top = r.y + (r.h - h / scale) / 2.0;
        f.origin = f.rect.x * scale - f.scroll;
        let selection = f.editor.selection_geometry();
        let solid = f.solid;
        let text = SharedString::from(f.editor.raw_text());
        drop(f);
        if outside_change {
            sync_ime(self.win, id, &state);
        }

        self.push_clip(Rect::new(r.x - 1.0, r.y, r.w + 3.0, r.h), 0.0);
        let place = |b: &parley::BoundingBox| {
            let s = scale as f64;
            Rect::new(
                r.x + (b.x0 / s) as f32 - shift,
                top + (b.y0 / s) as f32,
                ((b.x1 - b.x0) / s) as f32,
                ((b.y1 - b.y0) / s) as f32,
            )
        };
        if focused {
            for (b, _) in &selection {
                self.rect(place(b), 0.0, spec.selection);
            }
        }
        let layout = TextLayout { width: w / scale, height: h / scale, lines: 1, elided: false, text, runs };
        let at = self.to_window(Rect::new(r.x - shift, top, 0.0, 0.0));
        let color = self.fade_color(spec.color);
        self.push_cmd(Cmd::Text { layout: Rc::new(layout), at: Point::new(at.x, at.y), color });
        if focused {
            self.focus_seen = true;
            let phase = self.now().saturating_sub(solid).as_millis() / BLINK.as_millis();
            if phase.is_multiple_of(2)
                && let Some(c) = &caret
            {
                self.rect(place(c), Radii::default(), spec.cursor);
            }
            let next = BLINK * (phase as u32 + 1);
            self.wake_after((solid + next).saturating_sub(self.now()));
        }
        self.pop_clip();
        self.text_region(id, r);
    }

    /// Gives a field in this frame the focus (after the frame is built).
    pub fn focus(&mut self, id: Id) {
        self.focus_seen = true;
        self.win.focus_field(id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::tests::install;
    use crate::{PhysicalSize, Window, WindowEvent};

    #[test]
    fn editing_a_field() {
        let _p = install();
        let w = Window::new().unwrap();
        w.set_size(PhysicalSize::new(200, 60));
        let value: Rc<RefCell<SharedString>> = Rc::new(RefCell::new("abc".into()));
        let done = Rc::new(RefCell::new(String::new()));
        let (v, d) = (value.clone(), done.clone());
        w.set_view(move |ui| {
            let (e, d) = (v.clone(), d.clone());
            let value = v.borrow().clone();
            let id = ui.id("f");
            ui.text_field(id, Rect::new(10.0, 10.0, 180.0, 40.0), FieldSpec {
                value: &value,
                style: TextStyle::new(16.0, 400),
                color: Color::BLACK,
                cursor: Color::BLACK,
                selection: Color::WHITE,
                align: Align::Left,
                read_only: false,
                number: false,
                on_edit: Rc::new(move |t| *e.borrow_mut() = t),
                on_accept: Rc::new(move |t| *d.borrow_mut() = t.to_string()),
            });
        });
        let m = Modifiers::default();
        let send = |k: Key, m| w.dispatch(WindowEvent::Key(k, m));
        w.build();
        assert!(!send(Key::Text("x".into()), m), "no focus, no typing");
        w.tap(Point::new(180.0, 30.0));
        w.build();
        assert!(send(Key::Text("d".into()), m));
        assert_eq!(*value.borrow(), "abcd");
        send(Key::Home, m);
        send(Key::Delete, m);
        assert_eq!(*value.borrow(), "bcd");
        // The keyboard composes a word, then commits it.
        w.set_ime_state(ImeState { text: "bcd hé".into(), selection: 7..7, compose: Some(4..7), ..Default::default() });
        assert_eq!(*value.borrow(), "bcd hé", "composed text counts at once");
        w.build();
        w.set_ime_state(ImeState { text: "bcd hé".into(), selection: 7..7, ..Default::default() });
        send(Key::Backspace, m);
        assert_eq!(*value.borrow(), "bcd h");
        send(Key::Enter, m);
        assert_eq!(*done.borrow(), "bcd h");
        // The program clears it.
        *value.borrow_mut() = SharedString::default();
        w.build();
        send(Key::Text("z".into()), m);
        assert_eq!(*value.borrow(), "z");
        send(Key::Text("a".into()), Modifiers { ctrl: true, shift: false });
        send(Key::Backspace, m);
        assert_eq!(*value.borrow(), "");
    }
}
