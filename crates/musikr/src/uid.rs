//! Music unique identifiers, bit-for-bit compatible with the Kotlin `Music.UID`.
//!
//! Saved playlists, the persisted playback queue and other app state reference music by the
//! string form of these identifiers, so both the string formats and the hashing scheme used to
//! derive them must match the original exactly:
//!
//! - **String form** (`Display` / [`Uid::from_str`]): the compact form
//!   `u{format}{item}{uuid}` (e.g. `uas1b4f…`), where `format` is `a` (Auxio/hashed) or `m`
//!   (MusicBrainz) and `item` is `s`/`a`/`r`/`g`/`p` for song/album/artist/genre/playlist. The
//!   legacy form `org.oxycblt.auxio:a10b-<uuid>` (namespace `:` hex item code `-` uuid) is also
//!   accepted when parsing.
//! - **Hashed UIDs** ([`UidHasher`]): SHA-256 over a sequence of `update` calls, the first 16
//!   digest bytes forming a Java `UUID(msb, lsb)`. The `update` overloads mirror the Kotlin
//!   `MessageDigest` extension functions (lowercased UTF-8 strings, a single `0` byte for nulls,
//!   little-endian `Int`s, `Date.toString()` bytes).

use sha2::{Digest, Sha256};
use std::fmt;
use std::str::FromStr;

use crate::tag::Date;
use crate::util::{kotlin_lowercase, parse_hex_i64, to_int_radix_or_null};

/// A Java `java.util.UUID`: 128 bits as most/least significant halves.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug, Default)]
pub struct Uuid {
    /// Most significant 64 bits.
    pub msb: u64,
    /// Least significant 64 bits.
    pub lsb: u64,
}

impl Uuid {
    /// Build from the two halves.
    pub const fn new(msb: u64, lsb: u64) -> Self {
        Uuid { msb, lsb }
    }

    /// Build from 16 bytes (big-endian), as `UID.auxio` does with the digest prefix.
    pub fn from_bytes(b: [u8; 16]) -> Self {
        Uuid {
            msb: u64::from_be_bytes(b[0..8].try_into().unwrap()),
            lsb: u64::from_be_bytes(b[8..16].try_into().unwrap()),
        }
    }

    /// A random (version 4, IETF variant) UUID, like `UUID.randomUUID()`.
    ///
    /// Randomness comes from std's OS-seeded `RandomState` keys mixed with a process-wide
    /// counter and the clock through SHA-256: unpredictable and unique, without a platform
    /// RNG crate (which would need `dlltool` on windows-gnu hosts).
    pub fn random() -> Self {
        use std::hash::{BuildHasher, Hasher};
        use std::sync::atomic::{AtomicU64, Ordering};
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let t = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let mut seed = Vec::with_capacity(64);
        for i in 0..2u64 {
            let mut h = std::collections::hash_map::RandomState::new().build_hasher();
            h.write_u64(n);
            h.write_u64(i);
            seed.extend_from_slice(&h.finish().to_le_bytes());
        }
        seed.extend_from_slice(&n.to_le_bytes());
        seed.extend_from_slice(&t.to_le_bytes());
        let digest = Sha256::digest(&seed);
        let mut b = [0u8; 16];
        b.copy_from_slice(&digest[..16]);
        b[6] = (b[6] & 0x0f) | 0x40;
        b[8] = (b[8] & 0x3f) | 0x80;
        Self::from_bytes(b)
    }

    /// Parse like Java's `UUID.fromString` (JDK 17 / current Android semantics): at most 36
    /// characters, exactly five `-`-separated hex fields, each parsed with `Long.parseLong(…, 16)`
    /// and masked to its field width. Returns `None` where Java would throw.
    pub fn parse_java(s: &str) -> Option<Self> {
        if s.chars().count() > 36 {
            return None;
        }
        let parts: Vec<&str> = s.split('-').collect();
        if parts.len() != 5 {
            return None;
        }
        let f: Vec<i64> = parts.iter().map(|p| parse_hex_i64(p)).collect::<Option<_>>()?;
        let msb = ((f[0] as u64 & 0xffff_ffff) << 32)
            | ((f[1] as u64 & 0xffff) << 16)
            | (f[2] as u64 & 0xffff);
        let lsb = ((f[3] as u64 & 0xffff) << 48) | (f[4] as u64 & 0xffff_ffff_ffff);
        Some(Uuid { msb, lsb })
    }
}

