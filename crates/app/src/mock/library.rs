//! A realistic, deterministic fake music library for UI development.

pub struct Song {
    pub name: String,
    pub artists: Vec<usize>,
    pub album: usize,
    pub genres: Vec<usize>,
    pub track: u32,
    pub disc: u32,
    pub duration_ms: u64,
    pub date_added: u64,
    pub path: String,
    pub size: u64,
    pub bitrate_kbps: u32,
    pub sample_rate: u32,
    pub codec_key: &'static str,
}

pub struct Album {
    pub name: String,
    pub artists: Vec<usize>,
    pub songs: Vec<usize>,
    pub year: Option<u32>,
    /// lbl_album, lbl_ep, lbl_single, lbl_compilation, lbl_live_group…
    pub type_key: &'static str,
    pub cover_seed: u64,
    pub discs: Vec<(u32, String)>,
}

pub struct Artist {
    pub name: String,
    pub albums: Vec<usize>,
    pub songs: Vec<usize>,
    pub genres: Vec<usize>,
}

pub struct Genre {
    pub name: String,
    pub songs: Vec<usize>,
    pub artists: Vec<usize>,
}

pub struct Playlist {
    pub name: String,
    pub songs: Vec<usize>,
}

pub struct Library {
    pub songs: Vec<Song>,
    pub albums: Vec<Album>,
    pub artists: Vec<Artist>,
    pub genres: Vec<Genre>,
    pub playlists: Vec<Playlist>,
}

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n.max(1) as u64) as usize
    }
    fn pick<'a>(&mut self, v: &'a [&'a str]) -> &'a str {
        v[self.below(v.len())]
    }
    fn chance(&mut self, pct: u64) -> bool {
        self.next() % 100 < pct
    }
}

const ARTIST_FIRST: &[&str] = &[
    "The", "Midnight", "Electric", "Velvet", "Silver", "Neon", "Paper", "Glass", "Crimson", "Golden", "Hollow",
    "Wild", "Northern", "Quiet", "Broken", "Lunar", "Static", "Saint", "Ocean", "Arctic", "Cosmic", "Young",
];
const ARTIST_SECOND: &[&str] = &[
    "Foxes", "Harbor", "Lights", "Engines", "Parade", "Machines", "Rivers", "Tigers", "Satellites", "Wolves",
    "Echoes", "Gardens", "Signals", "Strangers", "Monuments", "Kites", "Pilots", "Atlas", "Shores", "Owls",
];
const PERSON_FIRST: &[&str] = &[
    "Ada", "Björn", "Chiara", "Dmitri", "Elif", "Farah", "Gustavo", "Hana", "Ines", "Jonas", "Kenji", "Lena",
    "Marisol", "Noah", "Olu", "Priya", "Quinn", "Rosa", "Sven", "Tomás", "Uma", "Viktor", "Yuki", "Zoë",
];
const PERSON_LAST: &[&str] = &[
    "Andersson", "Bauer", "Costa", "Dubois", "Ekström", "Fischer", "García", "Hoffmann", "Ivanova", "Jensen",
    "Kowalski", "Lindqvist", "Moreau", "Nakamura", "Okafor", "Petrov", "Rossi", "Schneider", "Tanaka", "Weber",
];
const WORDS: &[&str] = &[
    "Light", "Summer", "Night", "Echo", "Dream", "Shadow", "Fire", "Heart", "Rain", "Gold", "Stars", "Signal",
    "Paper", "Glass", "Static", "Waves", "Ghost", "Morning", "Neon", "Silence", "Thunder", "Velvet", "Mirror",
    "Horizon", "Garden", "Satellite", "Comet", "River", "Highway", "Winter", "Ocean", "Atlas", "Ember",
];
const SONG_PATTERNS: &[&str] = &[
    "{a} {b}", "The {a}", "{a} of {b}", "Into the {a}", "{a}s", "Last {a}", "{a} & {b}", "Under the {a}",
    "{a} (Interlude)", "Before the {a}", "{a} Song", "All the {a}s", "{a} {b} {c}", "Hello, {a}",
];
const GENRES: &[&str] = &[
    "Rock", "Pop", "Electronic", "Jazz", "Hip-Hop", "Indie", "Ambient", "Folk", "Classical", "Metal", "R&B",
    "Synthwave", "Soul", "Post-Rock", "Lo-Fi",
];
const PLAYLISTS: &[&str] = &["Road Trip", "Focus", "Late Night", "Workout", "Favourites", "Rainy Days"];

fn fill(pattern: &str, r: &mut Rng) -> String {
    pattern.replace("{a}", r.pick(WORDS)).replace("{b}", r.pick(WORDS)).replace("{c}", r.pick(WORDS))
}

