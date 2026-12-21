//! Android Auto / media browser support (`MusicBrowser`, `TabNode`, `MediaSessionUID`,
//! `MediaItemTranslation`) and the media session command helpers of `MediaSessionInterface`.

use musikr::tag::Name;
use musikr::{Library, Uid};
use playback::{PlaybackCommand, RepeatMode, ShuffleMode};

use super::{HomeViewModel, artist_info};
use crate::format;
use crate::model::{Music, MusicType};
use crate::player::{CommandFactory, SongTrack};
use crate::runtime::AppRuntime;
use crate::text::Text;

/// The application id used in legacy media ids and extras keys.
pub const APP_ID: &str = "io.github.sugarbutterbuns.coverture";

/// A browsable category (`TabNode`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TabNode {
    /// The root (`root` / `tt`), titled `info_app_name`.
    Root,
    /// Overflow tabs (`more` / `tm`), titled `lbl_more`.
    More,
    /// A home tab (`home/<intCode>` / `t{s,a,r,g,p}`).
    Home(MusicType),
}

impl TabNode {
    /// The long id.
    pub fn id(self) -> String {
        match self {
            TabNode::Root => "root".into(),
            TabNode::More => "more".into(),
            TabNode::Home(t) => format!("home/{}", t.int_code()),
        }
    }

    /// The short id.
    pub fn micro_id(self) -> String {
        match self {
            TabNode::Root => "tt".into(),
            TabNode::More => "tm".into(),
            TabNode::Home(t) => format!(
                "t{}",
                match t {
                    MusicType::Songs => 's',
                    MusicType::Albums => 'a',
                    MusicType::Artists => 'r',
                    MusicType::Genres => 'g',
                    MusicType::Playlists => 'p',
                }
            ),
        }
    }

    /// The title.
    pub fn title(self) -> Text {
        match self {
            TabNode::Root => Text::res("info_app_name"),
            TabNode::More => Text::res("lbl_more"),
            TabNode::Home(t) => t.label(),
        }
    }

    /// The icon (bitmap drawable name).
    pub fn icon(self) -> Option<&'static str> {
        Some(match self {
            TabNode::Root => return None,
            TabNode::More => "ic_more_bitmap_24",
            TabNode::Home(MusicType::Songs) => "ic_song_bitmap_24",
            TabNode::Home(MusicType::Albums) => "ic_album_bitmap_24",
            TabNode::Home(MusicType::Artists) => "ic_artist_bitmap_24",
            TabNode::Home(MusicType::Genres) => "ic_genre_bitmap_24",
            TabNode::Home(MusicType::Playlists) => "ic_playlist_bitmap_24",
        })
    }

    /// Parse either id form.
    pub fn parse(s: &str) -> Option<TabNode> {
        if let Some(rest) = s.strip_prefix('t') {
            return match rest.chars().next() {
                Some('t') => Some(TabNode::Root),
                Some('m') => Some(TabNode::More),
                Some('s') => Some(TabNode::Home(MusicType::Songs)),
                Some('a') => Some(TabNode::Home(MusicType::Albums)),
                Some('r') => Some(TabNode::Home(MusicType::Artists)),
                Some('g') => Some(TabNode::Home(MusicType::Genres)),
                Some('p') => Some(TabNode::Home(MusicType::Playlists)),
                _ => None,
            };
        }
        match s {
            "root" => Some(TabNode::Root),
            "more" => Some(TabNode::More),
            _ if s.starts_with("home") => {
                let parts: Vec<&str> = s.split('/').collect();
                if parts.len() != 2 {
                    return None;
                }
                MusicType::from_int_code(parts[1].parse().ok()?).map(TabNode::Home)
            }
            _ => None,
        }
    }
}

/// A media id (`MediaSessionUID`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MediaSessionUid {
    /// A category.
    Tab(TabNode),
    /// A music item.
    Item(Uid),
}

