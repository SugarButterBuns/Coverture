//! `MusicViewModel`: indexing state, library statistics and playlist operations.

use std::sync::{Arc, Mutex};

use musikr::Uid;
use musikr::playlist::m3u::ExportConfig;

use crate::music::{IndexingState, MusicEvent};
use crate::platform::{PlatformRequest, PlatformResponse};
use crate::runtime::{AppEvent, AppRuntime};
use crate::text::Text;
use crate::util::{Event, Notifier, Subscription};

/// Library statistics (`MusicViewModel.Statistics`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Statistics {
    /// Song count.
    pub songs: usize,
    /// Album count.
    pub albums: usize,
    /// Artist count.
    pub artists: usize,
    /// Genre count.
    pub genres: usize,
    /// Total duration.
    pub duration_ms: i64,
    /// Total size.
    pub total_size_bytes: i64,
}

/// Why a new playlist is being created.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NewReason {
    /// "New playlist".
    New,
    /// From "add to playlist".
    Add,
    /// From an imported file.
    Import,
}

/// Why a playlist is being renamed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RenameReason {
    /// The rename action.
    Action,
    /// Importing into an existing playlist with a different name.
    Import,
}

/// Dialogs the UI must open (`PlaylistDecision`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PlaylistDecision {
    /// The new playlist dialog.
    New {
        /// Songs to put in it.
        songs: Vec<Uid>,
        /// A name to pre-fill.
        template: Option<String>,
        /// Why.
        reason: NewReason,
    },
    /// Pick an M3U file to import (the UI may instead call
    /// [`MusicViewModel::pick_and_import`], which asks the platform).
    Import {
        /// The playlist to import into, if any.
        target: Option<Uid>,
    },
    /// The rename dialog.
    Rename {
        /// The playlist.
        playlist: Uid,
        /// A name to pre-fill.
        template: Option<String>,
        /// Songs to write into the playlist after renaming.
        apply_songs: Vec<Uid>,
        /// Why.
        reason: RenameReason,
    },
    /// The export dialog.
    Export(Uid),
    /// The delete confirmation dialog.
    Delete(Uid),
    /// The "add to playlist" picker.
    Add(Vec<Uid>),
}

/// Toast results (`PlaylistMessage`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlaylistMessage {
    /// `lng_playlist_created`.
    NewPlaylistSuccess,
    /// `lng_playlist_imported`.
    ImportSuccess,
    /// `err_import_failed`.
    ImportFailed,
    /// `lng_playlist_renamed`.
    RenameSuccess,
    /// `lng_playlist_deleted`.
    DeleteSuccess,
    /// `lng_playlist_added`.
    AddSuccess,
    /// `lng_playlist_exported`.
    ExportSuccess,
    /// `err_export_failed`.
    ExportFailed,
}

impl PlaylistMessage {
    /// The toast text.
    pub fn text(self) -> Text {
        Text::res(match self {
            PlaylistMessage::NewPlaylistSuccess => "lng_playlist_created",
            PlaylistMessage::ImportSuccess => "lng_playlist_imported",
            PlaylistMessage::ImportFailed => "err_import_failed",
            PlaylistMessage::RenameSuccess => "lng_playlist_renamed",
            PlaylistMessage::DeleteSuccess => "lng_playlist_deleted",
            PlaylistMessage::AddSuccess => "lng_playlist_added",
            PlaylistMessage::ExportSuccess => "lng_playlist_exported",
            PlaylistMessage::ExportFailed => "err_export_failed",
        })
    }
}

#[derive(Default)]
struct State {
    indexing: Option<IndexingState>,
    statistics: Option<Statistics>,
}

/// The music view model.
#[derive(Clone)]
pub struct MusicViewModel {
    rt: AppRuntime,
    state: Arc<Mutex<State>>,
    notifier: Notifier,
    /// Pending dialog (`playlistDecision`).
    pub playlist_decision: Arc<Event<PlaylistDecision>>,
    /// Pending toast (`playlistMessage`). The view model does not toast by itself.
    pub playlist_message: Arc<Event<PlaylistMessage>>,
    _sub: Arc<Subscription>,
}

