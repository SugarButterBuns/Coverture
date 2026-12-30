//! `apkbuild`: builds the Coverture APKs with no JDK.
//!
//! ```text
//! cargo run -p apkbuild -- build [--release] [--abi <abi>]... [--universal] [--crate <pkg>] [--out <dir>]
//!                                [--version-name <v>] [--version-code <n>] [--skip-native] [--keep-symbols]
//! cargo run -p apkbuild -- dex [--out <file>]          write classes.dex
//! cargo run -p apkbuild -- jni-symbols [--rust]        list native methods Rust must export
//! cargo run -p apkbuild -- resources [--debug] [--out <zip>]  link only the resources (unsigned zip)
//! cargo run -p apkbuild -- resources [--debug] [--out <zip>]  link only the resources (unsigned zip)
//! cargo run -p apkbuild -- check-stubs                 check the stub specs against android.jar
//! cargo run -p apkbuild -- verify <apk>...             verify v2 signatures + alignment
//! ```
//!
//! Pipeline of `build` (see `build.rs`):
//! 1. `cargo build --target <triple> -p <crate> --lib` per ABI, with the NDK's
//!    `<triple>24-clang` as linker only and `-z max-page-size=16384`;
//!    stripped in release;
//! 2. `classes.dex` from `stubs::all_classes()` (dexgen);
//! 3. `android/` resources + manifest compiled and linked in Rust (`res`), against
//!    the platform resources in `android-36`'s `android.jar`;
//! 4. our own zip writer: `resources.arsc` stored + 4-aligned, `.so` stored +
//!    16 KiB-aligned, everything else deflated;
//! 5. APK Signature Scheme v2 (RSA PKCS#1 v1.5 / SHA-256) in Rust: the cached
//!    debug key, or the release PKCS#12 keystore from `keystore.properties`.
//!
//! Outputs: `<out>/<debug|release>/Coverture_<versionName>_<abi>.apk` and
//! `..._universal.apk` (default `<out>` = `<workspace>/out`).

mod build;
mod classcheck;
mod der;
mod res;
mod sdk;
mod sign;
mod zip;

use std::path::PathBuf;

use anyhow::{bail, Context, Result};

const USAGE: &str = "usage:
  apkbuild build [--release] [--abi <abi>]... [--universal] [--crate <pkg>] [--out <dir>]
                 [--version-name <v>] [--version-code <n>] [--skip-native] [--keep-symbols]
      ABIs: arm64-v8a, armeabi-v7a, x86_64, x86. Without --abi: all four + universal.
      --crate: the cdylib package to package as libcoverture.so (default: coverture).
      Release signing reads keystore.properties ($COVERTURE_KEYSTORE_PROPERTIES overrides).
  apkbuild dex [--out <file>]
  apkbuild jni-symbols [--rust]
  apkbuild check-stubs
  apkbuild verify <apk>...";

fn main() {
    if let Err(e) = real_main() {
        eprintln!("apkbuild: error: {e:#}");
        std::process::exit(1);
    }
}

