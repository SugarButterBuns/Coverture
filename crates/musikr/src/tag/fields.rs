//! Field extraction from the raw tag maps (`TagFields.kt`, `TagParser.kt`, `Vorbis.kt`).
//!
//! Each field is looked up through a priority chain: Vorbis comments first, then MP4 atoms, then
//! ID3v2 frames, exactly as in the original.

use crate::metadata::Metadata;
use crate::tag::Date;
use crate::util::{is_unicode_digit, to_float_or_null, to_int_or_null, unicode_digit_value};

/// Tags parsed out of a file, before interpretation (`ParsedTags.kt`).
#[derive(Clone, Debug, PartialEq, Default, serde::Serialize, serde::Deserialize)]
pub struct ParsedTags {
    /// Duration in milliseconds.
    pub duration_ms: i64,
    /// ReplayGain track adjustment (dB).
    pub replay_gain_track_adjustment: Option<f32>,
    /// ReplayGain album adjustment (dB).
    pub replay_gain_album_adjustment: Option<f32>,
    /// MusicBrainz release track ID.
    pub music_brainz_id: Option<String>,
    /// Title.
    pub name: Option<String>,
    /// Title sort tag.
    pub sort_name: Option<String>,
    /// Track number.
    pub track: Option<i32>,
    /// Disc number.
    pub disc: Option<i32>,
    /// Disc subtitle.
    pub subtitle: Option<String>,
    /// Date.
    pub date: Option<Date>,
    /// MusicBrainz album (release) ID.
    pub album_music_brainz_id: Option<String>,
    /// Album name.
    pub album_name: Option<String>,
    /// Album sort tag.
    pub album_sort_name: Option<String>,
    /// MusicBrainz release types.
    pub release_types: Vec<String>,
    /// Artist MusicBrainz IDs.
    pub artist_music_brainz_ids: Vec<String>,
    /// Artist names.
    pub artist_names: Vec<String>,
    /// Artist sort names.
    pub artist_sort_names: Vec<String>,
    /// Album artist MusicBrainz IDs.
    pub album_artist_music_brainz_ids: Vec<String>,
    /// Album artist names.
    pub album_artist_names: Vec<String>,
    /// Album artist sort names.
    pub album_artist_sort_names: Vec<String>,
    /// Genre names.
    pub genre_names: Vec<String>,
}

/// Look up the first key present in the given map/key chain.
macro_rules! chain {
    ($m:expr; $($map:ident[$key:expr]),+ $(,)?) => {{
        let m: &Metadata = $m;
        None$(.or_else(|| m.$map.get($key)))+
    }};
}

fn first(v: Option<&Vec<String>>) -> Option<String> {
    v.and_then(|v| v.first().cloned())
}

/// Parse all fields (`TagParser.parse`).
pub fn parse_tags(m: &Metadata) -> ParsedTags {
    let compilation = is_compilation(m);
    let artist_mbids = artist_music_brainz_ids(m)
        .or_else(|| composer_music_brainz_ids(m))
        .cloned()
        .unwrap_or_default();
    let artist_names = artist_names(m).or_else(|| composer_names(m)).cloned().unwrap_or_default();
    let artist_sort_names =
        artist_sort_names(m).or_else(|| composer_sort_names(m)).cloned().unwrap_or_default();
    ParsedTags {
        duration_ms: m.properties.duration_ms,
        replay_gain_track_adjustment: replay_gain_track_adjustment(m),
        replay_gain_album_adjustment: replay_gain_album_adjustment(m),
        music_brainz_id: music_brainz_id(m),
        name: name(m),
        sort_name: sort_name(m),
        track: track(m),
        disc: disc(m),
        subtitle: subtitle(m),
        date: date(m),
        album_music_brainz_id: album_music_brainz_id(m),
        album_name: album_name(m),
        album_sort_name: album_sort_name(m),
        release_types: release_types(m).cloned().unwrap_or_else(|| {
            if compilation { vec!["compilation".into()] } else { vec![] }
        }),
        artist_music_brainz_ids: artist_mbids,
        artist_names,
        artist_sort_names,
        album_artist_music_brainz_ids: album_artist_music_brainz_ids(m)
            .cloned()
            .unwrap_or_default(),
        album_artist_names: album_artist_names(m).cloned().unwrap_or_else(|| {
            if compilation { vec!["Various Artists".into()] } else { vec![] }
        }),
        album_artist_sort_names: album_artist_sort_names(m).cloned().unwrap_or_default(),
        genre_names: genre_names(m).cloned().unwrap_or_default(),
    }
}