impl MusicViewModel {
    /// Create it.
    pub fn new(rt: &AppRuntime) -> Self {
        let state = Arc::new(Mutex::new(State {
            indexing: rt.music().indexing_state(),
            statistics: rt.library().map(|l| statistics(&l)),
        }));
        let notifier = Notifier::new();
        let (s, n, r) = (state.clone(), notifier.clone(), rt.clone());
        let sub = rt.subscribe(move |e| match e {
            AppEvent::Music(MusicEvent::IndexingChanged(st)) => {
                s.lock().unwrap().indexing = Some(st.clone());
                n.notify();
            }
            AppEvent::Music(MusicEvent::LibraryChanged(c)) if c.device => {
                if let Some(l) = r.library() {
                    s.lock().unwrap().statistics = Some(statistics(&l));
                    n.notify();
                }
            }
            _ => {}
        });
        MusicViewModel {
            rt: rt.clone(),
            state,
            notifier,
            playlist_decision: Arc::new(Event::default()),
            playlist_message: Arc::new(Event::default()),
            _sub: Arc::new(sub),
        }
    }

    /// Change notification.
    pub fn notifier(&self) -> &Notifier {
        &self.notifier
    }

    /// The indexing state.
    pub fn indexing_state(&self) -> Option<IndexingState> {
        self.state.lock().unwrap().indexing.clone()
    }

    /// Library statistics (after the first load).
    pub fn statistics(&self) -> Option<Statistics> {
        self.state.lock().unwrap().statistics
    }

    /// Reload with the cache.
    pub fn refresh(&self) {
        self.rt.refresh();
    }

    /// Full rescan.
    pub fn rescan(&self) {
        self.rt.rescan();
    }

    fn message(&self, m: PlaylistMessage) {
        self.playlist_message.put(m);
        self.notifier.notify();
    }

    fn decide(&self, d: PlaylistDecision) {
        self.playlist_decision.put(d);
        self.notifier.notify();
    }

    /// `createPlaylist`: with a name, create it; without, open the new playlist dialog.
    pub fn create_playlist(&self, name: Option<&str>, songs: &[Uid], reason: NewReason) {
        let Some(name) = name else {
            return self.decide(PlaylistDecision::New { songs: songs.to_vec(), template: None, reason });
        };
        let Some(lib) = self.rt.library() else { return };
        let ids = super::find_songs(&lib, songs);
        match self.rt.music().create_playlist(name, &ids) {
            Ok(_) => self.message(match reason {
                NewReason::New => PlaylistMessage::NewPlaylistSuccess,
                NewReason::Add => PlaylistMessage::AddSuccess,
                NewReason::Import => PlaylistMessage::ImportSuccess,
            }),
            Err(e) => log::error!("unable to create playlist: {e}"),
        }
    }

    /// `importPlaylist` without a URI: ask the UI to pick a file.
    pub fn request_import(&self, target: Option<Uid>) {
        self.decide(PlaylistDecision::Import { target });
    }

    /// Ask the platform for an M3U file and import it (what the original's file picker result
    /// handler does). Clears a pending `Import` decision.
    pub fn pick_and_import(&self, target: Option<Uid>) {
        if matches!(self.playlist_decision.peek(), Some(PlaylistDecision::Import { .. })) {
            self.playlist_decision.consume();
        }
        let this = self.clone();
        self.rt.platform().request(
            PlatformRequest::PickPlaylistFile,
            Box::new(move |r| {
                if let PlatformResponse::Uri(uri) = r {
                    this.import_playlist(&uri, target);
                }
            }),
        );
    }

    /// `importPlaylist(uri, target)`.
    pub fn import_playlist(&self, uri: &str, target: Option<Uid>) {
        let Some(imported) = self.rt.music().import_playlist(uri) else {
            return self.message(PlaylistMessage::ImportFailed);
        };
        let Some(lib) = self.rt.library() else { return };
        if imported.songs.is_empty() {
            return self.message(PlaylistMessage::ImportFailed);
        }
        let uids = super::song_uids(&lib, &imported.songs);
        match target.and_then(|t| lib.find_playlist(&t).cloned()) {
            Some(playlist) => {
                if imported.name.as_deref().is_some_and(|n| Some(n) != playlist.name.raw()) {
                    self.decide(PlaylistDecision::Rename {
                        playlist: playlist.uid,
                        template: imported.name,
                        apply_songs: uids,
                        reason: RenameReason::Import,
                    });
                } else {
                    match self.rt.music().rewrite_playlist(&playlist.uid, &imported.songs) {
                        Ok(()) => self.message(PlaylistMessage::ImportSuccess),
                        Err(e) => log::error!("unable to rewrite playlist: {e}"),
                    }
                }
            }
            None => self.decide(PlaylistDecision::New { songs: uids, template: imported.name, reason: NewReason::Import }),
        }
    }

