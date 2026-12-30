//! Coverture app crate: the interface ([`view`]), the binding layer
//! to the core view models, and the platform front ends. See ARCHITECTURE.md and
//! UI_CONTRACT.md.
//!
//! - [`AppWindow`] / [`LockscreenWindow`]: the two windows; their state groups (`Nav`,
//!   `HomeState`, `PlaybackState`, …) are the UI contract.
//! - [`ui`]: the binding layer ([`ui::MainUi`], [`ui::LockscreenUi`]).
//! - [`i18n`]: the gettext-backed core `Localizer` (same catalogs as the interface).
//! - [`support`]: theming, locale selection, RGBA images, formatting.
//! - [`mock`]: a fake library + controller implementing every callback (screenshots, demo).
//! - `android` (Android only): the `UiHost` hosting the windows in the system's activities.
//! - [`shell`] / [`testlib`] (desktop only): the desktop platform wrapper and app, and a
//!   generated test library.

#[allow(dead_code)]
pub mod generated {
    pub mod palettes;
    pub mod string_keys;
}
pub mod contract;
pub mod handle;
pub mod i18n;
pub mod mock;
pub mod support;
pub mod theme;
pub mod ui;
pub mod view;

pub use contract::*;
pub use handle::{AppWindow, ComponentHandle, LockscreenWindow};
pub use theme::{Palette, Theme};

#[cfg(target_os = "android")]
mod android;
#[cfg(not(target_os = "android"))]
pub mod headless;
#[cfg(not(target_os = "android"))]
pub mod shell;
#[cfg(not(target_os = "android"))]
pub mod testlib;

/// Desktop entry point (winit backend): the real app ([`shell::run_real`]), or with `--mock`
/// the UI on the mock library.
#[cfg(not(target_os = "android"))]
pub fn run_desktop() -> Result<(), Box<dyn std::error::Error>> {
    if std::env::args().any(|a| a == "--mock") {
        return Ok(run_mock()?);
    }
    shell::run_real()
}

/// The UI on the mock library (`coverture-desktop --mock`).
#[cfg(not(target_os = "android"))]
pub fn run_mock() -> Result<(), coverture_ui::PlatformError> {
    let songs = std::env::var("COVERTURE_MOCK_SONGS").ok().and_then(|v| v.parse().ok()).unwrap_or(1500);
    let ui = AppWindow::new()?;
    let app = mock::MockApp::new(&ui, songs);
    let args: Vec<String> = std::env::args().collect();
    let has = |f: &str| args.iter().any(|a| a == f);
    let value = |f: &str| args.iter().position(|a| a == f).and_then(|i| args.get(i + 1)).cloned();
    app.set_theme(|t| {
        if has("--dark") {
            t.mode = support::ThemeMode::Dark;
        }
        if has("--light") {
            t.mode = support::ThemeMode::Light;
        }
        t.black = has("--black");
        if let Some(a) = value("--accent").and_then(|v| v.parse().ok()) {
            t.accent = a;
        }
    });
    let locale = value("--locale").or_else(|| std::env::var("COVERTURE_LOCALE").ok()).unwrap_or_default();
    support::apply_locale(&ui, &locale);
    if has("--playing") {
        app.demo_playback(true);
    }
    if has("--lockscreen") {
        app.demo_playback(true);
        let lock = LockscreenWindow::new()?;
        app.fill_lockscreen(&lock);
        lock.show()?;
    }
    ui.run()
}
