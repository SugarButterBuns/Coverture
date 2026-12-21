//! `DetailViewModel` + `DetailGenerator` (album / artist / genre / playlist screens, playlist
//! editing, song properties) and `DetailPickerViewModel` (the "which artist?" dialog).

use std::sync::{Arc, Mutex};

use musikr::tag::{Disc, Refinement, ReleaseType};
use musikr::{AlbumId, Library, SongId, Uid};
use playback::PlaySong;

use super::list::{Menu, MenuTarget};
use super::menu::{MenuContext, MenuRes, menu_for, songs_seed};
use super::{HeaderKind, Instructions, Item, PlayWith, PlayingIndicator, Row, Show, ViewModels, in_parent_playback_mode};
use crate::format;
use crate::image::CoverRequest;
use crate::model::Music;
use crate::music::MusicEvent;
use crate::player::ParentRef;
use crate::runtime::{AppEvent, AppRuntime};
use crate::settings::{ListSortKey, SettingChange};
use crate::sort::{Direction, Sort, SortDialogState, SortMode};
use crate::text::Text;
use crate::util::{Event, Notifier, Subscription};

/// Which detail screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum DetailKind {
    /// Album.
    Album,
    /// Artist.
    Artist,
    /// Genre.
    Genre,
    /// Playlist.
    Playlist,
}

impl DetailKind {
    fn sort_key(self) -> Option<ListSortKey> {
        match self {
            DetailKind::Album => Some(ListSortKey::AlbumSongs),
            DetailKind::Artist => Some(ListSortKey::ArtistSongs),
            DetailKind::Genre => Some(ListSortKey::GenreSongs),
            DetailKind::Playlist => None,
        }
    }

    fn context(self) -> MenuContext {
        match self {
            DetailKind::Album => MenuContext::AlbumDetail,
            DetailKind::Artist => MenuContext::ArtistDetail,
            DetailKind::Genre => MenuContext::GenreDetail,
            DetailKind::Playlist => MenuContext::PlaylistDetail,
        }
    }
}

/// A detail screen's header.
#[derive(Clone, Debug, PartialEq)]
pub struct DetailHeader {
    /// The item.
    pub uid: Uid,
    /// The toolbar title (the name).
    pub title: Text,
    /// The editing toolbar title (playlists, `fmt_editing`).
    pub edit_title: Option<Text>,
    /// Type line (release type, "Artist", ...).
    pub kind: Text,
    /// The name.
    pub name: Text,
    /// The subhead (album artists, artist genres), clickable for albums.
    pub subhead: Option<Text>,
    /// The info line.
    pub info: Text,
    /// The cover.
    pub cover: Option<CoverRequest>,
    /// Circular cover.
    pub circular: bool,
    /// Whether play / shuffle are enabled.
    pub playable: bool,
}

/// A detail screen.
#[derive(Clone, Debug, PartialEq)]
pub struct DetailView {
    /// The header.
    pub header: DetailHeader,
    /// The list below it.
    pub items: Vec<Item>,
}

/// A song property (`SongProperty`).
#[derive(Clone, Debug, PartialEq)]
pub struct SongProperty {
    /// The label (`lbl_name`, ...).
    pub name: Text,
    /// The value.
    pub value: Text,
    /// A secondary value (disc subtitle).
    pub subtitle: Option<Text>,
}

#[derive(Default)]
struct State {
    library: Option<Library>,
    song: Option<(Uid, Vec<SongProperty>)>,
    album: Option<DetailView>,
    artist: Option<DetailView>,
    genre: Option<DetailView>,
    playlist: Option<DetailView>,
    album_uid: Option<Uid>,
    artist_uid: Option<Uid>,
    genre_uid: Option<Uid>,
    playlist_uid: Option<Uid>,
    edited: Option<Vec<Uid>>,
}

/// The detail view model.
#[derive(Clone)]
pub struct DetailViewModel {
    rt: AppRuntime,
    state: Arc<Mutex<State>>,
    notifier: Notifier,
    /// Navigation requests (`toShow`).
    pub to_show: Arc<Event<Show>>,
    /// Per-screen list update instructions.
    pub instructions: Arc<Mutex<std::collections::HashMap<DetailKind, Instructions>>>,
    _sub: Arc<Subscription>,
}

/// The artist album categories, in display order (`DetailSection.Albums.Category`).
const CATEGORIES: [&str; 11] = [
    "lbl_albums",
    "lbl_eps",
    "lbl_singles",
    "lbl_compilations",
    "lbl_soundtracks",
    "lbl_mixes",
    "lbl_mixtapes",
    "lbl_demos",
    "lbl_appears_on",
    "lbl_live_group",
    "lbl_remix_group",
];

