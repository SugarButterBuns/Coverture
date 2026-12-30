//! Typed app settings over a [`Preferences`] store, with the original keys, defaults, integer
//! codes, change grouping (`*Settings.Listener`) and one-time migrations.

pub mod keys;
pub mod store;
pub mod xml;

use std::path::Path;
use std::sync::Arc;

use musikr::covers::settings::CoverMode;
use musikr::fs::mediastore::FilterMode;
use musikr::uid::Uuid;
use playback::PlaybackSettings;

pub use store::{Editor, ListenerId, Preferences, SETTINGS_FILE_NAME, Value};

/// Internal settings key, present while importing the original app's SharedPreferences has
/// failed and is to be retried (see [`AppSettings::open`]).
pub const IMPORT_PENDING_KEY: &str = "coverture_shared_prefs_import_pending";

use crate::model::{Accent, LocationMode, MusicType, Tab};
use crate::sort::{Direction, Sort, SortMode, choices};

/// Which part of the app a changed key affects (the original `Settings.Listener` callbacks).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SettingChange {
    /// `MusicSettings.onMusicLocationsChanged` (locations mode, music folders, forced reload).
    MusicLocations,
    /// `MusicSettings.onIndexingSettingChanged` (exclusions, filters, separators, naming...).
    IndexingSetting,
    /// `MusicSettings.onObservingChanged`.
    Observing,
    /// `ImageSettings.onImageSettingsChanged` (cover mode, square covers).
    ImageSettings,
    /// `UISettings.onRoundModeChanged`.
    RoundMode,
    /// Theme / black theme / accent (the activity is recreated).
    Theme,
    /// `HomeSettings.onTabsChanged`.
    HomeTabs,
    /// `HomeSettings.onHideCollaboratorsChanged`.
    HideCollaborators,
    /// `PlaybackSettings.onReplayGainSettingsChanged`.
    ReplayGain,
    /// `PlaybackSettings.onBarActionChanged`.
    BarAction,
    /// `PlaybackSettings.onPauseOnRepeatChanged`.
    PauseOnRepeat,
    /// Any other playback setting.
    Playback,
    /// A list sort changed.
    ListSort(ListSortKey),
    /// The search filters changed.
    SearchFilters,
    /// Something else (e.g. the library revision).
    Other,
}

/// The persisted list sorts (`ListSettings`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ListSortKey {
    /// Home songs.
    Songs,
    /// Home albums.
    Albums,
    /// Home artists.
    Artists,
    /// Home genres.
    Genres,
    /// Home playlists.
    Playlists,
    /// Album detail songs.
    AlbumSongs,
    /// Artist detail songs.
    ArtistSongs,
    /// Genre detail songs.
    GenreSongs,
}

impl ListSortKey {
    /// All lists.
    pub const ALL: [ListSortKey; 8] = [
        ListSortKey::Songs,
        ListSortKey::Albums,
        ListSortKey::Artists,
        ListSortKey::Genres,
        ListSortKey::Playlists,
        ListSortKey::AlbumSongs,
        ListSortKey::ArtistSongs,
        ListSortKey::GenreSongs,
    ];

