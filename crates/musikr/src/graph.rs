//! The music graph: links songs, albums, artists and genres and merges equivalent vertices
//! (`MusicGraph.kt`).
//!
//! The Kotlin implementation used object vertices in `LinkedHashMap`/`LinkedHashSet`s; the
//! iteration orders of those collections decide tie-breaks ("most popular variant wins, first
//! one on ties"), so this port keeps every collection insertion-ordered (`IndexMap`/`IndexSet`,
//! with order-preserving removal) and stores vertices in index arenas.

use indexmap::{IndexMap, IndexSet};
use std::collections::HashMap;
use std::hash::Hash;

use crate::interpret::{PreAlbum, PreArtist, PreArtistsFrom, PreGenre, PreSong};
use crate::tag::Name;
use crate::uid::Uid;
use crate::util::kotlin_lowercase;

pub(crate) struct SongV {
    pub pre: PreSong,
    pub album: usize,
    pub artists: Vec<usize>,
    pub genres: Vec<usize>,
}

pub(crate) struct AlbumV {
    pub pre: PreAlbum,
    pub artists: Vec<usize>,
    pub songs: IndexSet<usize>,
}

pub(crate) struct ArtistV {
    pub pre: PreArtist,
    pub songs: IndexSet<usize>,
    pub albums: IndexSet<usize>,
    pub genres: IndexSet<usize>,
}

pub(crate) struct GenreV {
    pub pre: PreGenre,
    pub songs: IndexSet<usize>,
    pub artists: IndexSet<usize>,
}

/// A stored playlist before resolution.
#[derive(Clone, Debug)]
pub(crate) struct PrePlaylist {
    pub uid: Uid,
    pub name: Name,
    pub song_pointers: Vec<Uid>,
}

pub(crate) struct PlaylistV {
    pub pre: PrePlaylist,
    pub songs: Vec<Option<usize>>,
    pointer_map: HashMap<Uid, Vec<usize>>,
}

/// The built graph. Vertex lists are in the original's final map order.
pub(crate) struct MusicGraph {
    pub songs: Vec<SongV>,
    pub albums: Vec<AlbumV>,
    pub artists: Vec<ArtistV>,
    pub genres: Vec<GenreV>,
    pub song_order: Vec<usize>,
    pub album_order: Vec<usize>,
    pub artist_order: Vec<usize>,
    pub genre_order: Vec<usize>,
    pub playlists: Vec<PlaylistV>,
}

#[derive(Default)]
pub(crate) struct GraphBuilder {
    songs: Vec<SongV>,
    albums: Vec<AlbumV>,
    artists: Vec<ArtistV>,
    genres: Vec<GenreV>,
    song_map: IndexMap<Uid, usize>,
    album_map: IndexMap<PreAlbum, usize>,
    artist_map: IndexMap<PreArtist, usize>,
    genre_map: IndexMap<PreGenre, usize>,
    playlists: Vec<PlaylistV>,
}

fn group_by<K: Hash + Eq>(items: impl IntoIterator<Item = usize>, key: impl Fn(usize) -> K) -> Vec<Vec<usize>> {
    let mut map: IndexMap<K, Vec<usize>> = IndexMap::new();
    for i in items {
        map.entry(key(i)).or_default().push(i);
    }
    map.into_values().collect()
}

fn distinct(v: &[usize]) -> Vec<usize> {
    let set: IndexSet<usize> = v.iter().copied().collect();
    set.into_iter().collect()
}

/// `maxBy { songs.size }` over a de-duplicated cluster: the first maximum wins.
fn max_by_songs(cluster: &IndexSet<usize>, size: impl Fn(usize) -> usize) -> usize {
    let mut best = cluster[0];
    for &v in cluster.iter().skip(1) {
        if size(v) > size(best) {
            best = v;
        }
    }
    best
}

impl GraphBuilder {
    fn artist_vertex(&mut self, pre: &PreArtist) -> usize {
        if let Some(&i) = self.artist_map.get(pre) {
            return i;
        }
        let i = self.artists.len();
        self.artists.push(ArtistV {
            pre: pre.clone(),
            songs: IndexSet::new(),
            albums: IndexSet::new(),
            genres: IndexSet::new(),
        });
        self.artist_map.insert(pre.clone(), i);
        i
    }

