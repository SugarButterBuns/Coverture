//! Texts of rows and headers, built from counts and names.

use coverture_ui::SharedString;

use crate::contract::{InfoKind, ListRow};
use crate::i18n::{plural, tr, tr_fmt};

pub fn or_key(text: &SharedString, key: &SharedString) -> SharedString {
    if !text.is_empty() {
        text.clone()
    } else if key.is_empty() {
        SharedString::default()
    } else {
        tr(key)
    }
}

pub fn title(r: &ListRow) -> SharedString {
    or_key(&r.title, &r.title_key)
}

pub fn album_count(n: i32) -> SharedString {
    if n > 0 { plural("fmt_album_count", n) } else { tr("def_album_count") }
}
pub fn song_count(n: i32) -> SharedString {
    if n > 0 { plural("fmt_song_count", n) } else { tr("def_song_count") }
}

pub fn info(kind: InfoKind, text: &SharedString, key: &SharedString, a: i32, b: i32, extra: &str) -> SharedString {
    match kind {
        InfoKind::AlbumSongCounts => tr_fmt("fmt_two", &[&album_count(a), &song_count(b)]),
        InfoKind::ArtistSongCounts => tr_fmt("fmt_two", &[&plural("fmt_artist_count", a), &plural("fmt_song_count", b)]),
        InfoKind::SongCount => song_count(a),
        InfoKind::AlbumInfo => {
            let date = if text.is_empty() { tr("def_date") } else { text.clone() };
            tr_fmt("fmt_three", &[&date, &plural("fmt_song_count", a), extra])
        }
        InfoKind::SongCountDuration => tr_fmt("fmt_two", &[&song_count(a), extra]),
        InfoKind::Text => or_key(text, key),
    }
}

pub fn row_info(r: &ListRow) -> SharedString {
    info(r.info, &r.subtitle, &r.subtitle_key, r.count_a, r.count_b, &r.extra)
}
