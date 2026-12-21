//! Display helpers shared by the view models (`MusicUtil.kt`, `PlaybackUtil.kt`,
//! `ReplayGainUtil.kt`, `Formatter.formatFileSize`).

use musikr::fs::Format;
use musikr::tag::{Date, DateRange, Disc, Placeholder, ReleaseType};
use musikr::tag::Refinement;
use musikr::{ArtistId, GenreId, Library, Name};

use crate::text::{Text, join_list};

/// `Name.resolve`: the raw name, or the localized placeholder.
pub fn name(name: &Name) -> Text {
    match name.raw() {
        Some(raw) => Text::Raw(raw.to_owned()),
        None => Text::res(placeholder_key(name.placeholder().unwrap_or(Placeholder::Album))),
    }
}

/// The string key of an unknown-name placeholder.
pub fn placeholder_key(p: Placeholder) -> &'static str {
    match p {
        Placeholder::Album => "def_album",
        Placeholder::Artist => "def_artist",
        Placeholder::Genre => "def_genre",
    }
}

/// `List<Artist>.resolveNames`.
pub fn artist_names(library: &Library, artists: &[ArtistId]) -> Text {
    join_list(artists.iter().map(|a| name(&library.artist(*a).name)))
}

/// `List<Genre>.resolveNames`.
pub fn genre_names(library: &Library, genres: &[GenreId]) -> Text {
    join_list(genres.iter().map(|g| name(&library.genre(*g).name)))
}

const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];

/// `Date.resolve`: "MMM yyyy" when a month is known (English month abbreviations), else the year.
pub fn date(d: &Date) -> Text {
    match d.month() {
        Some(m) if (1..=12).contains(&m) => Text::Raw(format!("{} {}", MONTHS[(m - 1) as usize], d.year())),
        _ => Text::fmt("fmt_number", vec![d.year().into()]),
    }
}

/// `Date.Range.resolve`.
pub fn date_range(r: &DateRange) -> Text {
    if r.min != r.max {
        Text::fmt("fmt_date_range", vec![date(&r.min).into(), date(&r.max).into()])
    } else {
        date(&r.min)
    }
}

/// `Disc?.resolve`.
pub fn disc(d: Option<&Disc>) -> Text {
    match d {
        Some(d) => Text::fmt("fmt_disc_no", vec![d.number.into()]),
        None => Text::res("def_disc"),
    }
}

/// `ReleaseType.resolve`.
pub fn release_type(t: &ReleaseType) -> Text {
    let refined = |plain: &'static str, live: &'static str, remix: &'static str, r: &Option<Refinement>| match r {
        None => plain,
        Some(Refinement::Live) => live,
        Some(Refinement::Remix) => remix,
    };
    Text::res(match t {
        ReleaseType::Album(r) => refined("lbl_album", "lbl_album_live", "lbl_album_remix", r),
        ReleaseType::Ep(r) => refined("lbl_ep", "lbl_ep_live", "lbl_ep_remix", r),
        ReleaseType::Single(r) => refined("lbl_single", "lbl_single_live", "lbl_single_remix", r),
        ReleaseType::Compilation(r) => {
            refined("lbl_compilation", "lbl_compilation_live", "lbl_compilation_remix", r)
        }
        ReleaseType::Soundtrack => "lbl_soundtrack",
        ReleaseType::Mix => "lbl_mix",
        ReleaseType::Mixtape => "lbl_mixtape",
        ReleaseType::Demo => "lbl_demo",
    })
}

/// `Format.resolve`.
pub fn audio_format(f: &Format) -> Text {
    match f {
        Format::Mpeg3 => Text::res("cdc_mp3"),
        Format::Mpeg4(Some(inner)) => Text::fmt("cnt_mp4", vec![audio_format(inner).into()]),
        Format::Mpeg4(None) => Text::res("cdc_mp4"),
        Format::Aac => Text::res("cdc_aac"),
        Format::Alac => Text::res("cdc_alac"),
        Format::Ogg(Some(inner)) => Text::fmt("cnt_ogg", vec![audio_format(inner).into()]),
        Format::Ogg(None) => Text::res("cdc_ogg"),
        Format::Opus => Text::res("cdc_opus"),
        Format::Vorbis => Text::res("cdc_vorbis"),
        Format::Flac => Text::res("cdc_flac"),
        Format::Wav => Text::res("cdc_wav"),
        Format::Unknown(_) => match f.unknown_extension() {
            Some(ext) => Text::Raw(ext),
            None => Text::res("cdc_unknown"),
        },
    }
}

/// `Float.formatDb`: `+1.0 dB` / `-1.0 dB`.
pub fn db(value: f32) -> Text {
    if value >= 0.0 {
        Text::fmt("fmt_db_pos", vec![value.into()])
    } else {
        Text::fmt("fmt_db_neg", vec![value.abs().into()])
    }
}

