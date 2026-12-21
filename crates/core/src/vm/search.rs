//! `SearchViewModel` + `SearchEngine`.

use std::sync::{Arc, Mutex};

use musikr::tag::Name;
use musikr::{AlbumId, ArtistId, GenreId, Library, SongId};
use unicode_normalization::UnicodeNormalization;

use super::{HeaderKind, Item, PlayingIndicator};
use crate::format;
use crate::model::{Music, MusicType};
use crate::music::MusicEvent;
use crate::runtime::{AppEvent, AppRuntime};
use crate::sort::{Direction, Sort, SortMode};
use crate::text::{Localizer, Text};
use crate::util::{Notifier, Subscription};

/// Search results per type (`SearchEngine.Items`); `None` means no matches / not searched.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SearchResults {
    /// Matching songs.
    pub songs: Option<Vec<SongId>>,
    /// Matching albums.
    pub albums: Option<Vec<AlbumId>>,
    /// Matching artists.
    pub artists: Option<Vec<ArtistId>>,
    /// Matching genres.
    pub genres: Option<Vec<GenreId>>,
    /// Matching playlists.
    pub playlists: Option<Vec<musikr::Uid>>,
}

/// Lowercase containment (Kotlin `contains(ignoreCase = true)`, simplified to full lowercase).
fn contains_ci(haystack: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return true;
    }
    haystack.to_lowercase().contains(&needle.to_lowercase())
}

/// NFKD, then drop combining diacritical marks (U+0300..U+036F) and punctuation: the original's
/// `(\p{InCombiningDiacriticalMarks}+)|(\p{Punct})`, where Android's ICU regex `\p{Punct}` is
/// Unicode general category P* (so `$+<=>^|~` and the backtick are kept, `\u{2019}` is dropped).
pub fn normalize(s: &str) -> String {
    s.nfkd()
        .filter(|&c| !('\u{0300}'..='\u{036F}').contains(&c) && !musikr::tag::is_unicode_punctuation(c))
        .collect()
}

/// Whether a name matches a query (`searchListImpl`).
pub fn name_matches(name: &Name, query: &str, localizer: &dyn Localizer) -> bool {
    let resolved = format::name(name).resolve(localizer);
    if contains_ci(&resolved, query) {
        return true;
    }
    if let Some(sort) = name.sort()
        && contains_ci(sort, query)
    {
        return true;
    }
    contains_ci(&normalize(&resolved), query)
}

/// The lowercased match keys of one name, precomputed so that a query only does substring
/// tests (`contains_ci` lowercases both sides; lowercasing the haystack once up front gives the
/// same answers). `None` for placeholder names: their text comes from the localizer, so they
/// are resolved per query.
#[derive(Debug)]
struct NameKeys {
    resolved: String,
    sort: Option<String>,
    normalized: String,
}

impl NameKeys {
    fn new(name: &Name) -> Option<Self> {
        // A known name resolves to its raw text (`format::name`).
        let raw = name.raw()?;
        Some(NameKeys {
            resolved: raw.to_lowercase(),
            sort: name.sort().map(str::to_lowercase),
            normalized: normalize(raw).to_lowercase(),
        })
    }
}

/// [`name_matches`] with precomputed keys; `query_lc` is the lowercased query.
fn keys_match(keys: &Option<NameKeys>, name: &Name, query: &str, query_lc: &str, localizer: &dyn Localizer) -> bool {
    match keys {
        Some(k) => {
            k.resolved.contains(query_lc)
                || k.sort.as_deref().is_some_and(|s| s.contains(query_lc))
                || k.normalized.contains(query_lc)
        }
        None => name_matches(name, query, localizer),
    }
}

