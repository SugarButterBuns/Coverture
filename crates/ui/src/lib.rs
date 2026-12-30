//! Coverture's interface layer: a small immediate-mode toolkit in plain Rust.
//!
//! A [`Window`] has one view function. Whenever something changed ([`mark_dirty`]) or an
//! animation runs, the host asks the window for a new [`Scene`]: the view function runs from
//! top to bottom against [`Ui`], which records what to draw and which areas react to touch.
//! A renderer ([`render`]) then draws the scene. There is no widget tree to keep in step with
//! the state: the state is the only truth, and a frame is a pure function of it.
//!
//! - [`types`]: rectangles, colours, strings, images. [`model`]: list data.
//! - [`runtime`]: the platform, clock, timers and cross-thread calls.
//! - [`text`]: shaping and measuring. [`edit`]: text fields and the on-screen keyboard.
//! - [`damage`]: which parts of the window a frame changes.
//! - [`ui`]: what view functions use. [`window`]: touch, mouse and keyboard handling.

pub mod anim;
pub mod damage;
#[cfg(feature = "desktop")]
pub mod desktop;
pub mod edit;
pub mod icon;
pub mod model;
pub mod render;
pub mod runtime;
pub mod scene;
pub mod text;
pub mod types;
pub mod ui;
pub mod window;

pub use anim::{Ease, Scroll};
pub use icon::{Icon, IconPath};
pub use model::{Model, ModelNotify, ModelRc, VecModel};
pub use runtime::{
    EventLoopError, EventLoopProxy, Platform, PlatformError, Timer, TimerMode, duration_until_next_timer,
    invoke_from_event_loop, mark_dirty, now, set_platform, update_timers,
};
pub use scene::{Cmd, PathData, Scene};
pub use text::{Align, Family, TextStyle};
pub use types::{Color, Image, Insets, PhysicalSize, Point, Radii, Rect, SharedString, Size};
pub use ui::{Axis, DragEvent, DragPhase, Id, Ui};
pub use edit::FieldSpec;
pub use window::{
    ImeRequest, ImeState, Key, Modifiers, PointerKind, TouchPhase, WeakWindow, Window, WindowAdapter, WindowEvent,
};