impl std::fmt::Display for MediaSessionUid {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            MediaSessionUid::Tab(t) => write!(f, "mc{}", t.micro_id()),
            MediaSessionUid::Item(u) => write!(f, "mi{u}"),
        }
    }
}

impl MediaSessionUid {
    /// Parse a media id (short and legacy long forms).
    pub fn parse(s: &str) -> Option<MediaSessionUid> {
        if let Some(rest) = s.strip_prefix("mc") {
            return (!rest.is_empty()).then(|| TabNode::parse(rest).map(MediaSessionUid::Tab)).flatten();
        }
        if let Some(rest) = s.strip_prefix("mi") {
            return (!rest.is_empty()).then(|| Uid::parse(rest).map(MediaSessionUid::Item)).flatten();
        }
        let (kind, rest) = s.split_once(':')?;
        if kind == format!("{APP_ID}.category") {
            TabNode::parse(rest).map(MediaSessionUid::Tab)
        } else if kind == format!("{APP_ID}.item") {
            Uid::parse(rest).map(MediaSessionUid::Item)
        } else {
            None
        }
    }
}

/// `KEY_CHILD_OF` extras key: the parent a song was browsed from.
pub const KEY_CHILD_OF: &str = "io.github.sugarbutterbuns.coverture.key.CHILD_OF";
/// `KEY_QUEUE_POS` extras key on queue items.
pub const KEY_QUEUE_POS: &str = "io.github.sugarbutterbuns.coverture.metadata.QUEUE_POS";

/// A browse tree entry (`MediaItem`).
#[derive(Clone, Debug, PartialEq)]
pub struct MediaItem {
    /// The media id.
    pub id: MediaSessionUid,
    /// Title.
    pub title: Text,
    /// Subtitle.
    pub subtitle: Option<Text>,
    /// Description.
    pub description: Option<Text>,
    /// Playable (songs) or browsable.
    pub playable: bool,
    /// Content URI of a song.
    pub media_uri: Option<String>,
    /// Cover id for the artwork provider (`CoverProvider.CONTENT_URI/<id>`).
    pub cover_id: Option<String>,
    /// Category icon.
    pub icon: Option<&'static str>,
    /// Group title (`DESCRIPTION_EXTRAS_KEY_CONTENT_STYLE_GROUP_TITLE`).
    pub group_title: Option<Text>,
    /// `KEY_CHILD_OF` extra.
    pub child_of: Option<MediaSessionUid>,
    /// Categories use the list item style.
    pub category_list_style: bool,
}

fn tab_item(node: TabNode) -> MediaItem {
    MediaItem {
        id: MediaSessionUid::Tab(node),
        title: node.title(),
        subtitle: None,
        description: None,
        playable: false,
        media_uri: None,
        cover_id: None,
        icon: node.icon(),
        group_title: None,
        child_of: None,
        category_list_style: true,
    }
}

/// Describe a music item.
pub fn media_item(lib: &Library, music: &Music, group: Option<Text>, child_of: Option<Uid>) -> Option<MediaItem> {
    let first = |c: &musikr::covers::CoverCollection| c.first().map(|c| c.id().to_owned());
    let count = |n: usize| if n == 0 { Text::res("def_song_count") } else { Text::plural("fmt_song_count", n) };
    let (uid, title, subtitle, description, playable, media_uri, cover_id) = match music {
        Music::Song(s) => {
            let song = lib.song(*s);
            (
                song.uid,
                format::name(&song.name),
                Some(format::artist_names(lib, &song.artists)),
                Some(format::name(&lib.album(song.album).name)),
                true,
                Some(song.uri.clone()),
                song.cover.as_ref().map(|c| c.id().to_owned()),
            )
        }
        Music::Album(a) => {
            let album = lib.album(*a);
            (
                album.uid,
                format::name(&album.name),
                Some(format::artist_names(lib, &album.artists)),
                Some(Text::plural("fmt_song_count", album.songs.len())),
                false,
                None,
                first(&album.covers),
            )
        }
        Music::Artist(a) => {
            let artist = lib.artist(*a);
            (
                artist.uid,
                format::name(&artist.name),
                Some(artist_info(lib, *a)),
                Some(format::genre_names(lib, &artist.genres)),
                false,
                None,
                first(&artist.covers),
            )
        }
        Music::Genre(g) => {
            let genre = lib.genre(*g);
            (genre.uid, format::name(&genre.name), Some(count(genre.songs.len())), None, false, None, first(&genre.covers))
        }
        Music::Playlist(p) => {
            let p = lib.find_playlist(p)?;
            (
                p.uid,
                format::name(&p.name),
                Some(count(p.songs.len())),
                // The original passed milliseconds to formatDurationDs (a bug); this formats ms.
                Some(Text::raw(format::duration_ms(p.duration_ms, true))),
                false,
                None,
                first(&p.covers),
            )
        }
    };
    Some(MediaItem {
        id: MediaSessionUid::Item(uid),
        title,
        subtitle,
        description,
        playable,
        media_uri,
        cover_id,
        icon: None,
        group_title: group,
        child_of: child_of.map(MediaSessionUid::Item),
        category_list_style: false,
    })
}