/// Search keys of a library's device music; shared by every library with the same device
/// music (see [`Library::shares_device_music`]).
#[derive(Debug)]
struct DeviceKeys {
    /// Per song: its name keys and its lowercased file name.
    songs: Vec<(Option<NameKeys>, Option<String>)>,
    albums: Vec<Option<NameKeys>>,
    artists: Vec<Option<NameKeys>>,
    genres: Vec<Option<NameKeys>>,
}

impl DeviceKeys {
    fn new(lib: &Library) -> Self {
        DeviceKeys {
            songs: lib
                .songs()
                .iter()
                .map(|s| (NameKeys::new(&s.name), s.path.name().map(str::to_lowercase)))
                .collect(),
            albums: lib.albums().iter().map(|a| NameKeys::new(&a.name)).collect(),
            artists: lib.artists().iter().map(|a| NameKeys::new(&a.name)).collect(),
            genres: lib.genres().iter().map(|g| NameKeys::new(&g.name)).collect(),
        }
    }
}

/// Normalised search keys for one library (`SearchEngine` with its per-name work done once).
/// Build it once per library and run every query against it; [`SearchIndex::for_library`]
/// reuses the device-music part when only playlists changed.
#[derive(Debug)]
pub struct SearchIndex {
    /// The library the keys were built from. Holding it keeps its `Arc`s alive, so the identity
    /// checks in [`SearchIndex::is_for`] cannot be fooled by a reused allocation.
    library: Library,
    device: Arc<DeviceKeys>,
    playlists: Vec<Option<NameKeys>>,
}

impl SearchIndex {
    /// Build the index of `lib`.
    pub fn new(lib: &Library) -> Self {
        Self::with_device(lib, Arc::new(DeviceKeys::new(lib)))
    }

    fn with_device(lib: &Library, device: Arc<DeviceKeys>) -> Self {
        SearchIndex {
            library: lib.clone(),
            device,
            playlists: lib.playlists().iter().map(|p| NameKeys::new(&p.name)).collect(),
        }
    }

    /// Whether this index was built from `lib`'s contents.
    pub fn is_for(&self, lib: &Library) -> bool {
        self.library.shares_device_music(lib) && self.library.shares_playlists(lib)
    }

    /// The index of `lib`: `previous` if it is for `lib`, else a new index (reusing the
    /// device-music keys of `previous` when `lib` only differs in its playlists).
    pub fn for_library(previous: Option<&Arc<SearchIndex>>, lib: &Library) -> Arc<SearchIndex> {
        match previous {
            Some(p) if p.is_for(lib) => p.clone(),
            Some(p) if p.library.shares_device_music(lib) => Arc::new(Self::with_device(lib, p.device.clone())),
            _ => Arc::new(Self::new(lib)),
        }
    }

    /// The library this index searches.
    pub fn library(&self) -> &Library {
        &self.library
    }

    /// Run a search over the given types (`None` = all types).
    pub fn search(&self, query: &str, filters: &[MusicType], localizer: &dyn Localizer) -> SearchResults {
        let lib = &self.library;
        let q = query.to_lowercase();
        let want = |t: MusicType| filters.is_empty() || filters.contains(&t);
        fn non_empty<T>(v: Vec<T>) -> Option<Vec<T>> {
            if v.is_empty() { None } else { Some(v) }
        }
        let mut r = SearchResults::default();
        if want(MusicType::Songs) {
            r.songs = non_empty(
                self.device
                    .songs
                    .iter()
                    .zip(lib.songs())
                    .enumerate()
                    .filter(|(_, ((keys, file_name), song))| {
                        keys_match(keys, &song.name, query, &q, localizer)
                            || file_name.as_deref().is_some_and(|n| n.contains(&q))
                    })
                    .map(|(i, _)| SongId(i as u32))
                    .collect(),
            );
        }
        if want(MusicType::Albums) {
            r.albums = non_empty(
                self.device
                    .albums
                    .iter()
                    .zip(lib.albums())
                    .enumerate()
                    .filter(|(_, (keys, a))| keys_match(keys, &a.name, query, &q, localizer))
                    .map(|(i, _)| AlbumId(i as u32))
                    .collect(),
            );
        }
        if want(MusicType::Artists) {
            r.artists = non_empty(
                self.device
                    .artists
                    .iter()
                    .zip(lib.artists())
                    .enumerate()
                    .filter(|(_, (keys, a))| keys_match(keys, &a.name, query, &q, localizer))
                    .map(|(i, _)| ArtistId(i as u32))
                    .collect(),
            );
        }
        if want(MusicType::Genres) {
            r.genres = non_empty(
                self.device
                    .genres
                    .iter()
                    .zip(lib.genres())
                    .enumerate()
                    .filter(|(_, (keys, g))| keys_match(keys, &g.name, query, &q, localizer))
                    .map(|(i, _)| GenreId(i as u32))
                    .collect(),
            );
        }
        if want(MusicType::Playlists) {
            r.playlists = non_empty(
                self.playlists
                    .iter()
                    .zip(lib.playlists())
                    .filter(|(keys, p)| keys_match(keys, &p.name, query, &q, localizer))
                    .map(|(_, p)| p.uid)
                    .collect(),
            );
        }
        r
    }
}

