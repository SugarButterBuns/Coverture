//! Playback-related enums and user settings (`RepeatMode`, `ActionMode`, `PlaySong`,
//! `PlaybackSettings`), including the original SharedPreferences keys, integer codes and defaults so
//! the app layer can keep reading the settings written by Coverture 1.x.

use crate::replaygain::{ReplayGainMode, ReplayGainPreAmp};

/// Integer codes from the original `IntegerTable`. These are persisted in SharedPreferences and
/// must not change.
pub mod int_codes {
    /// `RepeatMode.NONE`
    pub const REPEAT_MODE_NONE: i32 = 0xA100;
    /// `RepeatMode.ALL`
    pub const REPEAT_MODE_ALL: i32 = 0xA101;
    /// `RepeatMode.TRACK`
    pub const REPEAT_MODE_TRACK: i32 = 0xA102;
    /// Legacy `MusicMode.SONGS` (migrated to `PlaySong` in 3.2.0)
    pub const MUSIC_MODE_SONGS: i32 = 0xA10B;
    /// Legacy `MusicMode.ALBUMS`
    pub const MUSIC_MODE_ALBUMS: i32 = 0xA10A;
    /// Legacy `MusicMode.ARTISTS`
    pub const MUSIC_MODE_ARTISTS: i32 = 0xA109;
    /// Legacy `MusicMode.GENRES`
    pub const MUSIC_MODE_GENRES: i32 = 0xA108;
    /// Legacy `MusicMode.PLAYLISTS`
    pub const MUSIC_MODE_PLAYLISTS: i32 = 0xA107;
    /// `ReplayGainMode.OFF`
    pub const REPLAY_GAIN_MODE_OFF: i32 = 0xA110;
    /// `ReplayGainMode.TRACK`
    pub const REPLAY_GAIN_MODE_TRACK: i32 = 0xA111;
    /// `ReplayGainMode.ALBUM`
    pub const REPLAY_GAIN_MODE_ALBUM: i32 = 0xA112;
    /// `ReplayGainMode.DYNAMIC`
    pub const REPLAY_GAIN_MODE_DYNAMIC: i32 = 0xA113;
    /// `ActionMode.NEXT`
    pub const ACTION_MODE_NEXT: i32 = 0xA119;
    /// `ActionMode.REPEAT`
    pub const ACTION_MODE_REPEAT: i32 = 0xA11A;
    /// `ActionMode.SHUFFLE`
    pub const ACTION_MODE_SHUFFLE: i32 = 0xA11B;
    /// `PlaySong.FromAll`
    pub const PLAY_SONG_FROM_ALL: i32 = 0xA11F;
    /// `PlaySong.FromAlbum`
    pub const PLAY_SONG_FROM_ALBUM: i32 = 0xA120;
    /// `PlaySong.FromArtist`
    pub const PLAY_SONG_FROM_ARTIST: i32 = 0xA121;
    /// `PlaySong.FromGenre`
    pub const PLAY_SONG_FROM_GENRE: i32 = 0xA122;
    /// `PlaySong.FromPlaylist`
    pub const PLAY_SONG_FROM_PLAYLIST: i32 = 0xA123;
    /// `PlaySong.ByItself`
    pub const PLAY_SONG_BY_ITSELF: i32 = 0xA124;
}

/// SharedPreferences keys used by the original `PlaybackSettingsImpl` (from `settings.xml`).
pub mod keys {
    /// Bar action (`ActionMode` int code). Default: `NEXT`.
    pub const BAR_ACTION: &str = "auxio_bar_action";
    /// Headset autoplay (bool). Default: `false`.
    pub const HEADSET_AUTOPLAY: &str = "auxio_headset_autoplay";
    /// ReplayGain mode (`ReplayGainMode` int code). Default: `DYNAMIC`.
    pub const REPLAY_GAIN: &str = "auxio_replay_gain";
    /// Pre-amp with tags (float dB). Default: `0`.
    pub const PRE_AMP_WITH: &str = "auxio_pre_amp_with";
    /// Pre-amp without tags (float dB). Default: `0`.
    pub const PRE_AMP_WITHOUT: &str = "auxio_pre_amp_without";
    /// Play in list with (`PlaySong` int code). Default: `FromAll`.
    pub const PLAY_IN_LIST_WITH: &str = "auxio_play_in_list_with";
    /// Play in parent with (`PlaySong` int code). Default: none (follow the UI context).
    pub const PLAY_IN_PARENT_WITH: &str = "auxio_play_in_parent_with";
    /// Keep shuffle (bool). Default: `true`.
    pub const KEEP_SHUFFLE: &str = "KEY_KEEP_SHUFFLE";
    /// Rewind with previous (bool). Default: `true`.
    pub const REWIND_PREV: &str = "KEY_PREV_REWIND";
    /// Pause on repeat (bool). Default: `false`.
    pub const REPEAT_PAUSE: &str = "KEY_LOOP_PAUSE";
    /// Remember pause (bool). Default: `false`.
    pub const REMEMBER_PAUSE: &str = "auxio_remember_pause";
    /// Exit on task removal (bool). Default: `false`.
    pub const TASK_EXIT: &str = "auxio_task_exit";
    /// Lockscreen player (bool, Coverture). Default: `false`.
    pub const LOCKSCREEN_PLAYER: &str = "coverture_lockscreen_player";
    /// Pre-3.2.0 key migrated into [`PLAY_IN_LIST_WITH`].
    pub const OLD_LIB_MUSIC_PLAYBACK_MODE: &str = "auxio_library_playback_mode";
    /// Pre-3.2.0 key migrated into [`PLAY_IN_PARENT_WITH`].
    pub const OLD_DETAIL_MUSIC_PLAYBACK_MODE: &str = "auxio_detail_playback_mode";
}