fn category(t: &ReleaseType) -> usize {
    let refinement = match t {
        ReleaseType::Album(r) | ReleaseType::Ep(r) | ReleaseType::Single(r) | ReleaseType::Compilation(r) => *r,
        _ => None,
    };
    match refinement {
        Some(Refinement::Live) => 9,
        Some(Refinement::Remix) => 10,
        None => match t {
            ReleaseType::Album(_) => 0,
            ReleaseType::Ep(_) => 1,
            ReleaseType::Single(_) => 2,
            ReleaseType::Compilation(_) => 3,
            ReleaseType::Soundtrack => 4,
            ReleaseType::Mix => 5,
            ReleaseType::Mixtape => 6,
            ReleaseType::Demo => 7,
        },
    }
}

/// An album detail song row (track number, featured artists).
pub fn album_song_row(lib: &Library, s: SongId) -> Row {
    let song = lib.song(s);
    let album_artists = &lib.album(song.album).artists;
    let featured: Vec<_> = song.artists.iter().copied().filter(|a| !album_artists.contains(a)).collect();
    let duration = Text::raw(format::duration_ms(song.duration_ms, false));
    let mut row = super::song_row(lib, s);
    row.number = Some(match song.track {
        Some(t) => Text::fmt("fmt_number", vec![t.into()]),
        None => Text::res("def_track"),
    });
    row.subtitle = if featured.is_empty() {
        duration.clone()
    } else {
        Text::fmt("fmt_two", vec![duration.clone().into(), format::artist_names(lib, &featured).into()])
    };
    row.duration = Some(duration);
    row
}

/// An artist detail album row (dates).
pub fn artist_album_row(lib: &Library, a: AlbumId) -> Row {
    let mut row = super::album_row(lib, a);
    row.subtitle = lib.album(a).dates.as_ref().map(format::date_range).unwrap_or_else(|| Text::res("def_date"));
    row
}

/// An artist detail song row (album name).
pub fn artist_song_row(lib: &Library, s: SongId) -> Row {
    let mut row = super::song_row(lib, s);
    row.subtitle = format::name(&lib.album(lib.song(s).album).name);
    row
}

fn push_section(items: &mut Vec<Item>, title: &'static str, kind: HeaderKind) {
    if !items.is_empty() {
        items.push(Item::Divider);
    }
    items.push(Item::Header { title: Text::res(title), kind });
}

impl DetailViewModel {
    /// Create it.
    pub fn new(rt: &AppRuntime) -> Self {
        let vm = DetailViewModel {
            rt: rt.clone(),
            state: Arc::new(Mutex::new(State::default())),
            notifier: Notifier::new(),
            to_show: Arc::new(Event::default()),
            instructions: Arc::new(Mutex::new(Default::default())),
            _sub: Arc::new(Subscription::none()),
        };
        let this = vm.clone();
        let sub = rt.subscribe(move |e| match e {
            AppEvent::Music(MusicEvent::LibraryChanged(c)) => {
                if c.device {
                    this.refresh(DetailKind::Album, false);
                    this.refresh(DetailKind::Artist, false);
                    this.refresh(DetailKind::Genre, false);
                    this.refresh_song();
                }
                if c.user {
                    this.refresh(DetailKind::Playlist, false);
                }
                this.notifier.notify();
            }
            AppEvent::Setting { change: SettingChange::ListSort(k), .. } => {
                let kind = match k {
                    ListSortKey::AlbumSongs => DetailKind::Album,
                    ListSortKey::ArtistSongs => DetailKind::Artist,
                    ListSortKey::GenreSongs => DetailKind::Genre,
                    _ => return,
                };
                this.refresh(kind, true);
                this.notifier.notify();
            }
            AppEvent::Playback(_) => this.notifier.notify(),
            _ => {}
        });
        DetailViewModel { _sub: Arc::new(sub), ..vm }
    }

    /// Change notification.
    pub fn notifier(&self) -> &Notifier {
        &self.notifier
    }

    /// Take the pending update instructions of a screen.
    pub fn take_instructions(&self, kind: DetailKind) -> Option<Instructions> {
        self.instructions.lock().unwrap().remove(&kind)
    }

    // --- navigation ---

    /// Request navigation (ignored while one is pending).
    pub fn show(&self, show: Show) {
        if self.to_show.peek().is_some() {
            return;
        }
        self.to_show.put(show);
        self.notifier.notify();
    }

