//! Graph and library model tests: tags → interpretation → graph → `Library`.

use std::sync::Arc;

use crate::fs::std_fs::local_volume;
use crate::fs::{AddedMs, Components, DeviceFile, Path};
use crate::graph::GraphBuilder;
use crate::interpret::{Interpretation, RawSong, interpret_song};
use crate::metadata::Properties;
use crate::model::{Library, SongId};
use crate::playlist::{MemoryPlaylistStore, PlaylistStore, StoredPlaylist};
use crate::tag::{Date, Naming, ParsedTags, ReleaseType, Separators};
use crate::uid::{Uid, UidItem};

fn s(v: &[&str]) -> Vec<String> {
    v.iter().map(|x| x.to_string()).collect()
}

struct T {
    path: &'static str,
    tags: ParsedTags,
}

fn t(path: &'static str, f: impl FnOnce(&mut ParsedTags)) -> T {
    let mut tags = ParsedTags { duration_ms: 1000, ..Default::default() };
    f(&mut tags);
    T { path, tags }
}

fn raw(t: &T) -> RawSong {
    let path = Path::new(local_volume(), Components::parse_unix(t.path));
    RawSong {
        file: DeviceFile {
            uri: format!("file:///{}", t.path),
            path,
            added_ms: AddedMs::Known(5),
            modified_ms: 1,
            mime_type: "audio/mpeg".into(),
            size: 10,
            parent: None,
        },
        properties: Properties::default(),
        tags: t.tags.clone(),
        cover: None,
        added_ms: 5,
    }
}

fn build_with(songs: &[T], interp: &Interpretation, store: Arc<dyn PlaylistStore>) -> Library {
    let mut b = GraphBuilder::default();
    for song in songs {
        b.add_song(interpret_song(&raw(song), interp));
    }
    for p in store.read().unwrap() {
        b.add_playlist(crate::graph::PrePlaylist {
            uid: p.uid,
            name: interp.naming.known(&p.name, None),
            song_pointers: p.songs,
        });
    }
    Library::from_graph(b.build(), store, interp.naming)
}

fn build(songs: &[T]) -> Library {
    build_with(songs, &Interpretation::default(), Arc::new(MemoryPlaylistStore::default()))
}

fn artist_names(lib: &Library) -> Vec<String> {
    lib.artists().iter().map(|a| a.name.raw().unwrap_or("?").to_owned()).collect()
}

fn song_named(lib: &Library, name: &str) -> SongId {
    SongId(lib.songs().iter().position(|s| s.name.raw() == Some(name)).unwrap() as u32)
}

#[test]
fn multi_artist_songs_and_album_artists() {
    let lib = build(&[
        t("M/Comp/1.mp3", |t| {
            t.name = Some("One".into());
            t.album_name = Some("Comp".into());
            t.artist_names = s(&["X", "Y"]);
            t.album_artist_names = s(&["Various Artists"]);
            t.release_types = s(&["compilation"]);
        }),
        t("M/Comp/2.mp3", |t| {
            t.name = Some("Two".into());
            t.album_name = Some("Comp".into());
            t.artist_names = s(&["Y"]);
            t.album_artist_names = s(&["Various Artists"]);
            t.release_types = s(&["compilation"]);
        }),
    ]);
    assert_eq!(lib.songs().len(), 2);
    assert_eq!(lib.albums().len(), 1);
    let album = &lib.albums()[0];
    assert_eq!(album.release_type, ReleaseType::Compilation(None));
    assert_eq!(album.artists.len(), 1);
    let va = lib.artist(album.artists[0]);
    assert_eq!(va.name.raw(), Some("Various Artists"));
    assert!(va.songs.is_empty());
    assert_eq!(va.explicit_albums, vec![lib.find_album(&album.uid).unwrap()]);
    let mut names = artist_names(&lib);
    names.sort();
    assert_eq!(names, ["Various Artists", "X", "Y"]);
    let y = lib.artists().iter().find(|a| a.name.raw() == Some("Y")).unwrap();
    assert_eq!(y.songs.len(), 2);
    assert!(y.explicit_albums.is_empty());
    assert_eq!(y.implicit_albums.len(), 1);
    let one = lib.song(song_named(&lib, "One"));
    assert_eq!(one.artists.len(), 2);
    assert_eq!(album.duration_ms, 2000);
    // Album UID = hash(name, album artist names)
    let expected = Uid::hashed(UidItem::Album, |h| {
        h.str(Some("Comp")).strs(&["Various Artists"]);
    });
    assert_eq!(album.uid, expected);
}