/// The repeat configuration.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum RepeatMode {
    /// Do not repeat. Songs are played immediately, and playback is paused when the queue repeats.
    #[default]
    None,
    /// Repeat the whole queue. Playback continues when the queue repeats.
    All,
    /// Repeat the current song until skipped. If configured, playback pauses when the song repeats.
    Track,
}

impl RepeatMode {
    /// Cycle to the next mode: `None -> All -> Track -> None`.
    pub fn increment(self) -> Self {
        match self {
            RepeatMode::None => RepeatMode::All,
            RepeatMode::All => RepeatMode::Track,
            RepeatMode::Track => RepeatMode::None,
        }
    }

    /// The integer code of this mode.
    pub fn int_code(self) -> i32 {
        match self {
            RepeatMode::None => int_codes::REPEAT_MODE_NONE,
            RepeatMode::All => int_codes::REPEAT_MODE_ALL,
            RepeatMode::Track => int_codes::REPEAT_MODE_TRACK,
        }
    }

    /// Parse an integer code. Returns `None` if invalid.
    pub fn from_int_code(code: i32) -> Option<Self> {
        match code {
            int_codes::REPEAT_MODE_NONE => Some(RepeatMode::None),
            int_codes::REPEAT_MODE_ALL => Some(RepeatMode::All),
            int_codes::REPEAT_MODE_TRACK => Some(RepeatMode::Track),
            _ => None,
        }
    }

    /// The enum constant name used by the original Room database (`NONE`, `ALL`, `TRACK`).
    pub fn name(self) -> &'static str {
        match self {
            RepeatMode::None => "NONE",
            RepeatMode::All => "ALL",
            RepeatMode::Track => "TRACK",
        }
    }

    /// Parse a constant name produced by [`name`](Self::name).
    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "NONE" => Some(RepeatMode::None),
            "ALL" => Some(RepeatMode::All),
            "TRACK" => Some(RepeatMode::Track),
            _ => None,
        }
    }
}

/// What kind of "secondary" action to show in a UI context (e.g. the playback bar).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ActionMode {
    /// A "skip next" button.
    #[default]
    Next,
    /// A repeat mode button.
    Repeat,
    /// A shuffle button.
    Shuffle,
}

impl ActionMode {
    /// The integer code of this mode.
    pub fn int_code(self) -> i32 {
        match self {
            ActionMode::Next => int_codes::ACTION_MODE_NEXT,
            ActionMode::Repeat => int_codes::ACTION_MODE_REPEAT,
            ActionMode::Shuffle => int_codes::ACTION_MODE_SHUFFLE,
        }
    }

    /// Parse an integer code. Returns `None` if invalid.
    pub fn from_int_code(code: i32) -> Option<Self> {
        match code {
            int_codes::ACTION_MODE_NEXT => Some(ActionMode::Next),
            int_codes::ACTION_MODE_REPEAT => Some(ActionMode::Repeat),
            int_codes::ACTION_MODE_SHUFFLE => Some(ActionMode::Shuffle),
            _ => None,
        }
    }
}

/// How to play a song (the original `PlaySong`). `P` is the app's reference to a music parent
/// (artist, genre or playlist), e.g. a UID string or a library object.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum PlaySong<P> {
    /// Play the song from the entire library.
    FromAll,
    /// Play the song from its album.
    FromAlbum,
    /// Play the song from one of its artists. `None` means ask the user if there are several.
    FromArtist(Option<P>),
    /// Play the song from one of its genres. `None` means ask the user if there are several.
    FromGenre(Option<P>),
    /// Play the song from a given playlist.
    FromPlaylist(P),
    /// Only play the song by itself.
    ByItself,
}