    /// `showSong`: the song properties dialog.
    pub fn show_song(&self, song: &Uid) {
        self.show(Show::SongDetails(*song));
    }

    /// `showAlbum(song)`.
    pub fn show_song_album(&self, song: &Uid) {
        let Some(lib) = self.rt.library() else { return };
        let Some(s) = lib.find_song(song) else { return };
        let album = lib.album(lib.song(s).album).uid;
        self.show(Show::SongAlbumDetails { song: *song, album });
    }

    /// `showArtist(song)`: the artist, or a choice if there are several.
    pub fn show_song_artist(&self, song: &Uid) {
        let Some(lib) = self.rt.library() else { return };
        let Some(s) = lib.find_song(song) else { return };
        let artists = &lib.song(s).artists;
        if artists.len() > 1 {
            self.show(Show::SongArtistDecision(*song));
        } else if let Some(a) = artists.first() {
            self.show(Show::ArtistDetails(lib.artist(*a).uid));
        }
    }

    /// `showArtist(album)`.
    pub fn show_album_artist(&self, album: &Uid) {
        let Some(lib) = self.rt.library() else { return };
        let Some(a) = lib.find_album(album) else { return };
        let artists = &lib.album(a).artists;
        if artists.len() > 1 {
            self.show(Show::AlbumArtistDecision(*album));
        } else if let Some(ar) = artists.first() {
            self.show(Show::ArtistDetails(lib.artist(*ar).uid));
        }
    }

    /// Show any parent's detail screen.
    pub fn show_uid(&self, uid: &Uid) {
        let Some(lib) = self.rt.library() else { return };
        match super::find_music(&lib, uid) {
            Some(Music::Album(_)) => self.show(Show::AlbumDetails(*uid)),
            Some(Music::Artist(_)) => self.show(Show::ArtistDetails(*uid)),
            Some(Music::Genre(_)) => self.show(Show::GenreDetails(*uid)),
            Some(Music::Playlist(_)) => self.show(Show::PlaylistDetails(*uid)),
            Some(Music::Song(_)) => self.show(Show::SongDetails(*uid)),
            None => {}
        }
    }

    // --- song properties ---

    /// `setSong`: load the song properties dialog. `false` if the song does not exist.
    pub fn set_song(&self, uid: &Uid) -> bool {
        self.state.lock().unwrap().song = Some((*uid, Vec::new()));
        self.refresh_song();
        self.notifier.notify();
        self.song_properties().is_some()
    }

    fn refresh_song(&self) {
        let lib = self.rt.library();
        let mut st = self.state.lock().unwrap();
        let Some((uid, _)) = st.song.clone() else { return };
        let props = lib.as_ref().and_then(|l| l.find_song(&uid).map(|s| song_properties(l, s)));
        st.song = props.map(|p| (uid, p));
    }

    /// The song properties, or `None` if the song is gone (close the dialog).
    pub fn song_properties(&self) -> Option<Vec<SongProperty>> {
        self.state.lock().unwrap().song.as_ref().map(|(_, p)| p.clone()).filter(|p| !p.is_empty())
    }

    // --- detail screens ---

    /// Open an album (`setAlbum`). `false` if it does not exist (navigate up).
    pub fn set_album(&self, uid: &Uid) -> bool {
        self.set(DetailKind::Album, uid)
    }

    /// Open an artist.
    pub fn set_artist(&self, uid: &Uid) -> bool {
        self.set(DetailKind::Artist, uid)
    }

    /// Open a genre.
    pub fn set_genre(&self, uid: &Uid) -> bool {
        self.set(DetailKind::Genre, uid)
    }

    /// Open a playlist.
    pub fn set_playlist(&self, uid: &Uid) -> bool {
        self.set(DetailKind::Playlist, uid)
    }

    fn set(&self, kind: DetailKind, uid: &Uid) -> bool {
        {
            let mut guard = self.state.lock().unwrap();
            let st = &mut *guard;
            let (slot, view) = match kind {
                DetailKind::Album => (&mut st.album_uid, &st.album),
                DetailKind::Artist => (&mut st.artist_uid, &st.artist),
                DetailKind::Genre => (&mut st.genre_uid, &st.genre),
                DetailKind::Playlist => (&mut st.playlist_uid, &st.playlist),
            };
            if *slot == Some(*uid) && view.is_some() {
                return true;
            }
            *slot = Some(*uid);
        }
        self.refresh(kind, false);
        self.notifier.notify();
        self.view(kind).is_some()
    }

