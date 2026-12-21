# Coverture 2.0 (Rust)

Coverture is a fork of [Auxio](https://github.com/OxygenCobalt/Auxio), the simple, private local
music player by Alexander Capehart (OxygenCobalt), with one addition: a **full-artwork lockscreen
player**. Version 2.0 is a rewrite of Coverture 1.0 in **Rust**, keeping its features, settings,
playlists and widgets. It installs as an update over 1.0.

- The app's code is Rust; its screens are written in [Slint](https://slint.dev) and compiled into
  Rust. Android's resources (manifest, widget layouts, icons) are plain resource files.
- The few Java classes Android needs to start an app are generated from Rust at build time
  (`crates/dexgen`, `crates/stubs`); there is no hand-written Java, Kotlin or C/C++.
- The build needs no JDK and no Android build-tools: `crates/apkbuild` compiles the resources,
  writes the DEX, packages and signs the APKs in Rust.

See [ARCHITECTURE.md](ARCHITECTURE.md) for how the pieces fit together.

## Download

APKs are on the [Releases page](https://github.com/SugarButterBuns/Coverture/releases):

| File | For |
|---|---|
| `Coverture_<version>_arm64-v8a.apk` | Almost every phone from the last several years (pick this if unsure) |
| `Coverture_<version>_armeabi-v7a.apk` | Older 32-bit phones |
| `Coverture_<version>_x86_64.apk` / `_x86.apk` | Emulators and some tablets |
| `Coverture_<version>_universal.apk` | Any device, but much larger |

Requires Android 7.0 or later.

## Building

Needs Rust (stable) with the Android targets, the Android SDK platform `android-36` (only its
`android.jar` is read) and the NDK (its clang is used as the linker only).

```
rustup target add aarch64-linux-android armv7-linux-androideabi x86_64-linux-android i686-linux-android
cargo run -p apkbuild -- build                 # debug APKs, signed with a generated debug key
cargo run -p apkbuild -- build --release       # needs keystore.properties (see crates/apkbuild/src/sign)
cargo test --workspace --exclude coverture --exclude coverture-android --exclude android-demo --exclude system-demo
```

`cargo run` on its own starts the desktop development build.

## License

GPL-3.0-or-later, like Auxio. See [LICENSE](LICENSE). Bundled third-party code in `vendor/` keeps
its own license files.
