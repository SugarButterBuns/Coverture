//! Sorting (every mode and direction, with and without intelligent naming) and search over a
//! scanned fixture library.

mod support;

use std::time::Duration;

use coverture_core::model::MusicType;
use coverture_core::sort::{Direction, Sort, SortMode};
use coverture_core::text::EnglishLocalizer;
use coverture_core::vm::search::{search, SearchViewModel};
use coverture_core::vm::Item;
use support::*;

fn s(mode: SortMode, dir: Direction) -> Sort {
    Sort::new(mode, dir)
}

fn rev(v: &[&str]) -> Vec<String> {
    v.iter().rev().map(|s| s.to_string()).collect()
}

fn own(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| s.to_string()).collect()
}

#[test]
fn sorting_every_mode() {
    use Direction::*;
    use SortMode::*;
    let env = Env::new("sorting");
    let (rt, _p) = env.started();
    let lib = rt.library().unwrap();
    let songs = all_songs(&lib);
    let sorted = |sort: Sort| song_names(&lib, &sort.sorted_songs(&lib, &songs));

    // Songs.
    let by_name = ["Burn the Witch", "Café del Mar", "Come Together", "Daydreaming", "Intro", "Something", "Track 2", "Track 10"];
    assert_eq!(sorted(s(ByName, Ascending)), own(&by_name));
    assert_eq!(sorted(s(ByName, Descending)), rev(&by_name));
    // Album name (intelligent: "An Awesome Wave" ~ "Awesome Wave", "A Moon Shaped Pool" ~ "Moon
    // Shaped Pool"); within an album: disc, track, name. Only the album order flips.
    assert_eq!(
        sorted(s(ByAlbum, Ascending)),
        own(&["Come Together", "Something", "Intro", "Track 2", "Track 10", "Café del Mar", "Burn the Witch", "Daydreaming"])
    );
    assert_eq!(
        sorted(s(ByAlbum, Descending)),
        own(&["Burn the Witch", "Daydreaming", "Café del Mar", "Intro", "Track 2", "Track 10", "Come Together", "Something"])
    );
    // Artist: "alt-J" ~ "alt J", "The Beatles" ~ "Beatles".
    assert_eq!(
        sorted(s(ByArtist, Ascending)),
        own(&["Intro", "Track 2", "Track 10", "Come Together", "Something", "Café del Mar", "Burn the Witch", "Daydreaming"])
    );
    assert_eq!(
        sorted(s(ByArtist, Descending)),
        own(&["Burn the Witch", "Daydreaming", "Café del Mar", "Come Together", "Something", "Intro", "Track 2", "Track 10"])
    );
    // Album date: 1969, 1993, 2012, 2016.
    assert_eq!(
        sorted(s(ByDate, Ascending)),
        own(&["Come Together", "Something", "Café del Mar", "Intro", "Track 2", "Track 10", "Burn the Witch", "Daydreaming"])
    );
    assert_eq!(
        sorted(s(ByDate, Descending)),
        own(&["Burn the Witch", "Daydreaming", "Intro", "Track 2", "Track 10", "Café del Mar", "Come Together", "Something"])
    );
    // Duration (ties by name, stable in both directions).
    assert_eq!(
        sorted(s(ByDuration, Ascending)),
        own(&["Intro", "Daydreaming", "Café del Mar", "Something", "Come Together", "Burn the Witch", "Track 2", "Track 10"])
    );
    assert_eq!(
        sorted(s(ByDuration, Descending)),
        own(&["Track 10", "Track 2", "Burn the Witch", "Come Together", "Café del Mar", "Something", "Daydreaming", "Intro"])
    );
    // Disc, then track, then name.
    let by_disc = ["Burn the Witch", "Café del Mar", "Come Together", "Intro", "Daydreaming", "Something", "Track 2", "Track 10"];
    assert_eq!(sorted(s(ByDisc, Ascending)), own(&by_disc));
    assert_eq!(
        sorted(s(ByDisc, Descending)),
        own(&["Track 10", "Burn the Witch", "Café del Mar", "Come Together", "Intro", "Daydreaming", "Something", "Track 2"])
    );
    // Track within disc.
    assert_eq!(sorted(s(ByTrack, Ascending)), own(&by_disc));
    assert_eq!(
        sorted(s(ByTrack, Descending)),
        own(&["Daydreaming", "Something", "Track 2", "Burn the Witch", "Café del Mar", "Come Together", "Intro", "Track 10"])
    );
    // Date added: a permutation, reversed by direction for distinct timestamps.
    let mut added = sorted(s(ByDateAdded, Ascending));
    added.sort();
    let mut expect = own(&by_name);
    expect.sort();
    assert_eq!(added, expect);

    // Albums.
    let albums = all_albums(&lib);
    let sorted = |sort: Sort| album_names(&lib, &sort.sorted_albums(&lib, &albums));
    let names = ["Abbey Road", "An Awesome Wave", "Café del Mar", "A Moon Shaped Pool"];
    assert_eq!(sorted(s(ByName, Ascending)), own(&names));
    assert_eq!(sorted(s(ByName, Descending)), rev(&names));
    let by_artist = ["An Awesome Wave", "Abbey Road", "Café del Mar", "A Moon Shaped Pool"];
    assert_eq!(sorted(s(ByArtist, Ascending)), own(&by_artist));
    assert_eq!(sorted(s(ByArtist, Descending)), rev(&by_artist));
    let by_date = ["Abbey Road", "Café del Mar", "An Awesome Wave", "A Moon Shaped Pool"];
    assert_eq!(sorted(s(ByDate, Ascending)), own(&by_date));
    assert_eq!(sorted(s(ByDate, Descending)), rev(&by_date));
    // 3 s, 7 s (Abbey Road / Moon: tie by name), 14 s.
    assert_eq!(sorted(s(ByDuration, Ascending)), own(&["Café del Mar", "Abbey Road", "A Moon Shaped Pool", "An Awesome Wave"]));
    assert_eq!(sorted(s(ByDuration, Descending)), own(&["An Awesome Wave", "Abbey Road", "A Moon Shaped Pool", "Café del Mar"]));
    assert_eq!(sorted(s(ByCount, Ascending)), own(&["Café del Mar", "Abbey Road", "A Moon Shaped Pool", "An Awesome Wave"]));
    assert_eq!(sorted(s(ByCount, Descending)), own(&["An Awesome Wave", "Abbey Road", "A Moon Shaped Pool", "Café del Mar"]));

    // Artists.
    let artists = all_artists(&lib);
    let sorted = |sort: Sort| artist_names(&lib, &sort.sorted_artists(&lib, &artists));
    let names = ["alt-J", "The Beatles", "Energy 52", "Radiohead"];
    assert_eq!(sorted(s(ByName, Ascending)), own(&names));
    assert_eq!(sorted(s(ByName, Descending)), rev(&names));
    assert_eq!(sorted(s(ByDuration, Ascending)), own(&["Energy 52", "The Beatles", "Radiohead", "alt-J"]));
    assert_eq!(sorted(s(ByDuration, Descending)), own(&["alt-J", "The Beatles", "Radiohead", "Energy 52"]));
    assert_eq!(sorted(s(ByCount, Ascending)), own(&["Energy 52", "The Beatles", "Radiohead", "alt-J"]));
    assert_eq!(sorted(s(ByCount, Descending)), own(&["alt-J", "The Beatles", "Radiohead", "Energy 52"]));

    // Genres: Alternative 5 songs / 21 s, Rock 2 / 7 s, Trance 1 / 3 s.
    let genres = all_genres(&lib);
    let sorted = |sort: Sort| genre_names(&lib, &sort.sorted_genres(&lib, &genres));
    assert_eq!(sorted(s(ByName, Ascending)), own(&["Alternative", "Rock", "Trance"]));
    assert_eq!(sorted(s(ByName, Descending)), own(&["Trance", "Rock", "Alternative"]));
    assert_eq!(sorted(s(ByDuration, Ascending)), own(&["Trance", "Rock", "Alternative"]));
    assert_eq!(sorted(s(ByCount, Descending)), own(&["Alternative", "Rock", "Trance"]));

    // Playlists.
    let music = rt.music();
    music.create_playlist("Zeta", &[song(&lib, "Intro")]).unwrap();
    music.create_playlist("alpha", &[song(&lib, "Intro"), song(&lib, "Track 2"), song(&lib, "Track 10")]).unwrap();
    music.create_playlist("Mid", &[song(&lib, "Something"), song(&lib, "Intro")]).unwrap();
    let lib = rt.library().unwrap();
    let names = |sort: Sort| -> Vec<String> {
        sort.sorted_playlists(&lib).iter().map(|u| lib.find_playlist(u).unwrap().name.raw().unwrap().to_owned()).collect()
    };
    assert_eq!(names(s(ByName, Ascending)), own(&["alpha", "Mid", "Zeta"]));
    assert_eq!(names(s(ByName, Descending)), own(&["Zeta", "Mid", "alpha"]));
    // Zeta 1 s, Mid 4 s, alpha 14 s.
    assert_eq!(names(s(ByDuration, Ascending)), own(&["Zeta", "Mid", "alpha"]));
    assert_eq!(names(s(ByCount, Descending)), own(&["alpha", "Mid", "Zeta"]));
    rt.shutdown();
}

