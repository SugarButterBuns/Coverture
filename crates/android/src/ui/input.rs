//! Touch, mouse and key events from the `NativeSurfaceView` to Slint.

use std::cell::Cell;
use std::sync::OnceLock;

use i_slint_core::input::{TouchHistory, TouchPhase};
use i_slint_core::lengths::LogicalPoint;
use i_slint_core::platform::InternalEvent;
use jni::JNIEnv;
use jni::objects::{JMethodID, JObject};
use jni::signature::{Primitive, ReturnType};
use jni::sys::jvalue;
use slint::platform::{Key, PointerEventButton, WindowAdapter, WindowEvent, WindowEventDispatchResult};
use slint::{LogicalPosition, SharedString};

use super::platform::slint_instant;
use super::window::AndroidWindowAdapter;
use crate::rt::{self, JResult};

/// Per-window input state.
#[derive(Default)]
pub(crate) struct InputState {
    /// A mouse button is down (mouse events arriving through `onTouchEvent`).
    mouse_down: Cell<Option<PointerEventButton>>,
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
const BUTTON_TERTIARY: i32 = 4;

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
    fn pos(&mut self, index: i32, scale: f32) -> JResult<LogicalPoint> {
        let x = self.float(self.ids.x, &[jvalue { i: index }])?;
        let y = self.float(self.ids.y, &[jvalue { i: index }])?;
        Ok(LogicalPoint::new(x / scale, y / scale))
    }
    fn time(&mut self) -> JResult<i_slint_core::animations::Instant> {
        let ms = self.long(self.ids.event_time, &[])?;
        Ok(slint_instant(ms * 1_000_000))
    }
}

fn touch(id: i32, position: LogicalPoint, phase: TouchPhase, time: i_slint_core::animations::Instant, history: TouchHistory) -> WindowEvent {
    WindowEvent::internal(InternalEvent::Touch { id: id.max(0), position, phase, event_time: Some(time), history })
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
    let window = w.window();
    match action {
        ACTION_DOWN | ACTION_POINTER_DOWN | ACTION_UP | ACTION_POINTER_UP => {
            let index = m.int(ids.action_index, &[])?;
            let id = m.int(ids.pointer_id, &[jvalue { i: index }])?;
            let pos = m.pos(index, scale)?;
            let phase = if matches!(action, ACTION_DOWN | ACTION_POINTER_DOWN) { TouchPhase::Started } else { TouchPhase::Ended };
            window.dispatch_event(touch(id, pos, phase, time, TouchHistory::default()));
        }
        ACTION_MOVE => {
            let count = m.int(ids.pointer_count, &[])?;
            let history_size = m.int(ids.history_size, &[])?;
            let times = (0..history_size)
                .map(|h| Ok(slint_instant(m.long(ids.historical_time, &[jvalue { i: h }])? * 1_000_000)))
                .collect::<JResult<Vec<_>>>()?;
            for i in 0..count {
                let id = m.int(ids.pointer_id, &[jvalue { i }])?;
                let pos = m.pos(i, scale)?;
                let mut history = Vec::with_capacity(history_size as usize);
                for (h, t) in times.iter().enumerate() {
                    let x = m.float(ids.historical_x, &[jvalue { i }, jvalue { i: h as i32 }])?;
                    let y = m.float(ids.historical_y, &[jvalue { i }, jvalue { i: h as i32 }])?;
                    history.push((LogicalPoint::new(x / scale, y / scale), *t));
                }
                window.dispatch_event(touch(id, pos, TouchPhase::Moved, time, TouchHistory { history }));
            }
        }
        ACTION_CANCEL => {
            let count = m.int(ids.pointer_count, &[])?;
            for i in 0..count {
                let id = m.int(ids.pointer_id, &[jvalue { i }])?;
                let pos = m.pos(i, scale)?;
                window.dispatch_event(touch(id, pos, TouchPhase::Cancelled, time, TouchHistory::default()));
            }
        }
        _ => return Ok(false),
    }
    Ok(true)
}

fn mouse_button(m: &mut Motion) -> JResult<PointerEventButton> {
    let state = m.int(m.ids.button_state, &[])?;
    Ok(if state & BUTTON_SECONDARY != 0 {
        PointerEventButton::Right
    } else if state & BUTTON_TERTIARY != 0 {
        PointerEventButton::Middle
    } else {
        PointerEventButton::Left
    })
}

fn on_mouse_event(m: &mut Motion, w: &AndroidWindowAdapter, action: i32, scale: f32) -> JResult<bool> {
    let p = m.pos(0, scale)?;
    let position = LogicalPosition::new(p.x, p.y);
    let window = w.window();
    match action {
        ACTION_DOWN => {
            let button = mouse_button(m)?;
            w.input.mouse_down.set(Some(button));
            window.dispatch_event(WindowEvent::PointerPressed { position, button });
        }
        ACTION_MOVE => window.dispatch_event(WindowEvent::PointerMoved { position }),
        ACTION_UP | ACTION_CANCEL => {
            let button = w.input.mouse_down.take().unwrap_or(PointerEventButton::Left);
            window.dispatch_event(WindowEvent::PointerReleased { position, button });
        }
        _ => return Ok(false),
    }
    Ok(true)
}

