//! Small app-level types: music types, home tabs, accents, item references.

use musikr::{AlbumId, ArtistId, GenreId, Library, MusicRef, SongId, Uid};

use crate::settings::keys::codes;
use crate::text::Text;

/// A kind of music item (`MusicType`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum MusicType {
    /// Songs.
    Songs,
    /// Albums.
    Albums,
    /// Artists.
    Artists,
    /// Genres.
    Genres,
    /// Playlists.
    Playlists,
}

impl MusicType {
    /// All types, in tab table order.
    pub const ALL: [MusicType; 5] =
        [MusicType::Songs, MusicType::Albums, MusicType::Artists, MusicType::Genres, MusicType::Playlists];

    /// The integer code (`IntegerTable.MUSIC_MODE_*`).
    pub fn int_code(self) -> i32 {
        match self {
            MusicType::Songs => codes::MUSIC_TYPE_SONGS,
            MusicType::Albums => codes::MUSIC_TYPE_ALBUMS,
            MusicType::Artists => codes::MUSIC_TYPE_ARTISTS,
            MusicType::Genres => codes::MUSIC_TYPE_GENRES,
            MusicType::Playlists => codes::MUSIC_TYPE_PLAYLISTS,
        }
    }

    /// Parse an integer code.
    pub fn from_int_code(code: i32) -> Option<MusicType> {
        Self::ALL.into_iter().find(|t| t.int_code() == code)
    }

    /// The plural label (`lbl_songs`, ...).
    pub fn label_key(self) -> &'static str {
        match self {
            MusicType::Songs => "lbl_songs",
            MusicType::Albums => "lbl_albums",
            MusicType::Artists => "lbl_artists",
            MusicType::Genres => "lbl_genres",
            MusicType::Playlists => "lbl_playlists",
        }
    }

    /// The plural label as text.
    pub fn label(self) -> Text {
        Text::res(self.label_key())
    }

    /// The search filter bit (`SearchSettings`).
    pub fn search_bit(self) -> i32 {
        match self {
            MusicType::Songs => 0b00001,
            MusicType::Albums => 0b00010,
            MusicType::Artists => 0b00100,
            MusicType::Genres => 0b01000,
            MusicType::Playlists => 0b10000,
        }
    }

    fn table_index(self) -> i32 {
        Self::ALL.iter().position(|t| *t == self).unwrap() as i32
    }
}

/// A home tab with its visibility (`Tab`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Tab {
    /// The music type shown by the tab.
    pub kind: MusicType,
    /// Whether the tab is visible.
    pub visible: bool,
}

impl Tab {
    /// Number of chunks minus one (`MAX_SEQUENCE_IDX`).
    pub const MAX_SEQUENCE_IDX: i32 = 4;
    /// The default sequence: every tab visible in table order.
    pub const SEQUENCE_DEFAULT: i32 = 0b1000_1001_1010_1011_1100;

    /// A visible tab.
    pub fn visible(kind: MusicType) -> Tab {
        Tab { kind, visible: true }
    }

    /// An invisible tab.
    pub fn invisible(kind: MusicType) -> Tab {
        Tab { kind, visible: false }
    }

    /// `Tab.toIntCode`.
    pub fn to_int_code(tabs: &[Tab]) -> i32 {
        let mut seen = Vec::new();
        let mut sequence = 0i32;
        let mut shift = Self::MAX_SEQUENCE_IDX * 4;
        for tab in tabs {
            if seen.contains(&tab.kind) {
                continue;
            }
            seen.push(tab.kind);
            let bin = if tab.visible { (1 << 3) | tab.kind.table_index() } else { tab.kind.table_index() };
            if shift >= 0 {
                sequence |= bin << shift;
            }
            shift -= 4;
        }
        sequence
    }

