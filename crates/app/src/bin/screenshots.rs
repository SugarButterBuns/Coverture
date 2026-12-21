//! `coverture-screenshots`: renders the UI to PNG files using a headless Slint platform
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
    // Debug builds of the generated UI use deep stacks: run on a thread with a big one.
    #[cfg(not(target_os = "android"))]
    std::thread::Builder::new().stack_size(256 << 20).spawn(mock::real_main).unwrap().join().unwrap();
}