    /// The setting key.
    pub fn key(self) -> &'static str {
        match self {
            ListSortKey::Songs => keys::SONGS_SORT,
            ListSortKey::Albums => keys::ALBUMS_SORT,
            ListSortKey::Artists => keys::ARTISTS_SORT,
            ListSortKey::Genres => keys::GENRES_SORT,
            ListSortKey::Playlists => keys::PLAYLISTS_SORT,
            ListSortKey::AlbumSongs => keys::ALBUM_SONGS_SORT,
            ListSortKey::ArtistSongs => keys::ARTIST_SONGS_SORT,
            ListSortKey::GenreSongs => keys::GENRE_SONGS_SORT,
        }
    }

    /// The default sort.
    pub fn default_sort(self) -> Sort {
        match self {
            ListSortKey::AlbumSongs => Sort::new(SortMode::ByDisc, Direction::Ascending),
            ListSortKey::ArtistSongs => Sort::new(SortMode::ByDate, Direction::Descending),
            _ => Sort::new(SortMode::ByName, Direction::Ascending),
        }
    }

    /// The selectable modes.
    pub fn choices(self) -> &'static [SortMode] {
        match self {
            ListSortKey::Songs => choices::SONGS,
            ListSortKey::Albums => choices::ALBUMS,
            ListSortKey::Artists => choices::ARTISTS,
            ListSortKey::Genres => choices::GENRES,
            ListSortKey::Playlists => choices::PLAYLISTS,
            ListSortKey::AlbumSongs => choices::ALBUM_SONGS,
            ListSortKey::ArtistSongs => choices::ARTIST_SONGS,
            ListSortKey::GenreSongs => choices::GENRE_SONGS,
        }
    }

    /// The home list of a music type.
    pub fn home(kind: MusicType) -> ListSortKey {
        match kind {
            MusicType::Songs => ListSortKey::Songs,
            MusicType::Albums => ListSortKey::Albums,
            MusicType::Artists => ListSortKey::Artists,
            MusicType::Genres => ListSortKey::Genres,
            MusicType::Playlists => ListSortKey::Playlists,
        }
    }
}

/// Classify a changed key.
pub fn classify(key: &str) -> SettingChange {
    use SettingChange::*;
    match key {
        keys::LOCATIONS_MODE | keys::MUSIC_LOCATIONS | keys::FORCE_RELOAD => MusicLocations,
        keys::EXCLUDED_LOCATIONS
        | keys::WITH_HIDDEN
        | keys::SAF_MULTITHREAD
        | keys::FILTER_MODE
        | keys::FILTERED_LOCATIONS
        | keys::EXCLUDE_NON_MUSIC
        | keys::SEPARATORS
        | keys::AUTO_SORT_NAMES => IndexingSetting,
        keys::OBSERVING => Observing,
        keys::COVER_MODE | keys::SQUARE_COVERS => ImageSettings,
        keys::ROUND_MODE => RoundMode,
        keys::THEME | keys::BLACK_THEME | keys::ACCENT => Theme,
        keys::HOME_TABS => HomeTabs,
        keys::HIDE_COLLABORATORS => HideCollaborators,
        keys::REPLAY_GAIN | keys::PRE_AMP_WITH | keys::PRE_AMP_WITHOUT => ReplayGain,
        keys::BAR_ACTION => BarAction,
        keys::REPEAT_PAUSE => PauseOnRepeat,
        keys::HEADSET_AUTOPLAY
        | keys::PLAY_IN_LIST_WITH
        | keys::PLAY_IN_PARENT_WITH
        | keys::KEEP_SHUFFLE
        | keys::REWIND_PREV
        | keys::REMEMBER_PAUSE
        | keys::TASK_EXIT
        | keys::LOCKSCREEN_PLAYER => Playback,
        keys::SEARCH_FILTERS => SearchFilters,
        other => match ListSortKey::ALL.into_iter().find(|l| l.key() == other) {
            Some(l) => ListSort(l),
            None => Other,
        },
    }
}

/// The SAF location settings (`SAF.Query`, with locations as tree URIs).
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct SafLocations {
    /// Music folders (tree URIs).
    pub sources: Vec<String>,
    /// Excluded folders (tree URIs).
    pub exclude: Vec<String>,
    /// Include hidden files.
    pub with_hidden: bool,
    /// Explore in parallel.
    pub multithread: bool,
}

/// The MediaStore location settings (`MediaStore.Query`, with locations as tree URIs).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MediaStoreLocations {
    /// Include or exclude the filtered folders.
    pub mode: FilterMode,
    /// Filtered folders (tree URIs).
    pub filtered: Vec<String>,
    /// Only `IS_MUSIC` files.
    pub exclude_non_music: bool,
}