    /// `Tab.fromIntCode`: `None` if fewer than four distinct tabs could be parsed.
    pub fn from_int_code(code: i32) -> Option<Vec<Tab>> {
        let mut tabs: Vec<Tab> = Vec::new();
        let mut shift = Self::MAX_SEQUENCE_IDX * 4;
        while shift >= 0 {
            let chunk = (code >> shift) & 0b1111;
            if let Some(kind) = MusicType::ALL.get((chunk & 7) as usize).copied()
                && !tabs.iter().any(|t| t.kind == kind)
            {
                tabs.push(Tab { kind, visible: chunk & (1 << 3) != 0 });
            }
            shift -= 4;
        }
        if tabs.len() < Self::MAX_SEQUENCE_IDX as usize {
            return None;
        }
        Some(tabs)
    }

    /// The default tabs.
    pub fn defaults() -> Vec<Tab> {
        Self::from_int_code(Self::SEQUENCE_DEFAULT).unwrap()
    }
}

/// Where music is loaded from (`LocationMode`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum LocationMode {
    /// Folders picked with the system file picker (the default).
    #[default]
    Saf,
    /// The system media database.
    MediaStore,
}

impl LocationMode {
    /// The integer code.
    pub fn int_code(self) -> i32 {
        match self {
            LocationMode::Saf => codes::LOCATION_MODE_SAF,
            LocationMode::MediaStore => codes::LOCATION_MODE_MEDIA_STORE,
        }
    }

    /// Parse an integer code.
    pub fn from_int_code(code: i32) -> Option<LocationMode> {
        match code {
            codes::LOCATION_MODE_SAF => Some(LocationMode::Saf),
            codes::LOCATION_MODE_MEDIA_STORE => Some(LocationMode::MediaStore),
            _ => None,
        }
    }
}

/// An accent color (`Accent`), by index into the original's 17-entry table.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Accent(pub i32);

impl Accent {
    /// Color name keys, by index.
    pub const NAMES: [&'static str; 17] = [
        "clr_red",
        "clr_pink",
        "clr_purple",
        "clr_deep_purple",
        "clr_indigo",
        "clr_blue",
        "clr_deep_blue",
        "clr_cyan",
        "clr_teal",
        "clr_green",
        "clr_deep_green",
        "clr_lime",
        "clr_yellow",
        "clr_orange",
        "clr_brown",
        "clr_grey",
        "clr_dynamic",
    ];

    /// Light-theme primary colors (`colors_ui.xml`, `*_primary`), ARGB. The dynamic accent has no
    /// fixed color; blue is used where a fixed one is needed.
    pub const PRIMARY: [u32; 17] = [
        0xFF904A42, 0xFF8E4956, 0xFF7B4E7F, 0xFF68548E, 0xFF515B92, 0xFF37618E, 0xFF136682, 0xFF006877,
        0xFF006B5F, 0xFF3C6838, 0xFF4A672D, 0xFF5B631E, 0xFF7D570D, 0xFF88511D, 0xFF604238, 0xFF505151,
        0xFF37618E,
    ];

    /// The index of the dynamic (Material You) accent.
    pub const DYNAMIC: i32 = 16;

    /// Number of selectable accents on this platform (`Accent.MAX`): the dynamic accent requires
    /// Android 12 (API 31).
    pub fn max(sdk: Option<u32>) -> i32 {
        if sdk.is_some_and(|s| s >= 31) { 17 } else { 16 }
    }

    /// The default accent (`Accent.DEFAULT`): dynamic on Android 12+, otherwise blue.
    pub fn default_for(sdk: Option<u32>) -> Accent {
        if sdk.is_some_and(|s| s >= 31) { Accent(Self::DYNAMIC) } else { Accent(5) }
    }

    /// `Accent.from`: out-of-range indices fall back to the default.
    pub fn from_index(index: i32, sdk: Option<u32>) -> Accent {
        if index < 0 || index > Self::max(sdk) - 1 { Self::default_for(sdk) } else { Accent(index) }
    }

    /// The color name.
    pub fn name(self) -> Text {
        Text::res(Self::NAMES.get(self.0 as usize).copied().unwrap_or("clr_blue"))
    }

    /// The light primary color.
    pub fn primary_argb(self) -> u32 {
        Self::PRIMARY.get(self.0 as usize).copied().unwrap_or(Self::PRIMARY[5])
    }

    /// All selectable accents on this platform.
    pub fn all(sdk: Option<u32>) -> Vec<Accent> {
        (0..Self::max(sdk)).map(Accent).collect()
    }
}

