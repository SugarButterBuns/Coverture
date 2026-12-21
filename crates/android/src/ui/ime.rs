//! Soft keyboard and IME composition.
//!
//! The IME edits the `Editable` of our `NativeInputConnection` (a `BaseInputConnection` in
//! "full editor" mode). Each editing native first runs the framework implementation
//! (non-virtually), then mirrors the resulting text/selection/composing region into Slint's
//! focused `TextInput` as a full-text composition event. In the other direction, Slint's
//! input-method requests (focus in/out, text changed by typing or by the program, cursor
//! moved by a tap) update the `Editable` and notify the `InputMethodManager`.
//!
//! Offsets: Android uses UTF-16 indices, Slint UTF-8 byte offsets; converted here.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use i_slint_core::input::{InternalKeyEvent, KeyEvent, KeyEventType};
use i_slint_core::items::InputType;
use i_slint_core::platform::InternalEvent;
use i_slint_core::window::{InputMethodProperties, InputMethodRequest};
use jni::JNIEnv;
use jni::objects::{GlobalRef, JObject, JValue};
use jni::sys::{jboolean, jint, jobject};
use slint::platform::{WindowAdapter, WindowEvent};

use super::platform;
use super::window::AndroidWindowAdapter;
use crate::rt::{self, JResult, LogErr, guard, handles::handle_of, with_env};

const IC_CLASS: &str = "org/oxycblt/auxio/rust/NativeInputConnection";
const BASE_IC: &str = "android/view/inputmethod/BaseInputConnection";

/// The editor state in UTF-16 units: text (including composing text), selection, composing
/// region (`-1` when none).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct EditState {
    text: String,
    sel_start: i32,
    sel_end: i32,
    comp_start: i32,
    comp_end: i32,
}

#[derive(Default)]
pub(crate) struct Ime {
    /// A Slint text input has focus (keyboard wanted).
    enabled: Cell<bool>,
    input_type: Cell<i32>,
    single_line: Cell<bool>,
    /// The latest state known to both sides.
    state: RefCell<EditState>,
    /// The current `NativeInputConnection`.
    connection: RefCell<Option<GlobalRef>>,
    /// Set while we modify the Editable ourselves.
    applying: Cell<bool>,
}

impl Ime {
    pub(crate) fn reset(&self) {
        self.connection.borrow_mut().take();
    }

    pub(crate) fn is_enabled(&self) -> bool {
        self.enabled.get()
    }
}

fn utf16_len(s: &str) -> i32 {
    s.encode_utf16().count() as i32
}

/// UTF-8 byte offset → UTF-16 index.
fn byte_to_utf16(s: &str, byte: usize) -> i32 {
    let byte = byte.min(s.len());
    let mut b = byte;
    while !s.is_char_boundary(b) {
        b -= 1;
    }
    utf16_len(&s[..b])
}

/// UTF-16 index → UTF-8 byte offset (clamped).
fn utf16_to_byte(s: &str, index: i32) -> usize {
    if index <= 0 {
        return 0;
    }
    let mut units = 0;
    for (i, c) in s.char_indices() {
        if units >= index {
            return i;
        }
        units += c.len_utf16() as i32;
    }
    s.len()
}

fn state_from_props(p: &InputMethodProperties) -> EditState {
    let mut text = p.text.to_string();
    let cursor = p.cursor_position.min(text.len());
    let anchor = p.anchor_position.unwrap_or(cursor).min(text.len());
    if p.preedit_text.is_empty() {
        EditState {
            sel_start: byte_to_utf16(&text, anchor.min(cursor)),
            sel_end: byte_to_utf16(&text, anchor.max(cursor)),
            text,
            comp_start: -1,
            comp_end: -1,
        }
    } else {
        let off = p.preedit_offset.min(text.len());
        text.insert_str(off, p.preedit_text.as_str());
        let cs = byte_to_utf16(&text, off);
        let ce = byte_to_utf16(&text, off + p.preedit_text.len());
        EditState { text, sel_start: ce, sel_end: ce, comp_start: cs, comp_end: ce }
    }
}