impl Library {
    /// Generates a library with roughly `target_songs` songs.
    pub fn generate(target_songs: usize) -> Self {
        let mut r = Rng(0x9E3779B97F4A7C15);
        let n_artists = (target_songs / 22).clamp(8, 900);
        let mut artists: Vec<Artist> = (0..n_artists)
            .map(|i| {
                let name = if r.chance(45) {
                    format!("{} {}", r.pick(PERSON_FIRST), r.pick(PERSON_LAST))
                } else {
                    format!("{} {}", r.pick(ARTIST_FIRST), r.pick(ARTIST_SECOND))
                };
                Artist { name: if i == 0 { "Aurora Lane".into() } else { name }, albums: vec![], songs: vec![], genres: vec![] }
            })
            .collect();
        let mut genres: Vec<Genre> =
            GENRES.iter().map(|g| Genre { name: g.to_string(), songs: vec![], artists: vec![] }).collect();
        let mut albums = Vec::new();
        let mut songs: Vec<Song> = Vec::new();
        let types = ["lbl_album", "lbl_album", "lbl_album", "lbl_ep", "lbl_single", "lbl_compilation", "lbl_album_live"];
        while songs.len() < target_songs {
            let ai = albums.len();
            let artist = if ai < 4 { 0 } else { r.below(n_artists) };
            let type_key = if ai < 4 { ["lbl_album", "lbl_album", "lbl_ep", "lbl_single"][ai] } else { types[r.below(types.len())] };
            let n_tracks = match type_key {
                "lbl_single" => 1 + r.below(2),
                "lbl_ep" => 4 + r.below(3),
                _ => 8 + r.below(9),
            };
            let year = if r.chance(92) { Some(1968 + r.below(57) as u32) } else { None };
            let name = match ai {
                0 => "Northern Lights".to_string(),
                1 => "Paper Satellites".to_string(),
                _ => fill(SONG_PATTERNS[r.below(SONG_PATTERNS.len())], &mut r),
            };
            let multi_disc = n_tracks >= 14 && r.chance(40);
            let mut album = Album {
                name,
                artists: vec![artist],
                songs: vec![],
                year,
                type_key,
                cover_seed: 1000 + ai as u64 * 7919,
                discs: vec![],
            };
            if multi_disc {
                album.discs = vec![(1, String::new()), (2, "Bonus Tracks".into())];
            }
            let genre = r.below(genres.len());
            let feat = if r.chance(20) { Some(r.below(n_artists)) } else { None };
            for t in 0..n_tracks {
                let si = songs.len();
                let disc = if multi_disc && t > n_tracks / 2 { 2 } else { 1 };
                let track = if disc == 2 { (t - n_tracks / 2) as u32 } else { t as u32 + 1 };
                let mut sartists = vec![artist];
                if let Some(f) = feat
                    && f != artist
                    && t % 3 == 1
                {
                    sartists.push(f);
                }
                let duration_ms = 95_000 + (r.next() % 330_000);
                let codec_key = ["cdc_flac", "cdc_mp3", "cdc_opus", "cdc_aac", "cdc_vorbis"][r.below(5)];
                let ext = match codec_key {
                    "cdc_flac" => "flac",
                    "cdc_mp3" => "mp3",
                    "cdc_opus" => "opus",
                    "cdc_aac" => "m4a",
                    _ => "ogg",
                };
                let bitrate = if codec_key == "cdc_flac" { 850 + r.below(300) as u32 } else { [128, 192, 256, 320][r.below(4)] };
                let name = if ai == 0 && t == 0 { "Aurora".to_string() } else { fill(SONG_PATTERNS[r.below(SONG_PATTERNS.len())], &mut r) };
                songs.push(Song {
                    path: format!("Music/{}/{}/{:02} {}.{}", artists[artist].name, album.name, track, name, ext),
                    name,
                    artists: sartists.clone(),
                    album: ai,
                    genres: vec![genre],
                    track,
                    disc,
                    duration_ms,
                    date_added: 1_600_000_000 + r.next() % 100_000_000,
                    size: duration_ms * bitrate as u64 / 8,
                    bitrate_kbps: bitrate,
                    sample_rate: if codec_key == "cdc_opus" { 48000 } else { [44100, 48000, 96000][r.below(3)] },
                    codec_key,
                });
                album.songs.push(si);
                for a in sartists {
                    artists[a].songs.push(si);
                }
                genres[genre].songs.push(si);
                if !genres[genre].artists.contains(&artist) {
                    genres[genre].artists.push(artist);
                }
                if !artists[artist].genres.contains(&genre) {
                    artists[artist].genres.push(genre);
                }
            }
            artists[artist].albums.push(ai);
            albums.push(album);
        }
        let total = songs.len();
        let playlists = PLAYLISTS
            .iter()
            .enumerate()
            .map(|(i, name)| {
                let n = if i == 5 { 0 } else { 6 + r.below(30) };
                Playlist { name: name.to_string(), songs: (0..n).map(|_| r.below(total)).collect() }
            })
            .collect();
        Library { songs, albums, artists, genres, playlists }
    }

    pub fn artist_names(&self, ids: &[usize]) -> String {
        ids.iter().map(|a| self.artists[*a].name.as_str()).collect::<Vec<_>>().join(", ")
    }

    pub fn album_duration_ms(&self, album: usize) -> u64 {
        self.albums[album].songs.iter().map(|s| self.songs[*s].duration_ms).sum()
    }

    pub fn total_duration_ms(&self, songs: &[usize]) -> u64 {
        songs.iter().map(|s| self.songs[*s].duration_ms).sum()
    }

    pub fn song_cover_seed(&self, song: usize) -> u64 {
        self.albums[self.songs[song].album].cover_seed
    }
}
