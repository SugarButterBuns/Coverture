//! `PlaybackViewModel` (playback bar, playback panel, cover pager) and
//! `PlaybackPickerViewModel` (the "play from artist / genre" choice dialogs).

use std::sync::{Arc, Mutex};

use musikr::{Library, Uid};
use playback::{ActionMode, PlaySong, PlaybackEvent, QueueChangeType, RepeatMode, ShuffleMode};

use super::{Instructions, PlayWith, Row};
use crate::format;
use crate::image::CoverRequest;
use crate::model::Music;
use crate::music::MusicEvent;
use crate::player::{ParentRef, SongTrack};
use crate::runtime::{AppEvent, AppRuntime};
use crate::settings::SettingChange;
use crate::text::Text;
use crate::util::{Event, Notifier, Subscription};

/// The current song as displayed by the bar and panel.
#[derive(Clone, Debug, PartialEq)]
pub struct NowPlaying {
    /// The song's UID.
    pub uid: Uid,
    /// Its name.
    pub title: Text,
    /// Its artists.
    pub artists: Text,
    /// Its album's name.
    pub album: Text,
    /// Its cover.
    pub cover: Option<CoverRequest>,
    /// Its duration in deciseconds (seek bar / progress bar max).
    pub duration_ds: i64,
}

impl NowPlaying {
    /// Describe a track.
    pub fn of(track: &SongTrack) -> NowPlaying {
        let lib = track.library();
        let song = track.song();
        NowPlaying {
            uid: song.uid,
            title: format::name(&song.name),
            artists: format::artist_names(lib, &song.artists),
            album: format::name(&lib.album(song.album).name),
            cover: CoverRequest::song(lib, track.id()),
            duration_ds: song.duration_ms / 100,
        }
    }
}

/// The bar's secondary action button.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SecondaryAction {
    /// Which action.
    pub mode: ActionMode,
    /// Whether the button is checked (repeat on / shuffle on).
    pub checked: bool,
    /// The content description key.
    pub description: &'static str,
}

/// The cover pager contents (`PagerQueue`).
#[derive(Clone, Default)]
pub struct PagerQueue {
    /// The queue.
    pub queue: Vec<Arc<SongTrack>>,
    /// The current index.
    pub index: usize,
}

/// How the pager should update (`PagerCommand`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PagerCommand {
    /// List update, if any.
    pub update: Option<Instructions>,
    /// Page to scroll to, if any.
    pub scroll: Option<usize>,
}

/// Which panel to open (`OpenPanel`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OpenPanel {
    /// Collapse to the main screen.
    Main,
    /// The playback panel.
    Playback,
    /// The queue.
    Queue,
}

/// A song needs a parent chosen first (`PlaybackDecision`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlaybackDecision {
    /// Choose one of the song's artists.
    PlayFromArtist(Uid),
    /// Choose one of the song's genres.
    PlayFromGenre(Uid),
}

#[derive(Default)]
struct State {
    song: Option<Arc<SongTrack>>,
    parent: Option<ParentRef>,
    parent_name: Option<Text>,
    is_playing: bool,
    repeat_mode: RepeatMode,
    is_shuffled: bool,
    bar_action: ActionMode,
    pager: PagerQueue,
}

/// The playback view model.
#[derive(Clone)]
pub struct PlaybackViewModel {
    rt: AppRuntime,
    state: Arc<Mutex<State>>,
    notifier: Notifier,
    /// Pager update (`pagerCommand`).
    pub pager_command: Arc<Event<PagerCommand>>,
    /// Panel to open (`openPanel`).
    pub open_panel: Arc<Event<OpenPanel>>,
    /// Pending parent choice (`playbackDecision`).
    pub playback_decision: Arc<Event<PlaybackDecision>>,
    _sub: Arc<Subscription>,
}

fn parent_name(lib: &Library, parent: Option<ParentRef>) -> Option<Text> {
    Some(match parent? {
        ParentRef::Album(a) => format::name(&lib.album(a).name),
        ParentRef::Artist(a) => format::name(&lib.artist(a).name),
        ParentRef::Genre(g) => format::name(&lib.genre(g).name),
        ParentRef::Playlist(p) => format::name(&lib.find_playlist(&p)?.name),
    })
}