fn android_input_type(p: &InputMethodProperties) -> i32 {
    const TYPE_CLASS_TEXT: i32 = 1;
    const TYPE_CLASS_NUMBER: i32 = 2;
    const TYPE_NUMBER_FLAG_SIGNED: i32 = 0x1000;
    const TYPE_NUMBER_FLAG_DECIMAL: i32 = 0x2000;
    const TYPE_TEXT_VARIATION_PASSWORD: i32 = 0x80;
    const TYPE_TEXT_FLAG_AUTO_CORRECT: i32 = 0x8000;
    const TYPE_TEXT_FLAG_MULTI_LINE: i32 = 0x20000;
    let base = match p.input_type {
        InputType::Password => TYPE_CLASS_TEXT | TYPE_TEXT_VARIATION_PASSWORD,
        InputType::Number => TYPE_CLASS_NUMBER,
        InputType::Decimal => TYPE_CLASS_NUMBER | TYPE_NUMBER_FLAG_DECIMAL | TYPE_NUMBER_FLAG_SIGNED,
        _ => TYPE_CLASS_TEXT | TYPE_TEXT_FLAG_AUTO_CORRECT,
    };
    if base & TYPE_CLASS_TEXT != 0 && !p.single_line { base | TYPE_TEXT_FLAG_MULTI_LINE } else { base }
}

fn imm<'l>(env: &mut JNIEnv<'l>, view: &JObject) -> JResult<JObject<'l>> {
    let ctx = env.call_method(view, "getContext", "()Landroid/content/Context;", &[])?.l()?;
    let name = env.new_string("input_method")?;
    env.call_method(&ctx, "getSystemService", "(Ljava/lang/String;)Ljava/lang/Object;", &[JValue::Object(&name)])?.l()
}

/// Handles Slint's input method requests (main thread).
pub(crate) fn input_method_request(w: &Rc<AndroidWindowAdapter>, request: InputMethodRequest) {
    let Some(view) = w.view() else {
        // Not shown in an activity: just track the state for when it is.
        match &request {
            InputMethodRequest::Enable(p) => {
                w.ime.enabled.set(true);
                w.ime.input_type.set(android_input_type(p));
                w.ime.single_line.set(p.single_line);
                *w.ime.state.borrow_mut() = state_from_props(p);
            }
            InputMethodRequest::Update(p) => *w.ime.state.borrow_mut() = state_from_props(p),
            InputMethodRequest::Disable => w.ime.enabled.set(false),
            _ => {}
        }
        return;
    };
    let _ = with_env(|env| {
        let view = view.as_obj();
        match request {
            InputMethodRequest::Enable(p) => {
                w.ime.enabled.set(true);
                w.ime.input_type.set(android_input_type(&p));
                w.ime.single_line.set(p.single_line);
                *w.ime.state.borrow_mut() = state_from_props(&p);
                env.call_method(view, "requestFocus", "()Z", &[])?;
                let imm = imm(env, view)?;
                // Re-creates the InputConnection (onCreateInputConnection) for this field.
                env.call_method(&imm, "restartInput", "(Landroid/view/View;)V", &[JValue::Object(view)])?;
                env.call_method(&imm, "showSoftInput", "(Landroid/view/View;I)Z", &[JValue::Object(view), JValue::Int(0)])?;
            }
            InputMethodRequest::Update(p) => {
                let new_type = android_input_type(&p);
                let new = state_from_props(&p);
                if new_type != w.ime.input_type.get() {
                    w.ime.input_type.set(new_type);
                    w.ime.single_line.set(p.single_line);
                    *w.ime.state.borrow_mut() = new;
                    let imm = imm(env, view)?;
                    env.call_method(&imm, "restartInput", "(Landroid/view/View;)V", &[JValue::Object(view)])?;
                    return Ok(());
                }
                let old = w.ime.state.borrow().clone();
                if new == old {
                    return Ok(());
                }
                if new.text == old.text && (old.comp_start >= 0 || new.comp_start >= 0) {
                    // While composing, the IME owns the selection.
                    return Ok(());
                }
                *w.ime.state.borrow_mut() = new.clone();
                apply_to_editable(env, w, &new, new.text != old.text)?;
                let imm = imm(env, view)?;
                env.call_method(
                    &imm,
                    "updateSelection",
                    "(Landroid/view/View;IIII)V",
                    &[
                        JValue::Object(view),
                        JValue::Int(new.sel_start),
                        JValue::Int(new.sel_end),
                        JValue::Int(new.comp_start),
                        JValue::Int(new.comp_end),
                    ],
                )?;
            }
            InputMethodRequest::Disable => {
                w.ime.enabled.set(false);
                let imm = imm(env, view)?;
                let token = env.call_method(view, "getWindowToken", "()Landroid/os/IBinder;", &[])?.l()?;
                env.call_method(
                    &imm,
                    "hideSoftInputFromWindow",
                    "(Landroid/os/IBinder;I)Z",
                    &[JValue::Object(&token), JValue::Int(0)],
                )?;
                env.call_method(&imm, "restartInput", "(Landroid/view/View;)V", &[JValue::Object(view)])?;
            }
            _ => {}
        }
        Ok(())
    });
}