/// MusicBrainz release track ID.
pub fn music_brainz_id(m: &Metadata) -> Option<String> {
    first(chain!(m;
        xiph["MUSICBRAINZ_RELEASETRACKID"],
        xiph["MUSICBRAINZ RELEASE TRACK ID"],
        mp4["----:COM.APPLE.ITUNES:MUSICBRAINZ RELEASE TRACK ID"],
        mp4["----:COM.APPLE.ITUNES:MUSICBRAINZ_RELEASETRACKID"],
        id3v2["TXXX:MUSICBRAINZ RELEASE TRACK ID"],
        id3v2["TXXX:MUSICBRAINZ_RELEASETRACKID"],
    ))
}

/// Title.
pub fn name(m: &Metadata) -> Option<String> {
    first(chain!(m; xiph["TITLE"], mp4["\u{a9}nam"], mp4["\u{a9}trk"], id3v2["TIT2"]))
}

/// Title sort name.
pub fn sort_name(m: &Metadata) -> Option<String> {
    first(chain!(m; xiph["TITLESORT"], mp4["sonm"], id3v2["TSOT"]))
}

/// Track number.
pub fn track(m: &Metadata) -> Option<i32> {
    parse_xiph_position_field(
        first(m.xiph.get("TRACKNUMBER")).as_deref(),
        first(chain!(m; xiph["TOTALTRACKS"], xiph["TRACKTOTAL"], xiph["TRACKC"])).as_deref(),
    )
    .or_else(|| first(chain!(m; mp4["trkn"], id3v2["TRCK"])).and_then(|s| parse_slash_position_field(&s)))
}

/// Disc number.
pub fn disc(m: &Metadata) -> Option<i32> {
    parse_xiph_position_field(
        first(m.xiph.get("DISCNUMBER")).as_deref(),
        first(chain!(m; xiph["TOTALDISCS"], xiph["DISCTOTAL"], xiph["DISCC"])).as_deref(),
    )
    .or_else(|| first(chain!(m; mp4["disk"], id3v2["TPOS"])).and_then(|s| parse_slash_position_field(&s)))
}

/// Disc subtitle.
pub fn subtitle(m: &Metadata) -> Option<String> {
    first(chain!(m; xiph["DISCSUBTITLE"], id3v2["TSST"]))
}

/// Date: original date preferred, then recording/release dates, then ID3v2.3 year/date/time.
pub fn date(m: &Metadata) -> Option<Date> {
    chain!(m;
        xiph["ORIGINALDATE"], xiph["DATE"], xiph["YEAR"], mp4["\u{a9}day"],
        id3v2["TDOR"], id3v2["TDRC"], id3v2["TDRL"],
    )
    .and_then(|v| Date::parse(&v[0]))
    .or_else(|| parse_id3v23_date(m))
}

/// MusicBrainz album ID.
pub fn album_music_brainz_id(m: &Metadata) -> Option<String> {
    first(chain!(m;
        xiph["MUSICBRAINZ_ALBUMID"],
        xiph["MUSICBRAINZ ALBUM ID"],
        mp4["----:COM.APPLE.ITUNES:MUSICBRAINZ ALBUM ID"],
        mp4["----:COM.APPLE.ITUNES:MUSICBRAINZ_ALBUMID"],
        id3v2["TXXX:MUSICBRAINZ ALBUM ID"],
        id3v2["TXXX:MUSICBRAINZ_ALBUMID"],
    ))
}

/// Album name.
pub fn album_name(m: &Metadata) -> Option<String> {
    first(chain!(m; xiph["ALBUM"], mp4["\u{a9}alb"], id3v2["TALB"]))
}

/// Album sort name.
pub fn album_sort_name(m: &Metadata) -> Option<String> {
    first(chain!(m; xiph["ALBUMSORT"], mp4["soal"], id3v2["TSOA"]))
}

/// Release types (GRP1/©grp are assumed to pertain to release types, as in the original).
pub fn release_types(m: &Metadata) -> Option<&Vec<String>> {
    chain!(m;
        xiph["RELEASETYPE"],
        xiph["MUSICBRAINZ ALBUM TYPE"],
        mp4["----:COM.APPLE.ITUNES:MUSICBRAINZ ALBUM TYPE"],
        mp4["----:COM.APPLE.ITUNES:RELEASETYPE"],
        mp4["\u{a9}grp"],
        id3v2["TXXX:MUSICBRAINZ ALBUM TYPE"],
        id3v2["TXXX:RELEASETYPE"],
        id3v2["GRP1"],
    )
}

