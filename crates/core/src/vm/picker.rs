//! `PlaylistPickerViewModel` and the playlist dialogs (new, rename, delete, export, add to).

use std::sync::{Arc, Mutex};

use musikr::playlist::m3u::ExportConfig;
use musikr::{Library, Uid};

use super::Row;
use super::music::{MusicViewModel, NewReason, RenameReason};
use crate::format;
use crate::music::MusicEvent;
use crate::platform::{PlatformRequest, PlatformResponse};
use crate::runtime::{AppEvent, AppRuntime};
use crate::sort::{Direction, Sort, SortMode};
use crate::text::Text;
use crate::util::{Notifier, Subscription};

/// The validated playlist name (`ChosenName`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ChosenName {
    /// A usable, trimmed name.
    Valid(String),
    /// A playlist with this (trimmed) name exists.
    AlreadyExists(String),
    /// Nothing typed.
    Empty,
    /// Only whitespace.
    Blank,
}

/// `PendingNewPlaylist`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PendingNewPlaylist {
    /// The default name (`fmt_def_playlist` with the first free number), shown as the hint.
    pub preferred_name: String,
    /// Songs.
    pub songs: Vec<Uid>,
    /// Pre-filled name.
    pub template: Option<String>,
    /// Why.
    pub reason: NewReason,
}

/// `PendingRenamePlaylist`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PendingRenamePlaylist {
    /// The playlist.
    pub playlist: Uid,
    /// Songs to apply.
    pub apply_songs: Vec<Uid>,
    /// Pre-filled name (the template or the current name).
    pub initial_name: String,
    /// Why.
    pub reason: RenameReason,
}

/// `PlaylistChoice`.
#[derive(Clone, Debug, PartialEq)]
pub struct PlaylistChoice {
    /// The playlist row.
    pub row: Row,
    /// Whether every song is already in it (drawn activated).
    pub already_added: bool,
}

#[derive(Default)]
struct State {
    pending_new: Option<PendingNewPlaylist>,
    pending_rename: Option<PendingRenamePlaylist>,
    to_export: Option<Uid>,
    export_config: Option<ExportConfig>,
    to_delete: Option<Uid>,
    chosen_name: Option<ChosenName>,
    songs_to_add: Option<Vec<Uid>>,
    choices: Vec<PlaylistChoice>,
}

/// The playlist picker view model.
#[derive(Clone)]
pub struct PlaylistPickerViewModel {
    rt: AppRuntime,
    state: Arc<Mutex<State>>,
    notifier: Notifier,
    _sub: Arc<Subscription>,
}

const DEFAULT_EXPORT: ExportConfig = ExportConfig { absolute: false, windows_paths: false };

/// The export file name: unsafe characters replaced by `_`, plus `.m3u`.
pub fn export_file_name(name: &str) -> String {
    // Java's regex works on UTF-16 units: a supplementary character becomes "__".
    let mut out = String::new();
    for c in name.chars() {
        if c.is_ascii_alphanumeric() || c == '.' || c == '-' {
            out.push(c);
        } else {
            out.extend(std::iter::repeat_n('_', c.len_utf16()));
        }
    }
    out.push_str(".m3u");
    out
}

impl PlaylistPickerViewModel {
    /// Create it.
    pub fn new(rt: &AppRuntime) -> Self {
        let vm = PlaylistPickerViewModel {
            rt: rt.clone(),
            state: Arc::new(Mutex::new(State::default())),
            notifier: Notifier::new(),
            _sub: Arc::new(Subscription::none()),
        };
        let this = vm.clone();
        let sub = rt.subscribe(move |e| {
            if let AppEvent::Music(MusicEvent::LibraryChanged(c)) = e {
                this.on_music_changes(c.device, c.user);
            }
        });
        PlaylistPickerViewModel { _sub: Arc::new(sub), ..vm }
    }

    fn on_music_changes(&self, device: bool, user: bool) {
        let Some(lib) = self.rt.library() else { return };
        let mut refresh = false;
        {
            let mut st = self.state.lock().unwrap();
            if device {
                if let Some(p) = st.pending_new.as_mut() {
                    p.songs.retain(|u| lib.find_song(u).is_some());
                }
                if let Some(s) = st.songs_to_add.as_mut() {
                    s.retain(|u| lib.find_song(u).is_some());
                    if s.is_empty() {
                        st.songs_to_add = None;
                    }
                }
                refresh = st.songs_to_add.is_some();
            }
            if user {
                refresh = refresh || st.songs_to_add.is_some();
                st.to_export = st.to_export.filter(|u| lib.find_playlist(u).is_some());
            }
        }
        if user {
            let chosen = self.state.lock().unwrap().chosen_name.clone();
            if let Some(ChosenName::Valid(v) | ChosenName::AlreadyExists(v)) = chosen {
                self.update_chosen_name(Some(&v));
            }
        }
        if refresh {
            self.refresh_choices(&lib);
        }
        self.notifier.notify();
    }

    /// Change notification.
    pub fn notifier(&self) -> &Notifier {
        &self.notifier
    }

    // --- new playlist ---