/// `View.onGenericMotionEvent` (mouse wheel, hover).
pub(crate) fn on_generic_motion_event(env: &mut JNIEnv, w: &AndroidWindowAdapter, ev: &JObject) -> JResult<bool> {
    let ids = motion_ids(env)?;
    let mut m = Motion { env, ev, ids };
    let scale = w.scale_factor();
    let action = m.int(ids.action_masked, &[])?;
    let p = m.pos(0, scale)?;
    let position = LogicalPosition::new(p.x, p.y);
    match action {
        ACTION_SCROLL => {
            let v = m.float(ids.axis_value, &[jvalue { i: AXIS_VSCROLL }])?;
            let h = m.float(ids.axis_value, &[jvalue { i: AXIS_HSCROLL }])?;
            // One wheel notch ≈ 64 dp, like ViewConfiguration's default scroll factor.
            let step = 64.0;
            w.window().dispatch_event(WindowEvent::PointerScrolled { position, delta_x: -h * step, delta_y: v * step });
            Ok(true)
        }
        ACTION_HOVER_MOVE => {
            w.window().dispatch_event(WindowEvent::PointerMoved { position });
            Ok(true)
        }
        ACTION_HOVER_EXIT => {
            w.window().dispatch_event(WindowEvent::PointerExited);
            Ok(true)
        }
        _ => Ok(false),
    }
}

/// `View.onKeyDown` / `onKeyUp`. Returns whether Slint accepted the key; unhandled keys go
/// back to the framework (the back key always does, see `ActivityHooks::on_back_pressed`).
pub(crate) fn on_key_event(env: &mut JNIEnv, w: &AndroidWindowAdapter, key_code: i32, ev: &JObject, down: bool) -> JResult<bool> {
    if key_code == 4 {
        // KEYCODE_BACK
        return Ok(false);
    }
    let text = match special_key(key_code) {
        Some(t) => t,
        None => {
            let meta = env.call_method(ev, "getMetaState", "()I", &[])?.i()?;
            let c = env.call_method(ev, "getUnicodeChar", "(I)I", &[jni::objects::JValue::Int(meta)])?.i()?;
            // COMBINING_ACCENT flag (dead keys) and control characters are not text.
            if c <= 0 || c & 0x8000_0000u32 as i32 != 0 {
                return Ok(false);
            }
            match char::from_u32(c as u32) {
                Some(ch) if !ch.is_control() => SharedString::from(ch.to_string().as_str()),
                _ => return Ok(false),
            }
        }
    };
    let repeat = down && env.call_method(ev, "getRepeatCount", "()I", &[])?.i()? > 0;
    let event = if !down {
        WindowEvent::KeyReleased { text }
    } else if repeat {
        WindowEvent::KeyPressRepeated { text }
    } else {
        WindowEvent::KeyPressed { text }
    };
    let r = w.window().dispatch_event_with_result(event);
    Ok(matches!(r, Ok(WindowEventDispatchResult::Accepted)))
}

/// Android key codes that map to Slint special keys (or fixed text).
fn special_key(code: i32) -> Option<SharedString> {
    let k = |k: Key| Some(SharedString::from(k));
    match code {
        19 => k(Key::UpArrow),
        20 => k(Key::DownArrow),
        21 => k(Key::LeftArrow),
        22 => k(Key::RightArrow),
        23 | 66 | 160 => k(Key::Return), // DPAD_CENTER, ENTER, NUMPAD_ENTER
        67 => k(Key::Backspace),         // DEL
        112 => k(Key::Delete),           // FORWARD_DEL
        61 => Some("\t".into()),         // TAB
        62 => Some(" ".into()),          // SPACE
        111 => k(Key::Escape),
        122 => k(Key::Home), // MOVE_HOME
        123 => k(Key::End),  // MOVE_END
        92 => k(Key::PageUp),
        93 => k(Key::PageDown),
        124 => k(Key::Insert),
        59 => k(Key::Shift),
        60 => k(Key::ShiftR),
        113 => k(Key::Control),
        114 => k(Key::ControlR),
        57 => k(Key::Alt),
        58 => k(Key::AltGr),
        117 => k(Key::Meta),
        118 => k(Key::MetaR),
        82 => k(Key::Menu),
        131 => k(Key::F1),
        132 => k(Key::F2),
        133 => k(Key::F3),
        134 => k(Key::F4),
        135 => k(Key::F5),
        136 => k(Key::F6),
        137 => k(Key::F7),
        138 => k(Key::F8),
        139 => k(Key::F9),
        140 => k(Key::F10),
        141 => k(Key::F11),
        142 => k(Key::F12),
        _ => None,
    }
}
