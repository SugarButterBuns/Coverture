# Coverture 2.0

Coverture 2.0 is a complete rewrite of the app in **Rust**. It keeps everything Coverture 1.0 does,
including the full-artwork lockscreen player, and installs as a normal update over 1.0.

> This is a large rewrite, so this first release is marked as a **pre-release**. If something
> doesn't work the way it did in 1.0, please [open an issue](https://github.com/SugarButterBuns/Coverture/issues).

## Updating from 1.0

- Install the new APK **over** Coverture 1.0. **Don't uninstall 1.0 first**: uninstalling deletes
  your settings, playlists and queue.
- On first launch, 2.0 brings over your 1.0 settings, playlists and last queue. Home-screen
  widgets, launcher shortcuts and Tasker actions keep working.
- Same app ID and signing key as 1.0, so Android accepts it as an update.

## What's changed

- **Rewritten in Rust.** The screens, music library, audio engine, notification, widgets,
  Android Auto support and lockscreen player are all new code, written to behave like 1.0.
- **New audio engine.** Music is decoded in Rust, with Android's own decoders as a fallback for
  anything the built-in decoders don't handle. Gapless playback and ReplayGain are kept.
- **Tested for battery and memory use.** On a Pixel 10a, playing with the screen off uses about 6%
  of one processor core, and a 25-minute test showed no memory leaks.
- **Follows Android's accessibility settings**: text follows the system font size (up to 200%),
  and "Remove animations" stops the app's animations.
- When paused, a long song title scrolls three times and then stops, to save power.

## Downloads

| File | For |
|---|---|
| `Coverture_2.0.0_arm64-v8a.apk` | Almost every phone from the last several years (pick this if unsure) |
| `Coverture_2.0.0_armeabi-v7a.apk` | Older 32-bit phones |
| `Coverture_2.0.0_x86_64.apk` / `_x86.apk` | Emulators and some tablets |
| `Coverture_2.0.0_universal.apk` | Any device, but much larger (33 MB) |

The downloads are a little bigger than 1.0's (8.3 MB instead of 6.4 MB for arm64-v8a), because
the app is now compiled code for each type of processor.

Requires Android 7.0 or later. Tested on Android 7 to 17 emulators and on a Pixel 10a running
Android 17.

## Source code

Coverture is free software under the GPL-3.0, like Auxio, which it's based on. The source code
for this release is on the [`rust-2.0` branch](https://github.com/SugarButterBuns/Coverture/tree/rust-2.0).
Thanks to Alexander Capehart (OxygenCobalt) for [Auxio](https://github.com/OxygenCobalt/Auxio).