/// What kind of music a `PlaySong` `which` parameter refers to, for [`PlaySong::from_int_code`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WhichKind {
    /// The `which` value is an artist.
    Artist,
    /// The `which` value is a genre.
    Genre,
    /// The `which` value is a playlist.
    Playlist,
    /// The `which` value is something else (e.g. an album).
    Other,
}

impl<P> PlaySong<P> {
    /// The integer code of this instance.
    pub fn int_code(&self) -> i32 {
        match self {
            PlaySong::FromAll => int_codes::PLAY_SONG_FROM_ALL,
            PlaySong::FromAlbum => int_codes::PLAY_SONG_FROM_ALBUM,
            PlaySong::FromArtist(_) => int_codes::PLAY_SONG_FROM_ARTIST,
            PlaySong::FromGenre(_) => int_codes::PLAY_SONG_FROM_GENRE,
            PlaySong::FromPlaylist(_) => int_codes::PLAY_SONG_FROM_PLAYLIST,
            PlaySong::ByItself => int_codes::PLAY_SONG_BY_ITSELF,
        }
    }

    /// Convert an integer code into an instance, optionally populating it with `which` (of kind
    /// `which_kind`). As in the original, a `which` of the wrong kind makes the result invalid,
    /// and `FromPlaylist` requires a playlist.
    pub fn from_int_code(code: i32, which: Option<(P, WhichKind)>) -> Option<Self> {
        match code {
            int_codes::PLAY_SONG_BY_ITSELF => Some(PlaySong::ByItself),
            int_codes::PLAY_SONG_FROM_ALL => Some(PlaySong::FromAll),
            int_codes::PLAY_SONG_FROM_ALBUM => Some(PlaySong::FromAlbum),
            int_codes::PLAY_SONG_FROM_ARTIST => match which {
                None => Some(PlaySong::FromArtist(None)),
                Some((p, WhichKind::Artist)) => Some(PlaySong::FromArtist(Some(p))),
                Some(_) => None,
            },
            int_codes::PLAY_SONG_FROM_GENRE => match which {
                None => Some(PlaySong::FromGenre(None)),
                Some((p, WhichKind::Genre)) => Some(PlaySong::FromGenre(Some(p))),
                Some(_) => None,
            },
            int_codes::PLAY_SONG_FROM_PLAYLIST => match which {
                Some((p, WhichKind::Playlist)) => Some(PlaySong::FromPlaylist(p)),
                _ => None,
            },
            _ => None,
        }
    }
}

/// Read access to a SharedPreferences-like store, for [`PlaybackSettings::load`].
pub trait SettingsSource {
    /// Read an int, or `default` if absent.
    fn get_int(&self, key: &str, default: i32) -> i32;
    /// Read a bool, or `default` if absent.
    fn get_bool(&self, key: &str, default: bool) -> bool;
    /// Read a float, or `default` if absent.
    fn get_float(&self, key: &str, default: f32) -> f32;
    /// Whether the key is present.
    fn contains(&self, key: &str) -> bool;
}

/// Write access to a SharedPreferences-like store, for [`PlaybackSettings::migrate`].
pub trait SettingsStore: SettingsSource {
    /// Write an int.
    fn put_int(&mut self, key: &str, value: i32);
    /// Remove a key.
    fn remove(&mut self, key: &str);
}

/// User configuration of the playback system (the original `PlaybackSettings`), as plain values.
///
/// `play_in_list_with` / `in_parent_playback_mode` hold `PlaySong` int codes because their payload
/// (the parent) is resolved by the UI layer; use [`PlaySong::from_int_code`].
#[derive(Clone, Debug, PartialEq)]
pub struct PlaybackSettings {
    /// The action to display on the playback bar.
    pub bar_action: ActionMode,
    /// Whether to start playback when a headset is plugged in.
    pub headset_autoplay: bool,
    /// The ReplayGain mode.
    pub replay_gain_mode: ReplayGainMode,
    /// The ReplayGain pre-amp.
    pub replay_gain_pre_amp: ReplayGainPreAmp,
    /// How to play a song from a general list of songs (`PlaySong` int code). Default `FromAll`.
    pub play_in_list_with: i32,
    /// How to play a song from a parent item (`PlaySong` int code), or `None` to follow the UI
    /// context.
    pub in_parent_playback_mode: Option<i32>,
    /// Whether to keep shuffle on when playing a new song (`ShuffleMode::Implicit`).
    pub keep_shuffle: bool,
    /// Whether "previous" rewinds the current song first (if more than 3 s in).
    pub rewind_with_prev: bool,
    /// Whether playback pauses each time a song repeats in [`RepeatMode::Track`].
    pub pause_on_repeat: bool,
    /// Whether to keep the play/pause state when skipping or editing the queue.
    pub remember_pause: bool,
    /// Whether to always exit when the task is removed, even if playing.
    pub exit_on_task_removal: bool,
    /// Whether to show the full-artwork player over the lock screen (Coverture).
    pub lockscreen_player: bool,
}

