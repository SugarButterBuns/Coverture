//! Setting keys (`res/values/settings.xml`) and integer codes (`IntegerTable.kt`), unchanged from
//! the original so imported SharedPreferences keep their meaning.

/// `set_key_theme`.
pub const THEME: &str = "KEY_THEME2";
/// The "OLED" entry of the theme list: dark with [`BLACK_THEME`]. Never stored in [`THEME`].
pub const THEME_OLED: i32 = 3;
/// `set_key_black_theme`.
pub const BLACK_THEME: &str = "KEY_BLACK_THEME";
/// `set_key_accent`.
pub const ACCENT: &str = "auxio_accent2";
/// `set_key_round_mode`.
pub const ROUND_MODE: &str = "auxio_round_covers";
/// `set_key_observing`.
pub const OBSERVING: &str = "auxio_observing";
/// `set_key_separators`.
pub const SEPARATORS: &str = "auxio_separators";
/// `set_key_auto_sort_names`.
pub const AUTO_SORT_NAMES: &str = "auxio_auto_sort_names";
/// `set_key_hide_collaborators`.
pub const HIDE_COLLABORATORS: &str = "auxio_hide_collaborators";
/// `set_key_cover_mode`.
pub const COVER_MODE: &str = "auxio_cover_mode2";
/// `set_key_square_covers`.
pub const SQUARE_COVERS: &str = "auxio_square_covers";
/// `set_key_home_tabs`.
pub const HOME_TABS: &str = "auxio_home_tabs";
/// `set_key_search_filters`.
pub const SEARCH_FILTERS: &str = "auxio_search_filters";
/// `set_key_songs_sort`.
pub const SONGS_SORT: &str = "auxio_songs_sort";
/// `set_key_albums_sort`.
pub const ALBUMS_SORT: &str = "auxio_albums_sort";
/// `set_key_artists_sort`.
pub const ARTISTS_SORT: &str = "auxio_artists_sort";
/// `set_key_genres_sort`.
pub const GENRES_SORT: &str = "auxio_genres_sort";
/// `set_key_playlists_sort`.
pub const PLAYLISTS_SORT: &str = "auxio_playlists_sort";
/// `set_key_album_songs_sort`.
pub const ALBUM_SONGS_SORT: &str = "auxio_album_sort";
/// `set_key_artist_songs_sort`.
pub const ARTIST_SONGS_SORT: &str = "auxio_artist_sort";
/// `set_key_genre_songs_sort`.
pub const GENRE_SONGS_SORT: &str = "auxio_genre_sort";
/// `set_key_library_revision`.
pub const LIBRARY_REVISION: &str = "auxio_library_revision";
/// `set_key_force_reload_workaround`.
pub const FORCE_RELOAD: &str = "auxio_force_reload";
/// `set_key_locations_mode`.
pub const LOCATIONS_MODE: &str = "auxio_locations_mode";
/// `set_key_music_locations`.
pub const MUSIC_LOCATIONS: &str = "auxio_music_locations2";
/// `set_key_excluded_locations`.
pub const EXCLUDED_LOCATIONS: &str = "auxio_excluded_locations";
/// `set_key_with_hidden`.
pub const WITH_HIDDEN: &str = "auxio_with_hidden";
/// `set_key_saf_multithread`.
pub const SAF_MULTITHREAD: &str = "auxio_saf_multithread";
/// `set_key_filter_mode`.
pub const FILTER_MODE: &str = "auxio_filter_mode";
/// `set_key_filtered_locations`.
pub const FILTERED_LOCATIONS: &str = "auxio_filtered_locations";
/// `set_key_exclude_non_music`.
pub const EXCLUDE_NON_MUSIC: &str = "auxio_exclude_non_music";
/// `set_key_fs_cache`.
pub const FS_CACHE: &str = "auxio_fs_cache";

pub use playback::settings::keys::{
    BAR_ACTION, HEADSET_AUTOPLAY, KEEP_SHUFFLE, LOCKSCREEN_PLAYER, PLAY_IN_LIST_WITH, PLAY_IN_PARENT_WITH,
    PRE_AMP_WITH, PRE_AMP_WITHOUT, REMEMBER_PAUSE, REPEAT_PAUSE, REPLAY_GAIN, REWIND_PREV, TASK_EXIT,
};