impl fmt::Display for Uuid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{:08x}-{:04x}-{:04x}-{:04x}-{:012x}",
            self.msb >> 32,
            (self.msb >> 16) & 0xffff,
            self.msb & 0xffff,
            self.lsb >> 48,
            self.lsb & 0xffff_ffff_ffff
        )
    }
}

/// The kind of music item a [`Uid`] identifies.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
pub enum UidItem {
    /// A song (`s`, legacy code `0xA10B`).
    Song,
    /// An album (`a`, `0xA10A`).
    Album,
    /// An artist (`r`, `0xA109`).
    Artist,
    /// A genre (`g`, `0xA108`).
    Genre,
    /// A playlist (`p`, `0xA107`).
    Playlist,
}

impl UidItem {
    const ALL: [UidItem; 5] =
        [UidItem::Song, UidItem::Album, UidItem::Artist, UidItem::Genre, UidItem::Playlist];

    /// The legacy integer code (old `MusicType` codes).
    pub fn int_code(self) -> i32 {
        match self {
            UidItem::Song => 0xA10B,
            UidItem::Album => 0xA10A,
            UidItem::Artist => 0xA109,
            UidItem::Genre => 0xA108,
            UidItem::Playlist => 0xA107,
        }
    }

    /// The single-character namespace used in the compact string form.
    pub fn micro_namespace(self) -> char {
        match self {
            UidItem::Song => 's',
            UidItem::Album => 'a',
            UidItem::Artist => 'r',
            UidItem::Genre => 'g',
            UidItem::Playlist => 'p',
        }
    }
}

/// How a [`Uid`] was derived.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
pub enum UidFormat {
    /// Hashed from metadata (or random, for playlists). Namespace `org.oxycblt.auxio`, `a`.
    Auxio,
    /// A MusicBrainz ID taken from the file. Namespace `org.musicbrainz`, `m`.
    MusicBrainz,
}

impl UidFormat {
    /// The long namespace used by the legacy string form.
    pub fn namespace(self) -> &'static str {
        match self {
            UidFormat::Auxio => "org.oxycblt.auxio",
            UidFormat::MusicBrainz => "org.musicbrainz",
        }
    }

    /// The single-character namespace used in the compact string form.
    pub fn micro_namespace(self) -> char {
        match self {
            UidFormat::Auxio => 'a',
            UidFormat::MusicBrainz => 'm',
        }
    }
}

/// A unique identifier for a music item (`Music.UID`). Cheap to copy, hash and compare.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
pub struct Uid {
    format: UidFormat,
    item: UidItem,
    uuid: Uuid,
}

impl Uid {
    /// Construct from parts.
    pub const fn new(format: UidFormat, item: UidItem, uuid: Uuid) -> Self {
        Uid { format, item, uuid }
    }

    /// A random Auxio-format UID (`UID.auxio(item)`), used for new playlists.
    pub fn random(item: UidItem) -> Self {
        Uid::new(UidFormat::Auxio, item, Uuid::random())
    }

    /// A hashed Auxio-format UID (`UID.auxio(item) { ... }`).
    pub fn hashed(item: UidItem, updates: impl FnOnce(&mut UidHasher)) -> Self {
        let mut h = UidHasher::new();
        updates(&mut h);
        Uid::new(UidFormat::Auxio, item, h.finish())
    }

    /// A MusicBrainz-format UID.
    pub const fn musicbrainz(item: UidItem, mbid: Uuid) -> Self {
        Uid::new(UidFormat::MusicBrainz, item, mbid)
    }

    /// The format.
    pub fn format(&self) -> UidFormat {
        self.format
    }