    /// The current screen of a kind (`None`: the item is gone, navigate up).
    pub fn view(&self, kind: DetailKind) -> Option<DetailView> {
        let st = self.state.lock().unwrap();
        match kind {
            DetailKind::Album => st.album.clone(),
            DetailKind::Artist => st.artist.clone(),
            DetailKind::Genre => st.genre.clone(),
            DetailKind::Playlist => st.playlist.clone(),
        }
    }

    /// The library the screens were built from.
    pub fn library(&self) -> Option<Library> {
        self.state.lock().unwrap().library.clone()
    }

    fn refresh(&self, kind: DetailKind, sort_changed: bool) {
        let lib = self.rt.library();
        let mut st = self.state.lock().unwrap();
        st.library = lib.clone();
        let uid = match kind {
            DetailKind::Album => st.album_uid,
            DetailKind::Artist => st.artist_uid,
            DetailKind::Genre => st.genre_uid,
            DetailKind::Playlist => st.playlist_uid,
        };
        let Some(uid) = uid else { return };
        let settings = self.rt.settings();
        let mut replace_from = None;
        let view = lib.as_ref().and_then(|lib| match kind {
            DetailKind::Album => {
                let a = lib.find_album(&uid)?;
                let album = lib.album(a);
                let songs = settings.sort(ListSortKey::AlbumSongs).sorted_songs(lib, &album.songs);
                let mut items = Vec::new();
                push_section(&mut items, "lbl_songs", HeaderKind::Sort);
                replace_from = Some(items.len());
                let mut groups: Vec<(Option<Disc>, Vec<SongId>)> = Vec::new();
                for s in &songs {
                    let d = lib.song(*s).disc.clone();
                    match groups.iter_mut().find(|(g, _)| *g == d) {
                        Some((_, v)) => v.push(*s),
                        None => groups.push((d, vec![*s])),
                    }
                }
                if groups.len() > 1 {
                    let mut first = true;
                    for (disc, songs) in groups {
                        if !first {
                            items.push(Item::Divider);
                        }
                        first = false;
                        items.push(Item::Disc {
                            title: format::disc(disc.as_ref()),
                            subtitle: disc.and_then(|d| d.name).map(Text::Raw),
                        });
                        items.extend(songs.into_iter().map(|s| Item::Music(album_song_row(lib, s))));
                    }
                } else {
                    items.extend(songs.into_iter().map(|s| Item::Music(album_song_row(lib, s))));
                }
                let name = format::name(&album.name);
                Some(DetailView {
                    header: DetailHeader {
                        uid,
                        title: name.clone(),
                        edit_title: None,
                        kind: format::release_type(&album.release_type),
                        name,
                        subhead: Some(format::artist_names(lib, &album.artists)),
                        info: Text::fmt(
                            "fmt_three",
                            vec![
                                album.dates.as_ref().map(format::date_range).unwrap_or_else(|| Text::res("def_date")).into(),
                                Text::plural("fmt_song_count", album.songs.len()).into(),
                                Text::raw(format::duration_ms(album.duration_ms, true)).into(),
                            ],
                        ),
                        cover: CoverRequest::album(lib, a),
                        circular: false,
                        playable: true,
                    },
                    items,
                })
            }
            DetailKind::Artist => {
                let a = lib.find_artist(&uid)?;
                let artist = lib.artist(a);
                let mut groups: Vec<Vec<AlbumId>> = vec![Vec::new(); CATEGORIES.len()];
                for al in &artist.explicit_albums {
                    groups[category(&lib.album(*al).release_type)].push(*al);
                }
                groups[8] = artist.implicit_albums.clone();
                let mut items = Vec::new();
                let album_sort = Sort::new(SortMode::ByDate, Direction::Descending);
                for (i, albums) in groups.iter().enumerate() {
                    if albums.is_empty() {
                        continue;
                    }
                    push_section(&mut items, CATEGORIES[i], HeaderKind::Basic);
                    items.extend(
                        album_sort.sorted_albums(lib, albums).into_iter().map(|al| Item::Music(artist_album_row(lib, al))),
                    );
                }
                if !artist.songs.is_empty() {
                    push_section(&mut items, "lbl_songs", HeaderKind::Sort);
                    replace_from = Some(items.len());
                    let songs = settings.sort(ListSortKey::ArtistSongs).sorted_songs(lib, &artist.songs);
                    items.extend(songs.into_iter().map(|s| Item::Music(artist_song_row(lib, s))));
                }
                let has_songs = !artist.songs.is_empty();
                let known_genres = artist.genres.iter().any(|g| lib.genre(*g).name.is_known());
                let name = format::name(&artist.name);
                Some(DetailView {
                    header: DetailHeader {
                        uid,
                        title: name.clone(),
                        edit_title: None,
                        kind: Text::res("lbl_artist"),
                        name,
                        subhead: (has_songs && known_genres).then(|| format::genre_names(lib, &artist.genres)),
                        info: super::artist_info(lib, a),
                        cover: CoverRequest::artist(lib, a),
                        circular: true,
                        playable: has_songs,
                    },
                    items,
                })
            }
            DetailKind::Genre => {
                let g = lib.find_genre(&uid)?;
                let genre = lib.genre(g);
                let mut items = Vec::new();
                push_section(&mut items, "lbl_artists", HeaderKind::Basic);
                let artist_sort = Sort::new(SortMode::ByName, Direction::Ascending);
                items.extend(
                    artist_sort.sorted_artists(lib, &genre.artists).into_iter().map(|a| Item::Music(super::artist_row(lib, a))),
                );
                push_section(&mut items, "lbl_songs", HeaderKind::Sort);
                replace_from = Some(items.len());
                let songs = settings.sort(ListSortKey::GenreSongs).sorted_songs(lib, &genre.songs);
                items.extend(songs.into_iter().map(|s| Item::Music(super::song_row(lib, s))));
                let name = format::name(&genre.name);
                Some(DetailView {
                    header: DetailHeader {
                        uid,
                        title: name.clone(),
                        edit_title: None,
                        kind: Text::res("lbl_genre"),
                        name,
                        subhead: None,
                        info: super::genre_info(lib, g),
                        cover: CoverRequest::genre(lib, g),
                        circular: false,
                        playable: true,
                    },
                    items,
                })
            }
            DetailKind::Playlist => {
                let p = lib.find_playlist(&uid)?;
                let edited: Option<Vec<SongId>> = st.edited.as_ref().map(|e| super::find_songs(lib, e));
                let songs = edited.clone().unwrap_or_else(|| p.songs.clone());
                let mut items = Vec::new();
                if !songs.is_empty() {
                    items.push(Item::Header { title: Text::res("lbl_songs"), kind: HeaderKind::Edit });
                    items.extend(songs.iter().map(|s| Item::Music(super::song_row(lib, *s))));
                }
                let duration: i64 =
                    if edited.is_some() { songs.iter().map(|s| lib.song(*s).duration_ms).sum() } else { p.duration_ms };
                let name = format::name(&p.name);
                let cover = match &edited {
                    Some(e) => CoverRequest::songs(lib, e, format::java_hash(&uid.to_string())),
                    None => CoverRequest::playlist(lib, &uid),
                };
                Some(DetailView {
                    header: DetailHeader {
                        uid,
                        title: name.clone(),
                        edit_title: Some(Text::fmt("fmt_editing", vec![name.clone().into()])),
                        kind: Text::res("lbl_playlist"),
                        name,
                        subhead: None,
                        info: if songs.is_empty() {
                            Text::res("def_song_count")
                        } else {
                            Text::fmt(
                                "fmt_two",
                                vec![
                                    Text::plural("fmt_song_count", songs.len()).into(),
                                    Text::raw(format::duration_ms(duration, true)).into(),
                                ],
                            )
                        },
                        cover,
                        circular: false,
                        playable: !p.songs.is_empty() && edited.is_none(),
                    },
                    items,
                })
            }
        });
        match kind {
            DetailKind::Album => st.album = view,
            DetailKind::Artist => st.artist = view,
            DetailKind::Genre => st.genre = view,
            DetailKind::Playlist => {
                if view.is_none() {
                    st.edited = None;
                }
                st.playlist = view
            }
        }
        drop(st);
        let instructions = match (sort_changed, replace_from) {
            (true, Some(from)) => Instructions::Replace { from },
            _ => Instructions::Diff,
        };
        self.instructions.lock().unwrap().insert(kind, instructions);
    }

