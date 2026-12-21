//! `ListViewModel`: multi-selection and menu requests shared by every list.

use std::sync::{Arc, Mutex};

use musikr::{Library, Uid};

use super::PlayWith;
use super::menu::MenuRes;
use crate::model::Music;
use crate::music::MusicEvent;
use crate::runtime::{AppEvent, AppRuntime};
use crate::text::Text;
use crate::util::{Event, Notifier, Subscription};

/// What a menu is for.
#[derive(Clone, Debug, PartialEq)]
pub enum MenuTarget {
    /// A song, and how to play it from this context.
    Song {
        /// The song.
        uid: Uid,
        /// How "play" plays it.
        play_with: PlayWith,
    },
    /// An album.
    Album(Uid),
    /// An artist.
    Artist(Uid),
    /// A genre.
    Genre(Uid),
    /// A playlist.
    Playlist(Uid),
    /// The current selection's songs.
    Selection(Vec<Uid>),
}

/// A menu request (`Menu`).
#[derive(Clone, Debug, PartialEq)]
pub struct Menu {
    /// Which menu layout.
    pub res: MenuRes,
    /// The target.
    pub target: MenuTarget,
}

#[derive(Default)]
struct State {
    selected: Vec<Uid>,
}

/// The list view model.
#[derive(Clone)]
pub struct ListViewModel {
    rt: AppRuntime,
    state: Arc<Mutex<State>>,
    notifier: Notifier,
    /// Pending menu (`menu`).
    pub menu: Arc<Event<Menu>>,
    _sub: Arc<Subscription>,
}

impl ListViewModel {
    /// Create it.
    pub fn new(rt: &AppRuntime) -> Self {
        let state = Arc::new(Mutex::new(State::default()));
        let notifier = Notifier::new();
        let (s, n, r) = (state.clone(), notifier.clone(), rt.clone());
        let sub = rt.subscribe(move |e| {
            if let AppEvent::Music(MusicEvent::LibraryChanged(_)) = e {
                let Some(lib) = r.library() else { return };
                let mut st = s.lock().unwrap();
                let before = st.selected.len();
                st.selected.retain(|u| lib.find(u).is_some());
                if st.selected.len() != before {
                    drop(st);
                    n.notify();
                }
            }
        });
        ListViewModel { rt: rt.clone(), state, notifier, menu: Arc::new(Event::default()), _sub: Arc::new(sub) }
    }

    /// Change notification.
    pub fn notifier(&self) -> &Notifier {
        &self.notifier
    }

    /// Selected items, in selection order.
    pub fn selected(&self) -> Vec<Uid> {
        self.state.lock().unwrap().selected.clone()
    }

    /// Whether an item is selected.
    pub fn is_selected(&self, uid: &Uid) -> bool {
        self.state.lock().unwrap().selected.contains(uid)
    }

    /// The selection toolbar title (`fmt_selected`), or `None` when nothing is selected.
    pub fn selection_title(&self) -> Option<Text> {
        let n = self.state.lock().unwrap().selected.len();
        (n > 0).then(|| Text::fmt("fmt_selected", vec![n.into()]))
    }

    /// Toggle an item (`select`). Parents without songs cannot be selected.
    pub fn select(&self, uid: &Uid) {
        let Some(lib) = self.rt.library() else { return };
        let Some(music) = lib.find(uid).map(Music::from) else { return };
        if !matches!(music, Music::Song(_)) && music.songs(&lib).is_empty() {
            return;
        }
        {
            let mut st = self.state.lock().unwrap();
            if let Some(pos) = st.selected.iter().position(|u| u == uid) {
                st.selected.remove(pos);
            } else {
                st.selected.push(*uid);
            }
        }
        self.notifier.notify();
    }

    /// The selected songs (`peekSelection`).
    pub fn peek_selection(&self) -> Vec<Uid> {
        let Some(lib) = self.rt.library() else { return Vec::new() };
        selection_songs(&lib, self.rt.settings(), &self.selected())
    }

    /// The selected songs, clearing the selection (`takeSelection`).
    pub fn take_selection(&self) -> Vec<Uid> {
        let songs = self.peek_selection();
        self.drop_selection();
        songs
    }

    /// Clear the selection; whether anything was selected (`dropSelection`).
    pub fn drop_selection(&self) -> bool {
        let had = !std::mem::take(&mut self.state.lock().unwrap().selected).is_empty();
        if had {
            self.notifier.notify();
        }
        had
    }

    /// Request a menu (ignored while one is pending, like the original).
    pub fn open_menu(&self, menu: Menu) {
        if self.menu.peek().is_some() {
            return;
        }
        self.menu.put(menu);
        self.notifier.notify();
    }
}

fn selection_songs(lib: &Library, settings: &crate::settings::AppSettings, selected: &[Uid]) -> Vec<Uid> {
    let mut out = Vec::new();
    for uid in selected {
        if let Some(m) = super::find_music(lib, uid) {
            out.extend(super::song_uids(lib, &super::ordered_songs(lib, settings, &m)));
        }
    }
    out
}