    /// The item kind.
    pub fn item(&self) -> UidItem {
        self.item
    }

    /// The UUID payload.
    pub fn uuid(&self) -> Uuid {
        self.uuid
    }

    /// Parse either string form; `None` if invalid (`Music.UID.fromString`).
    pub fn parse(uid: &str) -> Option<Self> {
        if let Some(rest) = uid.strip_prefix('u') {
            let mut chars = rest.chars();
            let format = match chars.next() {
                Some('a') => UidFormat::Auxio,
                Some('m') => UidFormat::MusicBrainz,
                _ => return None,
            };
            let item = match chars.next() {
                Some('s') => UidItem::Song,
                Some('a') => UidItem::Album,
                Some('r') => UidItem::Artist,
                Some('g') => UidItem::Genre,
                Some('p') => UidItem::Playlist,
                _ => return None,
            };
            let uuid = Uuid::parse_java(chars.as_str())?;
            return Some(Uid::new(format, item, uuid));
        }
        let (ns, rest) = uid.split_once(':')?;
        let format = match ns {
            "org.oxycblt.auxio" => UidFormat::Auxio,
            "org.musicbrainz" => UidFormat::MusicBrainz,
            _ => return None,
        };
        let (code, uuid) = rest.split_once('-')?;
        let code = to_int_radix_or_null(code, 16)?;
        let item = UidItem::ALL.into_iter().find(|i| i.int_code() == code)?;
        let uuid = Uuid::parse_java(uuid)?;
        Some(Uid::new(format, item, uuid))
    }

    /// The legacy long string form (`namespace:hexcode-uuid`), as written by Auxio < 3.x.
    pub fn to_legacy_string(&self) -> String {
        format!("{}:{:x}-{}", self.format.namespace(), self.item.int_code(), self.uuid)
    }
}

impl fmt::Display for Uid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "u{}{}{}", self.format.micro_namespace(), self.item.micro_namespace(), self.uuid)
    }
}

impl FromStr for Uid {
    type Err = InvalidUid;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Uid::parse(s).ok_or(InvalidUid)
    }
}

/// Error returned when parsing an invalid UID string.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InvalidUid;

impl fmt::Display for InvalidUid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("invalid music UID")
    }
}

impl std::error::Error for InvalidUid {}

impl serde::Serialize for Uid {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(self)
    }
}

impl<'de> serde::Deserialize<'de> for Uid {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        Uid::parse(&s).ok_or_else(|| serde::de::Error::custom(format!("invalid UID {s:?}")))
    }
}

/// The SHA-256 digest builder behind hashed UIDs, mirroring musikr's `MessageDigest.update`
/// extension overloads byte for byte.
pub struct UidHasher {
    digest: Sha256,
}

impl Default for UidHasher {
    fn default() -> Self {
        Self::new()
    }
}

impl UidHasher {
    /// A fresh hasher.
    pub fn new() -> Self {
        UidHasher { digest: Sha256::new() }
    }

    /// `update(string: String?)`: lowercase UTF-8 bytes, or a single `0` byte for null.
    pub fn str(&mut self, s: Option<&str>) -> &mut Self {
        match s {
            Some(s) => self.digest.update(kotlin_lowercase(s).as_bytes()),
            None => self.digest.update([0u8]),
        }
        self
    }

    /// `update(strings: List<String?>)`: each element via [`UidHasher::str`] (an empty list adds
    /// nothing).
    pub fn strs<S: AsRef<str>>(&mut self, strings: &[S]) -> &mut Self {
        for s in strings {
            self.str(Some(s.as_ref()));
        }
        self
    }

    /// `update(strings: List<String?>)` for lists that may contain nulls.
    pub fn opt_strs<S: AsRef<str>>(&mut self, strings: &[Option<S>]) -> &mut Self {
        for s in strings {
            self.str(s.as_ref().map(|s| s.as_ref()));
        }
        self
    }

