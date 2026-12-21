//! Coverture app logic shared by every front end (port of the original app layer).
//!
//! - [`settings`]: typed settings with the original keys, persisted to a plain file, imported
//!   once from the original SharedPreferences XML.
//! - [`runtime::AppRuntime`]: owns settings, the music repository, the playback manager and the
//!   image service; talks to the OS through the [`platform::Platform`] trait.
//! - [`vm`]: UI-toolkit agnostic view models for every screen and dialog.
//! - [`text`]: localizable text as original string resource keys.

pub mod desktop;
pub mod format;
pub mod image;
pub mod legacy_queue;
pub mod model;
pub mod music;
pub mod platform;
pub mod player;
pub mod runtime;
pub mod settings;
pub mod sort;
pub mod text;
pub mod util;
pub mod vm;