    /// The sort of a detail screen's songs.
    pub fn sort(&self, kind: DetailKind) -> Option<Sort> {
        kind.sort_key().map(|k| self.rt.settings().sort(k))
    }

    /// The sort dialog of a detail screen. For playlists this sorts the edited playlist and
    /// has no initial selection.
    pub fn sort_dialog(&self, kind: DetailKind) -> SortDialogState {
        match kind.sort_key() {
            Some(k) => SortDialogState::new(k.choices(), Some(self.rt.settings().sort(k))),
            None => SortDialogState::new(crate::sort::choices::PLAYLIST_SONGS, None),
        }
    }

    /// Apply a sort (`applyAlbumSongSort`, ..., `applyPlaylistSongSort`).
    pub fn apply_sort(&self, kind: DetailKind, sort: Sort) {
        match kind.sort_key() {
            Some(k) => self.rt.settings().set_sort(k, sort),
            None => {
                let Some(lib) = self.rt.library() else { return };
                {
                    let mut st = self.state.lock().unwrap();
                    let Some(edited) = st.edited.as_mut() else { return };
                    let ids = super::find_songs(&lib, edited);
                    *edited = super::song_uids(&lib, &sort.sorted_songs(&lib, &ids));
                }
                self.refresh(DetailKind::Playlist, false);
                self.instructions.lock().unwrap().insert(DetailKind::Playlist, Instructions::Replace { from: 1 });
                self.notifier.notify();
            }
        }
    }