    /// `update(n: Int?)`: four little-endian bytes, or a single `0` byte for null.
    pub fn int(&mut self, n: Option<i32>) -> &mut Self {
        match n {
            Some(n) => self.digest.update(n.to_le_bytes()),
            None => self.digest.update([0u8]),
        }
        self
    }

    /// `update(date: Date?)`: `Date.toString()` UTF-8 bytes (not lowercased), or a `0` byte.
    pub fn date(&mut self, d: Option<&Date>) -> &mut Self {
        match d {
            Some(d) => self.digest.update(d.to_string().as_bytes()),
            None => self.digest.update([0u8]),
        }
        self
    }

    /// Finish, taking the first 16 digest bytes as a big-endian `UUID(msb, lsb)`.
    pub fn finish(self) -> Uuid {
        let out = self.digest.finalize();
        Uuid::from_bytes(out[..16].try_into().unwrap())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uuid_round_trip() {
        let u = Uuid::parse_java("0123abcd-0000-4000-8000-00000000beef").unwrap();
        assert_eq!(u.to_string(), "0123abcd-0000-4000-8000-00000000beef");
        assert_eq!(u.msb, 0x0123_abcd_0000_4000);
        assert_eq!(u.lsb, 0x8000_0000_0000_beef);
        // Java is lenient about field widths (each field masked to its width)
        assert_eq!(Uuid::parse_java("1-2-3-4-5").unwrap().to_string(), "00000001-0002-0003-0004-000000000005");
        assert_eq!(Uuid::parse_java("ABCDEF01-0000-4000-8000-00000000BEEF").unwrap().to_string(), "abcdef01-0000-4000-8000-00000000beef");
        assert!(Uuid::parse_java("1-2-3-4").is_none());
        assert!(Uuid::parse_java("1-2-3-4-5-6").is_none());
        assert!(Uuid::parse_java("g-2-3-4-5").is_none());
        assert!(Uuid::parse_java("--3-4-5").is_none());
        assert!(Uuid::parse_java("0123abcd-0000-4000-8000-00000000beef0").is_none(), "> 36 chars");
    }

    #[test]
    fn uid_string_forms() {
        let s = "uas0123abcd-0000-4000-8000-00000000beef";
        let uid = Uid::parse(s).unwrap();
        assert_eq!(uid.item(), UidItem::Song);
        assert_eq!(uid.format(), UidFormat::Auxio);
        assert_eq!(uid.to_string(), s);
        let legacy = Uid::parse("org.oxycblt.auxio:a10b-0123abcd-0000-4000-8000-00000000beef").unwrap();
        assert_eq!(legacy, uid);
        assert_eq!(legacy.to_legacy_string(), "org.oxycblt.auxio:a10b-0123abcd-0000-4000-8000-00000000beef");
        let mb = Uid::parse("org.musicbrainz:a10a-0123abcd-0000-4000-8000-00000000beef").unwrap();
        assert_eq!(mb.to_string(), "uma0123abcd-0000-4000-8000-00000000beef");
        for item in ["s", "a", "r", "g", "p"] {
            assert!(Uid::parse(&format!("ua{item}0123abcd-0000-4000-8000-00000000beef")).is_some());
        }
        assert!(Uid::parse("ux s").is_none());
        assert!(Uid::parse("uaz0123abcd-0000-4000-8000-00000000beef").is_none());
        assert!(Uid::parse("uas").is_none());
        assert!(Uid::parse("org.oxycblt.auxio:ffff-0123abcd-0000-4000-8000-00000000beef").is_none());
        assert!(Uid::parse("com.example:a10b-0123abcd-0000-4000-8000-00000000beef").is_none());
        assert!(Uid::parse("org.oxycblt.auxio:a10b").is_none());
    }

    #[test]
    fn random_uids_are_v4() {
        let a = Uid::random(UidItem::Playlist);
        let b = Uid::random(UidItem::Playlist);
        assert_ne!(a, b);
        assert_eq!((a.uuid().msb >> 12) & 0xf, 4);
        assert!(a.to_string().starts_with("uap"));
    }
}
