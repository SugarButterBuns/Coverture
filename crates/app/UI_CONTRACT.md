# Coverture UI contract

The UI is plain Slint (`crates/app/ui/**.slint`, compiled by `build.rs` with `slint-build`).
Rust drives it only through the exported **globals** of two windows:

| Window | Activity | Notes |
|---|---|---|
| `AppWindow` | `MainActivity` | everything except the lockscreen player |
| `LockscreenWindow` | `LockscreenActivity` | uses `PlaybackState`, `LockscreenState`, `Theme` |

Each window instance has **its own copy of every global**; fill both when both exist.
The contract lives in `ui/contract.slint` (structs, enums, globals, all documented inline);
theming in `ui/theme.slint`. Generated Rust names follow Slint rules: `kebab-case` ->
`snake_case`, `type` -> `r#type`, enum values -> `CamelCase`
(`DialogKind::PlaylistName`), callbacks -> `on_<name>`, pure functions -> `invoke_<name>`.

## Conventions

- `in` = written by Rust, `in-out` = shared (the UI changes it too, e.g. `HomeState.current-tab`,
  `Nav.dialog`, settings toggles), callbacks = UI -> Rust events.
- **Text**: names from the library are passed verbatim; every other text is a string-resource
  key (the Android `strings.xml` name, e.g. `"lbl_songs"`, `"def_artist"`) and is resolved in
  Slint (`Str.<key>` properties / functions, or `StrKey.get(key)` for keys known at runtime).
  Rust can also translate: `ui.global::<StrKey>().invoke_get("lng_queue_added".into())`, or
  any `ui.global::<Str>().get_<key>()` / `invoke_<fmt_key>(...)`.
- **Ids**: every row carries `id`, a stable core id. Events refer to items by id, never by
  position (except explicit index-based callbacks: queue and playlist editing, `popup-text`).
  Lists that mix types (search, detail) must make ids unique within the list; the mock encodes
  `type_index * 1_000_000 + id` (`mock::tag_id` / `untag_id`).
- **Covers**: `image` fields. Build them from decoded RGBA with
  `support::image_from_rgba(w, h, &bytes)` (or `image_from_rgba_premultiplied`). An empty
  `Image::default()` shows the type's placeholder icon. Load list covers lazily (see below).
- **Durations/progress**: seek bar in deciseconds (`position-ds`, `duration-ds`) like the
  original; pre-formatted strings (`position-text`, `duration-text`) + `format-ds` callback for
  the drag preview.

## Lists (10k+ rows)

All music lists are `[ListRow]` models rendered by a virtualised `ListView` (only visible rows
are instantiated). Implement `slint::Model` lazily — `mock::LazyRows` is the reference: it
stores a compact `Vec<RowSpec>` and builds `ListRow`s (and loads covers) in `row_data`.
Use `ModelNotify::row_changed(i)` for cover arrival / playing / selection changes and
`reset()` for re-sorts. `ListRow.kind` (`RowKind`) picks the row layout:

| kind | shows | fields |
|---|---|---|
| `song` | item_song | title, subtitle (artists), cover, active, selected |
| `album`/`artist`/`genre`/`playlist` | item_parent | title, info line (`info`+`count-a/b`/`subtitle`), cover |
| `album-song` | item_album_song | title, `number` (track), `extra` (duration) |
| `header` / `sort-header` / `edit-header` | section headers | `title-key` (sort/edit buttons call `sort(id)` / `edit()`) |
| `disc-header` | disc header | `number`, `extra` (disc name) |
| `divider` | divider | — |
| `editable-song` | queue / playlist editing row | as song, `dimmed` for already played |

`InfoKind` builds the secondary line with correct plurals in Slint (album/artist/song counts,
album info "date • N songs • duration", playlist "N songs • duration").
Fast scroller popup text comes from `popup-text(list, index)` (pure callback).

## Globals (summary — see `contract.slint` for every field)

- `Nav`: `screen` (`Screen`), `direction` (+1 forward / -1 back, drives the shared-axis
  transition), `can-go-back`, `dialog` (`DialogKind`, one modal at a time), `sheet-visible`,
  `sheet-expansion` / `queue-expansion` (0..1, animated by the UI, Rust may set them);
  callbacks `back()`, `navigate(Screen)`, `show-item(MusicType, id)`, `dismiss-dialog()`.
  For the system back gesture call `AppWindow::invoke_handle_back()` first (closes dialogs,
  speed dial, queue, panel, selection; returns `true` if consumed), then pop your stack.
  Helpers: `invoke_expand_sheet()`, `invoke_collapse_sheet()`, `invoke_expand_queue()`.