    // --- playlist editing ---

    /// Whether the playlist is being edited.
    pub fn is_editing(&self) -> bool {
        self.state.lock().unwrap().edited.is_some()
    }

    /// `startPlaylistEdit`.
    pub fn start_playlist_edit(&self) {
        let Some(lib) = self.rt.library() else { return };
        {
            let mut st = self.state.lock().unwrap();
            let Some(p) = st.playlist_uid.and_then(|u| lib.find_playlist(&u).cloned()) else { return };
            st.edited = Some(super::song_uids(&lib, &p.songs));
        }
        self.refresh(DetailKind::Playlist, false);
        self.notifier.notify();
    }

    /// `savePlaylistEdit`.
    pub fn save_playlist_edit(&self) {
        let Some(lib) = self.rt.library() else { return };
        let (uid, edited) = {
            let st = self.state.lock().unwrap();
            let (Some(u), Some(e)) = (st.playlist_uid, st.edited.clone()) else { return };
            (u, e)
        };
        if let Err(e) = self.rt.music().rewrite_playlist(&uid, &super::find_songs(&lib, &edited)) {
            log::error!("unable to save playlist: {e}");
        }
        self.state.lock().unwrap().edited = None;
        self.refresh(DetailKind::Playlist, false);
        self.notifier.notify();
    }

    /// `dropPlaylistEdit`: whether an edit was dropped (back press handling).
    pub fn drop_playlist_edit(&self) -> bool {
        if self.state.lock().unwrap().edited.take().is_none() {
            return false;
        }
        self.refresh(DetailKind::Playlist, false);
        self.notifier.notify();
        true
    }

    /// `movePlaylistSongs` (adapter positions; the header is position 0).
    pub fn move_playlist_songs(&self, from: usize, to: usize) -> bool {
        {
            let mut st = self.state.lock().unwrap();
            let Some(edited) = st.edited.as_mut() else { return false };
            let (Some(rf), Some(rt)) = (from.checked_sub(1), to.checked_sub(1)) else { return false };
            if rf >= edited.len() || rt >= edited.len() {
                return false;
            }
            let item = edited.remove(rt);
            edited.insert(rf, item);
        }
        self.refresh(DetailKind::Playlist, false);
        self.instructions.lock().unwrap().insert(DetailKind::Playlist, Instructions::Move { from, to });
        self.notifier.notify();
        true
    }

    /// `removePlaylistSong` (adapter position).
    pub fn remove_playlist_song(&self, at: usize) {
        let now_empty = {
            let mut st = self.state.lock().unwrap();
            let Some(edited) = st.edited.as_mut() else { return };
            let Some(real) = at.checked_sub(1).filter(|r| *r < edited.len()) else { return };
            edited.remove(real);
            edited.is_empty()
        };
        self.refresh(DetailKind::Playlist, false);
        let ins = if now_empty { Instructions::Remove { at: at - 1, size: 3 } } else { Instructions::Remove { at, size: 1 } };
        self.instructions.lock().unwrap().insert(DetailKind::Playlist, ins);
        self.notifier.notify();
    }

    // --- playback context ---

    /// How songs play from a detail screen (`playInAlbumWith`, ...).
    pub fn play_with(&self, kind: DetailKind) -> PlayWith {
        if let Some(p) = in_parent_playback_mode(self.rt.settings()) {
            return p;
        }
        let lib = self.rt.library();
        let st = self.state.lock().unwrap();
        let find = |u: Option<Uid>| u.zip(lib.as_ref()).and_then(|(u, l)| l.find(&u));
        match kind {
            DetailKind::Album => PlaySong::FromAlbum,
            DetailKind::Artist => PlaySong::FromArtist(match find(st.artist_uid) {
                Some(musikr::MusicRef::Artist(a)) => Some(ParentRef::Artist(a)),
                _ => None,
            }),
            DetailKind::Genre => PlaySong::FromGenre(match find(st.genre_uid) {
                Some(musikr::MusicRef::Genre(g)) => Some(ParentRef::Genre(g)),
                _ => None,
            }),
            DetailKind::Playlist => match st.playlist_uid {
                Some(p) => PlaySong::FromPlaylist(ParentRef::Playlist(p)),
                None => PlaySong::FromAll,
            },
        }
    }

