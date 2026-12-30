# Coverture 2.1

Coverture 2.1 makes the app smoother, fixes the mini player, adds an OLED theme and does less work
in the background. All of its screens are now written in Rust too, on Coverture's own drawing code.
**Screen reader users**: TalkBack still can't read the app's screens, so please stay on 1.0 for now
([details](https://github.com/SugarButterBuns/Coverture/blob/rust-2.0/RELEASE_NOTES_2.0.md#the-downsides)).

> If something doesn't work the way it did before, please
> [open an issue](https://github.com/SugarButterBuns/Coverture/issues).

## Updating

Install the new APK **over** the Coverture you have (2.0 or 1.0). **Don't uninstall it first**:
uninstalling deletes your settings, playlists and queue.

## What's fixed

- **Smoother scrolling and dragging.** In our test on a Pixel 10a, about 3% of frames came late
  while dragging a list, compared with 24 to 43% in 2.0.
- **Swiping up on the mini player opens the player**, and can no longer play a song that is hidden
  behind it.
- **Swiping sideways on a song no longer plays it** when only one library tab is shown.
- **Closing the player leaves the page behind it alone**: search no longer brings its keyboard back,
  and pages stay where you had scrolled to.
- **Your place in a paused song is kept** when the app is updated or Android closes it.
- **Names in some scripts and symbols** no longer show up as striped boxes.

## What's new

- **OLED theme.** Pick **OLED** in **Settings → Look and feel → Theme** for a pure black app,
  including the player, the bottom bar and the queue. It replaces the separate "Black theme" switch;
  if you had that on with the dark theme, OLED is already selected. The lockscreen player keeps its
  colors from the artwork.
- **Less work for the processor.** With the screen off, the app wakes the processor about 2 times a
  second while playing. With the screen on, only the parts that change are drawn again: on a
  Pixel 10a, playing uses about a third to almost half less processor time than in 2.0.
- **Smaller downloads.** The APKs are about a quarter smaller than 2.0's: 6.3 MB instead of 8.3 MB
  for arm64-v8a, and 25 MB instead of 33 MB for the universal one.
- **No more Slint.** The screens were drawn with a separate toolkit in 2.0. Now they are plain Rust
  code in this repository.

## Downloads

| File | For |
|---|---|
| `Coverture_2.1.0_arm64-v8a.apk` | Almost every phone from the last several years (pick this if unsure) |
| `Coverture_2.1.0_armeabi-v7a.apk` | Older 32-bit phones |
| `Coverture_2.1.0_x86_64.apk` / `_x86.apk` | Emulators and some tablets |
| `Coverture_2.1.0_universal.apk` | Any device, but much larger |

Requires Android 7.0 or later. Tested on a Pixel 10a running Android 17.

## Source code

Coverture is free software under the GPL-3.0, like Auxio, which it's based on. The source code
for this release is on the [`rust-2.0` branch](https://github.com/SugarButterBuns/Coverture/tree/rust-2.0).
Thanks to Alexander Capehart (OxygenCobalt) for [Auxio](https://github.com/OxygenCobalt/Auxio).