/// The browse tree (`MusicBrowser`). Uses the home lists for tab contents.
pub struct MusicBrowser {
    rt: AppRuntime,
    home: HomeViewModel,
}

impl MusicBrowser {
    /// Create it.
    pub fn new(rt: &AppRuntime) -> Self {
        MusicBrowser { rt: rt.clone(), home: HomeViewModel::new(rt) }
    }

    /// The root id.
    pub fn root_id() -> String {
        MediaSessionUid::Tab(TabNode::Root).to_string()
    }

    /// `getItem`.
    pub fn item(&self, media_id: &str) -> Option<MediaItem> {
        match MediaSessionUid::parse(media_id)? {
            MediaSessionUid::Tab(node) => Some(tab_item(node)),
            MediaSessionUid::Item(uid) => {
                let lib = self.rt.library()?;
                let music = lib.find(&uid).map(Music::from)?;
                media_item(&lib, &music, None, None)
            }
        }
    }

    /// `getChildren` (`None`: unknown id). `max_tabs` is the host's root child limit.
    pub fn children(&self, parent_id: &str, max_tabs: usize) -> Option<Vec<MediaItem>> {
        match MediaSessionUid::parse(parent_id)? {
            MediaSessionUid::Tab(node) => Some(self.category(node, max_tabs)),
            MediaSessionUid::Item(uid) => self.detail_children(&uid),
        }
    }

    fn category(&self, node: TabNode, max_tabs: usize) -> Vec<MediaItem> {
        let tabs = self.home.tabs();
        match node {
            TabNode::Root => {
                if max_tabs < tabs.len() {
                    let mut v: Vec<_> =
                        tabs.iter().take(max_tabs.saturating_sub(1)).map(|t| tab_item(TabNode::Home(*t))).collect();
                    v.push(tab_item(TabNode::More));
                    v
                } else {
                    tabs.iter().map(|t| tab_item(TabNode::Home(*t))).collect()
                }
            }
            TabNode::More => tabs.iter().skip(max_tabs.saturating_sub(1)).map(|t| tab_item(TabNode::Home(*t))).collect(),
            TabNode::Home(t) => {
                let Some(lib) = self.home.library() else { return Vec::new() };
                self.home.list(t).iter().filter_map(|m| media_item(&lib, m, None, None)).collect()
            }
        }
    }