    /// The "now playing" highlight of a detail screen.
    pub fn playing(&self, kind: DetailKind, playback: &super::PlaybackViewModel) -> PlayingIndicator {
        let is_playing = playback.is_playing();
        let (Some(lib), Some(song)) = (self.library(), playback.song()) else {
            return PlayingIndicator { music: None, is_playing };
        };
        let song_id = lib.find_song(&song.music_uid());
        let st = self.state.lock().unwrap();
        let parent = playback.parent();
        let current = |u: Option<Uid>| u.and_then(|u| lib.find(&u)).map(Music::from);
        let music = match kind {
            DetailKind::Album => match (parent, current(st.album_uid)) {
                (Some(ParentRef::Album(a)), Some(Music::Album(b))) if a == b => song_id.map(Music::Song),
                _ => None,
            },
            DetailKind::Artist => match (parent, current(st.artist_uid)) {
                (Some(ParentRef::Artist(a)), Some(Music::Artist(b))) if a == b => song_id.map(Music::Song),
                (Some(ParentRef::Album(a)), _) => Some(Music::Album(a)),
                _ => None,
            },
            DetailKind::Genre => match (parent, current(st.genre_uid)) {
                (Some(ParentRef::Genre(a)), Some(Music::Genre(b))) if a == b => song_id.map(Music::Song),
                (Some(ParentRef::Artist(a)), _) => Some(Music::Artist(a)),
                _ => None,
            },
            DetailKind::Playlist => match (parent, st.playlist_uid) {
                (Some(ParentRef::Playlist(a)), Some(b)) if a == b => song_id.map(Music::Song),
                _ => None,
            },
        };
        PlayingIndicator { music, is_playing }
    }
}

fn song_properties(lib: &Library, s: SongId) -> Vec<SongProperty> {
    let song = lib.song(s);
    let p = |name: &'static str, value: Text| SongProperty { name: Text::res(name), value, subtitle: None };
    let mut out = vec![
        p("lbl_name", format::name(&song.name)),
        p("lbl_album", format::name(&lib.album(song.album).name)),
        p("lbl_artists", format::artist_names(lib, &song.artists)),
        p("lbl_genres", format::genre_names(lib, &song.genres)),
    ];
    if let Some(d) = &song.date {
        out.push(p("lbl_date", format::date(d)));
    }
    if let Some(t) = song.track {
        out.push(p("lbl_track", Text::fmt("fmt_number", vec![t.into()])));
    }
    if let Some(d) = &song.disc {
        out.push(SongProperty {
            name: Text::res("lbl_disc"),
            value: Text::fmt("fmt_number", vec![d.number.into()]),
            subtitle: d.name.clone().map(Text::Raw),
        });
    }
    out.push(p("lbl_path", Text::raw(song.path.resolve())));
    out.push(p("lbl_size", Text::raw(format::file_size(song.size))));
    out.push(p("lbl_duration", Text::raw(format::duration_ms(song.duration_ms, true))));
    out.push(p("lbl_format", format::audio_format(&song.format)));
    out.push(p("lbl_bitrate", Text::fmt("fmt_bitrate", vec![song.bitrate_kbps.into()])));
    out.push(p("lbl_sample_rate", Text::fmt("fmt_sample_rate", vec![song.sample_rate_hz.into()])));
    if let Some(t) = song.replay_gain.track {
        out.push(p("lbl_replaygain_track", format::db(t)));
    }
    if let Some(a) = song.replay_gain.album {
        out.push(p("lbl_replaygain_album", format::db(a)));
    }
    out
}

impl ViewModels {
    /// A detail row was clicked (`onRealClick`).
    pub fn detail_click(&self, kind: DetailKind, uid: &Uid) {
        if !self.list.selected().is_empty() {
            return self.list.select(uid);
        }
        let Some(lib) = self.runtime.library() else { return };
        match super::find_music(&lib, uid) {
            Some(Music::Song(_)) => self.playback.play(uid, &self.detail.play_with(kind)),
            Some(_) => self.detail.show_uid(uid),
            None => {}
        }
    }