fn real_main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(cmd) = args.first() else {
        println!("{USAGE}");
        return Ok(());
    };
    let rest = &args[1..];
    match cmd.as_str() {
        "build" => cmd_build(rest),
        "dex" => {
            let out = flag_value(rest, "--out")?.map(PathBuf::from).unwrap_or_else(|| PathBuf::from("classes.dex"));
            let dex = dexgen::write_dex(&stubs::all_classes())?;
            dexgen::verify::check(&dex).map_err(|e| anyhow::anyhow!(e))?;
            std::fs::write(&out, &dex)?;
            println!("wrote {} ({} bytes, {} classes)", out.display(), dex.len(), stubs::all_classes().len());
            Ok(())
        }
        "jni-symbols" => {
            let rust = rest.iter().any(|a| a == "--rust");
            for s in stubs::native_symbols() {
                if rust {
                    println!("// {}.{}{}\n{}", s.class, s.method, s.descriptor, s.rust_signature);
                } else {
                    println!("{}\t{}{}{}", s.symbol, s.method, s.descriptor, if s.is_static { "\tstatic" } else { "" });
                }
            }
            Ok(())
        }
        "resources" => {
            let debug = rest.iter().any(|a| a == "--debug");
            let out = flag_value(rest, "--out")?.map(PathBuf::from).unwrap_or_else(|| PathBuf::from("resources.zip"));
            let sdk = sdk::Sdk::locate()?;
            let v = build::Variant {
                application_id: if debug { format!("{}.debug", build::APPLICATION_ID) } else { build::APPLICATION_ID.to_string() },
                version_name: if debug { format!("{}-DEBUG", build::VERSION_NAME) } else { build::VERSION_NAME.into() },
                version_code: build::VERSION_CODE,
                debug,
            };
            let entries = build::link_resources(&sdk, &build::workspace_root().join("android"), &v)?;
            let mut w = zip::Writer::new();
            for e in &entries {
                w.add(&e.name, &e.data, zip::Store::Deflate)?;
            }
            std::fs::write(&out, w.finish()?.0)?;
            println!("wrote {} ({} entries)", out.display(), entries.len());
            Ok(())
        }
        "check-stubs" => {
            let sdk = sdk::Sdk::locate()?;
            let mut jar = classcheck::Jar::open(&sdk.android_jar)?;
            let problems = classcheck::check(&mut jar, &stubs::all_classes())?;
            if problems.is_empty() {
                println!("all {} stub classes match {}", stubs::all_classes().len(), sdk.android_jar.display());
                Ok(())
            } else {
                for p in &problems {
                    println!("{p}");
                }
                bail!("{} problem(s)", problems.len())
            }
        }
        "verify" => {
            ensure_nonempty(rest)?;
            for path in rest {
                let apk = std::fs::read(path).with_context(|| format!("reading {path}"))?;
                build::check_apk(&apk).with_context(|| path.clone())?;
                let v = sign::v2::verify(&apk)?;
                println!("{path}: v2 OK, signer cert SHA-256 {}", build::hex(&v.cert_sha256[0]));
            }
            Ok(())
        }
        "-h" | "--help" | "help" => {
            println!("{USAGE}");
            Ok(())
        }
        other => bail!("unknown command `{other}`\n{USAGE}"),
    }
}

fn ensure_nonempty(rest: &[String]) -> Result<()> {
    if rest.is_empty() {
        bail!("no files given\n{USAGE}");
    }
    Ok(())
}

fn flag_value(args: &[String], flag: &str) -> Result<Option<String>> {
    match args.iter().position(|a| a == flag) {
        None => Ok(None),
        Some(i) => Ok(Some(args.get(i + 1).with_context(|| format!("{flag} needs a value"))?.clone())),
    }
}

fn cmd_build(args: &[String]) -> Result<()> {
    let mut opts = build::Options {
        release: false,
        abis: Vec::new(),
        universal: false,
        crate_name: "coverture".into(),
        out: build::workspace_root().join("out"),
        version_name: build::VERSION_NAME.into(),
        version_code: build::VERSION_CODE,
        skip_native: false,
        keep_symbols: false,
    };
    let mut it = args.iter();
    while let Some(a) = it.next() {
        let mut value = || it.next().cloned().with_context(|| format!("{a} needs a value"));
        match a.as_str() {
            "--release" => opts.release = true,
            "--debug" => opts.release = false,
            "--universal" => opts.universal = true,
            "--skip-native" => opts.skip_native = true,
            "--keep-symbols" => opts.keep_symbols = true,
            "--abi" => {
                let abi = build::abi(&value()?)?;
                if !opts.abis.contains(&abi) {
                    opts.abis.push(abi);
                }
            }
            "--crate" => opts.crate_name = value()?,
            "--out" => opts.out = std::path::absolute(value()?)?,
            "--version-name" => opts.version_name = value()?,
            "--version-code" => opts.version_code = value()?.parse().context("--version-code must be a number")?,
            other => bail!("unknown option `{other}`\n{USAGE}"),
        }
    }
    if opts.abis.is_empty() {
        opts.abis = build::ABIS.to_vec();
        opts.universal = true;
    }
    for path in build::build(&opts)? {
        println!("{}", path.display());
    }
    Ok(())
}