impl PlaybackViewModel {
    /// Create it.
    pub fn new(rt: &AppRuntime) -> Self {
        let pm = rt.playback();
        let state = State {
            song: pm.current_song(),
            is_playing: pm.progression().is_playing,
            repeat_mode: pm.repeat_mode(),
            is_shuffled: pm.is_shuffled(),
            bar_action: rt.settings().playback().bar_action,
            pager: PagerQueue { queue: pm.queue().to_vec(), index: pm.index().unwrap_or(0) },
            ..Default::default()
        };
        let vm = PlaybackViewModel {
            rt: rt.clone(),
            state: Arc::new(Mutex::new(state)),
            notifier: Notifier::new(),
            pager_command: Arc::new(Event::default()),
            open_panel: Arc::new(Event::default()),
            playback_decision: Arc::new(Event::default()),
            _sub: Arc::new(Subscription::none()),
        };
        vm.refresh_parent();
        let this = vm.clone();
        let sub = rt.subscribe(move |e| this.on_event(e));
        PlaybackViewModel { _sub: Arc::new(sub), ..vm }
    }

    fn refresh_parent(&self) {
        let lib = self.rt.library();
        let parent = self.rt.playback().parent();
        let mut st = self.state.lock().unwrap();
        st.parent = lib.as_ref().and_then(|l| parent.as_ref().and_then(|p| ParentRef::from_parent(p, l)));
        st.parent_name = lib.as_ref().and_then(|l| parent_name(l, st.parent));
    }

    fn on_event(&self, e: &AppEvent) {
        let pm = self.rt.playback();
        match e {
            AppEvent::Playback(pe) => {
                let mut st = self.state.lock().unwrap();
                match pe {
                    PlaybackEvent::IndexMoved { index } => {
                        st.song = pm.current_song();
                        let i = index.unwrap_or(0);
                        st.pager.index = i;
                        self.pager_command.put(PagerCommand { update: None, scroll: Some(i) });
                    }
                    PlaybackEvent::QueueChanged { queue, index, change } => {
                        if change.kind == QueueChangeType::Song {
                            st.song = pm.current_song();
                        }
                        let i = index.unwrap_or(0);
                        self.pager_command.put(PagerCommand {
                            update: Some(change.instructions.into()),
                            scroll: (change.kind != QueueChangeType::Mapping).then_some(i),
                        });
                        st.pager = PagerQueue { queue: queue.to_vec(), index: i };
                    }
                    PlaybackEvent::QueueReordered { queue, index, is_shuffled } => {
                        st.is_shuffled = *is_shuffled;
                        let i = index.unwrap_or(0);
                        self.pager_command
                            .put(PagerCommand { update: Some(Instructions::Replace { from: 0 }), scroll: Some(i) });
                        st.pager = PagerQueue { queue: queue.to_vec(), index: i };
                    }
                    PlaybackEvent::NewPlayback { queue, index, is_shuffled, .. } => {
                        st.song = pm.current_song();
                        st.is_shuffled = *is_shuffled;
                        let i = index.unwrap_or(0);
                        self.pager_command
                            .put(PagerCommand { update: Some(Instructions::Replace { from: 0 }), scroll: Some(i) });
                        st.pager = PagerQueue { queue: queue.to_vec(), index: i };
                        drop(st);
                        self.refresh_parent();
                        return self.notifier.notify();
                    }
                    PlaybackEvent::ProgressionChanged(p) => st.is_playing = p.is_playing,
                    PlaybackEvent::RepeatModeChanged(r) => st.repeat_mode = *r,
                    PlaybackEvent::SessionEnded => {
                        st.song = None;
                        st.is_playing = false;
                    }
                    _ => return,
                }
                drop(st);
                self.notifier.notify();
            }
            AppEvent::Setting { change: SettingChange::BarAction, .. } => {
                self.state.lock().unwrap().bar_action = self.rt.settings().playback().bar_action;
                self.notifier.notify();
            }
            AppEvent::Music(MusicEvent::LibraryChanged(_)) => {
                {
                    let mut st = self.state.lock().unwrap();
                    st.song = pm.current_song();
                }
                self.refresh_parent();
                self.notifier.notify();
            }
            _ => {}
        }
    }

    /// Change notification. Position changes are not notified: poll
    /// [`position_ds`](Self::position_ds) (the original ticked every 100 ms).
    pub fn notifier(&self) -> &Notifier {
        &self.notifier
    }

