//! Item menus (`MenuDialogFragment` and its implementations): a header describing the item and
//! the actions of the original menu resources.

use musikr::{Library, Uid};
use playback::ShuffleMode;

use super::list::{Menu, MenuTarget};
use super::{ViewModels, artist_info, genre_info, playlist_info};
use crate::format;
use crate::image::CoverRequest;
use crate::model::Music;
use crate::text::Text;

/// The original menu resources.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MenuRes {
    /// `menu/song.xml` (home songs, search).
    Song,
    /// `menu/album_song.xml` (album detail songs).
    AlbumSong,
    /// `menu/artist_song.xml` (artist / genre detail songs).
    ArtistSong,
    /// `menu/playlist_song.xml` (playlist detail songs).
    PlaylistSong,
    /// `menu/playback_song.xml` (the playback panel overflow).
    PlaybackSong,
    /// `menu/album.xml`.
    Album,
    /// `menu/artist_album.xml` (albums in artist detail).
    ArtistAlbum,
    /// `menu/parent.xml` (artists, genres).
    Parent,
    /// `menu/playlist.xml`.
    Playlist,
    /// `menu/detail_album.xml` (album detail toolbar).
    DetailAlbum,
    /// `menu/detail_parent.xml` (artist / genre detail toolbar).
    DetailParent,
    /// `menu/detail_playlist.xml` (playlist detail toolbar).
    DetailPlaylist,
    /// `menu/selection.xml`.
    Selection,
}

/// Menu actions (the original `R.id.action_*` ids).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MenuAction {
    /// `action_play`.
    Play,
    /// `action_shuffle`.
    Shuffle,
    /// `action_detail` (parent or song details).
    Detail,
    /// `action_play_next`.
    PlayNext,
    /// `action_queue_add`.
    QueueAdd,
    /// `action_playlist_add`.
    PlaylistAdd,
    /// `action_artist_details`.
    ArtistDetails,
    /// `action_album_details`.
    AlbumDetails,
    /// `action_share`.
    Share,
    /// `action_rename`.
    Rename,
    /// `action_import`.
    Import,
    /// `action_export`.
    Export,
    /// `action_delete`.
    Delete,
}

impl MenuRes {
    /// The items, in order, with their titles.
    pub fn items(self) -> Vec<(MenuAction, &'static str)> {
        use MenuAction::*;
        let song_detail = (Detail, "lbl_song_detail");
        let parent_detail = (Detail, "lbl_parent_detail");
        let play = (Play, "lbl_play");
        let shuffle = (Shuffle, "lbl_shuffle");
        let next = (PlayNext, "lbl_play_next");
        let queue = (QueueAdd, "lbl_queue_add");
        let pl_add = (PlaylistAdd, "lbl_playlist_add");
        let artist = (ArtistDetails, "lbl_artist_details");
        let album = (AlbumDetails, "lbl_album_details");
        let share = (Share, "lbl_share");
        match self {
            MenuRes::Song | MenuRes::PlaylistSong => {
                vec![play, shuffle, next, queue, pl_add, artist, album, song_detail, share]
            }
            MenuRes::AlbumSong => vec![play, shuffle, next, queue, pl_add, artist, song_detail, share],
            MenuRes::ArtistSong => vec![play, shuffle, next, queue, pl_add, album, song_detail, share],
            MenuRes::PlaybackSong => vec![pl_add, artist, album, song_detail, share],
            MenuRes::Album => vec![play, shuffle, parent_detail, next, queue, pl_add, artist, share],
            MenuRes::ArtistAlbum | MenuRes::Parent => vec![play, shuffle, parent_detail, next, queue, pl_add, share],
            MenuRes::Playlist => vec![
                play,
                shuffle,
                parent_detail,
                next,
                queue,
                (Rename, "lbl_rename"),
                (Import, "lbl_import"),
                (Export, "lbl_export"),
                (Delete, "lbl_delete"),
                share,
            ],
            MenuRes::DetailAlbum => vec![play, shuffle, next, queue, pl_add, artist, share],
            MenuRes::DetailParent | MenuRes::Selection => vec![play, shuffle, next, queue, pl_add, share],
            MenuRes::DetailPlaylist => {
                vec![play, shuffle, next, queue, (Rename, "lbl_rename"), (Delete, "lbl_delete"), share]
            }
        }
    }
}

/// One menu entry.
#[derive(Clone, Debug, PartialEq)]
pub struct MenuEntry {
    /// The action.
    pub action: MenuAction,
    /// Its title.
    pub title: Text,
    /// Whether it can be clicked.
    pub enabled: bool,
}