/// Artist MusicBrainz IDs.
pub fn artist_music_brainz_ids(m: &Metadata) -> Option<&Vec<String>> {
    chain!(m;
        xiph["MUSICBRAINZ_ARTISTID"],
        xiph["MUSICBRAINZ ARTIST ID"],
        mp4["----:COM.APPLE.ITUNES:MUSICBRAINZ ARTIST ID"],
        mp4["----:COM.APPLE.ITUNES:MUSICBRAINZ_ARTISTID"],
        id3v2["TXXX:MUSICBRAINZ ARTIST ID"],
        id3v2["TXXX:MUSICBRAINZ_ARTISTID"],
    )
}

/// Artist names.
pub fn artist_names(m: &Metadata) -> Option<&Vec<String>> {
    chain!(m;
        xiph["ARTISTS"],
        xiph["ARTIST"],
        mp4["----:COM.APPLE.ITUNES:ARTISTS"],
        mp4["\u{a9}ART"],
        mp4["----:COM.APPLE.ITUNES:ARTIST"],
        id3v2["TXXX:ARTISTS"],
        id3v2["TPE1"],
        id3v2["TXXX:ARTIST"],
    )
}

/// Artist sort names.
pub fn artist_sort_names(m: &Metadata) -> Option<&Vec<String>> {
    chain!(m;
        xiph["ARTISTSSORT"],
        xiph["ARTISTS_SORT"],
        xiph["ARTISTS SORT"],
        xiph["ARTISTSORT"],
        xiph["ARTIST SORT"],
        mp4["----:COM.APPLE.ITUNES:ARTISTSSORT"],
        mp4["----:COM.APPLE.ITUNES:ARTISTS_SORT"],
        mp4["----:COM.APPLE.ITUNES:ARTISTS SORT"],
        mp4["soar"],
        mp4["----:COM.APPLE.ITUNES:ARTISTSORT"],
        mp4["----:COM.APPLE.ITUNES:ARTIST SORT"],
        id3v2["TXXX:ARTISTSSORT"],
        id3v2["TXXX:ARTISTS_SORT"],
        id3v2["TXXX:ARTISTS SORT"],
        id3v2["TSOP"],
        id3v2["TXXX:ARTISTSORT"],
        id3v2["TXXX:ARTIST SORT"],
    )
}

/// Composer MusicBrainz IDs.
pub fn composer_music_brainz_ids(m: &Metadata) -> Option<&Vec<String>> {
    chain!(m;
        xiph["MUSICBRAINZ_COMPOSERID"],
        xiph["MUSICBRAINZ COMPOSER ID"],
        mp4["----:COM.APPLE.ITUNES:MUSICBRAINZ COMPOSER ID"],
        mp4["----:COM.APPLE.ITUNES:MUSICBRAINZ_COMPOSERID"],
        id3v2["TXXX:MUSICBRAINZ COMPOSER ID"],
        id3v2["TXXX:MUSICBRAINZ_COMPOSERID"],
    )
}

/// Composer names.
pub fn composer_names(m: &Metadata) -> Option<&Vec<String>> {
    chain!(m;
        xiph["COMPOSERS"],
        xiph["COMPOSER"],
        mp4["----:COM.APPLE.ITUNES:COMPOSERS"],
        mp4["----:COM.APPLE.ITUNES:COMPOSER"],
        mp4["\u{a9}wrt"],
        id3v2["TXXX:COMPOSERS"],
        id3v2["TCOM"],
        id3v2["TXXX:COMPOSER"],
    )
}

/// Composer sort names.
pub fn composer_sort_names(m: &Metadata) -> Option<&Vec<String>> {
    chain!(m;
        xiph["COMPOSERSSORT"],
        xiph["COMPOSERS_SORT"],
        xiph["COMPOSERS SORT"],
        xiph["COMPOSERSORT"],
        xiph["COMPOSER SORT"],
        mp4["----:COM.APPLE.ITUNES:COMPOSERSSORT"],
        mp4["----:COM.APPLE.ITUNES:COMPOSERS_SORT"],
        mp4["----:COM.APPLE.ITUNES:COMPOSERS SORT"],
        mp4["----:COM.APPLE.ITUNES:COMPOSERSORT"],
        mp4["soCo"],
        mp4["----:COM.APPLE.ITUNES:COMPOSER SORT"],
        id3v2["TXXX:COMPOSERSSORT"],
        id3v2["TXXX:COMPOSERS_SORT"],
        id3v2["TXXX:COMPOSERS SORT"],
        id3v2["TXXX:COMPOSERSORT"],
        id3v2["TSOC"],
        id3v2["TXXX:COMPOSER SORT"],
    )
}