    fn detail_children(&self, uid: &Uid) -> Option<Vec<MediaItem>> {
        use super::detail::{DetailKind, DetailViewModel};
        let lib = self.rt.library()?;
        let kind = match lib.find(uid)? {
            musikr::MusicRef::Album(_) => DetailKind::Album,
            musikr::MusicRef::Artist(_) => DetailKind::Artist,
            musikr::MusicRef::Genre(_) => DetailKind::Genre,
            musikr::MusicRef::Playlist(_) => DetailKind::Playlist,
            musikr::MusicRef::Song(_) => return None,
        };
        let detail = DetailViewModel::new(&self.rt);
        match kind {
            DetailKind::Album => detail.set_album(uid),
            DetailKind::Artist => detail.set_artist(uid),
            DetailKind::Genre => detail.set_genre(uid),
            DetailKind::Playlist => detail.set_playlist(uid),
        };
        let view = detail.view(kind)?;
        let lib = detail.library()?;
        let mut out = Vec::new();
        let mut group: Option<Text> = None;
        let mut has_discs = false;
        for item in view.items {
            match item {
                super::Item::Header { title, .. } => group = Some(title),
                super::Item::Disc { title, .. } => {
                    has_discs = true;
                    group = Some(title)
                }
                super::Item::Divider => {}
                super::Item::Music(row) => {
                    let child_of = matches!(row.music, Music::Song(_)).then_some(*uid);
                    let _ = has_discs;
                    if let Some(m) = media_item(&lib, &row.music, group.clone(), child_of) {
                        out.push(m);
                    }
                }
            }
        }
        Some(out)
    }
}

// --- media session commands ---

/// `expandMusicIntoCommand` / `expandSongIntoCommand` for `onPlayFromMediaId`.
pub fn play_from_media_id(rt: &AppRuntime, media_id: &str, child_of: Option<&str>) -> Option<PlaybackCommand<SongTrack>> {
    let MediaSessionUid::Item(uid) = MediaSessionUid::parse(media_id)? else { return None };
    let parent = child_of.and_then(MediaSessionUid::parse).and_then(|p| match p {
        MediaSessionUid::Item(u) => Some(u),
        _ => None,
    });
    let lib = rt.library()?;
    let factory = rt.command_factory()?;
    let music = lib.find(&uid).map(Music::from)?;
    let parent = parent.and_then(|p| lib.find(&p)).map(Music::from).filter(|m| !matches!(m, Music::Song(_)));
    expand(&lib, &factory, &music, parent)
}

fn expand(lib: &Library, f: &CommandFactory, music: &Music, parent: Option<Music>) -> Option<PlaybackCommand<SongTrack>> {
    let mode = ShuffleMode::Implicit;
    match music {
        Music::Song(s) => match parent {
            Some(Music::Album(_)) => f.song_from_album(*s, mode),
            Some(Music::Artist(a)) => f
                .song_from_artist(*s, Some(a), mode)
                .or_else(|| f.song_from_artist(*s, lib.song(*s).artists.first().copied(), mode)),
            Some(Music::Genre(g)) => f
                .song_from_genre(*s, Some(g), mode)
                .or_else(|| f.song_from_genre(*s, lib.song(*s).genres.first().copied(), mode)),
            Some(Music::Playlist(p)) => f.song_from_playlist(*s, &p, mode),
            _ => f.song_from_all(*s, mode),
        },
        Music::Album(a) => f.album(*a, mode),
        Music::Artist(a) => f.artist(*a, mode),
        Music::Genre(g) => f.genre(*g, mode),
        Music::Playlist(p) => f.playlist(p, mode),
    }
}

/// The voice search focus (`MediaStore.EXTRA_MEDIA_FOCUS`) and its fields.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SearchExtras {
    /// `vnd.android.cursor.item/audio`, `.../album`, `.../artist`, `.../genre`, `.../playlist`.
    pub focus: Option<String>,
    /// `EXTRA_MEDIA_TITLE`.
    pub title: Option<String>,
    /// `EXTRA_MEDIA_ALBUM`.
    pub album: Option<String>,
    /// `EXTRA_MEDIA_ARTIST`.
    pub artist: Option<String>,
    /// `EXTRA_MEDIA_GENRE`.
    pub genre: Option<String>,
    /// `EXTRA_MEDIA_PLAYLIST`.
    pub playlist: Option<String>,
}

