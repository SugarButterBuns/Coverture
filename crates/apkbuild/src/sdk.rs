//! Locating the Android SDK's platform jar and the NDK (no build-tools are used).

use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};

pub const COMPILE_SDK: u32 = 36;
pub const NDK_VERSION: &str = "28.2.13676358";

/// Resolved tool locations.
#[derive(Debug, Clone)]
pub struct Sdk {
    pub android_jar: PathBuf,
    pub ndk: PathBuf,
}

/// Highest-sorting subdirectory of `dir` (by version components).
fn latest_dir(dir: &Path) -> Option<PathBuf> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(dir).ok()?.flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect();
    let key = |p: &PathBuf| -> Vec<u64> {
        p.file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("")
            .split(|c: char| !c.is_ascii_digit())
            .filter_map(|s| s.parse().ok())
            .collect()
    };
    v.sort_by_key(key);
    v.pop()
}

pub fn sdk_root() -> Result<PathBuf> {
    for var in ["ANDROID_HOME", "ANDROID_SDK_ROOT"] {
        if let Some(v) = std::env::var_os(var) {
            let p = PathBuf::from(v);
            if p.is_dir() {
                return Ok(p);
            }
        }
    }
    let mut guesses = Vec::new();
    if let Some(v) = std::env::var_os("LOCALAPPDATA") {
        guesses.push(PathBuf::from(v).join("Android").join("Sdk"));
    }
    if let Some(v) = std::env::var_os("HOME") {
        guesses.push(PathBuf::from(&v).join("Android").join("Sdk"));
        guesses.push(PathBuf::from(&v).join("Library").join("Android").join("sdk"));
    }
    guesses.into_iter().find(|p| p.is_dir()).context("Android SDK not found: set ANDROID_HOME")
}

impl Sdk {
    pub fn locate() -> Result<Sdk> {
        let root = sdk_root()?;
        let android_jar = root.join("platforms").join(format!("android-{COMPILE_SDK}")).join("android.jar");
        if !android_jar.is_file() {
            bail!("{} not found (install platform android-{COMPILE_SDK})", android_jar.display());
        }
        let ndk = ["ANDROID_NDK_HOME", "ANDROID_NDK_ROOT", "ANDROID_NDK"]
            .iter()
            .filter_map(std::env::var_os)
            .map(PathBuf::from)
            .find(|p| p.is_dir())
            .or_else(|| Some(root.join("ndk").join(NDK_VERSION)).filter(|p| p.is_dir()))
            .or_else(|| latest_dir(&root.join("ndk")))
            .or_else(|| Some(root.join("ndk-bundle")).filter(|p| p.is_dir()));
        let ndk = ndk.context("Android NDK not found: install it or set ANDROID_NDK_HOME")?;
        Ok(Sdk { android_jar, ndk })
    }

    /// The NDK's LLVM `bin` directory.
    pub fn llvm_bin(&self) -> Result<PathBuf> {
        let prebuilt = self.ndk.join("toolchains").join("llvm").join("prebuilt");
        let host = if cfg!(windows) {
            "windows-x86_64"
        } else if cfg!(target_os = "macos") {
            "darwin-x86_64"
        } else {
            "linux-x86_64"
        };
        let p = prebuilt.join(host).join("bin");
        if p.is_dir() { Ok(p) } else { bail!("NDK LLVM toolchain not found at {}", p.display()) }
    }
}
