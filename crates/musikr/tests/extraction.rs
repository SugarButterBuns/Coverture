//! Tag extraction from real (synthesized) files of every supported format.

mod support;

use std::fs::File;

use musikr::metadata::{MetadataResult, extract};
use musikr::tag::parse_tags;
use support::{Kind, Tags, png, temp_dir, write_fixture, write_skeleton};

fn metadata(path: &std::path::Path) -> musikr::metadata::Metadata {
    let name = path.file_name().unwrap().to_str().unwrap().to_owned();
    match extract(File::open(path).unwrap(), Some(&name)) {
        MetadataResult::Success(m) => m,
        other => panic!("{}: unexpected {:?}", path.display(), std::mem::discriminant(&other)),
    }
}

#[test]
fn every_format_round_trips_tags() {
    let dir = temp_dir("extraction");
    let cover = png([200, 10, 10], 8);
    let tags = Tags { cover: Some(cover.clone()), ..Default::default() };
    for kind in Kind::ALL {
        let path = dir.join(format!("song.{}", kind.ext()));
        write_fixture(kind, &path, &tags);
        let m = metadata(&path);
        let p = parse_tags(&m);
        let ctx = format!("{kind:?}");
        assert_eq!(p.name.as_deref(), Some("Fixture Title"), "{ctx}");
        assert_eq!(p.artist_names, ["Artist One", "Artist Two"], "{ctx}");
        assert_eq!(p.album_name.as_deref(), Some("Fixture Album"), "{ctx}");
        assert_eq!(p.album_artist_names, ["Fixture Album Artist"], "{ctx}");
        assert_eq!(p.date.as_ref().map(|d| d.to_string()).as_deref(), Some("2020-03-04"), "{ctx}");
        assert_eq!(p.track, Some(2), "{ctx}");
        assert_eq!(p.disc, Some(1), "{ctx}");
        assert_eq!(p.genre_names, ["Rock"], "{ctx}");
        assert_eq!(p.music_brainz_id.as_deref(), Some("0a1b2c3d-4e5f-4a6b-8c7d-9e0f1a2b3c4d"), "{ctx}");
        assert_eq!(p.replay_gain_track_adjustment, Some(-6.5), "{ctx}");
        assert_eq!(m.cover.as_deref(), Some(&cover[..]), "{ctx}: cover");
        let expected_mime = match kind {
            Kind::Mp3 => "audio/mpeg",
            Kind::Flac => "audio/flac",
            Kind::Wav => "audio/wav",
            Kind::Opus => "audio/opus",
            Kind::Vorbis => "audio/vorbis",
            Kind::M4a => "audio/aac",
        };
        assert_eq!(m.properties.mime_type, expected_mime, "{ctx}");
        assert!((900..=1100).contains(&p.duration_ms), "{ctx}: duration {}", p.duration_ms);
        assert!(m.properties.sample_rate_hz > 0, "{ctx}");
    }
}

#[test]
fn untagged_files_still_extract() {
    let dir = temp_dir("untagged");
    for kind in Kind::ALL {
        let path = dir.join(format!("bare.{}", kind.ext()));
        write_skeleton(kind, &path);
        let m = metadata(&path);
        let p = parse_tags(&m);
        assert_eq!(p.name, None, "{kind:?}");
        assert!(p.artist_names.is_empty(), "{kind:?}");
        assert!(m.cover.is_none(), "{kind:?}");
    }
}

#[test]
fn non_audio_is_rejected() {
    let dir = temp_dir("not-audio");
    let txt = dir.join("notes.txt");
    std::fs::write(&txt, b"hello, this is not audio at all").unwrap();
    assert!(matches!(extract(File::open(&txt).unwrap(), Some("notes.txt")), MetadataResult::NotAudio));
    let fake = dir.join("fake.mp3");
    std::fs::write(&fake, b"definitely not an mpeg stream").unwrap();
    let r = extract(File::open(&fake).unwrap(), Some("fake.mp3"));
    if let MetadataResult::Success(m) = &r { panic!("fake.mp3 parsed: {:?}", m.properties); }
    assert!(matches!(r, MetadataResult::NotAudio), "fake.mp3: {}", match &r { MetadataResult::NoMetadata => "NoMetadata", MetadataResult::ProviderFailed(_) => "ProviderFailed", _ => "?" });
}
