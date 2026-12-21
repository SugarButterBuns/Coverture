# Coverture (Rust) — architecture and ground rules

Coverture 2.0 is a rewrite of Coverture 1.0 (Kotlin/Java/C++, a fork of Auxio
4.1.5) in **100% Rust**, keeping the original's features (screen reader support
is still missing). The 1.0 code, on the `stable-v4.1.5` branch, is the source of
truth for behaviour: when in doubt, read the Kotlin and do what it does.

## Ground rules (non-negotiable)

1. **No Java, Kotlin or C/C++ source anywhere**: not in this repo, and not in
   any dependency. Before adding a crate, check it has no `build.rs` that
   compiles C/C++ (`cc`, `cmake`) or Java (`android-build`, javac, d8). That
   rules out e.g. Slint's `backend-android-activity` (ships a Java helper and
   needs Skia), `rusqlite` (bundles SQLite C), `oboe`, `cpal` on Android,
   `ring` (C/asm) — prefer RustCrypto crates.
2. Allowed: calling the **Android framework through JNI** (`jni` crate) and the
   **NDK's C APIs** (libandroid, libmediandk, libEGL, libGLESv2/3, liblog,
   libjnigraphics) through Rust FFI (`ndk`, `ndk-sys`, `khronos-egl`, `glow`).
   Those are the OS, not our code.
3. Android still needs a handful of DEX classes so it can start our
   components. They are **generated from Rust** by `crates/dexgen` from specs
   in `crates/stubs`: every method is either `native` (implemented in Rust via
   JNI) or a tiny generated trampoline. No hand-written bytecode files, no
   Java.
4. Build tools allowed: cargo/rustc and the NDK's clang **as a linker only**.
   Resources and the manifest are compiled in Rust (`crates/apkbuild/src/res`,
   replacing `aapt2`), reading only `android.jar`'s resource table. **No JDK**
   at build time: no javac, d8, apksigner. APK signing is done in Rust.
5. Keep data compatible with the original app where it lives on disk or in
   the system: music UIDs (`Music.UID` string format), component class names,
   settings semantics, the applicationId and signing key. Coverture 2.0 must
   install as an update over Coverture 1.0.
   The first launch after the update reads 1.0's settings
   (`core/src/settings`), playlists (`musikr/src/playlist/legacy.rs`) and
   last queue (`core/src/legacy_queue.rs`); 1.0's files are never modified.

## Identity