/// A reference to a music item in a library snapshot.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Music {
    /// A song.
    Song(SongId),
    /// An album.
    Album(AlbumId),
    /// An artist.
    Artist(ArtistId),
    /// A genre.
    Genre(GenreId),
    /// A playlist (by UID: playlists are not arena-allocated).
    Playlist(Uid),
}

impl Music {
    /// The item's UID.
    pub fn uid(&self, library: &Library) -> Uid {
        match self {
            Music::Song(s) => library.song(*s).uid,
            Music::Album(a) => library.album(*a).uid,
            Music::Artist(a) => library.artist(*a).uid,
            Music::Genre(g) => library.genre(*g).uid,
            Music::Playlist(p) => *p,
        }
    }

    /// The music type.
    pub fn kind(&self) -> MusicType {
        match self {
            Music::Song(_) => MusicType::Songs,
            Music::Album(_) => MusicType::Albums,
            Music::Artist(_) => MusicType::Artists,
            Music::Genre(_) => MusicType::Genres,
            Music::Playlist(_) => MusicType::Playlists,
        }
    }

    /// Re-find this item (by UID) in another library snapshot.
    pub fn resolve_in(&self, old: &Library, new: &Library) -> Option<Music> {
        let uid = self.uid(old);
        new.find(&uid).map(Music::from)
    }

    /// The songs of this item (songs of a parent in their stored order).
    pub fn songs(&self, library: &Library) -> Vec<SongId> {
        match self {
            Music::Song(s) => vec![*s],
            Music::Album(a) => library.album(*a).songs.clone(),
            Music::Artist(a) => library.artist(*a).songs.clone(),
            Music::Genre(g) => library.genre(*g).songs.clone(),
            Music::Playlist(p) => library.find_playlist(p).map(|p| p.songs.clone()).unwrap_or_default(),
        }
    }

    /// The display name.
    pub fn name(&self, library: &Library) -> Text {
        match self {
            Music::Song(s) => crate::format::name(&library.song(*s).name),
            Music::Album(a) => crate::format::name(&library.album(*a).name),
            Music::Artist(a) => crate::format::name(&library.artist(*a).name),
            Music::Genre(g) => crate::format::name(&library.genre(*g).name),
            Music::Playlist(p) => {
                library.find_playlist(p).map(|p| crate::format::name(&p.name)).unwrap_or_else(Text::empty)
            }
        }
    }
}

impl From<MusicRef> for Music {
    fn from(r: MusicRef) -> Self {
        match r {
            MusicRef::Song(s) => Music::Song(s),
            MusicRef::Album(a) => Music::Album(a),
            MusicRef::Artist(a) => Music::Artist(a),
            MusicRef::Genre(g) => Music::Genre(g),
            MusicRef::Playlist(p) => Music::Playlist(p),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tab_codes() {
        let tabs = Tab::defaults();
        assert_eq!(tabs.len(), 5);
        assert!(tabs.iter().all(|t| t.visible));
        assert_eq!(tabs.iter().map(|t| t.kind).collect::<Vec<_>>(), MusicType::ALL.to_vec());
        assert_eq!(Tab::to_int_code(&tabs), Tab::SEQUENCE_DEFAULT);
        let custom = vec![
            Tab::visible(MusicType::Playlists),
            Tab::invisible(MusicType::Songs),
            Tab::visible(MusicType::Genres),
            Tab::visible(MusicType::Albums),
            Tab::invisible(MusicType::Artists),
        ];
        assert_eq!(Tab::from_int_code(Tab::to_int_code(&custom)), Some(custom));
        assert_eq!(Tab::from_int_code(0b1000_1000_1000), None);
    }

    #[test]
    fn accents() {
        assert_eq!(Accent::default_for(Some(33)), Accent(16));
        assert_eq!(Accent::default_for(Some(30)), Accent(5));
        assert_eq!(Accent::from_index(16, Some(30)), Accent(5));
        assert_eq!(Accent::from_index(16, Some(31)), Accent(16));
        assert_eq!(Accent::from_index(3, None), Accent(3));
    }
}
