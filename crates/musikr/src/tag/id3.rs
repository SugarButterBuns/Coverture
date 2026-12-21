//! ID3-specific tag value parsing (`ID3.kt`): ID3v1 numeric genres and ID3v2.3 `TCON` syntax.

use crate::util::to_int_or_null;

/// Parse ID3 genre values (`parseId3GenreNames`). A single value is interpreted with ID3v1/ID3v2.3
/// genre syntax and may expand to several genres; `None` means "no ID3 syntax found, use the
/// value(s) as-is (subject to separators)". Several values just map numeric IDs to names.
pub fn parse_id3_genre_names<S: AsRef<str>>(values: &[S]) -> Option<Vec<String>> {
    if values.len() == 1 {
        let v = values[0].as_ref();
        match parse_id3v1_genre(v) {
            Some(g) => Some(vec![g.to_owned()]),
            None => parse_id3v2_genre(v),
        }
    } else {
        Some(
            values
                .iter()
                .map(|v| {
                    let v = v.as_ref();
                    parse_id3v1_genre(v).map(str::to_owned).unwrap_or_else(|| v.to_owned())
                })
                .collect(),
        )
    }
}

fn parse_id3v1_genre(s: &str) -> Option<&'static str> {
    match to_int_or_null(s) {
        Some(n) => usize::try_from(n).ok().and_then(|i| GENRE_TABLE.get(i).copied()),
        None => match s {
            "CR" => Some("Cover"),
            "RX" => Some("Remix"),
            _ => None,
        },
    }
}

/// `((?:\((\d+|RX|CR)\))*)(.+)?` matched against the entire string. Regex backtracking can give
/// the ID group back to `(.+)`, but since `(.+)?` accepts anything the greedy ID prefix always
/// wins, so a simple left-to-right scan is equivalent.
fn parse_id3v2_genre(s: &str) -> Option<Vec<String>> {
    // Note: `.` does not match line terminators in Java regexes, so a name containing one makes
    // matchEntire fail.
    let mut ids: Vec<&str> = Vec::new();
    let mut rest = s;
    while let Some(inner) = rest.strip_prefix('(') {
        let end = inner.find(')');
        let Some(end) = end else { break };
        let id = &inner[..end];
        let valid = id == "RX"
            || id == "CR"
            || (!id.is_empty() && id.chars().all(crate::util::is_unicode_digit));
        if !valid {
            break;
        }
        ids.push(id);
        rest = &inner[end + 1..];
    }
    if rest.chars().any(|c| matches!(c, '\n' | '\r' | '\u{0085}' | '\u{2028}' | '\u{2029}')) {
        return None;
    }
    let mut genres: indexmap::IndexSet<String> = indexmap::IndexSet::new();
    for id in ids {
        if let Some(g) = parse_id3v1_genre(id) {
            genres.insert(g.to_owned());
        }
    }
    if !rest.is_empty() {
        if let Some(stripped) = rest.strip_prefix("((") {
            let _ = stripped;
            genres.insert(rest[1..].to_owned());
        } else {
            genres.insert(rest.to_owned());
        }
    }
    if genres.len() == 1 && genres.first().map(String::as_str) == Some(s) {
        return None;
    }
    Some(genres.into_iter().collect())
}