impl Default for PlaybackSettings {
    fn default() -> Self {
        Self {
            bar_action: ActionMode::Next,
            headset_autoplay: false,
            replay_gain_mode: ReplayGainMode::Dynamic,
            replay_gain_pre_amp: ReplayGainPreAmp { with: 0.0, without: 0.0 },
            play_in_list_with: int_codes::PLAY_SONG_FROM_ALL,
            in_parent_playback_mode: None,
            keep_shuffle: true,
            rewind_with_prev: true,
            pause_on_repeat: false,
            remember_pause: false,
            exit_on_task_removal: false,
            lockscreen_player: false,
        }
    }
}

impl PlaybackSettings {
    /// Read the settings from a SharedPreferences-like store with the original keys and defaults.
    pub fn load(src: &dyn SettingsSource) -> Self {
        let valid_play_song = |code: i32| PlaySong::<()>::from_int_code(code, None).map(|_| code);
        let play_in_list_with = valid_play_song(src.get_int(keys::PLAY_IN_LIST_WITH, i32::MIN))
            .unwrap_or(int_codes::PLAY_SONG_FROM_ALL);
        let in_parent_playback_mode =
            valid_play_song(src.get_int(keys::PLAY_IN_PARENT_WITH, i32::MIN));
        Self {
            bar_action: ActionMode::from_int_code(src.get_int(keys::BAR_ACTION, i32::MIN))
                .unwrap_or(ActionMode::Next),
            headset_autoplay: src.get_bool(keys::HEADSET_AUTOPLAY, false),
            replay_gain_mode: ReplayGainMode::from_int_code(src.get_int(keys::REPLAY_GAIN, i32::MIN))
                .unwrap_or(ReplayGainMode::Dynamic),
            replay_gain_pre_amp: ReplayGainPreAmp {
                with: src.get_float(keys::PRE_AMP_WITH, 0.0),
                without: src.get_float(keys::PRE_AMP_WITHOUT, 0.0),
            },
            play_in_list_with,
            in_parent_playback_mode,
            keep_shuffle: src.get_bool(keys::KEEP_SHUFFLE, true),
            rewind_with_prev: src.get_bool(keys::REWIND_PREV, true),
            pause_on_repeat: src.get_bool(keys::REPEAT_PAUSE, false),
            remember_pause: src.get_bool(keys::REMEMBER_PAUSE, false),
            exit_on_task_removal: src.get_bool(keys::TASK_EXIT, false),
            lockscreen_player: src.get_bool(keys::LOCKSCREEN_PLAYER, false),
        }
    }

    /// Port of `PlaybackSettingsImpl.migrate`: converts the pre-3.2.0 `MusicMode` keys into
    /// `PlaySong` codes.
    pub fn migrate(store: &mut dyn SettingsStore) {
        fn migrate_music_mode(code: i32) -> Option<i32> {
            match code {
                int_codes::MUSIC_MODE_SONGS => Some(int_codes::PLAY_SONG_FROM_ALL),
                int_codes::MUSIC_MODE_ALBUMS => Some(int_codes::PLAY_SONG_FROM_ALBUM),
                int_codes::MUSIC_MODE_ARTISTS => Some(int_codes::PLAY_SONG_FROM_ARTIST),
                int_codes::MUSIC_MODE_GENRES => Some(int_codes::PLAY_SONG_FROM_GENRE),
                _ => None,
            }
        }
        for (old, new) in [
            (keys::OLD_LIB_MUSIC_PLAYBACK_MODE, keys::PLAY_IN_LIST_WITH),
            (keys::OLD_DETAIL_MUSIC_PLAYBACK_MODE, keys::PLAY_IN_PARENT_WITH),
        ] {
            if store.contains(old) {
                let mode = migrate_music_mode(store.get_int(old, i32::MIN));
                store.put_int(new, mode.unwrap_or(i32::MIN));
                store.remove(old);
            }
        }
    }
}