    fn genre_vertex(&mut self, pre: &PreGenre) -> usize {
        if let Some(&i) = self.genre_map.get(pre) {
            return i;
        }
        let i = self.genres.len();
        self.genres.push(GenreV { pre: pre.clone(), songs: IndexSet::new(), artists: IndexSet::new() });
        self.genre_map.insert(pre.clone(), i);
        i
    }

    fn new_album(&mut self, pre: PreAlbum, artists: Vec<usize>) -> usize {
        let i = self.albums.len();
        self.albums.push(AlbumV { pre: pre.clone(), artists, songs: IndexSet::new() });
        self.album_map.insert(pre, i);
        i
    }

    /// Add a song; songs with an already-seen v3.6.3 UID are ignored.
    pub fn add_song(&mut self, pre: PreSong) {
        let uid = pre.v363_uid;
        if self.song_map.contains_key(&uid) {
            return;
        }
        let song_genres: Vec<usize> = pre.pre_genres.iter().map(|g| self.genre_vertex(g)).collect();
        let song_artists: Vec<usize> = pre.pre_artists.iter().map(|a| self.artist_vertex(a)).collect();
        let album = match self.album_map.get(&pre.pre_album) {
            Some(&a) => a,
            None => {
                let album_artists: Vec<usize> =
                    pre.pre_album.pre_artists.artists().iter().map(|a| self.artist_vertex(a)).collect();
                let a = self.new_album(pre.pre_album.clone(), album_artists.clone());
                for ar in album_artists {
                    self.artists[ar].albums.insert(a);
                }
                a
            }
        };
        let s = self.songs.len();
        self.songs.push(SongV { pre, album, artists: song_artists.clone(), genres: song_genres.clone() });
        self.albums[album].songs.insert(s);
        for &ar in &song_artists {
            self.artists[ar].songs.insert(s);
            for &g in &song_genres {
                self.artists[ar].genres.insert(g);
                self.genres[g].artists.insert(ar);
            }
        }
        for &g in &song_genres {
            self.genres[g].songs.insert(s);
        }
        self.song_map.insert(uid, s);
    }

    /// Add a stored playlist.
    pub fn add_playlist(&mut self, pre: PrePlaylist) {
        let mut pointer_map: HashMap<Uid, Vec<usize>> = HashMap::new();
        for (i, p) in pre.song_pointers.iter().enumerate() {
            pointer_map.entry(*p).or_default().push(i);
        }
        self.playlists.push(PlaylistV { songs: vec![None; pre.song_pointers.len()], pre, pointer_map });
    }