/// The menu header.
#[derive(Clone, Debug, PartialEq)]
pub struct MenuHeader {
    /// The cover.
    pub cover: Option<CoverRequest>,
    /// Circular cover (artists).
    pub circular: bool,
    /// The item type ("Song", release type, "Artist"...).
    pub kind: Text,
    /// The name.
    pub name: Text,
    /// Extra info.
    pub info: Text,
}

/// A menu dialog's model.
#[derive(Clone)]
pub struct MenuViewModel {
    vms: ViewModels,
    menu: Menu,
    /// The header.
    pub header: MenuHeader,
    /// The entries.
    pub entries: Vec<MenuEntry>,
}

/// `songs.hashCode()`-like seed for song-list covers.
pub fn songs_seed(lib: &Library, songs: &[Uid]) -> i32 {
    let _ = lib;
    songs.iter().fold(1i32, |h, u| h.wrapping_mul(31).wrapping_add(format::java_hash(&u.to_string())))
}

impl MenuViewModel {
    /// Build the model for a menu request. Consumes the pending request. `None` if the item no
    /// longer exists.
    pub fn new(vms: ViewModels, menu: Menu) -> Option<Self> {
        if vms.list.menu.peek().as_ref() == Some(&menu) {
            vms.list.menu.consume();
        }
        let lib = vms.runtime.library()?;
        let (header, disabled) = match &menu.target {
            MenuTarget::Song { uid, .. } => {
                let s = lib.find_song(uid)?;
                let song = lib.song(s);
                let h = MenuHeader {
                    cover: CoverRequest::song(&lib, s),
                    circular: false,
                    kind: Text::res("lbl_song"),
                    name: format::name(&song.name),
                    info: format::artist_names(&lib, &song.artists),
                };
                (h, false)
            }
            MenuTarget::Album(uid) => {
                let a = lib.find_album(uid)?;
                let album = lib.album(a);
                let h = MenuHeader {
                    cover: CoverRequest::album(&lib, a),
                    circular: false,
                    kind: format::release_type(&album.release_type),
                    name: format::name(&album.name),
                    info: format::artist_names(&lib, &album.artists),
                };
                (h, false)
            }
            MenuTarget::Artist(uid) => {
                let a = lib.find_artist(uid)?;
                let artist = lib.artist(a);
                let h = MenuHeader {
                    cover: CoverRequest::artist(&lib, a),
                    circular: true,
                    kind: Text::res("lbl_artist"),
                    name: format::name(&artist.name),
                    info: artist_info(&lib, a),
                };
                (h, artist.songs.is_empty())
            }
            MenuTarget::Genre(uid) => {
                let g = lib.find_genre(uid)?;
                let h = MenuHeader {
                    cover: CoverRequest::genre(&lib, g),
                    circular: false,
                    kind: Text::res("lbl_genre"),
                    name: format::name(&lib.genre(g).name),
                    info: genre_info(&lib, g),
                };
                (h, false)
            }
            MenuTarget::Playlist(uid) => {
                let p = lib.find_playlist(uid)?;
                let h = MenuHeader {
                    cover: CoverRequest::playlist(&lib, uid),
                    circular: false,
                    kind: Text::res("lbl_playlist"),
                    name: format::name(&p.name),
                    info: playlist_info(p),
                };
                (h, p.songs.is_empty())
            }
            MenuTarget::Selection(songs) => {
                let ids = super::find_songs(&lib, songs);
                let h = MenuHeader {
                    cover: CoverRequest::songs(&lib, &ids, songs_seed(&lib, songs)),
                    circular: false,
                    kind: Text::res("lbl_selection"),
                    name: Text::plural("fmt_song_count", ids.len()),
                    info: Text::raw(format::duration_ms(ids.iter().map(|s| lib.song(*s).duration_ms).sum(), true)),
                };
                (h, false)
            }
        };
        let is_playlist = matches!(menu.target, MenuTarget::Playlist(_));
        let entries = menu
            .res
            .items()
            .into_iter()
            .map(|(action, title)| {
                use MenuAction::*;
                let gated = matches!(action, Play | Shuffle | PlayNext | QueueAdd | PlaylistAdd | Share)
                    || (is_playlist && action == Export);
                MenuEntry { action, title: Text::res(title), enabled: !(disabled && gated) }
            })
            .collect();
        Some(MenuViewModel { vms, menu, header, entries })
    }

    /// The request this menu was built from.
    pub fn menu(&self) -> &Menu {
        &self.menu
    }