/// Writes `state` into the current connection's Editable.
fn apply_to_editable(env: &mut JNIEnv, w: &AndroidWindowAdapter, state: &EditState, text_changed: bool) -> JResult<()> {
    let Some(ic) = w.ime.connection.borrow().clone() else { return Ok(()) };
    let editable = env.call_method(ic.as_obj(), "getEditable", "()Landroid/text/Editable;", &[])?.l()?;
    if editable.is_null() {
        return Ok(());
    }
    w.ime.applying.set(true);
    let r = (|| -> JResult<()> {
        if text_changed {
            let len = env.call_method(&editable, "length", "()I", &[])?.i()?;
            let t = env.new_string(&state.text)?;
            env.call_method(
                &editable,
                "replace",
                "(IILjava/lang/CharSequence;)Landroid/text/Editable;",
                &[JValue::Int(0), JValue::Int(len), JValue::Object(&t)],
            )?;
        }
        env.call_static_method(
            "android/text/Selection",
            "setSelection",
            "(Landroid/text/Spannable;II)V",
            &[JValue::Object(&editable), JValue::Int(state.sel_start), JValue::Int(state.sel_end)],
        )?;
        Ok(())
    })();
    w.ime.applying.set(false);
    r
}

/// Reads the Editable of `ic`.
fn read_editable(env: &mut JNIEnv, ic: &JObject) -> JResult<Option<EditState>> {
    let editable = env.call_method(ic, "getEditable", "()Landroid/text/Editable;", &[])?.l()?;
    if editable.is_null() {
        return Ok(None);
    }
    let text = rt::char_sequence(env, &editable)?;
    let sel = |env: &mut JNIEnv, m: &str| -> JResult<i32> {
        env.call_static_method("android/text/Selection", m, "(Ljava/lang/CharSequence;)I", &[JValue::Object(&editable)])?.i()
    };
    let (a, b) = (sel(env, "getSelectionStart")?, sel(env, "getSelectionEnd")?);
    let comp = |env: &mut JNIEnv, m: &str| -> JResult<i32> {
        env.call_static_method(BASE_IC, m, "(Landroid/text/Spannable;)I", &[JValue::Object(&editable)])?.i()
    };
    let (cs, ce) = (comp(env, "getComposingSpanStart")?, comp(env, "getComposingSpanEnd")?);
    let (cs, ce) = if cs >= 0 && ce > cs { (cs, ce) } else { (-1, -1) };
    Ok(Some(EditState { text, sel_start: a.min(b).max(0), sel_end: a.max(b).max(0), comp_start: cs, comp_end: ce }))
}

/// Mirrors the Editable into Slint after the IME changed it.
fn sync_to_slint(env: &mut JNIEnv, w: &AndroidWindowAdapter, ic: &JObject) -> JResult<()> {
    if w.ime.applying.get() || !w.ime.enabled.get() {
        return Ok(());
    }
    let Some(new) = read_editable(env, ic)? else { return Ok(()) };
    if *w.ime.state.borrow() == new {
        return Ok(());
    }
    *w.ime.state.borrow_mut() = new.clone();
    let text = &new.text;
    let mut key_event = KeyEvent::default();
    let event = if new.comp_start >= 0 {
        let cs = utf16_to_byte(text, new.comp_start);
        let ce = utf16_to_byte(text, new.comp_end);
        let preedit = &text[cs..ce];
        key_event.text = format!("{}{}", &text[..cs], &text[ce..]).into();
        let caret = (utf16_to_byte(text, new.sel_end).clamp(cs, ce) - cs) as i32;
        InternalKeyEvent {
            event_type: KeyEventType::UpdateComposition,
            key_event,
            preedit_text: preedit.into(),
            preedit_selection: Some(caret..caret),
            replacement_range: Some(i32::MIN..i32::MAX),
            cursor_position: Some(cs as i32),
            anchor_position: Some(cs as i32),
        }
    } else {
        key_event.text = text.as_str().into();
        InternalKeyEvent {
            event_type: KeyEventType::CommitComposition,
            key_event,
            replacement_range: Some(i32::MIN..i32::MAX),
            cursor_position: Some(utf16_to_byte(text, new.sel_end) as i32),
            anchor_position: Some(utf16_to_byte(text, new.sel_start) as i32),
            ..Default::default()
        }
    };
    w.window().dispatch_event(WindowEvent::internal(InternalEvent::Key(event)));
    platform::schedule_timers();
    Ok(())
}