/// What to scan: the location mode with its query.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LocationQuery {
    /// SAF / file picker folders.
    Saf(SafLocations),
    /// The system media database.
    MediaStore(MediaStoreLocations),
}

/// Typed settings.
#[derive(Clone, Debug)]
pub struct AppSettings {
    prefs: Arc<Preferences>,
    sdk: Option<u32>,
}

impl AppSettings {
    /// Wrap a store. `sdk` is the Android API level (`None` off Android); it decides accent
    /// defaults.
    pub fn new(prefs: Arc<Preferences>, sdk: Option<u32>) -> Self {
        AppSettings { prefs, sdk }
    }

    /// Open the settings file in `files_dir`, importing the original app's SharedPreferences
    /// (`<data_dir>/shared_prefs/<package>_preferences.xml`) the first time, then running the
    /// original migrations (`Auxio.onCreate`).
    ///
    /// The import counts as done once it succeeded (or there was no XML to import). If it fails,
    /// [`IMPORT_PENDING_KEY`] is stored and the next launch retries it, importing only keys that
    /// are still unset so settings changed in the meantime win.
    pub fn open(files_dir: &Path, data_dir: Option<&Path>, package: &str, sdk: Option<u32>) -> std::io::Result<Self> {
        let path = files_dir.join(SETTINGS_FILE_NAME);
        let existed = path.exists();
        let prefs = Arc::new(Preferences::open(&path)?);
        if !existed || prefs.contains(IMPORT_PENDING_KEY) {
            let xml_path =
                data_dir.map(|d| d.join("shared_prefs").join(format!("{package}_preferences.xml")));
            let result = match &xml_path {
                Some(xml_path) => import_shared_prefs_missing(&prefs, xml_path),
                None => Ok(0),
            };
            match result {
                Ok(n) => {
                    if n > 0
                        && let Some(xml_path) = &xml_path
                    {
                        log::info!("imported {n} settings from {}", xml_path.display());
                    }
                    prefs.remove(IMPORT_PENDING_KEY);
                    if !path.exists() {
                        // Mark the import as done even if nothing was imported.
                        std::fs::create_dir_all(files_dir)?;
                        prefs.persist()?;
                    }
                }
                Err(e) => {
                    if let Some(xml_path) = &xml_path {
                        log::warn!("unable to import {}, will retry next launch: {e}", xml_path.display());
                    }
                    prefs.put(IMPORT_PENDING_KEY, Value::Bool(true));
                }
            }
        }
        let settings = AppSettings { prefs, sdk };
        settings.migrate();
        Ok(settings)
    }

    /// The underlying store.
    pub fn prefs(&self) -> &Arc<Preferences> {
        &self.prefs
    }

    /// The Android API level given at construction.
    pub fn sdk(&self) -> Option<u32> {
        self.sdk
    }

    /// Register a listener for changed keys.
    pub fn add_listener(&self, f: impl Fn(&str) + Send + Sync + 'static) -> ListenerId {
        self.prefs.add_listener(f)
    }

    /// Run the original one-time migrations (Image, Playback, UI, Home; `Auxio.onCreate`).
    pub fn migrate(&self) {
        self.migrate_image();
        playback::PlaybackSettings::migrate(&mut store::StoreAdapter(&self.prefs));
        self.migrate_ui();
        self.migrate_home();
    }