#[test]
fn sorting_without_intelligent_names() {
    use Direction::*;
    use SortMode::*;
    let env = Env::new("sorting-plain");
    let (rt, _p) = env.started();
    // Turning the setting off re-indexes through the runtime's settings listener.
    rt.settings().set_intelligent_sorting(false);
    rt.music().wait_for_index();
    let lib = rt.library().unwrap();
    assert_eq!(
        song_names(&lib, &s(ByName, Ascending).sorted_songs(&lib, &all_songs(&lib))),
        own(&["Burn the Witch", "Café del Mar", "Come Together", "Daydreaming", "Intro", "Something", "Track 10", "Track 2"])
    );
    assert_eq!(
        album_names(&lib, &s(ByName, Ascending).sorted_albums(&lib, &all_albums(&lib))),
        own(&["A Moon Shaped Pool", "Abbey Road", "An Awesome Wave", "Café del Mar"])
    );
    assert_eq!(
        artist_names(&lib, &s(ByName, Ascending).sorted_artists(&lib, &all_artists(&lib))),
        own(&["alt-J", "Energy 52", "Radiohead", "The Beatles"])
    );
    rt.shutdown();
}

#[test]
fn search_matches_names_diacritics_and_filters() {
    let env = Env::new("search");
    let (rt, _p) = env.started();
    let lib = rt.library().unwrap();
    let l = EnglishLocalizer;

    let r = search(&lib, "beat", &[], &l);
    assert_eq!(artist_names(&lib, r.artists.as_deref().unwrap()), own(&["The Beatles"]));
    assert!(r.songs.is_none() && r.albums.is_none() && r.genres.is_none() && r.playlists.is_none());

    // Case-insensitive, and diacritics are stripped for the fallback match.
    let r = search(&lib, "CAFE", &[], &l);
    assert_eq!(song_names(&lib, r.songs.as_deref().unwrap()), own(&["Café del Mar"]));
    assert_eq!(album_names(&lib, r.albums.as_deref().unwrap()), own(&["Café del Mar"]));

    // Filters restrict the types searched.
    let r = search(&lib, "alt", &[MusicType::Genres], &l);
    assert_eq!(genre_names(&lib, r.genres.as_deref().unwrap()), own(&["Alternative"]));
    assert!(r.artists.is_none());
    let r = search(&lib, "alt", &[], &l);
    assert_eq!(artist_names(&lib, r.artists.as_deref().unwrap()), own(&["alt-J"]));
    assert!(search(&lib, "zzz", &[], &l).songs.is_none());

    // Through the view model: results grouped with headers, filters from settings.
    let vm = SearchViewModel::new(&rt);
    vm.search(Some("track"));
    let titles: Vec<String> = vm
        .items()
        .iter()
        .filter_map(|i| match i {
            Item::Music(row) => Some(rt.resolve(&row.title)),
            _ => None,
        })
        .collect();
    assert_eq!(titles, own(&["Track 2", "Track 10"]));
    assert!(matches!(vm.items().first(), Some(Item::Header { .. })));
    rt.settings().set_search_filters(&[MusicType::Albums]);
    vm.search(Some("a"));
    assert!(vm.items().iter().all(|i| match i {
        Item::Music(row) => matches!(row.music, coverture_core::model::Music::Album(_)),
        _ => true,
    }));
    vm.search(Some("qqq"));
    assert!(vm.no_results());
    let _ = Duration::ZERO;
    rt.shutdown();
}