    pub fn build(mut self) -> MusicGraph {
        // Genres: cluster by lowercase name, merge into the most popular variant.
        let clusters = group_by(self.genre_map.values().copied().collect::<Vec<_>>(), |g| {
            self.genres[g].pre.raw_name.as_deref().map(kotlin_lowercase)
        });
        for cluster in clusters {
            if cluster.len() == 1 {
                continue;
            }
            let set: IndexSet<usize> = cluster.into_iter().collect();
            let dst = max_by_songs(&set, |g| self.genres[g].songs.len());
            for &src in set.iter().filter(|&&g| g != dst) {
                self.meld_genre(src, dst);
            }
        }

        // Artists, first pass: cluster by name, honour MBIDs only with full coverage.
        let clusters = group_by(self.artist_map.values().copied().collect::<Vec<_>>(), |a| {
            self.artists[a].pre.raw_name.as_deref().map(kotlin_lowercase)
        });
        for cluster in clusters {
            self.simplify_artist_cluster(cluster);
        }
        // Second pass: vertices sharing a UID must be identical, else merge into the canon.
        let clusters =
            group_by(self.artist_map.values().copied().collect::<Vec<_>>(), |a| self.artists[a].pre.uid());
        for cluster in clusters {
            let set: IndexSet<usize> = cluster.into_iter().collect();
            let canon_v = max_by_songs(&set, |a| self.artists[a].songs.len());
            let canon = self.artists[canon_v].pre.clone();
            if !set.iter().all(|&a| self.artists[a].pre == canon) {
                let dst = self.artist_vertex(&canon);
                for &a in &set {
                    self.meld_artist(a, dst);
                }
            }
        }

        // Albums, first pass.
        let clusters = group_by(self.album_map.values().copied().collect::<Vec<_>>(), |a| {
            self.albums[a].pre.raw_name.as_deref().map(kotlin_lowercase)
        });
        for cluster in clusters {
            self.simplify_album_cluster(cluster);
        }
        // Second pass by UID.
        let clusters =
            group_by(self.album_map.values().copied().collect::<Vec<_>>(), |a| self.albums[a].pre.uid());
        for cluster in clusters {
            let set: IndexSet<usize> = cluster.into_iter().collect();
            let canon_v = max_by_songs(&set, |a| self.albums[a].songs.len());
            let canon = self.albums[canon_v].pre.clone();
            if !set.iter().all(|&a| self.albums[a].pre == canon) {
                let dst = match self.album_map.get(&canon) {
                    Some(&d) => d,
                    None => self.new_album(canon, Vec::new()),
                };
                for &a in &set {
                    self.meld_album(a, dst);
                }
            }
        }

        // Remove duplicate edges created by merging.
        for &a in self.album_map.values() {
            self.albums[a].artists = distinct(&self.albums[a].artists);
        }
        let song_order: Vec<usize> = self.song_map.values().copied().collect();
        for &s in &song_order {
            let v = &mut self.songs[s];
            v.artists = distinct(&v.artists);
            v.genres = distinct(&v.genres);
            let uids = [v.pre.v363_uid, v.pre.v400_uid, v.pre.v401_uid];
            for p in &mut self.playlists {
                for uid in &uids {
                    if let Some(idx) = p.pointer_map.get(uid) {
                        for &i in idx {
                            p.songs[i] = Some(s);
                        }
                    }
                }
            }
        }

        MusicGraph {
            album_order: self.album_map.values().copied().collect(),
            artist_order: self.artist_map.values().copied().collect(),
            genre_order: self.genre_map.values().copied().collect(),
            song_order,
            songs: self.songs,
            albums: self.albums,
            artists: self.artists,
            genres: self.genres,
            playlists: self.playlists,
        }
    }

    fn meld_genre(&mut self, src: usize, dst: usize) {
        if src == dst {
            return;
        }
        let src_songs: Vec<usize> = self.genres[src].songs.iter().copied().collect();
        let src_artists: Vec<usize> = self.genres[src].artists.iter().copied().collect();
        self.genres[dst].songs.extend(src_songs.iter().copied());
        self.genres[dst].artists.extend(src_artists.iter().copied());
        for s in src_songs {
            let genres = &mut self.songs[s].genres;
            if let Some(i) = genres.iter().position(|&g| g == src) {
                genres[i] = dst;
            }
        }
        for a in src_artists {
            self.artists[a].genres.shift_remove(&src);
            self.artists[a].genres.insert(dst);
        }
        let key = self.genres[src].pre.clone();
        self.genre_map.shift_remove(&key);
    }

    fn simplify_artist_cluster(&mut self, cluster: Vec<usize>) {
        if cluster.len() == 1 {
            return;
        }
        if cluster.iter().all(|&a| self.artists[a].pre.music_brainz_id.is_some()) {
            for sub in group_by(cluster, |a| self.artists[a].pre.music_brainz_id) {
                self.simplify_artist_cluster_impl(sub);
            }
            return;
        }
        let stripped: Vec<usize> = cluster
            .into_iter()
            .map(|a| {
                let no_mbid = PreArtist { music_brainz_id: None, ..self.artists[a].pre.clone() };
                let simple = self.artist_vertex(&no_mbid);
                self.meld_artist(a, simple);
                simple
            })
            .collect();
        self.simplify_artist_cluster_impl(stripped);
    }

    fn simplify_artist_cluster_impl(&mut self, cluster: Vec<usize>) {
        if cluster.len() == 1 {
            return;
        }
        let set: IndexSet<usize> = cluster.into_iter().collect();
        let dst = max_by_songs(&set, |a| self.artists[a].songs.len());
        for &src in set.iter().filter(|&&a| a != dst) {
            self.meld_artist(src, dst);
        }
    }