/// `Long.formatDurationSecs`: `DateUtils.formatElapsedTime` with one leading zero stripped;
/// `--:--` for a zero non-elapsed duration.
pub fn duration_secs(secs: i64, is_elapsed: bool) -> String {
    if !is_elapsed && secs == 0 {
        return "--:--".to_owned();
    }
    let secs = secs.max(0);
    let (h, m, s) = (secs / 3600, (secs / 60) % 60, secs % 60);
    let mut out = if h > 0 { format!("{h}:{m:02}:{s:02}") } else { format!("{m:02}:{s:02}") };
    if out.starts_with('0') {
        out.remove(0);
    }
    out
}

/// `Long.formatDurationMs`.
pub fn duration_ms(ms: i64, is_elapsed: bool) -> String {
    duration_secs(ms.div_euclid(1000), is_elapsed)
}

/// `Long.formatDurationDs` (deci-seconds).
pub fn duration_ds(ds: i64, is_elapsed: bool) -> String {
    duration_secs(ds.div_euclid(10), is_elapsed)
}

/// `Long.formatDurationMsPopup`: a compact bucket for fast-scroll popups (`<1m`, `42m`, `3h`),
/// using English narrow unit abbreviations.
pub fn duration_popup(ms: i64) -> String {
    let minutes = ms.div_euclid(60_000);
    let hours = minutes / 60;
    if minutes < 1 {
        "<1m".to_owned()
    } else if hours < 1 {
        format!("{minutes}m")
    } else {
        format!("{hours}h")
    }
}

/// `Formatter.formatFileSize` (SI units, Android O+ semantics).
pub fn file_size(bytes: i64) -> String {
    let negative = bytes < 0;
    let mut result = bytes.unsigned_abs() as f64;
    let units = ["B", "kB", "MB", "GB", "TB", "PB"];
    let mut unit = 0;
    let mut mult = 1u64;
    while result > 900.0 && unit < units.len() - 1 {
        result /= 1000.0;
        mult *= 1000;
        unit += 1;
    }
    let decimals = if mult == 1 || result >= 100.0 { 0 } else { 2 };
    let value = crate::text::format_half_up(if negative { -result } else { result }, decimals);
    format!("{value} {}", units[unit])
}

/// The year of an epoch-millisecond timestamp (UTC).
pub fn year_of_ms(ms: i64) -> i32 {
    // Days since epoch -> civil year (Howard Hinnant's algorithm).
    let days = ms.div_euclid(86_400_000);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { y + 1 } else { y }) as i32
}

/// `Name.thumb`: the fast-scroll popup letter (`#` for numbers, `?` for unknown names).
pub fn name_thumb(name: &Name) -> String {
    match name {
        Name::Unknown(_) => "?".to_owned(),
        Name::Known(_) => match name.tokens().first() {
            Some(t) => {
                let v = t.value();
                if !v.is_empty() && v.chars().all(|c| c.is_numeric()) {
                    "#".to_owned()
                } else {
                    v.chars().next().map(|c| c.to_uppercase().collect()).unwrap_or_else(|| "?".to_owned())
                }
            }
            None => "?".to_owned(),
        },
    }
}

/// `String.hashCode()` of Java (over UTF-16 code units).
pub fn java_hash(s: &str) -> i32 {
    let mut h: i32 = 0;
    for unit in s.encode_utf16() {
        h = h.wrapping_mul(31).wrapping_add(unit as i32);
    }
    h
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn durations() {
        assert_eq!(duration_ms(0, false), "--:--");
        assert_eq!(duration_ms(0, true), "0:00");
        assert_eq!(duration_ms(65_000, false), "1:05");
        assert_eq!(duration_ms(605_000, true), "10:05");
        assert_eq!(duration_ms(3_725_000, true), "1:02:05");
        assert_eq!(duration_ds(25, true), "0:02");
        assert_eq!(duration_popup(30_000), "<1m");
        assert_eq!(duration_popup(5 * 60_000), "5m");
        assert_eq!(duration_popup(150 * 60_000), "2h");
    }

    #[test]
    fn sizes() {
        assert_eq!(file_size(512), "512 B");
        assert_eq!(file_size(1_500), "1.50 kB");
        assert_eq!(file_size(4_200_000), "4.20 MB");
        assert_eq!(file_size(123_456_789), "123 MB");
    }

    #[test]
    fn years_and_hashes() {
        assert_eq!(year_of_ms(0), 1970);
        assert_eq!(year_of_ms(1_700_000_000_000), 2023);
        assert_eq!(java_hash("abc"), 96354);
        assert_eq!(java_hash(""), 0);
    }
}
