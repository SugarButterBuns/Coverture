//! `coverture-screenshots`: renders the UI to PNG files using a headless platform
//! (software renderer), for visual review.
//!
//! Usage: `coverture-screenshots [OUT_DIR] [--only <substring>] [--real]`
//! Default OUT_DIR: `./target/ui-screenshots`.
//!
//! * default: the mock library (every screen, sheet and dialog in several configurations);
//! * `--real`: the real core (`AppRuntime` + `DesktopPlatform`) on a generated test library,
//!   driven through the binding layer (`coverture::ui::MainUi`): scan, browse, play, panel,
//!   queue, search, menus, playlists, settings (theme / accent / locale), lockscreen.
//!
//! Desktop only (the Android build compiles an empty binary).

#[cfg(not(target_os = "android"))]
#[path = "shots/mock.rs"]
mod mock;
#[cfg(not(target_os = "android"))]
#[path = "shots/real.rs"]
mod real;

fn main() {
    #[cfg(not(target_os = "android"))]
    mock::real_main();
}