/// Run a search over the given types (`None` = all types). Builds a throwaway
/// [`SearchIndex`]; to search repeatedly, keep one.
pub fn search(lib: &Library, query: &str, filters: &[MusicType], localizer: &dyn Localizer) -> SearchResults {
    SearchIndex::new(lib).search(query, filters, localizer)
}

/// Turn results into the result list: artists, albums, playlists, genres, songs, each sorted by
/// name with a header (and a divider before every header but the first).
pub fn result_items(lib: &Library, r: &SearchResults) -> Vec<Item> {
    let sort = Sort::new(SortMode::ByName, Direction::Ascending);
    let mut items = Vec::new();
    let header = |items: &mut Vec<Item>, key: &'static str| {
        if !items.is_empty() {
            items.push(Item::Divider);
        }
        items.push(Item::Header { title: Text::res(key), kind: HeaderKind::Basic });
    };
    if let Some(a) = &r.artists {
        header(&mut items, "lbl_artists");
        items.extend(sort.sorted_artists(lib, a).into_iter().map(|a| Item::Music(super::artist_row(lib, a))));
    }
    if let Some(a) = &r.albums {
        header(&mut items, "lbl_albums");
        items.extend(sort.sorted_albums(lib, a).into_iter().map(|a| Item::Music(super::album_row(lib, a))));
    }
    if let Some(p) = &r.playlists {
        header(&mut items, "lbl_playlists");
        let mut ps: Vec<&musikr::Playlist> = p.iter().filter_map(|u| lib.find_playlist(u)).collect();
        sort.playlists(&mut ps);
        items.extend(ps.into_iter().map(|p| Item::Music(super::playlist_row(lib, p))));
    }
    if let Some(g) = &r.genres {
        header(&mut items, "lbl_genres");
        items.extend(sort.sorted_genres(lib, g).into_iter().map(|g| Item::Music(super::genre_row(lib, g))));
    }
    if let Some(s) = &r.songs {
        header(&mut items, "lbl_songs");
        items.extend(sort.sorted_songs(lib, s).into_iter().map(|s| Item::Music(super::song_row(lib, s))));
    }
    items
}

#[derive(Default)]
struct State {
    query: Option<String>,
    items: Vec<Item>,
    library: Option<Library>,
}

/// The search view model.
#[derive(Clone)]
pub struct SearchViewModel {
    rt: AppRuntime,
    state: Arc<Mutex<State>>,
    /// The index of the last searched library, reused while the library is unchanged.
    index: Arc<Mutex<Option<Arc<SearchIndex>>>>,
    notifier: Notifier,
    _sub: Arc<Subscription>,
}