#[test]
fn missing_tags_fall_back() {
    let lib = build(&[t("M/Folder Name/03 Song.flac", |_| {})]);
    let song = &lib.songs()[0];
    assert_eq!(song.name.raw(), Some("03 Song"));
    let album = lib.album(song.album);
    assert_eq!(album.name.raw(), Some("Folder Name"));
    let artist = lib.artist(song.artists[0]);
    assert!(artist.name.raw().is_none(), "unknown artist");
    let genre = lib.genre(song.genres[0]);
    assert!(genre.name.raw().is_none(), "unknown genre");
    // The unknown artist is the album artist too (Individual fallback).
    assert_eq!(album.artists, song.artists);
}

#[test]
fn genres_and_artists_merge_case_insensitively() {
    let lib = build(&[
        t("M/A/1.mp3", |t| {
            t.name = Some("1".into());
            t.artist_names = s(&["ABBA"]);
            t.genre_names = s(&["Rock"]);
        }),
        t("M/A/2.mp3", |t| {
            t.name = Some("2".into());
            t.artist_names = s(&["ABBA"]);
            t.genre_names = s(&["Rock"]);
        }),
        t("M/A/3.mp3", |t| {
            t.name = Some("3".into());
            t.artist_names = s(&["Abba"]);
            t.genre_names = s(&["rock"]);
        }),
    ]);
    assert_eq!(lib.genres().len(), 1);
    assert_eq!(lib.genres()[0].name.raw(), Some("Rock"));
    assert_eq!(lib.genres()[0].songs.len(), 3);
    assert_eq!(artist_names(&lib), ["ABBA"]);
    assert_eq!(lib.artists()[0].songs.len(), 3);
    // Each song points at the merged vertices.
    for song in lib.songs() {
        assert_eq!(lib.artist(song.artists[0]).name.raw(), Some("ABBA"));
        assert_eq!(lib.genre(song.genres[0]).name.raw(), Some("Rock"));
    }
    assert_eq!(lib.artists()[0].genres.len(), 1);
}

#[test]
fn id3_genres_and_separators() {
    let interp = Interpretation { naming: Naming::Intelligent, separators: Separators::from(";") };
    let lib = build_with(
        &[
            t("M/A/1.mp3", |t| {
                t.name = Some("1".into());
                t.artist_names = s(&["P; Q"]);
                t.genre_names = s(&["(17)(RX)"]);
            }),
            t("M/A/2.mp3", |t| {
                t.name = Some("2".into());
                t.genre_names = s(&["Jazz; Funk"]);
            }),
        ],
        &interp,
        Arc::new(MemoryPlaylistStore::default()),
    );
    let mut genres: Vec<_> = lib.genres().iter().map(|g| g.name.raw().unwrap().to_owned()).collect();
    genres.sort();
    assert_eq!(genres, ["Funk", "Jazz", "Remix", "Rock"]);
    let mut names = artist_names(&lib);
    names.sort();
    assert_eq!(names, ["?", "P", "Q"]);
}

#[test]
fn musicbrainz_artist_ids() {
    // All variants have (different) MBIDs: kept apart.
    let lib = build(&[
        t("M/A/1.mp3", |t| {
            t.name = Some("1".into());
            t.artist_names = s(&["Nirvana"]);
            t.artist_music_brainz_ids = s(&["11111111-1111-1111-1111-111111111111"]);
        }),
        t("M/A/2.mp3", |t| {
            t.name = Some("2".into());
            t.artist_names = s(&["Nirvana"]);
            t.artist_music_brainz_ids = s(&["22222222-2222-2222-2222-222222222222"]);
        }),
    ]);
    assert_eq!(lib.artists().len(), 2);
    assert!(lib.artists().iter().all(|a| a.music_brainz_id.is_some()));

    // Partial coverage: MBIDs are dropped and everything merges.
    let lib = build(&[
        t("M/A/1.mp3", |t| {
            t.name = Some("1".into());
            t.artist_names = s(&["Nirvana"]);
            t.artist_music_brainz_ids = s(&["11111111-1111-1111-1111-111111111111"]);
        }),
        t("M/A/2.mp3", |t| {
            t.name = Some("2".into());
            t.artist_names = s(&["Nirvana"]);
        }),
    ]);
    assert_eq!(lib.artists().len(), 1);
    assert_eq!(lib.artists()[0].music_brainz_id, None);
    assert_eq!(lib.artists()[0].songs.len(), 2);
    assert_eq!(
        lib.artists()[0].uid,
        Uid::hashed(UidItem::Artist, |h| {
            h.str(Some("Nirvana"));
        })
    );
}