/// Apache commons-text `JaroWinklerSimilarity.apply`.
pub fn jaro_winkler(left: &str, right: &str) -> f64 {
    let a: Vec<char> = left.chars().collect();
    let b: Vec<char> = right.chars().collect();
    if a == b {
        return 1.0;
    }
    let (max, min) = if a.len() > b.len() { (&a, &b) } else { (&b, &a) };
    let range = (max.len() / 2).saturating_sub(1);
    let mut match_indexes = vec![-1isize; min.len()];
    let mut match_flags = vec![false; max.len()];
    let mut matches = 0usize;
    for (mi, c1) in min.iter().enumerate() {
        let lo = mi.saturating_sub(range);
        let hi = (mi + range + 1).min(max.len());
        for xi in lo..hi {
            if !match_flags[xi] && *c1 == max[xi] {
                match_indexes[mi] = xi as isize;
                match_flags[xi] = true;
                matches += 1;
                break;
            }
        }
    }
    if matches == 0 {
        return 0.0;
    }
    let ms1: Vec<char> = (0..min.len()).filter(|i| match_indexes[*i] != -1).map(|i| min[i]).collect();
    let ms2: Vec<char> = (0..max.len()).filter(|i| match_flags[*i]).map(|i| max[i]).collect();
    let transpositions = ms1.iter().zip(&ms2).filter(|(x, y)| x != y).count();
    let mut prefix = 0;
    for i in 0..min.len() {
        if a[i] == b[i] {
            prefix += 1;
        } else {
            break;
        }
    }
    let m = matches as f64;
    let j = (m / a.len() as f64 + m / b.len() as f64 + (m - (transpositions / 2) as f64) / m) / 3.0;
    if j < 0.7 { j } else { j + 0.1_f64 * (prefix.min(4) as f64) * (1.0 - j) }
}

/// `onPlayFromSearch` (`expandSearchInfoCommand`).
pub fn play_from_search(rt: &AppRuntime, query: &str, extras: &SearchExtras) -> Option<PlaybackCommand<SongTrack>> {
    let lib = rt.library()?;
    let f = rt.command_factory()?;
    if query.trim().is_empty() {
        return f.all(ShuffleMode::On);
    }
    let localizer = rt.localizer().clone();
    let fuzzy = |name: &Name, q: &Option<String>| -> f64 {
        q.as_ref().map_or(0.0, |q| jaro_winkler(&format::name(name).resolve(&*localizer), q))
    };
    let artists_max = |artists: &[musikr::ArtistId], q: &Option<String>| {
        artists.iter().map(|a| fuzzy(&lib.artist(*a).name, q)).fold(f64::NEG_INFINITY, f64::max).max(0.0)
    };
    // `maxByOrNull` keeps the first maximum.
    fn best<T: Copy>(items: impl Iterator<Item = T>, score: impl Fn(T) -> f64) -> Option<T> {
        let mut out: Option<(T, f64)> = None;
        for i in items {
            let s = score(i);
            if out.is_none_or(|(_, b)| s > b) {
                out = Some((i, s));
            }
        }
        out.map(|(i, _)| i)
    }
    let songs = || (0..lib.songs().len() as u32).map(musikr::SongId);
    let albums = || (0..lib.albums().len() as u32).map(musikr::AlbumId);
    match extras.focus.as_deref() {
        Some("vnd.android.cursor.item/audio") => {
            if let Some(s) = best(songs(), |s| {
                let song = lib.song(s);
                fuzzy(&song.name, &extras.title)
                    + fuzzy(&lib.album(song.album).name, &extras.album)
                    + artists_max(&song.artists, &extras.artist)
            }) {
                return expand(&lib, &f, &Music::Song(s), None);
            }
        }
        Some("vnd.android.cursor.item/album") => {
            if let Some(a) = best(albums(), |a| {
                let album = lib.album(a);
                fuzzy(&album.name, &extras.album) + artists_max(&album.artists, &extras.artist)
            }) {
                return f.album(a, ShuffleMode::Off);
            }
        }
        Some("vnd.android.cursor.item/artist") => {
            if let Some(a) =
                best((0..lib.artists().len() as u32).map(musikr::ArtistId), |a| fuzzy(&lib.artist(a).name, &extras.artist))
            {
                return f.artist(a, ShuffleMode::Off);
            }
        }
        Some("vnd.android.cursor.item/genre") => {
            if let Some(g) =
                best((0..lib.genres().len() as u32).map(musikr::GenreId), |g| fuzzy(&lib.genre(g).name, &extras.genre))
            {
                return f.genre(g, ShuffleMode::Off);
            }
        }
        Some("vnd.android.cursor.item/playlist") => {
            if let Some(i) = best(0..lib.playlists().len(), |i| fuzzy(&lib.playlists()[i].name, &extras.playlist)) {
                return f.playlist(&lib.playlists()[i].uid, ShuffleMode::Off);
            }
        }
        _ => {}
    }
    let q = Some(query.to_owned());
    let mut all: Vec<Music> = songs().map(Music::Song).collect();
    all.extend(albums().map(Music::Album));
    all.extend((0..lib.artists().len() as u32).map(|a| Music::Artist(musikr::ArtistId(a))));
    all.extend((0..lib.genres().len() as u32).map(|g| Music::Genre(musikr::GenreId(g))));
    all.extend(lib.playlists().iter().map(|p| Music::Playlist(p.uid)));
    let name_of = |m: &Music| -> Option<Name> {
        Some(match m {
            Music::Song(s) => lib.song(*s).name.clone(),
            Music::Album(a) => lib.album(*a).name.clone(),
            Music::Artist(a) => lib.artist(*a).name.clone(),
            Music::Genre(g) => lib.genre(*g).name.clone(),
            Music::Playlist(p) => lib.find_playlist(p)?.name.clone(),
        })
    };
    best(0..all.len(), |i| name_of(&all[i]).map_or(0.0, |n| fuzzy(&n, &q)))
        .and_then(|i| expand(&lib, &f, &all[i], None))
        .or_else(|| f.all(ShuffleMode::On))
}