- `HomeState`: `tabs` (visible `HomeTabKind`s in order), `current-tab`, the five lists,
  `indexing` (`IndexingInfo{state 0/1/2, current, total, error-key}`), `no-music`; callbacks for
  clicks/long-press/menus per `ListId`, shuffle-all FAB, playlist speed dial
  (`new-playlist`, `import-playlist`), toolbar (`search`, `sort`, `open-settings`, `open-about`),
  empty-state `set-locations`, `show-error-details`, `popup-text`.
- `Selection`: `count` (>0 switches toolbars to the selection toolbar); `clear`, `play-next`,
  `add-to-playlist`, `action("menu"|...)`.
- `DetailState`: `header` (`DetailHeader`), `rows`, `editing` (playlist edit mode); play/shuffle,
  subhead (album artists) click, row events, `header-sort`, `header-edit`, `menu-action("menu")`,
  `save-edit`/`cancel-edit`/`move-row(from,to)`/`remove-row(i)` (indices in `rows`).
  Layout variant is automatic: compact (<480dp high), big header (>=480dp), two-pane (>=600dp wide).
- `SearchState`: `query`, `filter` (`SearchFilter`), `rows` (grouped with headers).
- `PlaybackState`: song texts, `cover`, `prev-cover`/`next-cover` (swiper), `has-prev/next`,
  `playing`, `repeat` (`RepeatMode`), `shuffled`, `bar-action` (`BarAction`), position/duration,
  `has-equalizer`; callbacks for every control incl. `seek(ds)`, `step(seconds)` (double-tap
  stepper), `swipe-prev/next`, `open-menu`, `open-equalizer`, `show-artist/album`.
- `QueueState`: `rows` (editable-song rows), `current-index`, scroll requests (`scroll-index`
  + bump `scroll-serial`); `item-clicked(i)`, `move-row(from,to)`, `remove-row(i)`.
- Dialog data: `MenuState` (`type-key`, `item: ListRow`, `items: [MenuItem{action,label-key,icon,enabled}]`,
  `action(id)`), `SortState` (`modes: [SortOption{key,id}]`, `selected-mode`, `direction`
  0 asc / 1 desc, `apply(mode, dir)`), `PlaylistDialogState` (new/rename name + validation,
  delete, export path style, pickers `choices`), `SongDetailState.properties`,
  `MessageState`, `ErrorState` (trace + copy/report/retry).