    /// `exportPlaylist` without a destination: open the export dialog.
    pub fn request_export(&self, playlist: Uid) {
        self.decide(PlaylistDecision::Export(playlist));
    }

    /// `exportPlaylist(playlist, uri, config)`.
    pub fn export_playlist(&self, playlist: &Uid, uri: &str, config: ExportConfig) {
        let Some(p) = self.rt.library().and_then(|l| l.find_playlist(playlist).cloned()) else { return };
        if self.rt.music().export_playlist(&p, uri, config) {
            self.message(PlaylistMessage::ExportSuccess)
        } else {
            self.message(PlaylistMessage::ExportFailed)
        }
    }

    /// `renamePlaylist`: with a name, rename (and apply songs); without, open the dialog.
    pub fn rename_playlist(&self, playlist: &Uid, name: Option<&str>, apply_songs: &[Uid], reason: RenameReason) {
        let Some(name) = name else {
            return self.decide(PlaylistDecision::Rename {
                playlist: *playlist,
                template: None,
                apply_songs: apply_songs.to_vec(),
                reason,
            });
        };
        let music = self.rt.music();
        if let Err(e) = music.rename_playlist(playlist, name) {
            return log::error!("unable to rename playlist: {e}");
        }
        if !apply_songs.is_empty()
            && let Some(lib) = self.rt.library()
            && let Err(e) = music.rewrite_playlist(playlist, &super::find_songs(&lib, apply_songs))
        {
            log::error!("unable to rewrite playlist: {e}");
        }
        self.message(match reason {
            RenameReason::Action => PlaylistMessage::RenameSuccess,
            RenameReason::Import => PlaylistMessage::ImportSuccess,
        });
    }

    /// `deletePlaylist`: `rude` deletes without confirmation.
    pub fn delete_playlist(&self, playlist: &Uid, rude: bool) {
        if !rude {
            return self.decide(PlaylistDecision::Delete(*playlist));
        }
        match self.rt.music().delete_playlist(playlist) {
            Ok(()) => self.message(PlaylistMessage::DeleteSuccess),
            Err(e) => log::error!("unable to delete playlist: {e}"),
        }
    }

    /// `addToPlaylist`: with a playlist, add; without, open the picker.
    pub fn add_to_playlist(&self, songs: &[Uid], playlist: Option<&Uid>) {
        let Some(playlist) = playlist else {
            return self.decide(PlaylistDecision::Add(songs.to_vec()));
        };
        let Some(lib) = self.rt.library() else { return };
        match self.rt.music().add_to_playlist(&super::find_songs(&lib, songs), playlist) {
            Ok(()) => self.message(PlaylistMessage::AddSuccess),
            Err(e) => log::error!("unable to add to playlist: {e}"),
        }
    }

    /// `addToPlaylist` for any item (songs in the item's detail order).
    pub fn add_music_to_playlist(&self, uid: &Uid, playlist: Option<&Uid>) {
        let Some(lib) = self.rt.library() else { return };
        let Some(music) = super::find_music(&lib, uid) else { return };
        let songs = super::ordered_songs(&lib, self.rt.settings(), &music);
        self.add_to_playlist(&super::song_uids(&lib, &songs), playlist);
    }
}

fn statistics(l: &musikr::Library) -> Statistics {
    Statistics {
        songs: l.songs().len(),
        albums: l.albums().len(),
        artists: l.artists().len(),
        genres: l.genres().len(),
        duration_ms: l.songs().iter().map(|s| s.duration_ms).sum(),
        total_size_bytes: l.songs().iter().map(|s| s.size).sum(),
    }
}
