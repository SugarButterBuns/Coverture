<p align="center"><img src="docs/screenshots/icon.png" width="150"></p>
<h1 align="center"><b>Coverture</b></h1>
<h4 align="center">Auxio, with your album art on the lock screen. Now written in Rust.</h4>
<p align="center">
    <a href="https://github.com/SugarButterBuns/Coverture/releases/latest">
        <img alt="Latest release" src="https://img.shields.io/github/v/release/SugarButterBuns/Coverture?label=release&color=64B5F6&style=flat">
    </a>
    <a href="https://www.gnu.org/licenses/gpl-3.0">
        <img alt="License" src="https://img.shields.io/badge/license-GPL%20v3-2B6DBE.svg?style=flat">
    </a>
    <img alt="Minimum SDK Version" src="https://img.shields.io/badge/API-24%2B-1450A8?style=flat">
</p>
<h4 align="center"><a href="https://github.com/SugarButterBuns/Coverture/releases/latest">Download</a> | <a href="https://github.com/OxygenCobalt/Auxio">Original Auxio</a> | <a href="https://github.com/sponsors/OxygenCobalt">Support Auxio's developer</a></h4>

## About

Coverture is a fork of [**Auxio**](https://github.com/OxygenCobalt/Auxio), the simple, fast, private local music player by [Alexander Capehart (OxygenCobalt)](https://github.com/OxygenCobalt). It keeps Auxio's player and adds one thing Android doesn't do on its own: **a full-artwork lockscreen player**, so your album art is shown whole instead of cropped and dimmed behind the standard media controls.

Since **version 2.0**, Coverture is written entirely in [Rust](https://www.rust-lang.org). It keeps 1.0's features and installs as an update over it. See [the 2.0 release notes](RELEASE_NOTES_2.0.md) for why, and for the upsides and downsides, and [the 2.1 release notes](RELEASE_NOTES_2.1.md) for what's new. The Kotlin code of Coverture 1.0 is on the [`stable-v4.1.5`](https://github.com/SugarButterBuns/Coverture/tree/stable-v4.1.5) branch.

Coverture installs alongside Auxio (it has its own app ID), so you can keep both.

## Coverture vs Auxio

<table>
  <tr>
    <th align="center">Auxio: Android's standard lock screen card</th>
    <th align="center">Coverture: lockscreen player</th>
  </tr>
  <tr>
    <td align="center" valign="top"><img src="docs/screenshots/lockscreen-auxio.webp" width="300"><br><sub>Cover cropped to the card's shape and dimmed behind the controls. Drawn by Android, so no app can change it.</sub></td>
    <td align="center" valign="top"><img src="docs/screenshots/lockscreen-coverture.webp" width="300"><br><sub>The whole cover, uncropped, on a blurred backdrop of the art, with controls in a frosted card.</sub></td>
  </tr>
</table>

| | Auxio | Coverture |
|---|---|---|
| Lock screen | Android's media card (cropped, dimmed cover) | Full-artwork player over the lock screen |
| Unlocking | Normal lock screen | Swipe up (or the home gesture) goes straight to your PIN, pattern or fingerprint; the player closes once you're in |
| Written in | Kotlin, Java and C++ | Rust (since 2.0) |
| Languages | All of Auxio's translations | Same; extra library-only languages are left out to save space |
| Screen readers (TalkBack) | ✔ | Not yet since 2.0 ([details](RELEASE_NOTES_2.0.md#the-downsides)) |
| Library, playback, ReplayGain, playlists, widgets, Android Auto, privacy | ✔ | ✔ Same as Auxio 4.1.5 |

### The lockscreen player

- Full, uncropped album cover, a blurred backdrop of the art, and a compact time and date line.
- Song, artist, seek bar and previous / play-pause / next controls in a frosted card; long titles scroll.
- Appears when you wake your locked phone while music is playing, and stays out of the way when it isn't.
- Never unlocks anything itself: it hands you to Android's own unlock prompt, and closes as soon as you unlock.
- Turn it on in **Settings → Personalize → Lockscreen player**. On Android 14+, allow Coverture to show full-screen notifications when asked; that's how it opens over the lock screen (the same mechanism alarm apps use). The notification is silent and disappears immediately.

<p align="center">
    <img src="docs/screenshots/home.webp" width="250">
</p>

## Download

Get the latest APKs from the [Releases page](https://github.com/SugarButterBuns/Coverture/releases/latest):

| File | For |
|---|---|
| `Coverture_<version>_arm64-v8a.apk` | Almost every phone from the last several years (pick this if unsure) |
| `Coverture_<version>_armeabi-v7a.apk` | Older 32-bit phones |
| `Coverture_<version>_x86_64.apk` / `_x86.apk` | Emulators and some tablets |
| `Coverture_<version>_universal.apk` | Any device, but much larger |

Requires Android 7.0 or later. Updating: install the new APK over the version you have; don't uninstall it first, or you lose your settings, playlists and queue.

## Features (from Auxio)

- Support for disc numbers, multiple artists, release types, precise/original dates, sort tags, and more
- Advanced artist system that unifies artists and album artists
- SD Card-aware folder management
- Reliable playlisting (with M3U import and export), playback state persistence, automatic gapless playback
- Full ReplayGain support
- External equalizer support, Android Auto support, headset autoplay
- Stylish widgets that adapt to their size
- Follows Android's font size and "Remove animations" settings
- Completely private and offline

## Permissions

- Storage (`READ_MEDIA_AUDIO`, `READ_EXTERNAL_STORAGE`) to read and play your music files
- Services (`FOREGROUND_SERVICE`, `WAKE_LOCK`) to keep the music playing in the background
- Notifications (`POST_NOTIFICATIONS`) for playback and music loading, and to open the lockscreen player
- Full-screen notifications (`USE_FULL_SCREEN_INTENT`) to show the lockscreen player over the lock screen (only used when the lockscreen player is turned on)

## How it's built

- The app is written entirely in Rust, screens included: they are drawn by its own small interface layer (`crates/ui`). Android's resources (manifest, widget layouts, icons) are plain resource files.
- The few Java classes Android needs to start an app are generated from Rust at build time (`crates/dexgen`, `crates/stubs`); there is no hand-written Java, Kotlin or C/C++.
- The build needs no JDK and no Android build-tools: `crates/apkbuild` compiles the resources, writes the DEX, packages and signs the APKs in Rust.

See [ARCHITECTURE.md](ARCHITECTURE.md) for how the pieces fit together.

## Building

Needs Rust (stable) with the Android targets, the Android SDK platform `android-36` (only its `android.jar` is read) and the NDK 28.2.13676358 (its clang is used as the linker only).

```
rustup target add aarch64-linux-android armv7-linux-androideabi x86_64-linux-android i686-linux-android
cargo run -p apkbuild -- build                 # debug APKs, signed with a generated debug key
cargo run -p apkbuild -- build --release       # release APKs, in out/release/
```

Release builds are signed with the key described in a local, git-ignored `keystore.properties` (`storeFile`, `storePassword`, `keyAlias`, `keyPassword`). `cargo run` on its own starts the desktop development build.

## Credits

Coverture exists because of [Auxio](https://github.com/OxygenCobalt/Auxio) by [Alexander Capehart](https://github.com/OxygenCobalt) and its contributors and translators. If you enjoy the player, please consider [supporting Auxio's developer](https://github.com/sponsors/OxygenCobalt).

Bugs in the lockscreen player or anything Coverture-specific belong here, not in Auxio's issue tracker.

## License

[![GNU GPLv3 Image](https://www.gnu.org/graphics/gplv3-127x51.png)](http://www.gnu.org/licenses/gpl-3.0.en.html)

Coverture, like Auxio, is Free Software: you can use, study, share and improve it at your will. Specifically, you can redistribute and/or modify it under the terms of the [GNU General Public License](https://www.gnu.org/licenses/gpl.html) as published by the Free Software Foundation, either version 3 of the License, or (at your option) any later version.

Coverture is based on Auxio, Copyright (C) Alexander Capehart and contributors. Bundled third-party code in `vendor/` keeps its own license files.