    fn migrate_image(&self) {
        let p = &self.prefs;
        if p.contains(keys::old::SHOW_COVERS) || p.contains(keys::old::QUALITY_COVERS) {
            let mode = if !p.get_bool(keys::old::SHOW_COVERS, true) { CoverMode::Off } else { CoverMode::Balanced };
            p.edit()
                .put_int(keys::COVER_MODE, mode.int_code())
                .remove(keys::old::SHOW_COVERS)
                .remove(keys::old::QUALITY_COVERS)
                .commit();
        }
        if p.contains(keys::old::COVER_MODE) {
            let old = p.get_int(keys::old::COVER_MODE, i32::MIN);
            let mode = match CoverMode::from_int_code(old) {
                Some(CoverMode::HighQuality) | None => CoverMode::Balanced,
                Some(m) => m,
            };
            p.edit().put_int(keys::COVER_MODE, mode.int_code()).remove(keys::old::COVER_MODE).commit();
        }
    }

    fn migrate_ui(&self) {
        let p = &self.prefs;
        if p.contains(keys::old::ACCENT) {
            let mut accent = p.get_int(keys::old::ACCENT, 5);
            if self.sdk.is_some_and(|s| s >= 31) {
                // Accents were frozen when dynamic colors became the Android 12 default; reset
                // them to dynamic like the original migration does.
                accent = Accent::DYNAMIC;
            }
            p.edit().put_int(keys::ACCENT, accent).remove(keys::old::ACCENT).commit();
        }
    }

    fn migrate_home(&self) {
        let p = &self.prefs;
        if p.contains(keys::old::LIB_TABS) {
            let mut tabs = Tab::from_int_code(p.get_int(keys::old::LIB_TABS, Tab::SEQUENCE_DEFAULT))
                .unwrap_or_else(Tab::defaults);
            // The playlist tab now exists and must be made visible.
            match tabs.iter_mut().find(|t| t.kind == MusicType::Playlists) {
                Some(t) => t.visible = true,
                None => tabs.push(Tab::visible(MusicType::Playlists)),
            }
            p.edit().put_int(keys::HOME_TABS, Tab::to_int_code(&tabs)).remove(keys::old::LIB_TABS).commit();
        }
    }

    // --- UI ---

    /// Night mode (`-1` follow system, `1` light, `2` dark).
    pub fn theme(&self) -> i32 {
        self.prefs.get_int(keys::THEME, keys::THEME_AUTO)
    }
    /// Set the night mode.
    pub fn set_theme(&self, theme: i32) {
        self.prefs.put(keys::THEME, Value::Int(theme));
    }
    /// Whether to use a pure black dark theme.
    pub fn black_theme(&self) -> bool {
        self.prefs.get_bool(keys::BLACK_THEME, false)
    }
    /// Set the black theme.
    pub fn set_black_theme(&self, v: bool) {
        self.prefs.put(keys::BLACK_THEME, Value::Bool(v));
    }
    /// The entry of the theme list: [`Settings::theme`], or [`keys::THEME_OLED`].
    pub fn theme_choice(&self) -> i32 {
        match self.theme() {
            2 if self.black_theme() => keys::THEME_OLED,
            t => t,
        }
    }
    /// Choose an entry of the theme list. OLED keeps the two values that older versions stored,
    /// so an update (or going back) shows the same theme.
    pub fn set_theme_choice(&self, choice: i32) {
        let oled = choice == keys::THEME_OLED;
        let theme = if oled { 2 } else { choice };
        self.prefs.edit().put_int(keys::THEME, theme).put_bool(keys::BLACK_THEME, oled).commit();
    }
    /// The accent.
    pub fn accent(&self) -> Accent {
        Accent::from_index(self.prefs.get_int(keys::ACCENT, Accent::default_for(self.sdk).0), self.sdk)
    }
    /// Set the accent.
    pub fn set_accent(&self, accent: Accent) {
        self.prefs.put(keys::ACCENT, Value::Int(accent.0));
    }
    /// Whether to round covers and other UI elements.
    pub fn round_mode(&self) -> bool {
        self.prefs.get_bool(keys::ROUND_MODE, true)
    }
    /// Set round mode.
    pub fn set_round_mode(&self, v: bool) {
        self.prefs.put(keys::ROUND_MODE, Value::Bool(v));
    }

    // --- Image ---

