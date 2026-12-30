//! The `build` pipeline: native libraries, DEX, resources, packaging, signing.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{ensure, Context, Result};

use crate::sdk::Sdk;
use crate::sign;
use crate::zip::{self, Store};

pub const APPLICATION_ID: &str = "io.github.sugarbutterbuns.coverture";
/// The workspace's version.
pub const VERSION_NAME: &str = env!("CARGO_PKG_VERSION");
/// Has to grow with every release, or Android refuses the update.
pub const VERSION_CODE: u32 = 210;
pub const MIN_SDK: u32 = 24;
pub const TARGET_SDK: u32 = 36;
/// `.so` alignment inside the APK: 16 KiB, so libraries can be mmapped on
/// 16 KiB-page devices (Android 15+) as well as 4 KiB ones.
pub const SO_ALIGNMENT: u32 = 16384;

/// Native libraries to package, per ABI.
pub type Libs = Vec<(Abi, Vec<u8>)>;

/// An Android ABI and its toolchain names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Abi {
    pub name: &'static str,
    pub rust_triple: &'static str,
    pub clang_triple: &'static str,
}

pub const ABIS: [Abi; 4] = [
    Abi { name: "arm64-v8a", rust_triple: "aarch64-linux-android", clang_triple: "aarch64-linux-android" },
    Abi { name: "armeabi-v7a", rust_triple: "armv7-linux-androideabi", clang_triple: "armv7a-linux-androideabi" },
    Abi { name: "x86_64", rust_triple: "x86_64-linux-android", clang_triple: "x86_64-linux-android" },
    Abi { name: "x86", rust_triple: "i686-linux-android", clang_triple: "i686-linux-android" },
];

pub fn abi(name: &str) -> Result<Abi> {
    ABIS.iter()
        .copied()
        .find(|a| a.name == name || a.rust_triple == name)
        .with_context(|| format!("unknown ABI `{name}` (expected one of arm64-v8a, armeabi-v7a, x86_64, x86)"))
}

#[derive(Debug, Clone)]
pub struct Options {
    pub release: bool,
    pub abis: Vec<Abi>,
    pub universal: bool,
    pub crate_name: String,
    pub out: PathBuf,
    pub version_name: String,
    pub version_code: u32,
    /// Skip `cargo build` and reuse the last built libraries.
    pub skip_native: bool,
    /// Keep function names in release libraries, to read native heap dumps and crash traces.
    pub keep_symbols: bool,
}

pub fn workspace_root() -> PathBuf {
    let p = Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..");
    p.canonicalize().map(strip_verbatim).unwrap_or(p)
}

/// Removes Windows' `\\?\` prefix, which some tools (cmd.exe) can't handle.
pub fn strip_verbatim(p: PathBuf) -> PathBuf {
    let s = p.to_string_lossy();
    match s.strip_prefix(r"\\?\") {
        Some(rest) if !rest.starts_with("UNC") => PathBuf::from(rest),
        _ => p,
    }
}

/// `--remap-path-prefix` flags that replace the build machine's folders with neutral names in
/// everything the compiler embeds (mainly panic locations: `file!()` paths of every crate), so the
/// library doesn't carry the builder's user name and folder layout.
///
/// rustc applies the last mapping that matches, so the most specific folders come last.
fn remap_flags(workspace: &Path) -> Vec<String> {
    let mut maps: Vec<(PathBuf, &str)> = vec![(workspace.to_path_buf(), "coverture")];
    let cargo_home = std::env::var_os("CARGO_HOME").map(PathBuf::from).or_else(|| std::env::home_dir().map(|h| h.join(".cargo")));
    if let Some(home) = cargo_home {
        maps.push((home, "cargo"));
    }
    if let Some(target) = std::env::var_os("CARGO_TARGET_DIR") {
        maps.push((PathBuf::from(target), "target"));
    }
    maps.into_iter()
        .map(|(from, to)| format!("--remap-path-prefix={}={to}", from.display()))
        .collect()
}

