//! Touch, mouse and key events from the `NativeSurfaceView` to the window.

use std::cell::Cell;
use std::sync::OnceLock;
use std::time::Duration;

use coverture_ui::{Key, Modifiers, Point, PointerKind, TouchPhase, WindowEvent};
use jni::JNIEnv;
use jni::objects::{JMethodID, JObject, JValue};
use jni::signature::{Primitive, ReturnType};
use jni::sys::jvalue;

use super::platform::{self, ui_time};
use super::window::AndroidWindowAdapter;
use crate::rt::{self, JResult};

/// Per-window input state.
#[derive(Default)]
pub(crate) struct InputState {
    /// A mouse button is down (mouse events arriving through `onTouchEvent`).
    mouse_down: Cell<Option<PointerKind>>,
    /// A finger is down.
    pub(super) touched: Cell<bool>,
}

const ACTION_DOWN: i32 = 0;
const ACTION_UP: i32 = 1;
const ACTION_MOVE: i32 = 2;
const ACTION_CANCEL: i32 = 3;
const ACTION_POINTER_DOWN: i32 = 5;
const ACTION_POINTER_UP: i32 = 6;
const ACTION_HOVER_MOVE: i32 = 7;
const ACTION_SCROLL: i32 = 8;
const ACTION_HOVER_EXIT: i32 = 10;
const AXIS_VSCROLL: i32 = 9;
const AXIS_HSCROLL: i32 = 10;
const TOOL_TYPE_MOUSE: i32 = 3;
const BUTTON_SECONDARY: i32 = 2;

struct MotionIds {
    action_masked: JMethodID,
    action_index: JMethodID,
    pointer_count: JMethodID,
    pointer_id: JMethodID,
    x: JMethodID,
    y: JMethodID,
    event_time: JMethodID,
    history_size: JMethodID,
    historical_x: JMethodID,
    historical_y: JMethodID,
    historical_time: JMethodID,
    tool_type: JMethodID,
    button_state: JMethodID,
    axis_value: JMethodID,
}

static MOTION_IDS: OnceLock<MotionIds> = OnceLock::new();

fn motion_ids(env: &mut JNIEnv) -> JResult<&'static MotionIds> {
    if let Some(ids) = MOTION_IDS.get() {
        return Ok(ids);
    }
    let c = rt::class(env, "android/view/MotionEvent")?;
    let c = rt::as_class(&c);
    let ids = MotionIds {
        action_masked: env.get_method_id(c, "getActionMasked", "()I")?,
        action_index: env.get_method_id(c, "getActionIndex", "()I")?,
        pointer_count: env.get_method_id(c, "getPointerCount", "()I")?,
        pointer_id: env.get_method_id(c, "getPointerId", "(I)I")?,
        x: env.get_method_id(c, "getX", "(I)F")?,
        y: env.get_method_id(c, "getY", "(I)F")?,
        event_time: env.get_method_id(c, "getEventTime", "()J")?,
        history_size: env.get_method_id(c, "getHistorySize", "()I")?,
        historical_x: env.get_method_id(c, "getHistoricalX", "(II)F")?,
        historical_y: env.get_method_id(c, "getHistoricalY", "(II)F")?,
        historical_time: env.get_method_id(c, "getHistoricalEventTime", "(I)J")?,
        tool_type: env.get_method_id(c, "getToolType", "(I)I")?,
        button_state: env.get_method_id(c, "getButtonState", "()I")?,
        axis_value: env.get_method_id(c, "getAxisValue", "(I)F")?,
    };
    Ok(MOTION_IDS.get_or_init(|| ids))
}

struct Motion<'a, 'e, 'l> {
    env: &'e mut JNIEnv<'l>,
    ev: &'a JObject<'a>,
    ids: &'static MotionIds,
}