/// Album artist MusicBrainz IDs.
pub fn album_artist_music_brainz_ids(m: &Metadata) -> Option<&Vec<String>> {
    chain!(m;
        xiph["MUSICBRAINZ_ALBUMARTISTID"],
        xiph["MUSICBRAINZ ALBUM ARTIST ID"],
        mp4["----:COM.APPLE.ITUNES:MUSICBRAINZ ALBUM ARTIST ID"],
        mp4["----:COM.APPLE.ITUNES:MUSICBRAINZ_ALBUMARTISTID"],
        id3v2["TXXX:MUSICBRAINZ ALBUM ARTIST ID"],
        id3v2["TXXX:MUSICBRAINZ_ALBUMARTISTID"],
    )
}

/// Album artist names.
pub fn album_artist_names(m: &Metadata) -> Option<&Vec<String>> {
    chain!(m;
        xiph["ALBUMARTISTS"],
        xiph["ALBUM_ARTISTS"],
        xiph["ALBUM ARTISTS"],
        xiph["ALBUMARTIST"],
        xiph["ALBUM ARTIST"],
        mp4["----:COM.APPLE.ITUNES:ALBUMARTISTS"],
        mp4["----:COM.APPLE.ITUNES:ALBUM_ARTISTS"],
        mp4["----:COM.APPLE.ITUNES:ALBUM ARTISTS"],
        mp4["aART"],
        mp4["----:COM.APPLE.ITUNES:ALBUMARTIST"],
        mp4["----:COM.APPLE.ITUNES:ALBUM ARTIST"],
        id3v2["TXXX:ALBUMARTISTS"],
        id3v2["TXXX:ALBUM_ARTISTS"],
        id3v2["TXXX:ALBUM ARTISTS"],
        id3v2["TPE2"],
        id3v2["TXXX:ALBUMARTIST"],
        id3v2["TXXX:ALBUM ARTIST"],
    )
}

/// Album artist sort names.
pub fn album_artist_sort_names(m: &Metadata) -> Option<&Vec<String>> {
    chain!(m;
        xiph["ALBUMARTISTSSORT"],
        xiph["ALBUMARTISTS_SORT"],
        xiph["ALBUMARTISTS SORT"],
        xiph["ALBUMARTISTSORT"],
        xiph["ALBUM ARTIST SORT"],
        mp4["----:COM.APPLE.ITUNES:ALBUMARTISTSSORT"],
        mp4["----:COM.APPLE.ITUNES:ALBUMARTISTS_SORT"],
        mp4["----:COM.APPLE.ITUNES:ALBUMARTISTS SORT"],
        mp4["----:COM.APPLE.ITUNES:ALBUMARTISTSORT"],
        mp4["soaa"],
        mp4["----:COM.APPLE.ITUNES:ALBUM ARTIST SORT"],
        id3v2["TXXX:ALBUMARTISTSSORT"],
        id3v2["TXXX:ALBUMARTISTS_SORT"],
        id3v2["TXXX:ALBUMARTISTS SORT"],
        id3v2["TXXX:ALBUMARTISTSORT"],
        id3v2["TSO2"],
        id3v2["TXXX:ALBUM ARTIST SORT"],
    )
}

/// Genre names (raw; ID3 genre syntax is resolved during interpretation).
pub fn genre_names(m: &Metadata) -> Option<&Vec<String>> {
    chain!(m; xiph["GENRE"], mp4["\u{a9}gen"], mp4["gnre"], id3v2["TCON"])
}

/// Compilation flag: the first present compilation field must be exactly `["1"]`.
pub fn is_compilation(m: &Metadata) -> bool {
    chain!(m;
        xiph["COMPILATION"],
        xiph["ITUNESCOMPILATION"],
        mp4["cpil"],
        mp4["----:COM.APPLE.ITUNES:COMPILATION"],
        mp4["----:COM.APPLE.ITUNES:ITUNESCOMPILATION"],
        id3v2["TCMP"],
        id3v2["TXXX:COMPILATION"],
        id3v2["TXXX:ITUNESCOMPILATION"],
    )
    .is_some_and(|v| v.len() == 1 && v[0] == "1")
}