/// Builds the cdylib for `abi`; returns the path of the `.so`.
pub fn build_native(sdk: &Sdk, abi: Abi, opts: &Options, workspace: &Path) -> Result<PathBuf> {
    let triple_env = abi.rust_triple.to_uppercase().replace('-', "_");
    let wrapper = if cfg!(windows) {
        format!("{}{MIN_SDK}-clang.cmd", abi.clang_triple)
    } else {
        format!("{}{MIN_SDK}-clang", abi.clang_triple)
    };
    let linker = sdk.llvm_bin()?.join(wrapper);
    ensure!(linker.is_file(), "NDK linker wrapper {} not found", linker.display());
    // Flags the caller set themselves come first, so ours (later) win where they conflict.
    let mut rustflags: Vec<String> = Vec::new();
    if let Ok(extra) = std::env::var("CARGO_ENCODED_RUSTFLAGS") {
        rustflags.extend(extra.split('\x1f').filter(|f| !f.is_empty()).map(String::from));
    } else if let Ok(extra) = std::env::var("RUSTFLAGS").or_else(|_| std::env::var(format!("CARGO_TARGET_{triple_env}_RUSTFLAGS"))) {
        rustflags.extend(extra.split_whitespace().map(String::from));
    }
    rustflags.push(format!("-Clink-arg=-Wl,-z,max-page-size={SO_ALIGNMENT}"));
    // Packed (APS2) relocations, which bionic loads since API 23 (minSdk is 24): the library's
    // 56k relative relocations take 130 KB instead of 1.4 MB as plain 24-byte RELA entries.
    rustflags.push("-Clink-arg=-Wl,--pack-dyn-relocs=android".into());
    rustflags.extend(remap_flags(workspace));

    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let mut cmd = Command::new(cargo);
    cmd.current_dir(workspace)
        // `cargo rustc --crate-type cdylib`: the crate also lists `rlib` (for the desktop tools),
        // and when rustc builds both from one compilation every `pub` item counts as exported,
        // so LTO must keep all public code even in the .so. Building only the cdylib lets LTO
        // drop what Android never calls (3 MB of arm64 code).
        .args(["rustc", "--target", abi.rust_triple, "-p", &opts.crate_name, "--lib", "--crate-type", "cdylib"])
        .arg("--message-format=json-render-diagnostics")
        .env(format!("CARGO_TARGET_{triple_env}_LINKER"), &linker)
        // The encoded form (flags separated by 0x1f) keeps paths with spaces in one piece; it
        // takes precedence over every other rustflags source. With `--target` it applies only to
        // the Android crates, not to build scripts and proc macros.
        .env("CARGO_ENCODED_RUSTFLAGS", rustflags.join("\x1f"))
        .env_remove("RUSTFLAGS")
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit());
    if opts.release {
        cmd.arg("--release");
        cmd.env("CARGO_PROFILE_RELEASE_STRIP", if opts.keep_symbols { "none" } else { "symbols" });
    }
    eprintln!("apkbuild: cargo rustc -p {} --target {} --crate-type cdylib{}", opts.crate_name, abi.rust_triple, if opts.release { " --release" } else { "" });
    let out = cmd.output().context("running cargo")?;
    ensure!(out.status.success(), "cargo build for {} failed", abi.name);
    let mut so = None;
    for line in String::from_utf8_lossy(&out.stdout).lines() {
        let Ok(v) = serde_json::from_str::<serde_json::Value>(line) else { continue };
        if v["reason"] != "compiler-artifact" {
            continue;
        }
        let kinds = v["target"]["kind"].as_array().cloned().unwrap_or_default();
        if !kinds.iter().any(|k| k == "cdylib") {
            continue;
        }
        for f in v["filenames"].as_array().cloned().unwrap_or_default() {
            if let Some(f) = f.as_str().filter(|f| f.ends_with(".so")) {
                so = Some(PathBuf::from(f));
            }
        }
    }
    so.with_context(|| format!("crate `{}` produced no cdylib (.so) — is its crate-type cdylib?", opts.crate_name))
}

/// What the resource linker writes for a variant.
pub struct Variant {
    pub application_id: String,
    pub version_name: String,
    pub version_code: u32,
    pub debug: bool,
}