/// `View.onCheckIsTextEditor`.
pub(crate) fn on_check_is_text_editor(w: &AndroidWindowAdapter) -> bool {
    w.ime.is_enabled()
}

/// `View.onCreateInputConnection(outAttrs)`.
pub(crate) fn on_create_input_connection<'l>(
    env: &mut JNIEnv<'l>,
    w: &AndroidWindowAdapter,
    view: &JObject<'l>,
    info: &JObject<'l>,
) -> JResult<JObject<'l>> {
    if !w.ime.is_enabled() {
        w.ime.connection.borrow_mut().take();
        return Ok(JObject::null());
    }
    const IME_FLAG_NO_FULLSCREEN: i32 = 0x0200_0000;
    const IME_FLAG_NO_EXTRACT_UI: i32 = 0x1000_0000;
    const IME_ACTION_DONE: i32 = 6;
    const IME_ACTION_NONE: i32 = 1;
    let state = w.ime.state.borrow().clone();
    let action = if w.ime.single_line.get() { IME_ACTION_DONE } else { IME_ACTION_NONE };
    env.set_field(info, "inputType", "I", JValue::Int(w.ime.input_type.get().max(1)))?;
    env.set_field(info, "imeOptions", "I", JValue::Int(IME_FLAG_NO_FULLSCREEN | IME_FLAG_NO_EXTRACT_UI | action))?;
    env.set_field(info, "initialSelStart", "I", JValue::Int(state.sel_start))?;
    env.set_field(info, "initialSelEnd", "I", JValue::Int(state.sel_end))?;
    let ic = rt::new_object(env, IC_CLASS, "(Landroid/view/View;ZJ)V", &[JValue::Object(view), JValue::Bool(1), JValue::Long(w.id)])?;
    *w.ime.connection.borrow_mut() = Some(env.new_global_ref(&ic)?);
    // Start from Slint's text (without a composing region: the new IME session starts fresh).
    let plain = EditState { comp_start: -1, comp_end: -1, ..state };
    *w.ime.state.borrow_mut() = plain.clone();
    apply_to_editable(env, w, &plain, true)?;
    Ok(ic)
}

// ---------------------------------------------------------------------------------------------
// NativeInputConnection natives
// ---------------------------------------------------------------------------------------------

fn window_of(env: &mut JNIEnv, this: &JObject) -> JResult<Option<Rc<AndroidWindowAdapter>>> {
    let id = handle_of(env, this)?;
    Ok(platform::window_by_id(id))
}

/// Runs the BaseInputConnection implementation, then mirrors the Editable into Slint.
fn edit<'l>(
    env: &mut JNIEnv<'l>,
    this: &JObject<'l>,
    method: &str,
    sig: &str,
    args: &[JValue],
    sync: bool,
) -> JResult<jni::objects::JValueOwned<'l>> {
    let r = rt::call_super(env, this, BASE_IC, method, sig, args)?;
    if sync {
        if let Some(w) = window_of(env, this)? {
            // Only the live connection drives Slint.
            let live = w.ime.connection.borrow().as_ref().is_some_and(|c| env.is_same_object(c.as_obj(), this).unwrap_or(false));
            if live {
                sync_to_slint(env, &w, this).log_err(env, method);
            }
        }
    }
    Ok(r)
}