    /// The cover mode.
    pub fn cover_mode(&self) -> CoverMode {
        CoverMode::from_int_code(self.prefs.get_int(keys::COVER_MODE, i32::MIN)).unwrap_or(CoverMode::Balanced)
    }
    /// Set the cover mode.
    pub fn set_cover_mode(&self, mode: CoverMode) {
        self.prefs.put(keys::COVER_MODE, Value::Int(mode.int_code()));
    }
    /// Whether to force square covers.
    pub fn force_square_covers(&self) -> bool {
        self.prefs.get_bool(keys::SQUARE_COVERS, false)
    }
    /// Set square covers.
    pub fn set_force_square_covers(&self, v: bool) {
        self.prefs.put(keys::SQUARE_COVERS, Value::Bool(v));
    }

    // --- Music ---

    /// The library revision (cover revision), if any.
    pub fn revision(&self) -> Option<Uuid> {
        self.prefs.get_string(keys::LIBRARY_REVISION).and_then(|s| Uuid::parse_java(&s))
    }
    /// Store the library revision.
    pub fn set_revision(&self, revision: Uuid) {
        self.prefs.put(keys::LIBRARY_REVISION, Value::Str(revision.to_string()));
    }
    /// Whether to watch the music folders for changes.
    pub fn should_be_observing(&self) -> bool {
        self.prefs.get_bool(keys::OBSERVING, false)
    }
    /// Set observing.
    pub fn set_observing(&self, v: bool) {
        self.prefs.put(keys::OBSERVING, Value::Bool(v));
    }
    /// The separator characters.
    pub fn separators(&self) -> String {
        self.prefs.get_string(keys::SEPARATORS).unwrap_or_default()
    }
    /// Set the separators.
    pub fn set_separators(&self, v: &str) {
        self.prefs.put(keys::SEPARATORS, Value::Str(v.to_owned()));
    }
    /// Intelligent sort names.
    pub fn intelligent_sorting(&self) -> bool {
        self.prefs.get_bool(keys::AUTO_SORT_NAMES, true)
    }
    /// Set intelligent sorting.
    pub fn set_intelligent_sorting(&self, v: bool) {
        self.prefs.put(keys::AUTO_SORT_NAMES, Value::Bool(v));
    }
    /// The (unused upstream) file tree cache flag.
    pub fn use_file_tree_cache(&self) -> bool {
        self.prefs.get_bool(keys::FS_CACHE, false)
    }
    /// The location mode.
    pub fn location_mode(&self) -> LocationMode {
        LocationMode::from_int_code(self.prefs.get_int(keys::LOCATIONS_MODE, LocationMode::Saf.int_code()))
            .unwrap_or_default()
    }
    /// Set the location mode.
    pub fn set_location_mode(&self, mode: LocationMode) {
        self.prefs.put(keys::LOCATIONS_MODE, Value::Int(mode.int_code()));
    }
    /// The SAF query.
    pub fn saf_locations(&self) -> SafLocations {
        SafLocations {
            sources: split_escaped(&self.prefs.get_string(keys::MUSIC_LOCATIONS).unwrap_or_default()),
            exclude: split_escaped(&self.prefs.get_string(keys::EXCLUDED_LOCATIONS).unwrap_or_default()),
            with_hidden: self.prefs.get_bool(keys::WITH_HIDDEN, false),
            multithread: self.prefs.get_bool(keys::SAF_MULTITHREAD, true),
        }
    }
    /// Store the SAF query.
    pub fn set_saf_locations(&self, q: &SafLocations) {
        self.prefs
            .edit()
            .put_string(keys::MUSIC_LOCATIONS, join_escaped(&q.sources))
            .put_string(keys::EXCLUDED_LOCATIONS, join_escaped(&q.exclude))
            .put_bool(keys::WITH_HIDDEN, q.with_hidden)
            .put_bool(keys::SAF_MULTITHREAD, q.multithread)
            .commit();
    }
    /// The MediaStore query.
    pub fn media_store_locations(&self) -> MediaStoreLocations {
        let mode = match self.prefs.get_int(keys::FILTER_MODE, keys::codes::FILTER_MODE_EXCLUDE) {
            keys::codes::FILTER_MODE_INCLUDE => FilterMode::Include,
            _ => FilterMode::Exclude,
        };
        MediaStoreLocations {
            mode,
            filtered: split_escaped(&self.prefs.get_string(keys::FILTERED_LOCATIONS).unwrap_or_default()),
            exclude_non_music: self.prefs.get_bool(keys::EXCLUDE_NON_MUSIC, true),
        }
    }
    /// Store the MediaStore query.
    pub fn set_media_store_locations(&self, q: &MediaStoreLocations) {
        let mode = match q.mode {
            FilterMode::Include => keys::codes::FILTER_MODE_INCLUDE,
            FilterMode::Exclude => keys::codes::FILTER_MODE_EXCLUDE,
        };
        self.prefs
            .edit()
            .put_int(keys::FILTER_MODE, mode)
            .put_string(keys::FILTERED_LOCATIONS, join_escaped(&q.filtered))
            .put_bool(keys::EXCLUDE_NON_MUSIC, q.exclude_non_music)
            .commit();
    }
    /// The current location query.
    pub fn location_query(&self) -> LocationQuery {
        match self.location_mode() {
            LocationMode::Saf => LocationQuery::Saf(self.saf_locations()),
            LocationMode::MediaStore => LocationQuery::MediaStore(self.media_store_locations()),
        }
    }
    /// `forceLocationUpdate`: bump the reload workaround key.
    pub fn force_location_update(&self) {
        let cur = self.prefs.get_int(keys::LOCATIONS_MODE, 0);
        self.prefs.put(keys::FORCE_RELOAD, Value::Int(cur.wrapping_add(1)));
    }