/// ReplayGain track adjustment.
pub fn replay_gain_track_adjustment(m: &Metadata) -> Option<f32> {
    m.xiph
        .get("R128_TRACK_GAIN")
        .and_then(|v| parse_r128(v))
        .or_else(|| m.xiph.get("REPLAYGAIN_TRACK_GAIN").and_then(|v| parse_rg(v)))
        .or_else(|| {
            m.mp4.get("----:COM.APPLE.ITUNES:REPLAYGAIN_TRACK_GAIN").and_then(|v| parse_rg(v))
        })
        .or_else(|| m.id3v2.get("TXXX:REPLAYGAIN_TRACK_GAIN").and_then(|v| parse_rg(v)))
}

/// ReplayGain album adjustment.
pub fn replay_gain_album_adjustment(m: &Metadata) -> Option<f32> {
    m.xiph
        .get("R128_ALBUM_GAIN")
        .and_then(|v| parse_r128(v))
        .or_else(|| m.xiph.get("REPLAYGAIN_ALBUM_GAIN").and_then(|v| parse_rg(v)))
        .or_else(|| {
            m.mp4.get("----:COM.APPLE.ITUNES:REPLAYGAIN_ALBUM_GAIN").and_then(|v| parse_rg(v))
        })
        .or_else(|| m.id3v2.get("TXXX:REPLAYGAIN_ALBUM_GAIN").and_then(|v| parse_rg(v)))
}

/// `replace(Regex("[^\\d.-]"), "")`.
fn filter_adjustment(s: &str) -> String {
    s.chars().filter(|&c| is_unicode_digit(c) || c == '.' || c == '-').collect()
}

fn parse_r128(v: &[String]) -> Option<f32> {
    // Fixed point Q7.8, adjusted from the R128 reference (-23 LUFS) to ReplayGain's (-18 LUFS).
    to_float_or_null(&filter_adjustment(&v[0])).map(|f| f / 256.0 + 5.0)
}

fn parse_rg(v: &[String]) -> Option<f32> {
    to_float_or_null(&filter_adjustment(&v[0])).filter(|f| *f != 0.0)
}

fn is_digits_only(s: &str) -> bool {
    s.chars().all(is_unicode_digit)
}

fn two_digits(s: &[char]) -> i32 {
    s.iter().fold(0, |a, c| a * 10 + unicode_digit_value(*c).unwrap_or(0) as i32)
}

fn parse_id3v23_date(m: &Metadata) -> Option<Date> {
    let year = match m.id3v2.get("TORY") {
        Some(v) => to_int_or_null(&v[0]),
        None => None,
    }
    .or_else(|| m.id3v2.get("TYER").and_then(|v| to_int_or_null(&v[0])))?;
    let tdat = m.id3v2.get("TDAT").map(|v| v[0].chars().collect::<Vec<_>>());
    match tdat {
        Some(t) if t.len() == 4 && is_digits_only(&t.iter().collect::<String>()) => {
            let mm = two_digits(&t[0..2]);
            let dd = two_digits(&t[2..4]);
            let time = m.id3v2.get("TIME").map(|v| v[0].chars().collect::<Vec<_>>());
            match time {
                Some(t) if t.len() == 4 && is_digits_only(&t.iter().collect::<String>()) => {
                    Date::from_ymdhm(year, mm, dd, two_digits(&t[0..2]), two_digits(&t[2..4]))
                }
                _ => Date::from_ymd(year, mm, dd),
            }
        }
        _ => Date::from_year(year),
    }
}

/// `parseSlashPositionField`: `"n/total"` or `"n"`.
pub fn parse_slash_position_field(s: &str) -> Option<i32> {
    let (pos, total) = match s.split_once('/') {
        Some((a, b)) => (to_int_or_null(a), to_int_or_null(b)),
        None => (to_int_or_null(s), None),
    };
    transform_position_field(pos, total)
}

/// `parseXiphPositionField`: a position with a separate total field.
pub fn parse_xiph_position_field(pos: Option<&str>, total: Option<&str>) -> Option<i32> {
    let pos = pos?;
    match to_int_or_null(pos) {
        Some(p) => transform_position_field(Some(p), total.and_then(to_int_or_null)),
        None => parse_slash_position_field(pos),
    }
}