    /// A detail row's menu (`onOpenMenu`).
    pub fn detail_menu(&self, kind: DetailKind, uid: &Uid) {
        let Some(lib) = self.runtime.library() else { return };
        let Some(music) = super::find_music(&lib, uid) else { return };
        let res = menu_for(&music, kind.context());
        let target = match music {
            Music::Song(_) => MenuTarget::Song { uid: *uid, play_with: self.detail.play_with(kind) },
            Music::Album(_) => MenuTarget::Album(*uid),
            Music::Artist(_) => MenuTarget::Artist(*uid),
            Music::Genre(_) => MenuTarget::Genre(*uid),
            Music::Playlist(_) => MenuTarget::Playlist(*uid),
        };
        self.list.open_menu(Menu { res, target });
    }

    /// The detail toolbar overflow (`onOpenParentMenu`).
    pub fn detail_parent_menu(&self, kind: DetailKind) {
        let Some(view) = self.detail.view(kind) else { return };
        let uid = view.header.uid;
        let (res, target) = match kind {
            DetailKind::Album => (MenuRes::DetailAlbum, MenuTarget::Album(uid)),
            DetailKind::Artist => (MenuRes::DetailParent, MenuTarget::Artist(uid)),
            DetailKind::Genre => (MenuRes::DetailParent, MenuTarget::Genre(uid)),
            DetailKind::Playlist => (MenuRes::DetailPlaylist, MenuTarget::Playlist(uid)),
        };
        self.list.open_menu(Menu { res, target });
    }

    /// The header play / shuffle buttons.
    pub fn detail_play(&self, kind: DetailKind, shuffle: bool) {
        let Some(view) = self.detail.view(kind) else { return };
        if !view.header.playable {
            return;
        }
        let mode = if shuffle { playback::ShuffleMode::On } else { playback::ShuffleMode::Off };
        self.playback.play_parent(&view.header.uid, mode);
    }

    /// The album header subhead (artists) was clicked.
    pub fn detail_album_artists(&self) {
        if let Some(v) = self.detail.view(DetailKind::Album) {
            self.detail.show_album_artist(&v.header.uid);
        }
    }

    /// The selection-list seed for a song list cover (exposed for UIs).
    pub fn songs_cover(&self, songs: &[Uid]) -> Option<CoverRequest> {
        let lib = self.runtime.library()?;
        CoverRequest::songs(&lib, &super::find_songs(&lib, songs), songs_seed(&lib, songs))
    }
}

/// `ArtistShowChoices` + `ShowArtistDialog` (title `lbl_artists`).
#[derive(Clone)]
pub struct DetailPickerViewModel {
    rt: AppRuntime,
    item: Arc<Mutex<Option<Uid>>>,
    notifier: Notifier,
    _sub: Arc<Subscription>,
}

impl DetailPickerViewModel {
    /// Choices for a song's or album's artists (`setArtistChoiceUid`).
    pub fn new(rt: &AppRuntime, item: &Uid) -> Self {
        let valid = |rt: &AppRuntime, u: &Uid| {
            matches!(rt.library().and_then(|l| l.find(u)), Some(musikr::MusicRef::Song(_) | musikr::MusicRef::Album(_)))
        };
        let state = Arc::new(Mutex::new(valid(rt, item).then_some(*item)));
        let notifier = Notifier::new();
        let (s, n, r) = (state.clone(), notifier.clone(), rt.clone());
        let sub = rt.subscribe(move |e| {
            if let AppEvent::Music(MusicEvent::LibraryChanged(c)) = e
                && c.device
            {
                let mut st = s.lock().unwrap();
                *st = st.filter(|u| valid(&r, u));
                drop(st);
                n.notify();
            }
        });
        DetailPickerViewModel { rt: rt.clone(), item: state, notifier, _sub: Arc::new(sub) }
    }

    /// Change notification.
    pub fn notifier(&self) -> &Notifier {
        &self.notifier
    }

    /// The title.
    pub fn title(&self) -> Text {
        Text::res("lbl_artists")
    }

    /// The artist choices (empty: close the dialog).
    pub fn choices(&self) -> Vec<Row> {
        let (Some(lib), Some(uid)) = (self.rt.library(), *self.item.lock().unwrap()) else { return Vec::new() };
        let artists = match lib.find(&uid) {
            Some(musikr::MusicRef::Song(s)) => lib.song(s).artists.clone(),
            Some(musikr::MusicRef::Album(a)) => lib.album(a).artists.clone(),
            _ => return Vec::new(),
        };
        artists.into_iter().map(|a| super::artist_row(&lib, a)).collect()
    }

    /// Pick an artist: shows it.
    pub fn choose(&self, detail: &DetailViewModel, artist: &Uid) {
        detail.show(Show::ArtistDetails(*artist));
    }
}