/// Compiles and links resources + manifest (`crate::res`, in place of
/// `aapt2 compile` + `aapt2 link`); returns the APK entries it produces.
pub fn link_resources(sdk: &Sdk, android_dir: &Path, v: &Variant) -> Result<Vec<zip::Entry>> {
    let jar = std::fs::read(&sdk.android_jar).with_context(|| format!("reading {}", sdk.android_jar.display()))?;
    let framework = crate::res::Framework::load(&jar).context("reading the platform resources from android.jar")?;
    let manifest = std::fs::read_to_string(android_dir.join("AndroidManifest.xml")).context("reading android/AndroidManifest.xml")?;
    let manifest = manifest.replace("${applicationId}", &v.application_id);
    let res = android_dir.join("res");
    // Debug builds overlay res-debug (their own label and provider authority).
    let overlay = android_dir.join("res-debug");
    let mut dirs = vec![res.as_path()];
    if v.debug && overlay.is_dir() {
        dirs.push(overlay.as_path());
    }
    let options = crate::res::Options {
        package: &v.application_id,
        version_code: v.version_code,
        version_name: &v.version_name,
        min_sdk: MIN_SDK as u16,
        target_sdk: TARGET_SDK,
        debug: v.debug,
    };
    let entries = crate::res::link(&dirs, &manifest, &framework, &options).context("linking resources")?;
    Ok(entries.into_iter().map(|(name, data)| zip::Entry { name, data }).collect())
}

/// Writes an unsigned APK from the linked resources, DEX and libraries.
pub fn package(base: &[zip::Entry], dex: &[u8], libs: &[(Abi, Vec<u8>)]) -> Result<Vec<u8>> {
    let mut entries = base.to_vec();
    // Manifest first (conventional; some tools peek at the first entry).
    entries.sort_by_key(|e| match e.name.as_str() {
        "AndroidManifest.xml" => 0,
        "resources.arsc" => 2,
        _ => 3,
    });
    let mut w = zip::Writer::new();
    let mut wrote_dex = false;
    for e in &entries {
        if !wrote_dex && e.name != "AndroidManifest.xml" {
            w.add("classes.dex", dex, Store::Deflate)?;
            wrote_dex = true;
        }
        // resources.arsc must be stored and 4-byte aligned (required when
        // targeting API 30+), so it can be mmapped.
        let how = if e.name == "resources.arsc" { Store::Aligned(4) } else { Store::Deflate };
        w.add(&e.name, &e.data, how)?;
    }
    if !wrote_dex {
        w.add("classes.dex", dex, Store::Deflate)?;
    }
    for (abi, so) in libs {
        let name = format!("lib/{}/lib{}.so", abi.name, stubs::LIBRARY_NAME);
        // Deflated, with extractNativeLibs="true": the installer unpacks the library once.
        // Storing it uncompressed (loaded in place from the APK) would save that copy on the
        // phone, but the download would carry ~2.4x the bytes (24 MB instead of 10 MB for
        // arm64), and Coverture ships as APKs on GitHub with no store to compress them.
        w.add(&name, so, Store::Deflate)?;
    }
    Ok(w.finish()?.0)
}

/// Structural checks on a finished APK.
pub fn check_apk(apk: &[u8]) -> Result<()> {
    let verified = sign::v2::verify(apk)?;
    ensure!(!verified.cert_sha256.is_empty());
    for loc in zip::list(apk)? {
        if loc.name.ends_with(".so") {
            ensure!(loc.method == 8, "{} is not deflated (extractNativeLibs=\"true\")", loc.name);
        }
        if loc.name == "resources.arsc" {
            ensure!(loc.method == 0 && loc.data_offset % 4 == 0, "resources.arsc is not stored + aligned");
        }
        if loc.method == 0 && !loc.name.ends_with(".so") {
            ensure!(loc.data_offset % 4 == 0, "{} is stored but not 4-byte aligned", loc.name);
        }
    }
    Ok(())
}

