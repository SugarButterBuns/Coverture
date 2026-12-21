//! `coverture-desktop`: the app on the desktop (winit) with the real core.
//!
//! `coverture-desktop [MUSIC_DIR] [--data DIR] [--locale TAG] [--dark|--light]`: scans
//! `MUSIC_DIR` (else the saved locations, else `~/Music`), plays through WASAPI when an output
//! device exists (else a silent sink).
//!
//! `coverture-desktop --mock [--dark] [--light] [--black] [--accent <0..16>] [--locale <tag>]
//! [--playing] [--lockscreen]`: the UI on the mock library (env `COVERTURE_MOCK_SONGS=<n>`).

fn main() -> Result<(), Box<dyn std::error::Error>> {
    // Runs on the main thread (winit); the binary is linked with a large stack for debug builds.
    #[cfg(not(target_os = "android"))]
    coverture::run_desktop()?;
    Ok(())
}