impl Motion<'_, '_, '_> {
    fn int(&mut self, m: JMethodID, args: &[jvalue]) -> JResult<i32> {
        unsafe { self.env.call_method_unchecked(self.ev, m, ReturnType::Primitive(Primitive::Int), args)?.i() }
    }
    fn float(&mut self, m: JMethodID, args: &[jvalue]) -> JResult<f32> {
        unsafe { self.env.call_method_unchecked(self.ev, m, ReturnType::Primitive(Primitive::Float), args)?.f() }
    }
    fn long(&mut self, m: JMethodID, args: &[jvalue]) -> JResult<i64> {
        unsafe { self.env.call_method_unchecked(self.ev, m, ReturnType::Primitive(Primitive::Long), args)?.j() }
    }
    fn pos(&mut self, index: i32, scale: f32) -> JResult<Point> {
        let x = self.float(self.ids.x, &[jvalue { i: index }])?;
        let y = self.float(self.ids.y, &[jvalue { i: index }])?;
        Ok(Point { x: x / scale, y: y / scale })
    }
    fn time(&mut self) -> JResult<Duration> {
        let ms = self.long(self.ids.event_time, &[])?;
        Ok(ui_time(ms * 1_000_000))
    }
}

/// `View.onTouchEvent`.
pub(crate) fn on_touch_event(env: &mut JNIEnv, w: &AndroidWindowAdapter, ev: &JObject) -> JResult<bool> {
    let ids = motion_ids(env)?;
    let mut m = Motion { env, ev, ids };
    let scale = w.scale_factor();
    let action = m.int(ids.action_masked, &[])?;
    if m.int(ids.tool_type, &[jvalue { i: 0 }])? == TOOL_TYPE_MOUSE {
        return on_mouse_event(&mut m, w, action, scale);
    }
    let time = m.time()?;
    match action {
        ACTION_DOWN => {
            w.input.touched.set(true);
            platform::request_frame();
            // Movements arrive as they happen instead of once per refresh, so that every frame
            // shows the finger's latest position.
            if let Some(view) = w.view() {
                m.env.call_method(view.as_obj(), "requestUnbufferedDispatch", "(Landroid/view/MotionEvent;)V", &[JValue::Object(ev)])?;
            }
        }
        ACTION_UP | ACTION_CANCEL => w.input.touched.set(false),
        _ => {}
    }
    let Some(window) = w.window() else { return Ok(false) };
    let send = |id: i32, pos: Point, phase: TouchPhase, time: Duration| {
        window.dispatch(WindowEvent::Pointer { kind: PointerKind::Touch(id), phase, pos, time });
    };
    match action {
        ACTION_DOWN | ACTION_POINTER_DOWN | ACTION_UP | ACTION_POINTER_UP => {
            let index = m.int(ids.action_index, &[])?;
            let id = m.int(ids.pointer_id, &[jvalue { i: index }])?;
            let pos = m.pos(index, scale)?;
            let phase = if matches!(action, ACTION_DOWN | ACTION_POINTER_DOWN) { TouchPhase::Down } else { TouchPhase::Up };
            send(id, pos, phase, time);
        }
        ACTION_MOVE => {
            let count = m.int(ids.pointer_count, &[])?;
            let history_size = m.int(ids.history_size, &[])?;
            let times = (0..history_size)
                .map(|h| Ok(ui_time(m.long(ids.historical_time, &[jvalue { i: h }])? * 1_000_000)))
                .collect::<JResult<Vec<_>>>()?;
            for i in 0..count {
                let id = m.int(ids.pointer_id, &[jvalue { i }])?;
                let pos = m.pos(i, scale)?;
                // The samples since the last frame: they make the speed of a flick exact.
                for (h, t) in times.iter().enumerate() {
                    let x = m.float(ids.historical_x, &[jvalue { i }, jvalue { i: h as i32 }])?;
                    let y = m.float(ids.historical_y, &[jvalue { i }, jvalue { i: h as i32 }])?;
                    send(id, Point { x: x / scale, y: y / scale }, TouchPhase::Move, *t);
                }
                send(id, pos, TouchPhase::Move, time);
            }
        }
        ACTION_CANCEL => {
            let count = m.int(ids.pointer_count, &[])?;
            for i in 0..count {
                let id = m.int(ids.pointer_id, &[jvalue { i }])?;
                let pos = m.pos(i, scale)?;
                send(id, pos, TouchPhase::Cancel, time);
            }
        }
        _ => return Ok(false),
    }
    Ok(true)
}