pub fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// Runs the whole pipeline; returns the written APK paths.
pub fn build(opts: &Options) -> Result<Vec<PathBuf>> {
    let workspace = workspace_root();
    let sdk = Sdk::locate()?;
    let variant = Variant {
        application_id: if opts.release { APPLICATION_ID.to_string() } else { format!("{APPLICATION_ID}.debug") },
        version_name: if opts.release { opts.version_name.clone() } else { format!("{}-DEBUG", opts.version_name) },
        version_code: opts.version_code,
        debug: !opts.release,
    };
    let profile = if opts.release { "release" } else { "debug" };
    let out_dir = opts.out.join(profile);
    let work = opts.out.join("intermediates").join(profile);
    std::fs::create_dir_all(&out_dir)?;
    std::fs::create_dir_all(&work)?;

    // Signing key first: fail fast on a missing/wrong keystore.
    let key = if opts.release {
        let (k, path) = sign::release_key(&workspace)?;
        eprintln!("apkbuild: release key from {}", path.display());
        k
    } else {
        sign::debug_key(&opts.out)?
    };

    // Native libraries.
    let mut libs: Vec<(Abi, Vec<u8>)> = Vec::new();
    for &abi in &opts.abis {
        let so_copy = work.join(format!("lib{}-{}.so", stubs::LIBRARY_NAME, abi.name));
        if !opts.skip_native {
            let so = build_native(&sdk, abi, opts, &workspace)?;
            std::fs::copy(&so, &so_copy).with_context(|| format!("copying {}", so.display()))?;
        }
        let data = std::fs::read(&so_copy).with_context(|| format!("reading {} (build it first)", so_copy.display()))?;
        check_elf(&data, abi)?;
        libs.push((abi, data));
    }

    // DEX.
    let dex = dexgen::write_dex(&stubs::all_classes()).context("generating classes.dex")?;
    dexgen::verify::check(&dex).map_err(|e| anyhow::anyhow!("generated DEX failed self-check: {e}"))?;
    std::fs::write(work.join("classes.dex"), &dex)?;

    // Resources.
    let base = link_resources(&sdk, &workspace.join("android"), &variant)?;

    // Package + sign.
    // (file name suffix, libraries it contains)
    let mut outputs: Vec<(String, Libs)> = Vec::new();
    let per_abi = opts.abis.len() > 1 || !opts.universal;
    if per_abi {
        for (abi, so) in &libs {
            outputs.push((abi.name.to_string(), vec![(*abi, so.clone())]));
        }
    }
    if opts.universal && !libs.is_empty() {
        outputs.push(("universal".to_string(), libs.clone()));
    }
    let mut written = Vec::new();
    for (suffix, libs) in outputs {
        let unsigned = package(&base, &dex, &libs)?;
        let signed = sign::v2::sign(&unsigned, &key)?;
        check_apk(&signed)?;
        let path = out_dir.join(format!("Coverture_{}_{suffix}.apk", variant.version_name));
        std::fs::write(&path, &signed).with_context(|| format!("writing {}", path.display()))?;
        written.push(path);
    }
    let cert = sign::v2::verify(&std::fs::read(&written[0])?)?.cert_sha256[0].clone();
    eprintln!("apkbuild: signer certificate SHA-256 {}", hex(&cert));
    Ok(written)
}

/// Sanity-checks a built library: ELF, right machine, 16 KiB-aligned LOAD segments.
pub fn check_elf(so: &[u8], abi: Abi) -> Result<()> {
    ensure!(so.len() > 64 && &so[..4] == b"\x7fELF", "lib for {} is not an ELF file", abi.name);
    let is64 = so[4] == 2;
    let rd16 = |at: usize| u16::from_le_bytes([so[at], so[at + 1]]);
    let rd32 = |at: usize| u32::from_le_bytes(so[at..at + 4].try_into().unwrap());
    let rd64 = |at: usize| u64::from_le_bytes(so[at..at + 8].try_into().unwrap());
    let machine = rd16(18);
    let expect = match abi.name {
        "arm64-v8a" => 183,
        "armeabi-v7a" => 40,
        "x86_64" => 62,
        _ => 3,
    };
    ensure!(machine == expect, "lib for {} has ELF machine {machine}, expected {expect}", abi.name);
    let (phoff, phentsize, phnum) =
        if is64 { (rd64(32) as usize, rd16(54) as usize, rd16(56) as usize) } else { (rd32(28) as usize, rd16(42) as usize, rd16(44) as usize) };
    for i in 0..phnum {
        let ph = phoff + i * phentsize;
        if rd32(ph) != 1 {
            continue; // PT_LOAD only
        }
        let align = if is64 { rd64(ph + 48) } else { rd32(ph + 28) as u64 };
        ensure!(align >= SO_ALIGNMENT as u64, "lib for {}: LOAD segment aligned to {align}, need {SO_ALIGNMENT}", abi.name);
    }
    Ok(())
}