#[test]
fn albums_split_by_album_artist_and_merge_without() {
    // Same album name, different album artists: two albums.
    let lib = build(&[
        t("M/1.mp3", |t| {
            t.name = Some("1".into());
            t.album_name = Some("Greatest Hits".into());
            t.album_artist_names = s(&["Queen"]);
        }),
        t("M/2.mp3", |t| {
            t.name = Some("2".into());
            t.album_name = Some("Greatest Hits".into());
            t.album_artist_names = s(&["ABBA"]);
        }),
    ]);
    assert_eq!(lib.albums().len(), 2);

    // Some songs lack album artists: everything merges into the most popular variant.
    let lib = build(&[
        t("M/1.mp3", |t| {
            t.name = Some("1".into());
            t.album_name = Some("Album".into());
            t.artist_names = s(&["A"]);
            t.album_artist_names = s(&["A"]);
        }),
        t("M/2.mp3", |t| {
            t.name = Some("2".into());
            t.album_name = Some("album".into());
            t.artist_names = s(&["A"]);
        }),
        t("M/3.mp3", |t| {
            t.name = Some("3".into());
            t.album_name = Some("Album".into());
            t.artist_names = s(&["B"]);
            t.album_artist_names = s(&["A"]);
        }),
    ]);
    assert_eq!(lib.albums().len(), 1);
    let album = &lib.albums()[0];
    assert_eq!(album.songs.len(), 3);
    assert_eq!(album.name.raw(), Some("Album"));
    assert_eq!(album.artists.len(), 1);
    assert_eq!(lib.artist(album.artists[0]).name.raw(), Some("A"));
    for song in lib.songs() {
        assert_eq!(lib.album(song.album).uid, album.uid);
    }
}

#[test]
fn disc_track_order_and_dates() {
    let lib = build(&[
        t("M/A/d2t1.mp3", |t| {
            t.name = Some("d2t1".into());
            t.album_name = Some("A".into());
            t.disc = Some(2);
            t.track = Some(1);
            t.date = Date::parse("2001-05");
        }),
        t("M/A/d1t2.mp3", |t| {
            t.name = Some("d1t2".into());
            t.album_name = Some("A".into());
            t.disc = Some(1);
            t.track = Some(2);
            t.subtitle = Some("Side A".into());
            t.date = Date::parse("1999");
        }),
        t("M/A/d1t1.mp3", |t| {
            t.name = Some("d1t1".into());
            t.album_name = Some("A".into());
            t.disc = Some(1);
            t.track = Some(1);
        }),
        t("M/A/none.mp3", |t| {
            t.name = Some("none".into());
            t.album_name = Some("A".into());
        }),
    ]);
    let album = lib.find_album(&lib.albums()[0].uid).unwrap();
    let order: Vec<_> =
        lib.album_songs_by_track(album).iter().map(|s| lib.song(*s).name.raw().unwrap().to_owned()).collect();
    assert_eq!(order, ["none", "d1t1", "d1t2", "d2t1"]);
    let a = lib.album(album);
    let dates = a.dates.as_ref().unwrap();
    assert_eq!(dates.min.to_string(), "1999");
    assert_eq!(dates.max.to_string(), "2001-05");
    let d1t2 = lib.song(song_named(&lib, "d1t2"));
    assert_eq!(d1t2.disc.as_ref().unwrap().name.as_deref(), Some("Side A"));
}

#[test]
fn duplicate_songs_are_ignored() {
    let song = |p| {
        t(p, |t| {
            t.name = Some("Same".into());
            t.album_name = Some("Same".into());
            t.artist_names = s(&["Same"]);
        })
    };
    let lib = build(&[song("M/a/1.mp3"), song("M/b/1.mp3")]);
    assert_eq!(lib.songs().len(), 1);
}