/// `onAddQueueItem`: add a song by media id.
pub fn add_queue_item(rt: &AppRuntime, media_id: &str) {
    let Some(MediaSessionUid::Item(uid)) = MediaSessionUid::parse(media_id) else { return };
    let (Some(lib), Some(f)) = (rt.library(), rt.command_factory()) else { return };
    if let Some(s) = lib.find_song(&uid) {
        rt.playback().add_to_queue(f.tracks_for(&[s]));
    }
}

/// `onRemoveQueueItem`: by queue position, else the first occurrence of the media id.
pub fn remove_queue_item(rt: &AppRuntime, queue_pos: Option<usize>, media_id: &str) {
    if let Some(at) = queue_pos {
        return rt.playback().remove_queue_item(at);
    }
    let Some(MediaSessionUid::Item(uid)) = MediaSessionUid::parse(media_id) else { return };
    let uid = uid.to_string();
    if let Some(at) = rt.playback().queue().iter().position(|t| playback::Track::uid(&**t) == uid) {
        rt.playback().remove_queue_item(at);
    }
}

/// `onSetRepeatMode` (`PlaybackStateCompat` codes: NONE 0, ONE 1, ALL 2, GROUP 3).
pub fn repeat_from_session(mode: i32) -> RepeatMode {
    match mode {
        2 | 3 => RepeatMode::All,
        1 => RepeatMode::Track,
        _ => RepeatMode::None,
    }
}

/// `onSetShuffleMode` (ALL 1, GROUP 2).
pub fn shuffle_from_session(mode: i32) -> bool {
    mode == 1 || mode == 2
}

/// `onRewind`: back to the start and play.
pub fn rewind(rt: &AppRuntime) {
    rt.playback().seek_to(0);
    rt.playback().set_playing(true);
}