    /// Open the new playlist dialog (`setPendingPlaylist`).
    pub fn set_pending_playlist(&self, songs: &[Uid], template: Option<String>, reason: NewReason) {
        let Some(lib) = self.rt.library() else { return };
        let localizer = self.rt.localizer().clone();
        let mut i = 1;
        let preferred_name = loop {
            let name = Text::fmt("fmt_def_playlist", vec![i.into()]).resolve(&*localizer);
            i += 1;
            if !lib.playlists().iter().any(|p| format::name(&p.name).resolve(&*localizer) == name) {
                break name;
            }
        };
        let songs: Vec<Uid> = songs.iter().filter(|u| lib.find_song(u).is_some()).copied().collect();
        {
            let mut st = self.state.lock().unwrap();
            st.pending_new = Some(PendingNewPlaylist { preferred_name, songs: songs.clone(), template, reason });
            st.chosen_name = None;
        }
        self.refresh_choices_for(&lib, Some(songs));
        self.update_chosen_name(self.pending_new().and_then(|p| p.template).as_deref());
    }

    /// The pending new playlist (`None`: close the dialog).
    pub fn pending_new(&self) -> Option<PendingNewPlaylist> {
        self.state.lock().unwrap().pending_new.clone()
    }

    /// The new playlist dialog title.
    pub fn new_title(&self) -> Text {
        Text::res(match self.pending_new().map(|p| p.reason) {
            Some(NewReason::Import) => "lbl_import_playlist",
            _ => "lbl_new_playlist",
        })
    }

    /// Whether OK is enabled in the new playlist dialog (valid or empty name).
    pub fn new_can_confirm(&self) -> bool {
        matches!(self.chosen_name(), ChosenName::Valid(_) | ChosenName::Empty)
    }

    /// OK in the new playlist dialog. Returns whether the dialog should close (it also closes the
    /// add-to-playlist dialog behind it in the original).
    pub fn confirm_new(&self, music: &MusicViewModel) -> bool {
        let Some(p) = self.pending_new() else { return true };
        let name = match self.chosen_name() {
            ChosenName::Valid(v) => v,
            ChosenName::Empty => p.preferred_name.clone(),
            _ => return false,
        };
        music.create_playlist(Some(&name), &p.songs, p.reason);
        self.state.lock().unwrap().pending_new = None;
        true
    }

    // --- names ---

    /// Validate the typed name (`updateChosenName`).
    pub fn update_chosen_name(&self, name: Option<&str>) {
        let chosen = match name {
            None | Some("") => ChosenName::Empty,
            Some(n) if n.trim().is_empty() => ChosenName::Blank,
            Some(n) => {
                let trimmed = n.trim().to_owned();
                match self.rt.library() {
                    Some(l) if l.find_playlist_by_name(&trimmed).is_none() => ChosenName::Valid(trimmed),
                    _ => ChosenName::AlreadyExists(trimmed),
                }
            }
        };
        self.state.lock().unwrap().chosen_name = Some(chosen);
        self.notifier.notify();
    }

    /// The validated name.
    pub fn chosen_name(&self) -> ChosenName {
        self.state.lock().unwrap().chosen_name.clone().unwrap_or(ChosenName::Empty)
    }

    // --- rename ---

    /// Open the rename dialog (`setPlaylistToRename`). The UI fills the field with
    /// [`PendingRenamePlaylist::initial_name`].
    pub fn set_playlist_to_rename(&self, playlist: &Uid, apply_songs: &[Uid], template: Option<String>, reason: RenameReason) {
        let lib = self.rt.library();
        let pending = lib.as_ref().and_then(|l| {
            let p = l.find_playlist(playlist)?;
            let initial_name = template.clone().unwrap_or_else(|| format::name(&p.name).resolve(&**self.rt.localizer()));
            Some(PendingRenamePlaylist {
                playlist: *playlist,
                apply_songs: apply_songs.iter().filter(|u| l.find_song(u).is_some()).copied().collect(),
                initial_name,
                reason,
            })
        });
        let initial = pending.as_ref().map(|p| p.initial_name.clone());
        self.state.lock().unwrap().pending_rename = pending;
        self.update_chosen_name(initial.as_deref());
    }

    /// The pending rename (`None`: close the dialog).
    pub fn pending_rename(&self) -> Option<PendingRenamePlaylist> {
        self.state.lock().unwrap().pending_rename.clone()
    }

    /// Whether OK is enabled (`lbl_rename_playlist` dialog): only valid names.
    pub fn rename_can_confirm(&self) -> bool {
        matches!(self.chosen_name(), ChosenName::Valid(_))
    }

    /// OK in the rename dialog.
    pub fn confirm_rename(&self, music: &MusicViewModel) -> bool {
        let (Some(p), ChosenName::Valid(name)) = (self.pending_rename(), self.chosen_name()) else { return false };
        music.rename_playlist(&p.playlist, Some(&name), &p.apply_songs, p.reason);
        self.state.lock().unwrap().pending_rename = None;
        true
    }

    // --- delete ---