    fn meld_artist(&mut self, src: usize, dst: usize) {
        if src == dst {
            return;
        }
        let src_songs: Vec<usize> = self.artists[src].songs.iter().copied().collect();
        let src_albums: Vec<usize> = self.artists[src].albums.iter().copied().collect();
        let src_genres: Vec<usize> = self.artists[src].genres.iter().copied().collect();
        self.artists[dst].songs.extend(src_songs.iter().copied());
        self.artists[dst].albums.extend(src_albums.iter().copied());
        self.artists[dst].genres.extend(src_genres.iter().copied());
        for s in src_songs {
            for a in self.songs[s].artists.iter_mut() {
                if *a == src {
                    *a = dst;
                }
            }
        }
        for al in src_albums {
            for a in self.albums[al].artists.iter_mut() {
                if *a == src {
                    *a = dst;
                }
            }
        }
        for g in src_genres {
            self.genres[g].artists.shift_remove(&src);
            self.genres[g].artists.insert(dst);
        }
        let key = self.artists[src].pre.clone();
        self.artist_map.shift_remove(&key);
    }

    fn simplify_album_cluster(&mut self, cluster: Vec<usize>) {
        if cluster.len() == 1 {
            return;
        }
        if cluster.iter().all(|&a| self.albums[a].pre.music_brainz_id.is_some()) {
            for sub in group_by(cluster, |a| self.albums[a].pre.music_brainz_id) {
                self.simplify_album_cluster_impl(sub);
            }
            return;
        }
        let stripped: Vec<usize> = cluster
            .into_iter()
            .map(|a| {
                let no_mbid = PreAlbum { music_brainz_id: None, ..self.albums[a].pre.clone() };
                let simple = match self.album_map.get(&no_mbid) {
                    Some(&s) => s,
                    None => {
                        let artists = self.albums[a].artists.clone();
                        self.new_album(no_mbid, artists)
                    }
                };
                self.meld_album(a, simple);
                simple
            })
            .collect();
        if stripped.iter().all(|&a| matches!(self.albums[a].pre.pre_artists, PreArtistsFrom::Album(_))) {
            for sub in group_by(stripped, |a| self.albums[a].pre.pre_artists.artists().to_vec()) {
                self.simplify_album_cluster_impl(sub);
            }
            return;
        }
        let stripped_artists: Vec<usize> = stripped
            .into_iter()
            .map(|a| {
                let pre = &self.albums[a].pre;
                let individual = PreAlbum {
                    pre_artists: PreArtistsFrom::Individual(pre.pre_artists.artists().to_vec()),
                    ..pre.clone()
                };
                let simple = match self.album_map.get(&individual) {
                    Some(&s) => s,
                    None => {
                        let artists = self.albums[a].artists.clone();
                        self.new_album(individual, artists)
                    }
                };
                self.meld_album(a, simple);
                simple
            })
            .collect();
        self.simplify_album_cluster_impl(stripped_artists);
    }

    fn simplify_album_cluster_impl(&mut self, cluster: Vec<usize>) {
        if cluster.len() == 1 {
            return;
        }
        let set: IndexSet<usize> = cluster.into_iter().collect();
        let dst = max_by_songs(&set, |a| self.albums[a].songs.len());
        for &src in set.iter().filter(|&&a| a != dst) {
            self.meld_album(src, dst);
        }
    }

    fn meld_album(&mut self, src: usize, dst: usize) {
        if src == dst {
            return;
        }
        let src_songs: Vec<usize> = self.albums[src].songs.iter().copied().collect();
        let src_artists = self.albums[src].artists.clone();
        self.albums[dst].songs.extend(src_songs.iter().copied());
        self.albums[dst].artists.extend(src_artists.iter().copied());
        for s in src_songs {
            self.songs[s].album = dst;
        }
        for a in src_artists {
            self.artists[a].albums.shift_remove(&src);
            self.artists[a].albums.insert(dst);
        }
        let key = self.albums[src].pre.clone();
        self.album_map.shift_remove(&key);
    }
}