#[test]
fn playlists_resolve_and_edit() {
    let songs = [
        t("M/A/1.mp3", |t| t.name = Some("one".into())),
        t("M/A/2.mp3", |t| t.name = Some("two".into())),
    ];
    // Find the v4.0.1 UID of song two to prove compatibility pointers resolve.
    let probe = build(&songs);
    let one = probe.songs().iter().find(|s| s.name.raw() == Some("one")).unwrap().uid;
    let two_v401 = probe.songs().iter().find(|s| s.name.raw() == Some("two")).unwrap().v401_uid;
    let missing = Uid::hashed(UidItem::Song, |h| {
        h.str(Some("gone"));
    });
    let pl_uid = Uid::random(UidItem::Playlist);
    let store = Arc::new(MemoryPlaylistStore::with(vec![StoredPlaylist {
        uid: pl_uid,
        name: "Mix".into(),
        songs: vec![one, missing, two_v401, one],
    }]));
    let lib = build_with(&songs, &Interpretation::default(), store.clone());
    let pl = lib.find_playlist(&pl_uid).unwrap();
    assert_eq!(pl.songs.len(), 3);
    assert_eq!(lib.song(pl.songs[0]).uid, one);
    assert_eq!(pl.duration_ms, 3000);
    assert!(lib.find_playlist_by_name("Mix").is_some());

    let one_id = lib.find_song(&one).unwrap();
    let (lib2, created) = lib.create_playlist("New", &[one_id]).unwrap();
    assert_eq!(created.item(), UidItem::Playlist);
    assert_eq!(lib2.playlists().len(), 2);
    let lib3 = lib2.add_to_playlist(&created, &[one_id]).unwrap();
    assert_eq!(lib3.find_playlist(&created).unwrap().songs.len(), 2);
    let lib4 = lib3.rename_playlist(&created, "Renamed").unwrap();
    assert_eq!(lib4.find_playlist(&created).unwrap().name.raw(), Some("Renamed"));
    let lib5 = lib4.rewrite_playlist(&created, &[]).unwrap();
    assert!(lib5.find_playlist(&created).unwrap().songs.is_empty());
    let lib6 = lib5.delete_playlist(&created).unwrap();
    assert!(lib6.find_playlist(&created).is_none());
    assert!(lib6.playlists_changed(&lib2));
    assert!(!lib6.device_music_changed(&lib2));

    // The store saw every edit.
    let stored = store.read().unwrap();
    assert_eq!(stored.len(), 1);
    assert_eq!(stored[0].uid, pl_uid);
}

#[test]
fn library_lookup() {
    let lib = build(&[t("M/A/1.mp3", |t| t.name = Some("one".into()))]);
    let song = &lib.songs()[0];
    let path = Path::new(local_volume(), Components::parse_unix("M/A/1.mp3"));
    assert_eq!(lib.find_song_by_path(&path), Some(SongId(0)));
    assert_eq!(lib.find(&song.uid), Some(crate::model::MusicRef::Song(SongId(0))));
    assert!(lib.find(&lib.albums()[0].uid).is_some());
    assert!(lib.find(&lib.genres()[0].uid).is_some());
}

/// Scale check: 20k songs, 2k albums, 1k artists, 50 genres, with case variants forcing merges.
/// Run with `--release --ignored` for timing; the debug run only checks the result shape.
#[test]
#[ignore]
fn large_library_scales() {
    let n = 20_000usize;
    let songs: Vec<T> = (0..n)
        .map(|i| {
            let album = i / 10;
            let artist = album / 2;
            let artist_name = if i % 7 == 0 { format!("artist {artist}") } else { format!("Artist {artist}") };
            T {
                path: Box::leak(format!("M/{album}/{i}.mp3").into_boxed_str()),
                tags: ParsedTags {
                    name: Some(format!("Song {i}")),
                    album_name: Some(format!("Album {album}")),
                    artist_names: vec![artist_name],
                    genre_names: vec![if i % 3 == 0 { format!("genre {}", i % 50) } else { format!("Genre {}", i % 50) }],
                    track: Some((i % 10) as i32 + 1),
                    duration_ms: 1000,
                    ..Default::default()
                },
            }
        })
        .collect();
    let start = std::time::Instant::now();
    let interp = Interpretation::default();
    let pre: Vec<_> = songs.iter().map(|s| interpret_song(&raw(s), &interp)).collect();
    let interpreted = start.elapsed();
    let mut b = GraphBuilder::default();
    for p in pre {
        b.add_song(p);
    }
    let lib = Library::from_graph(b.build(), Arc::new(MemoryPlaylistStore::default()), interp.naming);
    let total = start.elapsed();
    eprintln!("interpret {interpreted:?}, total {total:?}");
    assert_eq!(lib.songs().len(), n);
    assert_eq!(lib.albums().len(), n / 10);
    assert_eq!(lib.artists().len(), n / 20);
    assert_eq!(lib.genres().len(), 50);
}