    // --- Home ---

    /// The home tabs.
    pub fn home_tabs(&self) -> Vec<Tab> {
        Tab::from_int_code(self.prefs.get_int(keys::HOME_TABS, Tab::SEQUENCE_DEFAULT)).unwrap_or_else(Tab::defaults)
    }
    /// Set the home tabs.
    pub fn set_home_tabs(&self, tabs: &[Tab]) {
        self.prefs.put(keys::HOME_TABS, Value::Int(Tab::to_int_code(tabs)));
    }
    /// Whether to hide collaborator-only artists.
    pub fn hide_collaborators(&self) -> bool {
        self.prefs.get_bool(keys::HIDE_COLLABORATORS, false)
    }
    /// Set hide collaborators.
    pub fn set_hide_collaborators(&self, v: bool) {
        self.prefs.put(keys::HIDE_COLLABORATORS, Value::Bool(v));
    }

    // --- Lists ---

    /// A list's sort (invalid or unsupported stored values read as the default).
    pub fn sort(&self, list: ListSortKey) -> Sort {
        Sort::from_int_code(self.prefs.get_int(list.key(), i32::MIN))
            .filter(|s| list.choices().contains(&s.mode))
            .unwrap_or_else(|| list.default_sort())
    }
    /// Set a list's sort.
    pub fn set_sort(&self, list: ListSortKey, sort: Sort) {
        self.prefs.put(list.key(), Value::Int(sort.int_code()));
    }

    // --- Search ---

    /// The search filters (empty = everything).
    pub fn search_filters(&self) -> Vec<MusicType> {
        let code = self.prefs.get_int(keys::SEARCH_FILTERS, 0);
        MusicType::ALL.into_iter().filter(|t| code & t.search_bit() == t.search_bit()).collect()
    }
    /// Set the search filters.
    pub fn set_search_filters(&self, filters: &[MusicType]) {
        let code = filters.iter().fold(0, |acc, t| acc | t.search_bit());
        self.prefs.put(keys::SEARCH_FILTERS, Value::Int(code));
    }