    /// The current song.
    pub fn song(&self) -> Option<Arc<SongTrack>> {
        self.state.lock().unwrap().song.clone()
    }

    /// The current song's display data.
    pub fn now_playing(&self) -> Option<NowPlaying> {
        self.song().map(|s| NowPlaying::of(&s))
    }

    /// The playback parent.
    pub fn parent(&self) -> Option<ParentRef> {
        self.state.lock().unwrap().parent
    }

    /// The panel toolbar subtitle: parent name or "All Songs".
    pub fn parent_title(&self) -> Text {
        self.state.lock().unwrap().parent_name.clone().unwrap_or_else(|| Text::res("lbl_all_songs"))
    }

    /// Whether playing.
    pub fn is_playing(&self) -> bool {
        self.state.lock().unwrap().is_playing
    }

    /// The current position in deciseconds.
    pub fn position_ds(&self) -> i64 {
        (self.rt.playback().progression().elapsed_position_ms() / 100) as i64
    }

    /// Elapsed / duration labels for the seek bar.
    pub fn position_text(&self) -> (String, String) {
        let pos = self.position_ds();
        let dur = self.song().map(|s| s.song().duration_ms / 100).unwrap_or(0);
        (format::duration_ds(pos, true), format::duration_ds(dur, false))
    }

    /// The repeat mode.
    pub fn repeat_mode(&self) -> RepeatMode {
        self.state.lock().unwrap().repeat_mode
    }