fn on_mouse_event(m: &mut Motion, w: &AndroidWindowAdapter, action: i32, scale: f32) -> JResult<bool> {
    let (pos, time) = (m.pos(0, scale)?, m.time()?);
    let Some(window) = w.window() else { return Ok(false) };
    let down = &w.input.mouse_down;
    let (kind, phase) = match action {
        ACTION_DOWN => {
            let secondary = m.int(m.ids.button_state, &[])? & BUTTON_SECONDARY != 0;
            let kind = if secondary { PointerKind::MouseSecondary } else { PointerKind::Mouse };
            down.set(Some(kind));
            (kind, TouchPhase::Down)
        }
        ACTION_MOVE => (down.get().unwrap_or(PointerKind::Mouse), TouchPhase::Move),
        ACTION_UP => (down.take().unwrap_or(PointerKind::Mouse), TouchPhase::Up),
        ACTION_CANCEL => (down.take().unwrap_or(PointerKind::Mouse), TouchPhase::Cancel),
        _ => return Ok(false),
    };
    window.dispatch(WindowEvent::Pointer { kind, phase, pos, time });
    Ok(true)
}

/// `View.onGenericMotionEvent` (mouse wheel, hover).
pub(crate) fn on_generic_motion_event(env: &mut JNIEnv, w: &AndroidWindowAdapter, ev: &JObject) -> JResult<bool> {
    let ids = motion_ids(env)?;
    let mut m = Motion { env, ev, ids };
    let scale = w.scale_factor();
    let action = m.int(ids.action_masked, &[])?;
    let pos = m.pos(0, scale)?;
    let Some(window) = w.window() else { return Ok(false) };
    window.dispatch(match action {
        ACTION_SCROLL => {
            let v = m.float(ids.axis_value, &[jvalue { i: AXIS_VSCROLL }])?;
            let h = m.float(ids.axis_value, &[jvalue { i: AXIS_HSCROLL }])?;
            // One wheel notch ≈ 64 dp, like ViewConfiguration's default scroll factor.
            WindowEvent::Wheel { pos, dx: -h * 64.0, dy: v * 64.0 }
        }
        ACTION_HOVER_MOVE => WindowEvent::Hover(Some(pos)),
        ACTION_HOVER_EXIT => WindowEvent::Hover(None),
        _ => return Ok(false),
    });
    Ok(true)
}

/// `View.onKeyDown` / `onKeyUp`. Returns whether the window used the key; other keys go back to
/// the framework (the back key always does, see `ActivityHooks::on_back_pressed`).
pub(crate) fn on_key_event(env: &mut JNIEnv, w: &AndroidWindowAdapter, key_code: i32, ev: &JObject, down: bool) -> JResult<bool> {
    const KEYCODE_BACK: i32 = 4;
    const META_SHIFT_ON: i32 = 0x1;
    const META_CTRL_MASK: i32 = 0x7000;
    if key_code == KEYCODE_BACK || !down {
        return Ok(false);
    }
    let meta = env.call_method(ev, "getMetaState", "()I", &[])?.i()?;
    let key = match special_key(key_code) {
        Some(k) => k,
        None => {
            // Without Ctrl: "Ctrl+A" is the letter with a modifier, not a control character.
            let plain = jni::objects::JValue::Int(meta & !META_CTRL_MASK);
            let c = env.call_method(ev, "getUnicodeChar", "(I)I", &[plain])?.i()?;
            // Negative: the COMBINING_ACCENT flag of dead keys. Those and controls are not text.
            match u32::try_from(c).ok().and_then(char::from_u32) {
                Some(ch) if !ch.is_control() => Key::Text(ch.to_string()),
                _ => return Ok(false),
            }
        }
    };
    let mods = Modifiers { shift: meta & META_SHIFT_ON != 0, ctrl: meta & META_CTRL_MASK != 0 };
    Ok(w.window().is_some_and(|w| w.dispatch(WindowEvent::Key(key, mods))))
}

/// Android key codes of the keys that are not text.
fn special_key(code: i32) -> Option<Key> {
    Some(match code {
        19 => Key::Up,
        20 => Key::Down,
        21 => Key::Left,
        22 => Key::Right,
        23 | 66 | 160 => Key::Enter, // DPAD_CENTER, ENTER, NUMPAD_ENTER
        67 => Key::Backspace,        // DEL
        112 => Key::Delete,          // FORWARD_DEL
        61 => Key::Tab,
        111 => Key::Escape,
        122 => Key::Home, // MOVE_HOME
        123 => Key::End,  // MOVE_END
        _ => return None,
    })
}