    // --- Playback ---

    /// The playback settings.
    pub fn playback(&self) -> PlaybackSettings {
        PlaybackSettings::load(&*self.prefs)
    }
    /// Set the ReplayGain pre-amp.
    pub fn set_pre_amp(&self, with: f32, without: f32) {
        self.prefs.edit().put_float(keys::PRE_AMP_WITH, with).put_float(keys::PRE_AMP_WITHOUT, without).commit();
    }
    /// Set the lockscreen player flag.
    pub fn set_lockscreen_player(&self, v: bool) {
        self.prefs.put(keys::LOCKSCREEN_PLAYER, Value::Bool(v));
    }
}

/// Import a SharedPreferences XML file into `prefs`. Returns the number of entries imported.
pub fn import_shared_prefs(prefs: &Preferences, xml_path: &Path) -> std::io::Result<usize> {
    import_shared_prefs_impl(prefs, xml_path, true)
}

/// [`import_shared_prefs`], but keys that already have a value are left alone (and not
/// counted).
fn import_shared_prefs_missing(prefs: &Preferences, xml_path: &Path) -> std::io::Result<usize> {
    import_shared_prefs_impl(prefs, xml_path, false)
}

fn import_shared_prefs_impl(prefs: &Preferences, xml_path: &Path, overwrite: bool) -> std::io::Result<usize> {
    let xml = match std::fs::read_to_string(xml_path) {
        Ok(x) => x,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(0),
        Err(e) => return Err(e),
    };
    let map = xml::parse_shared_prefs(&xml)
        .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidData, "malformed preferences XML"))?;
    let mut n = 0;
    let mut edit = prefs.edit();
    for (k, v) in map {
        if overwrite || !prefs.contains(&k) {
            edit = edit.put(&k, v);
            n += 1;
        }
    }
    edit.commit();
    Ok(n)
}

/// `List<Location>.stringify`: `;`-joined with `;` escaped as `\;`.
pub fn join_escaped(items: &[String]) -> String {
    items.iter().map(|i| i.replace(';', "\\;")).collect::<Vec<_>>().join(";")
}

/// `String.splitEscaped { it == ';' }`.
pub fn split_escaped(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let chars: Vec<char> = s.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let a = chars[i];
        let b = chars.get(i + 1).copied();
        if a == ';' {
            out.push(std::mem::take(&mut cur));
            i += 1;
            continue;
        }
        if a == '\\' && b == Some(';') {
            cur.push(';');
            i += 2;
        } else {
            cur.push(a);
            i += 1;
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escaping() {
        let v = vec!["a;b".to_owned(), "c".to_owned()];
        assert_eq!(join_escaped(&v), "a\\;b;c");
        assert_eq!(split_escaped("a\\;b;c"), v);
        assert_eq!(split_escaped(""), Vec::<String>::new());
    }

    #[test]
    fn sort_defaults_and_validation() {
        let s = AppSettings::new(Arc::new(Preferences::in_memory()), None);
        assert_eq!(s.sort(ListSortKey::ArtistSongs), Sort::new(SortMode::ByDate, Direction::Descending));
        // ByDisc is not a valid home songs sort.
        s.set_sort(ListSortKey::Songs, Sort::new(SortMode::ByDisc, Direction::Ascending));
        assert_eq!(s.sort(ListSortKey::Songs), Sort::new(SortMode::ByName, Direction::Ascending));
        s.set_sort(ListSortKey::Songs, Sort::new(SortMode::ByDateAdded, Direction::Descending));
        assert_eq!(s.sort(ListSortKey::Songs), Sort::new(SortMode::ByDateAdded, Direction::Descending));
        assert_eq!(classify(keys::SONGS_SORT), SettingChange::ListSort(ListSortKey::Songs));
    }
}