    /// Perform an action (`onClick`). The UI should close the menu afterwards.
    pub fn click(&self, action: MenuAction) {
        if !self.entries.iter().any(|e| e.action == action && e.enabled) {
            return;
        }
        let vms = &self.vms;
        let toast = |key: &'static str| vms.runtime.platform().show_toast(Text::res(key));
        use MenuAction::*;
        match &self.menu.target {
            MenuTarget::Song { uid, play_with } => match action {
                Play => vms.playback.play_song(uid, play_with, ShuffleMode::Off),
                Shuffle => vms.playback.play_song(uid, play_with, ShuffleMode::On),
                PlayNext => {
                    vms.playback.play_next(&[*uid]);
                    toast("lng_play_next");
                }
                QueueAdd => {
                    vms.playback.add_to_queue(&[*uid]);
                    toast("lng_queue_added");
                }
                PlaylistAdd => vms.music.add_to_playlist(&[*uid], None),
                ArtistDetails => vms.detail.show_song_artist(uid),
                AlbumDetails => vms.detail.show_song_album(uid),
                Share => share(vms, &[*uid]),
                Detail => vms.detail.show_song(uid),
                _ => {}
            },
            MenuTarget::Selection(songs) => {
                vms.list.drop_selection();
                match action {
                    Play => vms.playback.play_songs(songs, ShuffleMode::Off),
                    Shuffle => vms.playback.play_songs(songs, ShuffleMode::On),
                    PlayNext => {
                        vms.playback.play_next(songs);
                        toast("lng_play_next");
                    }
                    QueueAdd => {
                        vms.playback.add_to_queue(songs);
                        toast("lng_queue_added");
                    }
                    PlaylistAdd => vms.music.add_to_playlist(songs, None),
                    Share => share(vms, songs),
                    _ => {}
                }
            }
            MenuTarget::Album(uid) | MenuTarget::Artist(uid) | MenuTarget::Genre(uid) | MenuTarget::Playlist(uid) => {
                match action {
                    Play => vms.playback.play_parent(uid, ShuffleMode::Off),
                    Shuffle => vms.playback.play_parent(uid, ShuffleMode::On),
                    Detail => vms.detail.show_uid(uid),
                    PlayNext => {
                        vms.playback.play_next_music(uid);
                        toast("lng_play_next");
                    }
                    QueueAdd => {
                        vms.playback.add_music_to_queue(uid);
                        toast("lng_queue_added");
                    }
                    PlaylistAdd => vms.music.add_music_to_playlist(uid, None),
                    ArtistDetails => vms.detail.show_album_artist(uid),
                    Share => {
                        if let Some(lib) = vms.runtime.library()
                            && let Some(m) = super::find_music(&lib, uid)
                        {
                            let songs = super::ordered_songs(&lib, vms.runtime.settings(), &m);
                            share(vms, &super::song_uids(&lib, &songs));
                        }
                    }
                    Rename => vms.music.rename_playlist(uid, None, &[], super::music::RenameReason::Action),
                    Import => vms.music.request_import(Some(*uid)),
                    Export => vms.music.request_export(*uid),
                    Delete => vms.music.delete_playlist(uid, false),
                    AlbumDetails => {}
                }
            }
        }
    }
}

/// Share songs through the platform (`Context.share`).
pub fn share(vms: &ViewModels, songs: &[Uid]) {
    let Some(lib) = vms.runtime.library() else { return };
    let items: Vec<(String, String)> = super::find_songs(&lib, songs)
        .into_iter()
        .map(|s| {
            let song = lib.song(s);
            (song.uri.clone(), song.format.mime_type().to_owned())
        })
        .collect();
    if !items.is_empty() {
        vms.runtime.platform().share(&items);
    }
}

/// Which menu a row opens in a given context.
pub fn menu_for(music: &Music, context: MenuContext) -> MenuRes {
    match (music, context) {
        (Music::Song(_), MenuContext::AlbumDetail) => MenuRes::AlbumSong,
        (Music::Song(_), MenuContext::ArtistDetail) => MenuRes::ArtistSong,
        (Music::Song(_), MenuContext::PlaylistDetail) => MenuRes::PlaylistSong,
        (Music::Song(_), _) => MenuRes::Song,
        (Music::Album(_), MenuContext::ArtistDetail) => MenuRes::ArtistAlbum,
        (Music::Album(_), _) => MenuRes::Album,
        (Music::Artist(_) | Music::Genre(_), _) => MenuRes::Parent,
        (Music::Playlist(_), _) => MenuRes::Playlist,
    }
}

/// Where a list lives (picks menus and "play with" behavior).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MenuContext {
    /// Home tabs.
    Home,
    /// Search results.
    Search,
    /// Album detail.
    AlbumDetail,
    /// Artist detail.
    ArtistDetail,
    /// Genre detail.
    GenreDetail,
    /// Playlist detail.
    PlaylistDetail,
}