    /// The repeat button icon key (`ic_repeat_off_24`, `ic_repeat_on_24`, `ic_repeat_one_24`).
    pub fn repeat_icon(&self) -> &'static str {
        match self.repeat_mode() {
            RepeatMode::None => "ic_repeat_off_24",
            RepeatMode::All => "ic_repeat_on_24",
            RepeatMode::Track => "ic_repeat_one_24",
        }
    }

    /// Whether shuffled.
    pub fn is_shuffled(&self) -> bool {
        self.state.lock().unwrap().is_shuffled
    }

    /// The bar's secondary action.
    pub fn secondary_action(&self) -> SecondaryAction {
        let st = self.state.lock().unwrap();
        match st.bar_action {
            ActionMode::Next => SecondaryAction { mode: ActionMode::Next, checked: false, description: "desc_skip_next" },
            ActionMode::Repeat => SecondaryAction {
                mode: ActionMode::Repeat,
                checked: st.repeat_mode != RepeatMode::None,
                description: "desc_change_repeat",
            },
            ActionMode::Shuffle => {
                SecondaryAction { mode: ActionMode::Shuffle, checked: st.is_shuffled, description: "desc_shuffle" }
            }
        }
    }

    /// Click the bar's secondary action.
    pub fn click_secondary_action(&self) {
        match self.secondary_action().mode {
            ActionMode::Next => self.next(),
            ActionMode::Repeat => self.toggle_repeat_mode(),
            ActionMode::Shuffle => self.toggle_shuffled(),
        }
    }

    /// The pager contents.
    pub fn pager(&self) -> PagerQueue {
        self.state.lock().unwrap().pager.clone()
    }

    /// The audio session for the equalizer.
    pub fn audio_session_id(&self) -> Option<i32> {
        self.rt.playback().audio_session_id()
    }

    /// Open the system equalizer (toasts `err_no_app` if none).
    pub fn open_equalizer(&self) {
        if !self.rt.platform().open_equalizer(self.audio_session_id()) {
            self.rt.platform().show_toast(Text::res("err_no_app"));
        }
    }

    // --- playback commands ---

    fn factory(&self) -> Option<crate::player::CommandFactory> {
        self.rt.command_factory()
    }

    fn play_command(&self, cmd: Option<playback::PlaybackCommand<SongTrack>>) {
        match cmd {
            Some(c) => self.rt.playback().play(c),
            None => log::error!("invalid playback parameters"),
        }
    }

    /// Play a song as a list click does (`play(song, with)`: implicit shuffle).
    pub fn play(&self, song: &Uid, with: &PlayWith) {
        self.play_song(song, with, ShuffleMode::Implicit)
    }

    /// `playExplicit` / `shuffleExplicit` / `play`.
    pub fn play_song(&self, song: &Uid, with: &PlayWith, mode: ShuffleMode) {
        let Some(f) = self.factory() else { return };
        let Some(lib) = self.rt.library() else { return };
        let Some(s) = lib.find_song(song) else { return };
        match with {
            PlaySong::FromArtist(p) => match f.song_from_artist(s, p.and_then(artist_of), mode) {
                Some(c) => self.rt.playback().play(c),
                None => self.decide(PlaybackDecision::PlayFromArtist(*song)),
            },
            PlaySong::FromGenre(p) => match f.song_from_genre(s, p.and_then(genre_of), mode) {
                Some(c) => self.rt.playback().play(c),
                // The original emitted PlayFromArtist here (a bug); this asks for a genre.
                None => self.decide(PlaybackDecision::PlayFromGenre(*song)),
            },
            other => self.play_command(f.play_song(s, other, mode)),
        }
    }

    fn decide(&self, d: PlaybackDecision) {
        if self.playback_decision.peek().is_some() {
            return;
        }
        self.playback_decision.put(d);
        self.notifier.notify();
    }

    /// `playFromArtist(song, artist)`.
    pub fn play_from_artist(&self, song: &Uid, artist: Option<&Uid>) {
        let lib = self.rt.library();
        let a = artist.and_then(|a| lib.as_ref()?.find_artist(a)).map(ParentRef::Artist);
        self.play_song(song, &PlaySong::FromArtist(a), ShuffleMode::Implicit);
    }

    /// `playFromGenre(song, genre)`.
    pub fn play_from_genre(&self, song: &Uid, genre: Option<&Uid>) {
        let lib = self.rt.library();
        let g = genre.and_then(|g| lib.as_ref()?.find_genre(g)).map(ParentRef::Genre);
        self.play_song(song, &PlaySong::FromGenre(g), ShuffleMode::Implicit);
    }

    /// Shuffle the whole library (the shuffle FAB).
    pub fn shuffle_all(&self) {
        let Some(f) = self.factory() else { return };
        self.play_command(f.all(ShuffleMode::On));
    }

    /// Play / shuffle an album, artist, genre or playlist.
    pub fn play_parent(&self, uid: &Uid, mode: ShuffleMode) {
        let Some(f) = self.factory() else { return };
        let Some(lib) = self.rt.library() else { return };
        let cmd = match super::find_music(&lib, uid) {
            Some(Music::Album(a)) => f.album(a, mode),
            Some(Music::Artist(a)) => f.artist(a, mode),
            Some(Music::Genre(g)) => f.genre(g, mode),
            Some(Music::Playlist(p)) => f.playlist(&p, mode),
            _ => return,
        };
        self.play_command(cmd);
    }

    /// Play / shuffle arbitrary songs.
    pub fn play_songs(&self, songs: &[Uid], mode: ShuffleMode) {
        let Some(f) = self.factory() else { return };
        let Some(lib) = self.rt.library() else { return };
        self.play_command(f.songs(&super::find_songs(&lib, songs), mode));
    }

    /// Play songs next.
    pub fn play_next(&self, songs: &[Uid]) {
        let Some(f) = self.factory() else { return };
        let Some(lib) = self.rt.library() else { return };
        self.rt.playback().play_next(f.tracks_for(&super::find_songs(&lib, songs)));
    }

    /// Add songs to the queue.
    pub fn add_to_queue(&self, songs: &[Uid]) {
        let Some(f) = self.factory() else { return };
        let Some(lib) = self.rt.library() else { return };
        self.rt.playback().add_to_queue(f.tracks_for(&super::find_songs(&lib, songs)));
    }

    /// Play an item's songs next (detail sort order).
    pub fn play_next_music(&self, uid: &Uid) {
        let Some(lib) = self.rt.library() else { return };
        let Some(m) = super::find_music(&lib, uid) else { return };
        let songs = super::ordered_songs(&lib, self.rt.settings(), &m);
        self.play_next(&super::song_uids(&lib, &songs));
    }

    /// Add an item's songs to the queue (detail sort order).
    pub fn add_music_to_queue(&self, uid: &Uid) {
        let Some(lib) = self.rt.library() else { return };
        let Some(m) = super::find_music(&lib, uid) else { return };
        let songs = super::ordered_songs(&lib, self.rt.settings(), &m);
        self.add_to_queue(&super::song_uids(&lib, &songs));
    }

    /// Seek (deciseconds).
    pub fn seek_to(&self, position_ds: i64) {
        self.rt.playback().seek_to((position_ds.max(0) * 100) as u64);
    }

    /// Seek back 10 s.
    pub fn step_backwards(&self) {
        self.rt.playback().step_backwards();
    }

    /// Seek forward 10 s.
    pub fn step_forward(&self) {
        self.rt.playback().step_forward();
    }

    /// Next song.
    pub fn next(&self) {
        self.rt.playback().next();
    }

    /// Previous song.
    pub fn prev(&self) {
        self.rt.playback().prev();
    }

    /// Play / pause.
    pub fn toggle_playing(&self) {
        self.rt.playback().toggle_playing();
    }

    /// Shuffle on / off.
    pub fn toggle_shuffled(&self) {
        self.rt.playback().toggle_shuffled();
    }

    /// Cycle the repeat mode.
    pub fn toggle_repeat_mode(&self) {
        self.rt.playback().toggle_repeat_mode();
    }

    /// Request a panel.
    pub fn open(&self, panel: OpenPanel) {
        if self.open_panel.peek().is_some() {
            return;
        }
        self.open_panel.put(panel);
        self.notifier.notify();
    }
}