    /// Open the delete dialog (`setPlaylistToDelete`).
    pub fn set_playlist_to_delete(&self, playlist: &Uid) {
        let present = self.rt.library().is_some_and(|l| l.find_playlist(playlist).is_some());
        self.state.lock().unwrap().to_delete = present.then_some(*playlist);
        self.notifier.notify();
    }

    /// The delete dialog message (`fmt_deletion_info`), or `None` to close it.
    pub fn delete_message(&self) -> Option<Text> {
        let uid = self.state.lock().unwrap().to_delete?;
        let lib = self.rt.library()?;
        let p = lib.find_playlist(&uid)?;
        Some(Text::fmt("fmt_deletion_info", vec![format::name(&p.name).into()]))
    }

    /// Delete (`lbl_delete`).
    pub fn confirm_delete(&self, music: &MusicViewModel) {
        if let Some(uid) = self.state.lock().unwrap().to_delete.take() {
            music.delete_playlist(&uid, true);
        }
    }

    // --- export ---

    /// Open the export dialog (`setPlaylistToExport`).
    pub fn set_playlist_to_export(&self, playlist: &Uid) {
        let present = self.rt.library().is_some_and(|l| l.find_playlist(playlist).is_some());
        {
            let mut st = self.state.lock().unwrap();
            if st.to_export == Some(*playlist) {
                return;
            }
            st.to_export = present.then_some(*playlist);
            if present {
                st.export_config = Some(DEFAULT_EXPORT);
            }
        }
        self.notifier.notify();
    }

    /// The playlist being exported (`None`: close the dialog).
    pub fn playlist_to_export(&self) -> Option<Uid> {
        self.state.lock().unwrap().to_export
    }

    /// The export options.
    pub fn export_config(&self) -> ExportConfig {
        self.state.lock().unwrap().export_config.unwrap_or(DEFAULT_EXPORT)
    }

    /// Change the export options.
    pub fn set_export_config(&self, config: ExportConfig) {
        self.state.lock().unwrap().export_config = Some(config);
        self.notifier.notify();
    }

    /// The suggested file name.
    pub fn export_file_name(&self) -> Option<String> {
        let uid = self.playlist_to_export()?;
        let lib = self.rt.library()?;
        let p = lib.find_playlist(&uid)?;
        Some(export_file_name(&format::name(&p.name).resolve(&**self.rt.localizer())))
    }

    /// Export: asks the platform for a destination, then writes the file.
    pub fn confirm_export(&self, music: &MusicViewModel) {
        let (Some(uid), Some(name)) = (self.playlist_to_export(), self.export_file_name()) else { return };
        let config = self.export_config();
        let music = music.clone();
        self.rt.platform().request(
            PlatformRequest::CreatePlaylistFile { suggested_name: name, mime_type: musikr::fs::M3U_MIME_TYPE.to_owned() },
            Box::new(move |r| {
                if let PlatformResponse::Uri(uri) = r {
                    music.export_playlist(&uid, &uri, config);
                }
            }),
        );
    }

    // --- add to playlist ---

    /// Open the add-to-playlist dialog (`setSongsToAdd`).
    pub fn set_songs_to_add(&self, songs: &[Uid]) {
        let Some(lib) = self.rt.library() else { return };
        let found: Vec<Uid> = songs.iter().filter(|u| lib.find_song(u).is_some()).copied().collect();
        let found = (!found.is_empty()).then_some(found);
        self.state.lock().unwrap().songs_to_add = found.clone();
        self.refresh_choices_for(&lib, found);
        self.notifier.notify();
    }

    /// The songs being added (`None`: close the dialog).
    pub fn songs_to_add(&self) -> Option<Vec<Uid>> {
        self.state.lock().unwrap().songs_to_add.clone()
    }

    /// The playlist choices, sorted by name.
    pub fn choices(&self) -> Vec<PlaylistChoice> {
        self.state.lock().unwrap().choices.clone()
    }

    /// Pick a playlist.
    pub fn choose(&self, music: &MusicViewModel, playlist: &Uid) {
        if let Some(songs) = self.songs_to_add() {
            music.add_to_playlist(&songs, Some(playlist));
        }
    }

    /// The "New playlist" footer: open the new playlist dialog with these songs.
    pub fn new_playlist_from_add(&self, music: &MusicViewModel) {
        if let Some(songs) = self.songs_to_add() {
            music.create_playlist(None, &songs, NewReason::Add);
        }
    }

    fn refresh_choices(&self, lib: &Library) {
        let songs = self.state.lock().unwrap().songs_to_add.clone();
        self.refresh_choices_for(lib, songs);
    }

    fn refresh_choices_for(&self, lib: &Library, songs: Option<Vec<Uid>>) {
        let Some(songs) = songs else { return };
        let ids = super::find_songs(lib, &songs);
        let mut playlists: Vec<&musikr::Playlist> = lib.playlists().iter().collect();
        Sort::new(SortMode::ByName, Direction::Ascending).playlists(&mut playlists);
        let choices = playlists
            .into_iter()
            .map(|p| PlaylistChoice {
                row: super::playlist_row(lib, p),
                already_added: ids.iter().all(|s| p.songs.contains(s)),
            })
            .collect();
        self.state.lock().unwrap().choices = choices;
    }
}