/// Legacy keys read by the one-time migrations.
pub mod old {
    /// `ImageSettings`: whether covers were shown at all.
    pub const SHOW_COVERS: &str = "KEY_SHOW_COVERS";
    /// `ImageSettings`: whether to load high-quality covers.
    pub const QUALITY_COVERS: &str = "KEY_QUALITY_COVERS";
    /// `ImageSettings`: the previous cover mode key.
    pub const COVER_MODE: &str = "auxio_cover_mode";
    /// `UISettings`: the previous accent key.
    pub const ACCENT: &str = "auxio_accent";
    /// `HomeSettings`: the previous tabs key.
    pub const LIB_TABS: &str = "auxio_lib_tabs";
    /// `SearchSettings`: the previous single search filter.
    pub const SEARCH_FILTER: &str = "KEY_SEARCH_FILTER";
}

/// Integer codes (`IntegerTable.kt`).
pub mod codes {
    /// `LocationMode.SAF`.
    pub const LOCATION_MODE_SAF: i32 = 0xA127;
    /// `LocationMode.MEDIA_STORE`.
    pub const LOCATION_MODE_MEDIA_STORE: i32 = 0xA128;
    /// `MediaStore.FilterMode.INCLUDE`.
    pub const FILTER_MODE_INCLUDE: i32 = 0xA129;
    /// `MediaStore.FilterMode.EXCLUDE`.
    pub const FILTER_MODE_EXCLUDE: i32 = 0xA12A;
    /// Sort mode codes.
    pub const SORT_BY_NAME: i32 = 0xA10C;
    /// Sort mode code.
    pub const SORT_BY_ARTIST: i32 = 0xA10D;
    /// Sort mode code.
    pub const SORT_BY_ALBUM: i32 = 0xA10E;
    /// Sort mode code.
    pub const SORT_BY_YEAR: i32 = 0xA10F;
    /// Sort mode code.
    pub const SORT_BY_DURATION: i32 = 0xA114;
    /// Sort mode code.
    pub const SORT_BY_COUNT: i32 = 0xA115;
    /// Sort mode code.
    pub const SORT_BY_DISC: i32 = 0xA116;
    /// Sort mode code.
    pub const SORT_BY_TRACK: i32 = 0xA117;
    /// Sort mode code.
    pub const SORT_BY_DATE_ADDED: i32 = 0xA118;
    /// `MusicType.SONGS`.
    pub const MUSIC_TYPE_SONGS: i32 = 0xA10B;
    /// `MusicType.ALBUMS`.
    pub const MUSIC_TYPE_ALBUMS: i32 = 0xA10A;
    /// `MusicType.ARTISTS`.
    pub const MUSIC_TYPE_ARTISTS: i32 = 0xA109;
    /// `MusicType.GENRES`.
    pub const MUSIC_TYPE_GENRES: i32 = 0xA108;
    /// `MusicType.PLAYLISTS`.
    pub const MUSIC_TYPE_PLAYLISTS: i32 = 0xA107;
    /// Playback notification id.
    pub const PLAYBACK_NOTIFICATION: i32 = 0xA0A0;
    /// Indexer notification id.
    pub const INDEXER_NOTIFICATION: i32 = 0xA0A1;
    /// Lockscreen full-screen notification id.
    pub const LOCKSCREEN_NOTIFICATION: i32 = 0xA0A2;
    /// Service start id: activity.
    pub const START_ID_ACTIVITY: i32 = 0xA050;
    /// Service start id: Tasker.
    pub const START_ID_TASKER: i32 = 0xA051;
    /// Service start id: media button.
    pub const START_ID_MEDIA_BUTTON: i32 = 0xA052;
}

/// `AppCompatDelegate.MODE_NIGHT_FOLLOW_SYSTEM`.
pub const THEME_AUTO: i32 = -1;
/// `AppCompatDelegate.MODE_NIGHT_NO`.
pub const THEME_LIGHT: i32 = 1;
/// `AppCompatDelegate.MODE_NIGHT_YES`.
pub const THEME_DARK: i32 = 2;
