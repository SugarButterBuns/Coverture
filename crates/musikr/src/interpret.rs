//! Tag interpretation: from parsed tags to the "pre-music" values the graph is built from
//! (`TagInterpreter.kt`, `PreMusic.kt`).

use crate::covers::Cover;
use crate::fs::{DeviceFile, Format, Path};
use crate::metadata::Properties;
use crate::tag::id3::parse_id3_genre_names;
use crate::tag::{Date, Disc, Name, Naming, ParsedTags, Placeholder, ReleaseType, ReplayGainAdjustment, Separators};
use crate::uid::{Uid, UidItem, Uuid};
use crate::util::substring_before_last;

/// How tags are interpreted (`Interpretation`): the naming mode and the multi-value separators.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Interpretation {
    /// Name tokenization ("intelligent sorting" setting).
    pub naming: Naming,
    /// Multi-value separators (separators setting).
    pub separators: Separators,
}

impl Default for Interpretation {
    fn default() -> Self {
        Interpretation { naming: Naming::Intelligent, separators: Separators::none() }
    }
}

/// A song with its raw extracted data, ready for interpretation (`RawSong`).
#[derive(Clone, Debug)]
pub struct RawSong {
    /// The file.
    pub file: DeviceFile,
    /// Audio properties.
    pub properties: Properties,
    /// Parsed tags.
    pub tags: ParsedTags,
    /// The cover, if any.
    pub cover: Option<Cover>,
    /// When the file was added.
    pub added_ms: i64,
}

/// An artist as described by one song's tags.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct PreArtist {
    pub music_brainz_id: Option<Uuid>,
    pub name: Name,
    pub raw_name: Option<String>,
}

impl PreArtist {
    pub fn uid(&self) -> Uid {
        match self.music_brainz_id {
            Some(id) => Uid::musicbrainz(UidItem::Artist, id),
            None => Uid::hashed(UidItem::Artist, |h| {
                h.str(self.raw_name.as_deref());
            }),
        }
    }

    pub fn unknown() -> Self {
        PreArtist { music_brainz_id: None, name: Name::Unknown(Placeholder::Artist), raw_name: None }
    }
}

/// Where an album's artists came from.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) enum PreArtistsFrom {
    /// From the song's artist tags (no album artist tags).
    Individual(Vec<PreArtist>),
    /// From album artist tags.
    Album(Vec<PreArtist>),
}

impl PreArtistsFrom {
    pub fn artists(&self) -> &[PreArtist] {
        match self {
            PreArtistsFrom::Individual(a) | PreArtistsFrom::Album(a) => a,
        }
    }
}

/// An album as described by one song's tags.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct PreAlbum {
    pub music_brainz_id: Option<Uuid>,
    pub name: Name,
    pub raw_name: Option<String>,
    pub release_type: ReleaseType,
    pub pre_artists: PreArtistsFrom,
}

impl PreAlbum {
    pub fn uid(&self) -> Uid {
        match self.music_brainz_id {
            Some(id) => Uid::musicbrainz(UidItem::Album, id),
            None => Uid::hashed(UidItem::Album, |h| {
                h.str(self.raw_name.as_deref());
                let names: Vec<&str> =
                    self.pre_artists.artists().iter().filter_map(|a| a.raw_name.as_deref()).collect();
                h.strs(&names);
            }),
        }
    }
}

/// A genre as described by one song's tags.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct PreGenre {
    pub name: Name,
    pub raw_name: Option<String>,
}

impl PreGenre {
    pub fn uid(&self) -> Uid {
        Uid::hashed(UidItem::Genre, |h| {
            h.str(self.raw_name.as_deref());
        })
    }
}

/// A fully interpreted song.
#[derive(Clone, Debug)]
pub(crate) struct PreSong {
    pub v363_uid: Uid,
    pub v400_uid: Uid,
    pub v401_uid: Uid,
    pub music_brainz_id: Option<Uuid>,
    pub name: Name,
    pub track: Option<i32>,
    pub disc: Option<Disc>,
    pub date: Option<Date>,
    pub uri: String,
    pub path: Path,
    pub format: Format,
    pub size: i64,
    pub duration_ms: i64,
    pub bitrate_kbps: i32,
    pub sample_rate_hz: i32,
    pub replay_gain: ReplayGainAdjustment,
    pub modified_ms: i64,
    pub added_ms: i64,
    pub cover: Option<Cover>,
    pub pre_album: PreAlbum,
    pub pre_artists: Vec<PreArtist>,
    pub pre_genres: Vec<PreGenre>,
}

fn make_pre_artists(
    mbids: &[String],
    names: &[String],
    sort_names: &[String],
    interp: &Interpretation,
) -> Vec<PreArtist> {
    let mbids = interp.separators.split(mbids);
    let names = interp.separators.split(names);
    let sort_names = interp.separators.split(sort_names);
    names
        .iter()
        .enumerate()
        .map(|(i, name)| PreArtist {
            music_brainz_id: mbids.get(i).and_then(|m| Uuid::parse_java(m)),
            name: interp.naming.name(Some(name), sort_names.get(i).map(String::as_str), Placeholder::Artist),
            raw_name: Some(name.clone()),
        })
        .collect()
}