| | |
|---|---|
| applicationId | `io.github.sugarbutterbuns.coverture` (debug: `.debug` suffix) |
| versionName / versionCode | `2.0.0` / `200` (must stay > 100) |
| minSdk / targetSdk | 24 / 36 (platform jar: SDK `platforms/android-36`) |
| ABIs | arm64-v8a, armeabi-v7a, x86_64, x86 (+ universal APK) |
| Native library | `libcoverture.so` (crate `crates/app`, cdylib) |
| Release key | `../Coverture Signing Key (backup 2026-11-26)/` (PKCS#12, path + passwords in `keystore.properties`; never print or commit the passwords) |

Component class names are kept from the original so home-screen widgets,
launcher shortcuts, Tasker configs and media-button routing survive the
update:

| Component | Class | Extends |
|---|---|---|
| Application | `org.oxycblt.auxio.Auxio` | `android.app.Application` |
| Main activity | `org.oxycblt.auxio.MainActivity` | `android.app.Activity` |
| Lockscreen player | `org.oxycblt.auxio.playback.lockscreen.LockscreenActivity` | `android.app.Activity` |
| Playback + browser service | `org.oxycblt.auxio.AuxioService` | `android.service.media.MediaBrowserService` |
| Cover provider | `org.oxycblt.auxio.image.CoverProvider` | `android.content.ContentProvider` |
| Media button receiver | `org.oxycblt.auxio.playback.service.MediaButtonReceiver` | `android.content.BroadcastReceiver` |
| Widget | `org.oxycblt.auxio.widgets.WidgetProvider` | `android.appwidget.AppWidgetProvider` |
| Tasker action | `org.oxycblt.auxio.tasker.ActivityConfigStartAction` | `android.app.Activity` |

Framework-only: there is no AndroidX, Material, Media3 or ExoPlayer. Use
`android.media.session.MediaSession`, `android.service.media.MediaBrowserService`,
`android.app.Notification.MediaStyle`, `android.widget.RemoteViews`, etc.

## Crates

```
crates/
  dexgen/    DEX file writer + class specs. Pure library, no Android deps.
  stubs/     The list of generated classes (ClassSpec values) + JNI naming helpers.
  apkbuild/  `cargo run -p apkbuild -- ...`: builds libcoverture.so per ABI,
             generates classes.dex, compiles res/manifest (Rust), packages,
             zip-aligns and signs (APK Signature Scheme v2, Rust) the APK.
  musikr/    Music library: file exploration (platform-abstracted), tag reading
             (lofty), tag interpretation, music graph (songs/albums/artists/
             genres), playlists + M3U, covers, scan cache. Port of ../original/musikr.
  playback/  Audio engine: decoding (symphonia; pluggable fallback decoder),
             platform-abstracted sink, gapless transitions, ReplayGain, queue,
             shuffle (BetterShuffleOrder), repeat, playback state manager,
             state persistence.
  core/      App logic shared by every front end: settings, home/detail/search
             list generation, sorting, selection, menus, playlist actions,
             view models exposed to the UI. Platform-independent.
  android/   Everything that talks to Android: JNI runtime, the Slint platform
             backend (EGL + femtovg on a SurfaceView, touch, keys, IME,
             insets), AudioTrack sink, MediaCodec fallback decoder, SAF /
             MediaStore file access, MediaSession + notification + foreground
             service, MediaBrowserService (Android Auto), widgets, lockscreen
             player, cover ContentProvider, Tasker, permissions.
  app/       `libcoverture.so` (cdylib) for Android and the `coverture-desktop`
             binary (Windows dev build using Slint's winit backend), and the
             .slint UI.
android/     AndroidManifest.xml + res/ (icons, widget layouts as framework
             RemoteViews XML, themes, strings for the system-visible labels).
vendor/      Patched copies of crates.io crates, wired in with [patch.crates-io]
             (parley_engine: no CJK word dictionary; see its COVERTURE-PATCH.md).
```

Dependency direction: `app -> core -> {musikr, playback}`; `app -> android ->
{core, musikr, playback}` (android only on `target_os = "android"`);
`apkbuild -> {dexgen, stubs}`; `stubs -> dexgen`. `musikr` and `playback` do
not depend on each other or on Android: platform specifics go through traits
that `android` implements (and that have std/desktop implementations for tests).

## Threading on Android

- The Java main thread is the UI thread. The Slint event loop is driven on it
  (Choreographer frame callbacks + a main-thread `Handler` for
  `invoke_from_event_loop`), so there is no separate native UI thread and
  several activities (main app, lockscreen player) can each own a Slint window.
- Playback runs on its own Rust threads (decoder/sink thread) and outlives
  activities; it is owned by a process-global runtime started from
  `Auxio.onCreate` (the Application stub loads `libcoverture.so` in its static
  initializer). The service only keeps the process foregrounded and hosts the
  MediaSession / browser.
- JNI: cache the `JavaVM` globally; attach Rust threads only when they must call
  Java; keep global refs for long-lived objects.

## Generated classes (`crates/stubs`)

Each `ClassSpec` names its superclass/interfaces, fields, constructors and
methods. Method kinds:
- `Native`: declared `native`; the Rust symbol is
  `Java_<mangled class>_<mangled method>` (standard JNI short name).
- `SuperThenNative { native_name }`: generated body calls `super.method(args)`
  then the native method `native_name(args)` (for lifecycle methods whose
  framework contract requires calling super).
Generic helpers (e.g. a `NativeHandler` that implements
`java.lang.reflect.InvocationHandler` for `java.lang.reflect.Proxy`-based
listeners, a `BroadcastReceiver`, `MediaSession.Callback`, `SurfaceView` /
`InputConnection` subclasses) carry a `long nativeHandle` field set from the
constructor so Rust can route callbacks to the right object.

## Development

- Desktop (fast iteration, tests): `cargo test -p <crate>`, `cargo run` (desktop app).
  Use your own `CARGO_TARGET_DIR` if another build is running concurrently.
- Android: `cargo run -p apkbuild -- build [--release] [--abi arm64-v8a]`,
  then install on the `Medium_Phone_API_37.0` emulator (x86_64) with adb from
  `%LOCALAPPDATA%/Android/Sdk/platform-tools`.
- Release size: the release profile is tuned for size (`opt-level = "s"`, fat
  LTO, one codegen unit). apkbuild builds the app with `cargo rustc
  --crate-type cdylib` (the `rlib` type would make every `pub` item an export
  LTO must keep), links with packed relocations, and deflates the .so in the
  APK (`extractNativeLibs="true"`). Translations are stored deflated.
- Machine paths: apkbuild passes `--remap-path-prefix` (workspace → `coverture`, Cargo home →
  `cargo`) through `CARGO_ENCODED_RUSTFLAGS`, so panic locations in the .so don't carry the
  builder's user name and folders. Don't switch to the space-separated `RUSTFLAGS` forms: the
  workspace path may contain spaces.
- SDK: `%LOCALAPPDATA%/Android/Sdk` (platform android-36 for its `android.jar`; no build-tools,
  NDK 28.2.13676358). Rust targets for all four ABIs are installed.