macro_rules! ic_bool {
    ($sym:ident, $method:literal, $sig:literal, sync = $sync:expr, ($($arg:ident : $ty:ty => $jv:expr),*)) => {
        #[unsafe(no_mangle)]
        pub extern "system" fn $sym<'l>(mut env: JNIEnv<'l>, this: JObject<'l> $(, $arg: $ty)*) -> jboolean {
            guard(&mut env, concat!("InputConnection.", $method), 0, |env| {
                Ok(edit(env, &this, $method, $sig, &[$($jv),*], $sync)?.z()? as jboolean)
            })
        }
    };
}

ic_bool!(Java_org_oxycblt_auxio_rust_NativeInputConnection_commitText, "commitText", "(Ljava/lang/CharSequence;I)Z", sync = true,
    (text: JObject<'l> => JValue::Object(&text), pos: jint => JValue::Int(pos)));
ic_bool!(Java_org_oxycblt_auxio_rust_NativeInputConnection_setComposingText, "setComposingText", "(Ljava/lang/CharSequence;I)Z", sync = true,
    (text: JObject<'l> => JValue::Object(&text), pos: jint => JValue::Int(pos)));
ic_bool!(Java_org_oxycblt_auxio_rust_NativeInputConnection_setComposingRegion, "setComposingRegion", "(II)Z", sync = true,
    (start: jint => JValue::Int(start), end: jint => JValue::Int(end)));
ic_bool!(Java_org_oxycblt_auxio_rust_NativeInputConnection_finishComposingText, "finishComposingText", "()Z", sync = true, ());
ic_bool!(Java_org_oxycblt_auxio_rust_NativeInputConnection_deleteSurroundingText, "deleteSurroundingText", "(II)Z", sync = true,
    (before: jint => JValue::Int(before), after: jint => JValue::Int(after)));
ic_bool!(Java_org_oxycblt_auxio_rust_NativeInputConnection_setSelection, "setSelection", "(II)Z", sync = true,
    (start: jint => JValue::Int(start), end: jint => JValue::Int(end)));
// Key events reach the view's onKeyDown; Slint then reports the new text itself.
ic_bool!(Java_org_oxycblt_auxio_rust_NativeInputConnection_sendKeyEvent, "sendKeyEvent", "(Landroid/view/KeyEvent;)Z", sync = false,
    (ev: JObject<'l> => JValue::Object(&ev)));
// Sends KEYCODE_ENTER (handled as Key::Return by Slint).
ic_bool!(Java_org_oxycblt_auxio_rust_NativeInputConnection_performEditorAction, "performEditorAction", "(I)Z", sync = false,
    (action: jint => JValue::Int(action)));

macro_rules! ic_text {
    ($sym:ident, $method:literal, $sig:literal, ($($arg:ident : $ty:ty => $jv:expr),*)) => {
        #[unsafe(no_mangle)]
        pub extern "system" fn $sym<'l>(mut env: JNIEnv<'l>, this: JObject<'l> $(, $arg: $ty)*) -> jobject {
            guard(&mut env, concat!("InputConnection.", $method), std::ptr::null_mut(), |env| {
                Ok(edit(env, &this, $method, $sig, &[$($jv),*], false)?.l()?.into_raw())
            })
        }
    };
}

ic_text!(Java_org_oxycblt_auxio_rust_NativeInputConnection_getTextBeforeCursor, "getTextBeforeCursor", "(II)Ljava/lang/CharSequence;",
    (n: jint => JValue::Int(n), flags: jint => JValue::Int(flags)));
ic_text!(Java_org_oxycblt_auxio_rust_NativeInputConnection_getTextAfterCursor, "getTextAfterCursor", "(II)Ljava/lang/CharSequence;",
    (n: jint => JValue::Int(n), flags: jint => JValue::Int(flags)));
ic_text!(Java_org_oxycblt_auxio_rust_NativeInputConnection_getSelectedText, "getSelectedText", "(I)Ljava/lang/CharSequence;",
    (flags: jint => JValue::Int(flags)));

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offsets() {
        let s = "aé😀b";
        assert_eq!(byte_to_utf16(s, 0), 0);
        assert_eq!(byte_to_utf16(s, 1), 1);
        assert_eq!(byte_to_utf16(s, 3), 2);
        assert_eq!(byte_to_utf16(s, 7), 4);
        assert_eq!(utf16_to_byte(s, 4), 7);
        assert_eq!(utf16_to_byte(s, 5), 8);
        assert_eq!(utf16_to_byte(s, 99), 8);
    }
}