/// The ID3v1 genre table, including the Winamp, Winamp 5.6+ and Auxio extensions.
pub static GENRE_TABLE: [&str; 193] = [
    "Blues",
    "Classic Rock",
    "Country",
    "Dance",
    "Disco",
    "Funk",
    "Grunge",
    "Hip-Hop",
    "Jazz",
    "Metal",
    "New Age",
    "Oldies",
    "Other",
    "Pop",
    "R&B",
    "Rap",
    "Reggae",
    "Rock",
    "Techno",
    "Industrial",
    "Alternative",
    "Ska",
    "Death Metal",
    "Pranks",
    "Soundtrack",
    "Euro-Techno",
    "Ambient",
    "Trip-Hop",
    "Vocal",
    "Jazz+Funk",
    "Fusion",
    "Trance",
    "Classical",
    "Instrumental",
    "Acid",
    "House",
    "Game",
    "Sound Clip",
    "Gospel",
    "Noise",
    "AlternRock",
    "Bass",
    "Soul",
    "Punk",
    "Space",
    "Meditative",
    "Instrumental Pop",
    "Instrumental Rock",
    "Ethnic",
    "Gothic",
    "Darkwave",
    "Techno-Industrial",
    "Electronic",
    "Pop-Folk",
    "Eurodance",
    "Dream",
    "Southern Rock",
    "Comedy",
    "Cult",
    "Gangsta",
    "Top 40",
    "Christian Rap",
    "Pop/Funk",
    "Jungle",
    "Native American",
    "Cabaret",
    "New Wave",
    "Psychadelic",
    "Rave",
    "Showtunes",
    "Trailer",
    "Lo-Fi",
    "Tribal",
    "Acid Punk",
    "Acid Jazz",
    "Polka",
    "Retro",
    "Musical",
    "Rock & Roll",
    "Hard Rock",
    "Folk",
    "Folk-Rock",
    "National Folk",
    "Swing",
    "Fast Fusion",
    "Bebob",
    "Latin",
    "Revival",
    "Celtic",
    "Bluegrass",
    "Avantgarde",
    "Gothic Rock",
    "Progressive Rock",
    "Psychedelic Rock",
    "Symphonic Rock",
    "Slow Rock",
    "Big Band",
    "Chorus",
    "Easy Listening",
    "Acoustic",
    "Humour",
    "Speech",
    "Chanson",
    "Opera",
    "Chamber Music",
    "Sonata",
    "Symphony",
    "Booty Bass",
    "Primus",
    "Porn Groove",
    "Satire",
    "Slow Jam",
    "Club",
    "Tango",
    "Samba",
    "Folklore",
    "Ballad",
    "Power Ballad",
    "Rhythmic Soul",
    "Freestyle",
    "Duet",
    "Punk Rock",
    "Drum Solo",
    "A capella",
    "Euro-House",
    "Dance Hall",
    "Goa",
    "Drum & Bass",
    "Club-House",
    "Hardcore",
    "Terror",
    "Indie",
    "Britpop",
    "Negerpunk",
    "Polsk Punk",
    "Beat",
    "Christian Gangsta",
    "Heavy Metal",
    "Black Metal",
    "Crossover",
    "Contemporary Christian",
    "Christian Rock",
    "Merengue",
    "Salsa",
    "Thrash Metal",
    "Anime",
    "JPop",
    "Synthpop",
    "Abstract",
    "Art Rock",
    "Baroque",
    "Bhangra",
    "Big Beat",
    "Breakbeat",
    "Chillout",
    "Downtempo",
    "Dub",
    "EBM",
    "Eclectic",
    "Electro",
    "Electroclash",
    "Emo",
    "Experimental",
    "Garage",
    "Global",
    "IDM",
    "Illbient",
    "Industro-Goth",
    "Jam Band",
    "Krautrock",
    "Leftfield",
    "Lounge",
    "Math Rock",
    "New Romantic",
    "Nu-Breakz",
    "Post-Punk",
    "Post-Rock",
    "Psytrance",
    "Shoegaze",
    "Space Rock",
    "Trop Rock",
    "World Music",
    "Neoclassical",
    "Audiobook",
    "Audio Theatre",
    "Neue Deutsche Welle",
    "Podcast",
    "Indie Rock",
    "G-Funk",
    "Dubstep",
    "Garage Rock",
    "Psybient",
    "Future Garage",
];

#[cfg(test)]
mod tests {
    use super::*;

    fn p(v: &[&str]) -> Option<Vec<String>> {
        parse_id3_genre_names(v)
    }

    // Ported from TagFieldsTest/TagParsingEdgeCasesTest genre cases.
    #[test]
    fn id3v1() {
        assert_eq!(p(&["2"]).unwrap(), ["Country"]);
        assert_eq!(p(&["0"]).unwrap(), ["Blues"]);
        assert_eq!(p(&["192"]).unwrap(), ["Future Garage"]);
        assert_eq!(p(&["CR"]).unwrap(), ["Cover"]);
        assert_eq!(p(&["RX"]).unwrap(), ["Remix"]);
        assert_eq!(p(&["193"]), None);
        assert_eq!(p(&["-1"]), None);
    }

    #[test]
    fn id3v23() {
        assert_eq!(p(&["(2)"]).unwrap(), ["Country"]);
        assert_eq!(p(&["(2)(4)"]).unwrap(), ["Country", "Disco"]);
        assert_eq!(p(&["(2)Country"]).unwrap(), ["Country"]);
        assert_eq!(p(&["(9)Metal Core"]).unwrap(), ["Metal", "Metal Core"]);
        assert_eq!(p(&["(RX)(CR)"]).unwrap(), ["Remix", "Cover"]);
        assert_eq!(p(&["((Electronic)"]).unwrap(), ["(Electronic)"]);
        assert_eq!(p(&["(17)((Rock)"]).unwrap(), ["Rock", "(Rock)"]);
        assert_eq!(p(&["Post-Rock"]), None);
        assert_eq!(p(&["(999)"]).unwrap(), Vec::<String>::new());
    }

    #[test]
    fn id3v24_multi() {
        assert_eq!(p(&["2", "Post-Rock", "RX"]).unwrap(), ["Country", "Post-Rock", "Remix"]);
    }
}