impl SearchViewModel {
    /// Create it.
    pub fn new(rt: &AppRuntime) -> Self {
        let vm = SearchViewModel {
            rt: rt.clone(),
            state: Arc::new(Mutex::new(State::default())),
            index: Arc::new(Mutex::new(None)),
            notifier: Notifier::new(),
            _sub: Arc::new(Subscription::none()),
        };
        let this = vm.clone();
        let sub = rt.subscribe(move |e| match e {
            AppEvent::Music(MusicEvent::LibraryChanged(_)) => {
                let q = this.state.lock().unwrap().query.clone();
                this.search(q.as_deref());
            }
            AppEvent::Playback(_) => this.notifier.notify(),
            _ => {}
        });
        SearchViewModel { _sub: Arc::new(sub), ..vm }
    }

    /// Change notification.
    pub fn notifier(&self) -> &Notifier {
        &self.notifier
    }

    /// Run a query (`search`). Empty or `None` clears the results.
    pub fn search(&self, query: Option<&str>) {
        let lib = self.rt.library();
        let items = match (query, &lib) {
            (Some(q), Some(l)) if !q.is_empty() => {
                let localizer = self.rt.localizer().clone();
                let filters = self.rt.settings().search_filters();
                let index = {
                    let mut cached = self.index.lock().unwrap();
                    let index = SearchIndex::for_library(cached.as_ref(), l);
                    *cached = Some(index.clone());
                    index
                };
                result_items(l, &index.search(q, &filters, &*localizer))
            }
            _ => Vec::new(),
        };
        {
            let mut st = self.state.lock().unwrap();
            st.query = query.map(str::to_owned);
            st.items = items;
            st.library = lib;
        }
        self.notifier.notify();
    }

    /// The last query.
    pub fn query(&self) -> Option<String> {
        self.state.lock().unwrap().query.clone()
    }

    /// The results.
    pub fn items(&self) -> Vec<Item> {
        self.state.lock().unwrap().items.clone()
    }

    /// Whether to show the "no results" placeholder.
    pub fn no_results(&self) -> bool {
        let st = self.state.lock().unwrap();
        st.items.is_empty() && st.query.as_deref().is_some_and(|q| !q.is_empty())
    }

    /// The active filters (empty = all).
    pub fn filters(&self) -> Vec<MusicType> {
        self.rt.settings().search_filters()
    }

    /// Set the filters and search again (`updateFilters`).
    pub fn update_filters(&self, filters: &[MusicType]) {
        self.rt.settings().set_search_filters(filters);
        let q = self.query();
        self.search(q.as_deref());
    }

    /// The playing highlight: the song when playing from all songs.
    pub fn playing(&self, playback: &super::PlaybackViewModel) -> PlayingIndicator {
        let is_playing = playback.is_playing();
        let lib = self.state.lock().unwrap().library.clone();
        let music = match (playback.parent(), playback.song(), lib) {
            (None, Some(s), Some(l)) => l.find_song(&s.music_uid()).map(Music::Song),
            _ => None,
        };
        PlayingIndicator { music, is_playing }
    }
}

#[cfg(test)]
mod tests {
    use super::normalize;

    #[test]
    fn normalize_strips_unicode_punctuation_only() {
        // Diacritics and P* punctuation (ASCII and not) are removed.
        assert_eq!(normalize("Caf\u{e9}"), "Cafe");
        assert_eq!(normalize("AC/DC: \u{201c}Live!\u{201d}"), "ACDC Live");
        assert_eq!(normalize("Rock\u{2019}n\u{2019}Roll \u{3001}\u{300c}x\u{300d}"), "RocknRoll x");
        assert_eq!(normalize("a_b-c(d)[e]{f}#%&*@\\"), "abcdef");
        // ASCII symbols (Sc/Sm/Sk) are not punctuation in ICU's \p{Punct}.
        assert_eq!(normalize("C++ $5 <a=b> ^|~`"), "C++ $5 <a=b> ^|~`");
    }
}