/// Media session metadata of the current song (`MediaSessionHolder.updateMediaMetadata`).
#[derive(Clone, Debug, PartialEq)]
pub struct SessionMetadata {
    /// Title.
    pub title: Text,
    /// Artists.
    pub artist: Text,
    /// Album.
    pub album: Text,
    /// Album artists.
    pub album_artist: Text,
    /// Genres.
    pub genre: Text,
    /// Duration.
    pub duration_ms: i64,
    /// Track number.
    pub track: Option<i32>,
    /// Disc number.
    pub disc: Option<i32>,
    /// Date text.
    pub date: Option<Text>,
    /// Year.
    pub year: Option<i32>,
    /// Parent name or `lbl_all_songs` (shown as the display description).
    pub parent: Text,
    /// Cover id.
    pub cover_id: Option<String>,
}

/// Metadata for the current song.
pub fn session_metadata(rt: &AppRuntime) -> Option<SessionMetadata> {
    let track = rt.playback().current_song()?;
    let lib = track.library();
    let song = track.song();
    let album = lib.album(song.album);
    let parent = rt
        .playback()
        .parent()
        .and_then(|p| crate::player::ParentRef::from_parent(&p, lib))
        .and_then(|p| match p {
            crate::player::ParentRef::Album(a) => Some(format::name(&lib.album(a).name)),
            crate::player::ParentRef::Artist(a) => Some(format::name(&lib.artist(a).name)),
            crate::player::ParentRef::Genre(g) => Some(format::name(&lib.genre(g).name)),
            crate::player::ParentRef::Playlist(p) => lib.find_playlist(&p).map(|p| format::name(&p.name)),
        })
        .unwrap_or_else(|| Text::res("lbl_all_songs"));
    Some(SessionMetadata {
        title: format::name(&song.name),
        artist: format::artist_names(lib, &song.artists),
        album: format::name(&album.name),
        album_artist: format::artist_names(lib, &album.artists),
        genre: format::genre_names(lib, &song.genres),
        duration_ms: song.duration_ms,
        track: song.track,
        disc: song.disc.as_ref().map(|d| d.number),
        date: song.date.as_ref().map(format::date),
        year: song.date.as_ref().map(|d| d.year()),
        parent,
        cover_id: song.cover.as_ref().map(|c| c.id().to_owned()),
    })
}

/// Media session custom actions and broadcast actions (`PlaybackActions`).
pub mod actions {
    /// Cycle repeat.
    pub const INC_REPEAT_MODE: &str = "io.github.sugarbutterbuns.coverture.action.LOOP";
    /// Toggle shuffle.
    pub const INVERT_SHUFFLE: &str = "io.github.sugarbutterbuns.coverture.action.SHUFFLE";
    /// Previous.
    pub const SKIP_PREV: &str = "io.github.sugarbutterbuns.coverture.action.PREV";
    /// Play / pause.
    pub const PLAY_PAUSE: &str = "io.github.sugarbutterbuns.coverture.action.PLAY_PAUSE";
    /// Next.
    pub const SKIP_NEXT: &str = "io.github.sugarbutterbuns.coverture.action.NEXT";
    /// Stop and exit.
    pub const EXIT: &str = "io.github.sugarbutterbuns.coverture.action.EXIT";
    /// The "shuffle all" launcher shortcut intent key.
    pub const SHORTCUT_SHUFFLE: &str = "io.github.sugarbutterbuns.coverture.action.SHUFFLE_ALL";
}

/// Handle a playback broadcast / custom action. Returns `false` for unknown actions.
pub fn handle_action(rt: &AppRuntime, action: &str) -> bool {
    let pm = rt.playback();
    match action {
        actions::INC_REPEAT_MODE => pm.toggle_repeat_mode(),
        actions::INVERT_SHUFFLE => pm.toggle_shuffled(),
        actions::SKIP_PREV => pm.prev(),
        actions::PLAY_PAUSE => pm.toggle_playing(),
        actions::SKIP_NEXT => pm.next(),
        actions::EXIT => pm.end_session(),
        _ => return false,
    }
    true
}