/// A position of 0 is only valid if a positive total exists.
pub fn transform_position_field(pos: Option<i32>, total: Option<i32>) -> Option<i32> {
    match pos {
        Some(p) if p > 0 || total.is_some_and(|t| t > 0) => Some(p),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::metadata::{Metadata, TagMap};

    fn map(entries: &[(&str, &[&str])]) -> TagMap {
        entries
            .iter()
            .map(|(k, v)| (k.to_string(), v.iter().map(|s| s.to_string()).collect()))
            .collect()
    }

    fn meta(id3v2: &[(&str, &[&str])], xiph: &[(&str, &[&str])], mp4: &[(&str, &[&str])]) -> Metadata {
        Metadata { id3v2: map(id3v2), xiph: map(xiph), mp4: map(mp4), ..Default::default() }
    }

    // Ported from TagFieldsTest.kt
    #[test]
    fn names() {
        assert_eq!(name(&meta(&[("TIT2", &["ID3 Title"])], &[], &[])).as_deref(), Some("ID3 Title"));
        assert_eq!(name(&meta(&[], &[], &[("\u{a9}nam", &["MP4 Title"])])).as_deref(), Some("MP4 Title"));
        assert_eq!(name(&meta(&[], &[("TITLE", &["Xiph Title"])], &[])).as_deref(), Some("Xiph Title"));
        assert_eq!(
            name(&meta(&[("TIT2", &["ID3 Title"])], &[("TITLE", &["Xiph Title"])], &[("\u{a9}nam", &["MP4 Title"])]))
                .as_deref(),
            Some("Xiph Title")
        );
    }

    #[test]
    fn tracks_and_discs() {
        assert_eq!(track(&meta(&[("TRCK", &["5/10"])], &[], &[])), Some(5));
        assert_eq!(track(&meta(&[("TRCK", &["5"])], &[], &[])), Some(5));
        assert_eq!(track(&meta(&[], &[], &[("trkn", &["7/12"])])), Some(7));
        assert_eq!(track(&meta(&[], &[("TRACKNUMBER", &["9"]), ("TOTALTRACKS", &["15"])], &[])), Some(9));
        assert_eq!(track(&meta(&[], &[("TRACKNUMBER", &["8"]), ("TRACKTOTAL", &["16"])], &[])), Some(8));
        assert_eq!(track(&meta(&[], &[("TRACKNUMBER", &["3/9"])], &[])), Some(3));
        assert_eq!(track(&meta(&[], &[("TRACKNUMBER", &["0"]), ("TRACKTOTAL", &["16"])], &[])), Some(0));
        assert_eq!(track(&meta(&[], &[("TRACKNUMBER", &["0"])], &[])), None);
        assert_eq!(track(&meta(&[("TRCK", &["0/0"])], &[], &[])), None);
        assert_eq!(disc(&meta(&[("TPOS", &["2/3"])], &[], &[])), Some(2));
        assert_eq!(disc(&meta(&[], &[], &[("disk", &["1/2"])])), Some(1));
        assert_eq!(disc(&meta(&[], &[("DISCNUMBER", &["3"]), ("TOTALDISCS", &["4"])], &[])), Some(3));
        assert_eq!(disc(&meta(&[], &[("DISCNUMBER", &["2"]), ("DISCTOTAL", &["5"])], &[])), Some(2));
    }

    #[test]
    fn subtitles() {
        assert_eq!(subtitle(&meta(&[("TSST", &["Bonus Disc"])], &[], &[])).as_deref(), Some("Bonus Disc"));
        assert_eq!(subtitle(&meta(&[], &[("DISCSUBTITLE", &["Rarities"])], &[])).as_deref(), Some("Rarities"));
        assert_eq!(
            subtitle(&meta(&[("TSST", &["ID3 Subtitle"])], &[("DISCSUBTITLE", &["Xiph Subtitle"])], &[])).as_deref(),
            Some("Xiph Subtitle")
        );
    }

    #[test]
    fn dates() {
        let s = |m: Metadata| date(&m).map(|d| d.to_string());
        assert_eq!(s(meta(&[("TDRC", &["2022"])], &[], &[])).as_deref(), Some("2022"));
        assert_eq!(s(meta(&[("TDRC", &["2022-05-17"])], &[], &[])).as_deref(), Some("2022-05-17"));
        assert_eq!(s(meta(&[("TDRC", &["2022-05-17T14:30:00"])], &[], &[])).as_deref(), Some("2022-05-17T14:30:00Z"));
        assert_eq!(s(meta(&[], &[("DATE", &["2021-12-25"])], &[])).as_deref(), Some("2021-12-25"));
        assert_eq!(
            s(meta(&[], &[("DATE", &["2023-01-01"]), ("ORIGINALDATE", &["2021-01-01"])], &[])).as_deref(),
            Some("2021-01-01")
        );
        assert_eq!(s(meta(&[], &[], &[("\u{a9}day", &["2020-11-30"])])).as_deref(), Some("2020-11-30"));
        let d = date(&meta(&[("TYER", &["2019"]), ("TDAT", &["0523"]), ("TIME", &["2145"])], &[], &[])).unwrap();
        assert_eq!((d.year(), d.month(), d.day(), d.hour(), d.minute()), (2019, Some(5), Some(23), Some(21), Some(45)));
        // From TagParsingEdgeCasesTest
        assert_eq!(s(meta(&[("TYER", &["2018"])], &[], &[])).as_deref(), Some("2018"));
        assert_eq!(s(meta(&[("TYER", &["2018"]), ("TDAT", &["0315"])], &[], &[])).as_deref(), Some("2018-03-15"));
        assert_eq!(
            s(meta(&[("TYER", &["2018"]), ("TDAT", &["0315"]), ("TIME", &["1422"])], &[], &[])).as_deref(),
            Some("2018-03-15T14:22Z")
        );
        assert_eq!(s(meta(&[("TORY", &["1995"])], &[], &[])).as_deref(), Some("1995"));
        assert_eq!(
            s(meta(&[("TYER", &["2018"]), ("TDAT", &["invalid"]), ("TIME", &["invalid"])], &[], &[])).as_deref(),
            Some("2018")
        );
        assert_eq!(s(meta(&[("TYER", &["year"])], &[], &[])), None);
    }

    #[test]
    fn album_and_artists() {
        let m = meta(&[("TALB", &["Album Name"]), ("TSOA", &["Sort Album Name"]), ("TXXX:RELEASETYPE", &["compilation"])], &[], &[]);
        assert_eq!(album_name(&m).as_deref(), Some("Album Name"));
        assert_eq!(album_sort_name(&m).as_deref(), Some("Sort Album Name"));
        assert_eq!(release_types(&m).unwrap(), &["compilation"]);
        let m = meta(
            &[("TPE1", &["Artist 1"]), ("TPE2", &["Album Artist 1"]), ("TSOP", &["Artist 1 Sort"]), ("TSO2", &["Album Artist 1 Sort"])],
            &[],
            &[],
        );
        assert_eq!(artist_names(&m).unwrap(), &["Artist 1"]);
        assert_eq!(album_artist_names(&m).unwrap(), &["Album Artist 1"]);
        assert_eq!(artist_sort_names(&m).unwrap(), &["Artist 1 Sort"]);
        assert_eq!(album_artist_sort_names(&m).unwrap(), &["Album Artist 1 Sort"]);
    }

    #[test]
    fn musicbrainz_ids() {
        let m = meta(&[], &[("MUSICBRAINZ_RELEASETRACKID", &["track-mb-id"]), ("MUSICBRAINZ_ALBUMID", &["album-mb-id"])], &[]);
        assert_eq!(music_brainz_id(&m).as_deref(), Some("track-mb-id"));
        assert_eq!(album_music_brainz_id(&m).as_deref(), Some("album-mb-id"));
        let m = meta(
            &[],
            &[],
            &[
                ("----:COM.APPLE.ITUNES:MUSICBRAINZ RELEASE TRACK ID", &["track-mb-id-2"]),
                ("----:COM.APPLE.ITUNES:MUSICBRAINZ ALBUM ID", &["album-mb-id-2"]),
            ],
        );
        assert_eq!(music_brainz_id(&m).as_deref(), Some("track-mb-id-2"));
        assert_eq!(album_music_brainz_id(&m).as_deref(), Some("album-mb-id-2"));
    }

    #[test]
    fn compilation() {
        assert!(is_compilation(&meta(&[("TCMP", &["1"])], &[], &[])));
        assert!(!is_compilation(&meta(&[("TCMP", &["0"])], &[], &[])));
        assert!(is_compilation(&meta(&[], &[("COMPILATION", &["1"])], &[])));
        assert!(is_compilation(&meta(&[], &[], &[("cpil", &["1"])])));
        assert!(!is_compilation(&meta(&[("TCMP", &["yes"])], &[], &[])));
        assert!(!is_compilation(&meta(&[("TCMP", &["1", "1"])], &[], &[])));
    }

    #[test]
    fn replaygain() {
        let t = |m: Metadata| replay_gain_track_adjustment(&m);
        let a = |m: Metadata| replay_gain_album_adjustment(&m);
        assert_eq!(t(meta(&[], &[("REPLAYGAIN_TRACK_GAIN", &["-5.5 dB"])], &[])), Some(-5.5));
        assert_eq!(a(meta(&[], &[("REPLAYGAIN_ALBUM_GAIN", &["3.2 dB"])], &[])), Some(3.2));
        assert_eq!(t(meta(&[], &[("R128_TRACK_GAIN", &["-2560"])], &[])), Some(-5.0));
        assert_eq!(t(meta(&[], &[("R128_TRACK_GAIN", &["0"])], &[])), Some(5.0));
        assert_eq!(a(meta(&[], &[("R128_ALBUM_GAIN", &["0"])], &[])), Some(5.0));
        assert_eq!(t(meta(&[], &[("REPLAYGAIN_TRACK_GAIN", &["0.0 dB"])], &[])), None);
        assert_eq!(t(meta(&[], &[], &[("----:COM.APPLE.ITUNES:REPLAYGAIN_TRACK_GAIN", &["-0.32 dB"])])), Some(-0.32));
        assert_eq!(a(meta(&[], &[], &[("----:COM.APPLE.ITUNES:REPLAYGAIN_ALBUM_GAIN", &["-8.72 dB"])])), Some(-8.72));
        assert_eq!(t(meta(&[("TXXX:REPLAYGAIN_TRACK_GAIN", &["+1.25 dB"])], &[], &[])), Some(1.25));
        // TagParsingEdgeCasesTest
        assert_eq!(t(meta(&[], &[("REPLAYGAIN_TRACK_GAIN", &["+2.5 dB some text"])], &[])), Some(2.5));
        assert_eq!(t(meta(&[], &[("R128_TRACK_GAIN", &["-1280"])], &[])), Some(0.0));
        assert_eq!(t(meta(&[], &[("REPLAYGAIN_TRACK_GAIN", &["not a number"])], &[])), None);
        // An unparseable R128 value falls through to the next field
        assert_eq!(
            t(meta(&[], &[("R128_TRACK_GAIN", &["x"]), ("REPLAYGAIN_TRACK_GAIN", &["1.5"])], &[])),
            Some(1.5)
        );
    }

    #[test]
    fn genres() {
        assert_eq!(genre_names(&meta(&[("TCON", &["Rock", "Electronic"])], &[], &[])).unwrap(), &["Rock", "Electronic"]);
        assert_eq!(genre_names(&meta(&[], &[], &[("\u{a9}gen", &["Hip Hop", "Jazz"])])).unwrap(), &["Hip Hop", "Jazz"]);
        assert_eq!(genre_names(&meta(&[], &[("GENRE", &["Classical", "Ambient"])], &[])).unwrap(), &["Classical", "Ambient"]);
    }

    // Ported from TagParserTest.kt / TagParsingEdgeCasesTest.kt
    #[test]
    fn parser() {
        let p = parse_tags(&Metadata::default());
        assert_eq!(p, ParsedTags::default());

        let p = parse_tags(&meta(
            &[("TRCK", &["not-a-number"]), ("TPOS", &["also-not-a-number"]), ("TYER", &["invalid-year"]), ("REPLAYGAIN_TRACK_GAIN", &["not-a-float dB"])],
            &[],
            &[],
        ));
        assert_eq!((p.track, p.disc, p.date, p.replay_gain_track_adjustment), (None, None, None, None));

        let p = parse_tags(&meta(&[], &[("TITLE", &["Xiph Title"]), ("ALBUM", &["Xiph Album"])], &[("\u{a9}nam", &["MP4 Title"])]));
        assert_eq!(p.name.as_deref(), Some("Xiph Title"));
        assert_eq!(p.album_name.as_deref(), Some("Xiph Album"));
        let p = parse_tags(&meta(&[], &[("ALBUM", &["Xiph Album"])], &[("\u{a9}nam", &["MP4 Title"])]));
        assert_eq!(p.name.as_deref(), Some("MP4 Title"));

        let p = parse_tags(&meta(&[("TCMP", &["1"])], &[], &[]));
        assert_eq!(p.album_artist_names, ["Various Artists"]);
        assert_eq!(p.release_types, ["compilation"]);
        let p = parse_tags(&meta(&[("TCMP", &["1"]), ("TPE2", &["Custom Album Artist"])], &[], &[]));
        assert_eq!(p.album_artist_names, ["Custom Album Artist"]);
        assert_eq!(p.release_types, ["compilation"]);
        let p = parse_tags(&meta(&[("TCMP", &["1"]), ("TXXX:RELEASETYPE", &["soundtrack"])], &[], &[]));
        assert_eq!(p.album_artist_names, ["Various Artists"]);
        assert_eq!(p.release_types, ["soundtrack"]);

        // Composer fallback for artists
        let p = parse_tags(&meta(&[("TCOM", &["Bach"]), ("TSOC", &["Bach, J.S."])], &[], &[]));
        assert_eq!(p.artist_names, ["Bach"]);
        assert_eq!(p.artist_sort_names, ["Bach, J.S."]);
    }
}
