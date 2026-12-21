# Coverture 2.0

Coverture 2.0 is a complete rewrite of the app in **Rust**. It keeps Coverture 1.0's features,
including the full-artwork lockscreen player, and installs as a normal update over 1.0.
**Screen reader users, please read [the downsides](#the-downsides) before updating**: TalkBack
can't read 2.0's screens yet.

> This is a large rewrite, so this first release is marked as a **pre-release**. If something
> doesn't work the way it did in 1.0, please [open an issue](https://github.com/SugarButterBuns/Coverture/issues).

## Updating from 1.0

- Install the new APK **over** Coverture 1.0. **Don't uninstall 1.0 first**: uninstalling deletes
  your settings, playlists and queue.
- On first launch, 2.0 brings over your 1.0 settings, playlists and last queue. Home-screen
  widgets, launcher shortcuts and Tasker actions keep working.
- Same app ID and signing key as 1.0, so Android accepts it as an update.

## Why Rust?

Coverture 1.0 was Auxio's Kotlin and Java code with the lockscreen player added on top, running on
the Java runtime built into Android and on large Google libraries (AndroidX, Media3/ExoPlayer).
2.0 is written in Rust: a language that compiles straight to the phone's own machine code and
whose compiler refuses to build code that misuses memory or shares data unsafely between threads.

### The upsides

- **Whole kinds of bugs can't be built in.** Crashes and security holes from using memory after
  it's freed, or from two threads changing the same data at once, are caught by the compiler
  before the app exists. The parts that talk to Android directly can't get these checks and are
  kept small and separate.
- **No garbage collector.** Memory is freed the moment it's no longer needed, instead of by a
  background clean-up that can pause the app. Memory use stayed flat through a 25-minute test.
- **Fewer moving parts.** No AndroidX, Media3 or ExoPlayer: the app talks to Android itself and
  plays audio with its own engine. Less outside code means less to go wrong and less to update.
- **Easier to test.** The music library, playback engine and app logic run on a computer too, so
  262 automated tests check them on every build, without a phone.
- **A simpler build.** Building the app needs only Rust and two pieces of Android's developer
  kit (its platform file and the NDK's linker); no Java tools at all.

### The downsides

- **Screen readers don't work in the app yet.** Coverture 2.0 draws its own screens, and the
  connection that lets TalkBack read them hasn't been built. Android's media notification and
  lock screen controls, and the home-screen widget, still work with TalkBack, but the app's own
  screens and the lockscreen player don't. If you rely on a screen reader, **stay on 1.0** for
  now, and please [open a feature request](https://github.com/SugarButterBuns/Coverture/issues)
  so we know it's needed.
- **Bigger downloads.** Compiled code is larger than Java code and needs a separate copy for each
  type of processor: the arm64-v8a APK is 8.3 MB instead of 6.4 MB, and the universal APK, which
  carries all four copies, is 33 MB instead of 11 MB.
- **Brand-new code.** 1.0 was built on code Auxio's users had tested for years. 2.0 has been
  tested on emulators for Android 7 to 17 and on one real phone, so some problems will only show
  up on other devices. That's why this is a pre-release.
- **Some Android conveniences have to be rebuilt by hand.** Standard Android apps get features
  like screen reader support from the system's built-in screen parts. Because 2.0 draws its own,
  each of these has to be added deliberately; following the system font size and "Remove
  animations" have been, screen reader support hasn't yet.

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
