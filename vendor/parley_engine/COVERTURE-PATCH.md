# parley_engine 0.12.0, patched for Coverture

Unmodified crates.io source of `parley_engine` 0.12.0 (Apache-2.0 OR MIT, see the
LICENSE files), wired in through `[patch.crates-io]` in the workspace `Cargo.toml`.

The only change is in `src/analysis.rs` (search for `COVERTURE PATCH`): the word segmenter
never uses ICU4X's dictionaries. `coverture-ui` enables parley's `complex-scripts` feature, which
otherwise links the Chinese/Japanese word dictionary (2 MB of the Android library, 1.5 MB of
the APK). Word boundaries only feed parley's `editing` module (`coverture-ui`'s text fields: Ctrl+arrow and double-click
selection), where Chinese and Japanese text is then taken character by character;
line breaking keeps the Thai/Lao/Khmer/Burmese dictionary, so wrapping is unchanged.

When upgrading parley, re-copy the new `parley_engine` from crates.io
and re-apply the two marked edits, or drop this patch if parley gains a separate feature.
