//! Pinned UIDs. The expected strings were computed independently (a small Python `hashlib`
//! script written directly from `Music.kt`/`LangUtil.kt`/`TagInterpreter.kt` semantics: SHA-256
//! over lowercase UTF-8 strings, little-endian i32s, `Date.toString()`, a single 0 byte for
//! null; first 16 digest bytes as the UUID), not from this crate. They must never change: they
//! are the keys of users' playlists and playback state.

use musikr::fs::std_fs::local_volume;
use musikr::fs::{Components, Path};
use musikr::interpret::song_uids;
use musikr::tag::{Date, ParsedTags, Separators};
use musikr::uid::{Uid, UidItem, Uuid};

fn path(p: &str) -> Path {
    Path::new(local_volume(), Components::parse_unix(p))
}

fn strings(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| s.to_string()).collect()
}

#[test]
fn fully_tagged_song() {
    let tags = ParsedTags {
        name: Some("Song Title".into()),
        album_name: Some("Album".into()),
        date: Date::parse("2016-08-16"),
        track: Some(3),
        disc: Some(1),
        artist_names: strings(&["Artist A", "Artist B"]),
        album_artist_names: strings(&["Album Artist"]),
        ..Default::default()
    };
    let (v363, v400, v401) = song_uids(&tags, &path("Music/Album/03 - Song Title.mp3"), &Separators::none());
    let expected = "uasa7ba0c57-9270-1254-1d51-16e82095c884";
    assert_eq!(v363.to_string(), expected);
    assert_eq!(v400.to_string(), expected);
    assert_eq!(v401.to_string(), expected);
    assert_eq!(v363.to_legacy_string(), "org.oxycblt.auxio:a10b-a7ba0c57-9270-1254-1d51-16e82095c884");
}

#[test]
fn untagged_song_uses_file_and_folder_names() {
    let (v363, v400, v401) =
        song_uids(&ParsedTags::default(), &path("Music/My Dir/01.track.flac"), &Separators::none());
    assert_eq!(v363.to_string(), "uas98f2ea75-e656-b070-de13-0112fbf62d94");
    assert_eq!(v400.to_string(), "uasa9da1712-7ec4-9d27-a83b-c2b38b13f538");
    assert_eq!(v401.to_string(), "uas4350329b-154a-a5fb-96df-aab7df46028d");
}

#[test]
fn separators_only_affect_v400() {
    let tags = ParsedTags {
        name: Some("T".into()),
        album_name: Some("X".into()),
        date: Date::parse("1999"),
        track: Some(7),
        artist_names: strings(&["A; B"]),
        ..Default::default()
    };
    let (v363, v400, _) = song_uids(&tags, &path("Music/X/t.mp3"), &Separators::from(";"));
    assert_eq!(v363.to_string(), "uas55597ecf-6f9e-5b3e-2dad-98d838e64b70");
    assert_eq!(v400.to_string(), "uase1a6fc29-3815-61c9-25e5-4820757a809d");
}

#[test]
fn unicode_and_precise_dates() {
    let tags = ParsedTags {
        name: Some("ÄÖÜ Straße ΟΔΟΣ".into()),
        album_name: Some("Homogenic".into()),
        date: Date::parse("1997-09-22T10:05"),
        track: Some(70000),
        disc: Some(-2),
        artist_names: strings(&["Björk"]),
        ..Default::default()
    };
    let (v363, _, _) = song_uids(&tags, &path("Music/x.ogg"), &Separators::none());
    assert_eq!(v363.to_string(), "uasc56e3c67-8d34-07b6-f7cd-7de6e579ca84");
}

#[test]
fn musicbrainz_ids_win() {
    let tags = ParsedTags {
        name: Some("Song".into()),
        music_brainz_id: Some("A3F1C0DE-1234-4abc-8def-0123456789AB".into()),
        ..Default::default()
    };
    let (v363, v400, v401) = song_uids(&tags, &path("Music/x.mp3"), &Separators::none());
    assert_eq!(v363.to_string(), "umsa3f1c0de-1234-4abc-8def-0123456789ab");
    assert_eq!(v363, v400);
    assert_eq!(v363, v401);
    assert_eq!(v363.to_legacy_string(), "org.musicbrainz:a10b-a3f1c0de-1234-4abc-8def-0123456789ab");
}

#[test]
fn parent_uids() {
    let album = Uid::hashed(UidItem::Album, |h| {
        h.str(Some("Homogenic")).strs(&["Björk"]);
    });
    assert_eq!(album.to_string(), "uaaac215ad3-2f34-4aa4-6298-77775c6ecf42");
    let artist = Uid::hashed(UidItem::Artist, |h| {
        h.str(Some("Björk"));
    });
    assert_eq!(artist.to_string(), "uar590a3440-8cfe-d52d-0fc6-82d0c112dc26");
    let genre = Uid::hashed(UidItem::Genre, |h| {
        h.str(Some("Electronic"));
    });
    assert_eq!(genre.to_string(), "uag73e4c514-56c2-5bab-5458-df719693e8dd");
    let unknown = Uid::hashed(UidItem::Artist, |h| {
        h.str(None);
    });
    assert_eq!(unknown.to_string(), "uar6e340b9c-ffb3-7a98-9ca5-44e6bb780a2c");
}

#[test]
fn string_forms_round_trip() {
    for s in [
        "uasa7ba0c57-9270-1254-1d51-16e82095c884",
        "org.oxycblt.auxio:a10a-ac215ad3-2f34-4aa4-6298-77775c6ecf42",
        "org.musicbrainz:a109-a3f1c0de-1234-4abc-8def-0123456789ab",
    ] {
        let uid = Uid::parse(s).unwrap();
        assert_eq!(Uid::parse(&uid.to_string()), Some(uid));
        assert_eq!(Uid::parse(&uid.to_legacy_string()), Some(uid));
    }
    assert_eq!(Uid::parse("uxs00000000-0000-0000-0000-000000000000"), None);
    assert_eq!(Uuid::parse_java("not-a-uuid"), None);
}