- `SettingsState`: every preference value (UI indices for list prefs: theme 0 auto/1 light/
  2 dark; bar action, play-in-list/parent, cover mode, ReplayGain indices follow the original
  `entries_*` arrays), accent list, tabs, separators, music-location dialog state; callbacks
  `int-changed/bool-changed/float-changed(key, value)` with the **original preference keys**
  (`KEY_THEME2`, `auxio_accent2`, `KEY_BLACK_THEME`, …), `preference-clicked(key)`,
  `tabs-changed`, `separators-changed`, location add/remove, `grant-storage`,
  `locations-mode-changed(int)` (the dialog's mode tabs: 0 file picker / 1 media store) and
  `locations-saved()` (the dialog's Save button; nothing is committed before it).
- `AboutState`: version + library statistics, `open-link(id)`.
- `LockscreenState` (lockscreen window): `time`, `date` (format with the platform locale),
  `backdrop` (small blurred art, stretched), `unlock()`.
- `Snackbar`: set `message` (+ `action-label`) and increment `serial` to show.
- `Theme` (`ui/theme.slint`): `palette` (`Palette`, 32 Material roles), `dark`, `round-mode`,
  `rtl`, insets `inset-top/bottom/left/right`, `ime-bottom` (logical px), `reduce-motion`,
  `shown` (window on screen; looping animation timers stop when false — `MainUi::set_shown`).
  Use `support::apply_theme(&window, &ThemeConfig)` (accent, dynamic colour schemes from the
  platform, dark/auto, black theme) and `support::apply_insets(...)`.
- Window-level (both windows): `system-dark` (the backend's `Palette.color-scheme`) with
  `system-dark-changed(bool)` (re-applies an "auto" theme), and handlers copying
  `safe-area-insets` / `virtual-keyboard-size` (filled by the Android backend) into the `Theme`
  insets, so hosts need not call `apply_insets` on Android.

## Binding layer (`src/ui/`)

`coverture::ui` connects the contract to the core view models; hosts only create it:

- `MainUi::new(&AppRuntime)` / `MainUi::with_options(&rt, UiOptions { locale, system:
  SystemTheme { dark, dynamic }, has_equalizer, .. })` creates and binds an `AppWindow`.
  `window()`, `handle_back() -> bool` (system back), `set_locale(tag)`,
  `set_system_theme(SystemTheme)`, `set_insets(..)`, `on_launch(&LaunchAction)`,
  `show_message(&Text)`, `set_shown(bool)` (activity started/stopped: pauses the position
  ticker and animation timers), `flush()`.
- `LockscreenUi::new(&rt)`: `window()`, `on_unlock(f)`, `set_art(Option<(cover, backdrop)>)`
  (host-blurred art for the current song, dropped on the next song change until new art
  arrives; else it loads the cover itself), `set_clock(|| (time, date))`,
  `set_system_theme`, `set_locale`, `set_shown(bool)`.
- `ui::post_toast(Text)` (any thread): shows a snackbar in the live main window.
- `ui::dynamic_schemes(|palette, shade| argb)`: Material You light/dark schemes from the
  system tonal palettes (`accent1..3`, `neutral1..2` as 0..4; shades 0..1000).
- Core notifications arrive on any thread; they only set dirty bits and post one flush to the
  UI thread (`invoke_from_event_loop`), which diffs into the lazy `RowModel`s (stable row ids
  per music UID, prefix/suffix diffs, rows built on demand). Covers load on two worker threads
  per visible row (`ui/covers.rs`, LRU-bounded, LIFO so the rows on screen win).
- `i18n::localizer()` is the core `Localizer` backed by the same bundled .po catalogs; pass it to
  the runtime (`Platform::localizer`) so core `Text` resolves in the UI language.

## Translations

- Source of truth: the original `res/values*/strings.xml`. `cargo run -p resgen -- strings`
  regenerates `translations/<lang>/LC_MESSAGES/coverture.po` (59 languages, plurals as
  `msgid_plural`, `%1$s`/`%d` -> `{0}`/`{n}`), `translations/coverture.pot`,
  `ui/generated/strings.slint` (`Str` global) and `src/generated/string_keys.rs`.
  `cargo run -p resgen -- all` also regenerates icons (`ui/icons/*.svg`) and accent palettes
  (`src/generated/palettes.rs`). `build.rs` bundles the .po files (`with_bundled_translations`).
- Runtime switching: `support::apply_locale(&window, "pt-BR")` maps Android/BCP-47 tags to a
  bundled language (`pt_BR`, `zh-Hant` -> `zh_TW`, `in` -> `id`, …, English fallback), calls
  `slint::select_bundled_translation` (all windows re-render immediately) and sets `Theme.rtl`.
  Call it after the first window exists.

## Running

- Desktop (real core): `coverture-desktop [MUSIC_DIR] [--data DIR] [--locale de] [--dark|--light]`
  (WASAPI output when a device exists, else silent).
- Desktop (mock library): `coverture-desktop --mock [--dark|--light] [--black] [--accent N]
  [--locale de] [--playing] [--lockscreen]`; `COVERTURE_MOCK_SONGS=12000` for a big library,
  `COVERTURE_LOCALE=ar` for another language.
- Screenshots: `coverture-screenshots <out dir> [--only <substring>]` renders every
  screen/sheet/dialog (phone light/dark, Arabic RTL, German, tablet 800x1280, landscape) headlessly
  with the software renderer, plus `sheet_NN.png` contact sheets and `sheets.txt` (index).
  `--real` instead runs the real core over a generated test library (`testlib.rs`) and drives
  the binding through the contract callbacks (`real_*.png`). Desktop only.
- Tests: `cargo test -p coverture --lib` (catalogs, row diffing, an end-to-end binding scenario).
- Windows-gnu build note (this machine has no GNU binutils `dlltool`; GNU ld 2.44 mis-merges the
  llvm-dlltool import libraries of `windows-link`, producing a corrupt import table that crashes
  before `main`). Build the deps with `RUSTFLAGS=-Cdlltool=<NDK>/toolchains/llvm/prebuilt/windows-x86_64/bin/llvm-dlltool.exe`
  (with the rustup `self-contained` dir on `PATH`) and link the final binary with rust-lld:

  ```sh
  cargo rustc -p coverture --bin coverture-desktop -- \
      -C linker=rust-lld -C linker-flavor=ld.lld -C link-arg=--stack=67108864
  ```

  (`-Clink-arg=-fuse-ld=lld` is silently ignored by the gcc driver there.) Android/Linux builds are
  unaffected.