/// Interpret a raw song (`TagInterpreter.interpret`). Exposed as a crate-internal function; the
/// library model surfaces the results.
pub(crate) fn interpret_song(song: &RawSong, interp: &Interpretation) -> PreSong {
    let tags = &song.tags;
    let individual = make_pre_artists(&tags.artist_music_brainz_ids, &tags.artist_names, &tags.artist_sort_names, interp);
    let album_artists = make_pre_artists(
        &tags.album_artist_music_brainz_ids,
        &tags.album_artist_names,
        &tags.album_artist_sort_names,
        interp,
    );

    let path = &song.file.path;
    let file_name = path.name().unwrap_or("");
    let directory = path.directory();
    let dir_name = directory.name();

    // Album
    let album_name = tags.album_name.as_deref().or(dir_name);
    let pre_album = PreAlbum {
        music_brainz_id: tags.album_music_brainz_id.as_deref().and_then(Uuid::parse_java),
        name: interp.naming.name(album_name, tags.album_sort_name.as_deref(), Placeholder::Album),
        raw_name: album_name.map(str::to_owned),
        release_type: ReleaseType::parse(&interp.separators.split(&tags.release_types)).unwrap_or_default(),
        pre_artists: if !album_artists.is_empty() {
            PreArtistsFrom::Album(album_artists.clone())
        } else if !individual.is_empty() {
            PreArtistsFrom::Individual(individual.clone())
        } else {
            PreArtistsFrom::Individual(vec![PreArtist::unknown()])
        },
    };

    let pre_artists = if !individual.is_empty() {
        individual.clone()
    } else if !album_artists.is_empty() {
        album_artists.clone()
    } else {
        vec![PreArtist::unknown()]
    };

    let genre_names = parse_id3_genre_names(&tags.genre_names)
        .unwrap_or_else(|| interp.separators.split(&tags.genre_names));
    let mut pre_genres: Vec<PreGenre> = genre_names
        .iter()
        .map(|g| PreGenre { name: interp.naming.name(Some(g), None, Placeholder::Genre), raw_name: Some(g.clone()) })
        .collect();
    if pre_genres.is_empty() {
        pre_genres.push(PreGenre { name: Name::Unknown(Placeholder::Genre), raw_name: None });
    }

    let song_name_or_file = tags.name.as_deref().unwrap_or(file_name);
    let song_name_or_file_without_ext =
        tags.name.as_deref().unwrap_or_else(|| file_name.split('.').next().unwrap_or(""));
    let song_name_or_file_without_ext_correct =
        tags.name.as_deref().unwrap_or_else(|| substring_before_last(file_name, '.'));
    let album_name_or_dir = tags.album_name.as_deref().or(dir_name);
    let mbid = tags.music_brainz_id.as_deref().and_then(Uuid::parse_java);

    let song_uid = |f: &dyn Fn(&mut crate::uid::UidHasher)| match mbid {
        Some(id) => Uid::musicbrainz(UidItem::Song, id),
        None => Uid::hashed(UidItem::Song, |h| f(h)),
    };
    let v363 = song_uid(&|h| {
        h.str(Some(song_name_or_file_without_ext_correct))
            .str(album_name_or_dir)
            .date(tags.date.as_ref())
            .int(tags.track)
            .int(tags.disc)
            .strs(&tags.artist_names)
            .strs(&tags.album_artist_names);
    });
    let v400 = song_uid(&|h| {
        h.str(Some(song_name_or_file))
            .str(tags.album_name.as_deref())
            .date(tags.date.as_ref())
            .int(tags.track)
            .int(tags.disc);
        let artist_names = interp.separators.split(&tags.artist_names);
        if artist_names.is_empty() {
            h.str(None);
        } else {
            h.strs(&artist_names);
        }
        let album_artist_names = interp.separators.split(&tags.album_artist_names);
        if !album_artist_names.is_empty() {
            h.strs(&album_artist_names);
        } else if !artist_names.is_empty() {
            h.strs(&artist_names);
        } else {
            h.str(None);
        }
    });
    let v401 = song_uid(&|h| {
        h.str(Some(song_name_or_file_without_ext))
            .str(album_name_or_dir)
            .date(tags.date.as_ref())
            .int(tags.track)
            .int(tags.disc)
            .strs(&tags.artist_names)
            .strs(&tags.album_artist_names);
    });

    PreSong {
        v363_uid: v363,
        v400_uid: v400,
        v401_uid: v401,
        music_brainz_id: mbid,
        name: interp.naming.known(song_name_or_file_without_ext_correct, tags.sort_name.as_deref()),
        track: tags.track,
        disc: tags.disc.map(|n| Disc { number: n, name: tags.subtitle.clone() }),
        date: tags.date.clone(),
        uri: song.file.uri.clone(),
        path: song.file.path.clone(),
        format: Format::infer(&song.file.mime_type, &song.properties.mime_type),
        size: song.file.size,
        duration_ms: tags.duration_ms,
        bitrate_kbps: song.properties.bitrate_kbps,
        sample_rate_hz: song.properties.sample_rate_hz,
        replay_gain: ReplayGainAdjustment {
            track: tags.replay_gain_track_adjustment,
            album: tags.replay_gain_album_adjustment,
        },
        modified_ms: song.file.modified_ms,
        added_ms: song.added_ms,
        cover: song.cover.clone(),
        pre_album,
        pre_artists,
        pre_genres,
    }
}

/// Compute the three song UIDs (v3.6.3 canonical, v4.0.0 and v4.0.1 compatibility) for parsed
/// tags at a path, without building a library. Useful for tests and diagnostics.
pub fn song_uids(tags: &ParsedTags, path: &Path, separators: &Separators) -> (Uid, Uid, Uid) {
    let file = DeviceFile {
        uri: String::new(),
        path: path.clone(),
        added_ms: crate::fs::AddedMs::Unknown,
        modified_ms: 0,
        mime_type: String::new(),
        size: 0,
        parent: None,
    };
    let raw = RawSong {
        file,
        properties: Properties::default(),
        tags: tags.clone(),
        cover: None,
        added_ms: 0,
    };
    let interp = Interpretation { naming: Naming::Simple, separators: separators.clone() };
    let p = interpret_song(&raw, &interp);
    (p.v363_uid, p.v400_uid, p.v401_uid)
}