fn artist_of(p: ParentRef) -> Option<musikr::ArtistId> {
    match p {
        ParentRef::Artist(a) => Some(a),
        _ => None,
    }
}

fn genre_of(p: ParentRef) -> Option<musikr::GenreId> {
    match p {
        ParentRef::Genre(g) => Some(g),
        _ => None,
    }
}

/// Which choice dialog.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PickerKind {
    /// `PlayFromArtistDialog` (title `lbl_artists`).
    Artist,
    /// `PlayFromGenreDialog` (title `lbl_genres`).
    Genre,
}

/// `PlaybackPickerViewModel` + the two choice dialogs.
#[derive(Clone)]
pub struct PlaybackPickerViewModel {
    rt: AppRuntime,
    kind: PickerKind,
    song: Arc<Mutex<Option<Uid>>>,
    notifier: Notifier,
    _sub: Arc<Subscription>,
}

impl PlaybackPickerViewModel {
    /// A picker for a song (`setPickerSongUid`).
    pub fn new(rt: &AppRuntime, kind: PickerKind, song: &Uid) -> Self {
        let present = rt.library().and_then(|l| l.find_song(song)).is_some();
        let state = Arc::new(Mutex::new(present.then_some(*song)));
        let notifier = Notifier::new();
        let (s, n, r) = (state.clone(), notifier.clone(), rt.clone());
        let sub = rt.subscribe(move |e| {
            if let AppEvent::Music(MusicEvent::LibraryChanged(c)) = e
                && c.device
            {
                let lib = r.library();
                let mut st = s.lock().unwrap();
                *st = st.filter(|u| lib.as_ref().and_then(|l| l.find_song(u)).is_some());
                drop(st);
                n.notify();
            }
        });
        PlaybackPickerViewModel { rt: rt.clone(), kind, song: state, notifier, _sub: Arc::new(sub) }
    }

    /// Change notification.
    pub fn notifier(&self) -> &Notifier {
        &self.notifier
    }

    /// The dialog title.
    pub fn title(&self) -> Text {
        Text::res(match self.kind {
            PickerKind::Artist => "lbl_artists",
            PickerKind::Genre => "lbl_genres",
        })
    }

    /// The song, or `None` if it disappeared (close the dialog).
    pub fn song(&self) -> Option<Uid> {
        *self.song.lock().unwrap()
    }

    /// The choices (the song's artists or genres).
    pub fn choices(&self) -> Vec<Row> {
        let (Some(lib), Some(uid)) = (self.rt.library(), self.song()) else { return Vec::new() };
        let Some(s) = lib.find_song(&uid) else { return Vec::new() };
        let song = lib.song(s);
        match self.kind {
            PickerKind::Artist => song.artists.iter().map(|a| super::artist_row(&lib, *a)).collect(),
            PickerKind::Genre => song.genres.iter().map(|g| super::genre_row(&lib, *g)).collect(),
        }
    }

    /// Pick a choice: plays the song from it.
    pub fn choose(&self, playback: &PlaybackViewModel, choice: &Uid) {
        let Some(song) = self.song() else { return };
        match self.kind {
            PickerKind::Artist => playback.play_from_artist(&song, Some(choice)),
            PickerKind::Genre => playback.play_from_genre(&song, Some(choice)),
        }
    }
}
