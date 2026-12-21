//! Resource configurations (`ResTable_config`): parsing directory qualifiers,
//! the 64-byte binary form, and the comparisons `aapt2 link` makes.

use anyhow::{bail, Result};

pub const DENSITY_ANY: u16 = 0xfffe;
pub const DENSITY_NONE: u16 = 0xffff;
const UI_MODE_NIGHT_NO: u8 = 0x10;
const UI_MODE_NIGHT_YES: u8 = 0x20;
const LAYOUTDIR_LTR: u8 = 0x40;
const LAYOUTDIR_RTL: u8 = 0x80;
const ORIENTATION_PORT: u8 = 1;
const ORIENTATION_LAND: u8 = 2;

// `ResTable_config::CONFIG_*` bits, as used in type spec flags.
const CONFIG_LOCALE: u32 = 0x0004;
const CONFIG_ORIENTATION: u32 = 0x0080;
const CONFIG_DENSITY: u32 = 0x0100;
const CONFIG_VERSION: u32 = 0x0400;
const CONFIG_UI_MODE: u32 = 0x1000;
const CONFIG_LAYOUTDIR: u32 = 0x4000;

/// The qualifiers Coverture's resources use. Anything else is rejected, so a new
/// qualifier cannot be silently dropped.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Config {
    pub language: [u8; 2],
    pub country: [u8; 2],
    pub orientation: u8,
    pub density: u16,
    pub sdk: u16,
    pub layout_dir: u8,
    pub night: u8,
}

fn density_name(d: u16) -> Option<&'static str> {
    Some(match d {
        120 => "ldpi",
        160 => "mdpi",
        213 => "tvdpi",
        240 => "hdpi",
        320 => "xhdpi",
        480 => "xxhdpi",
        640 => "xxxhdpi",
        DENSITY_ANY => "anydpi",
        DENSITY_NONE => "nodpi",
        _ => return None,
    })
}

/// `packLanguageOrRegion`: two letters as-is, three packed into two bytes.
fn pack(code: &str, base: u8) -> [u8; 2] {
    let b = code.as_bytes();
    if b.len() == 2 {
        [b[0], b[1]]
    } else {
        let (first, second, third) = ((b[0] - base) as u32, (b[1] - base) as u32, (b[2] - base) as u32);
        // Bits above the byte are dropped, as in the C++ original.
        [(0x80 | (third << 2) | (second >> 3)) as u8, ((second << 5) | first) as u8]
    }
}

fn unpack(p: [u8; 2], base: u8) -> String {
    if p[0] & 0x80 != 0 {
        let first = p[1] & 0x1f;
        let second = ((p[1] & 0xe0) >> 5) | ((p[0] & 0x03) << 3);
        let third = (p[0] & 0x7c) >> 2;
        String::from_utf8(vec![first + base, second + base, third + base]).unwrap()
    } else if p[0] == 0 {
        String::new()
    } else {
        String::from_utf8(p.to_vec()).unwrap()
    }
}

/// Type chunks are written in `ResTable_config::compare` order: the locale
/// compares as one little-endian 32-bit word (so by region, then the
/// language's second byte), then orientation, density, version, screen layout
/// and UI mode.
impl Ord for Config {
    fn cmp(&self, o: &Self) -> std::cmp::Ordering {
        let locale = |c: &Config| u32::from_le_bytes([c.language[0], c.language[1], c.country[0], c.country[1]]);
        (locale(self), self.orientation, self.density, self.sdk, self.layout_dir, self.night)
            .cmp(&(locale(o), o.orientation, o.density, o.sdk, o.layout_dir, o.night))
    }
}

impl PartialOrd for Config {
    fn partial_cmp(&self, o: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(o))
    }
}

impl Config {
    /// Parses the qualifiers of a resource directory (`"night-v31"`, `"pt-rBR"`, ...).
    pub fn parse(qualifiers: &str) -> Result<Config> {
        let mut c = Config::default();
        if qualifiers.is_empty() {
            return Ok(c);
        }
        let parts: Vec<&str> = qualifiers.split('-').collect();
        let mut i = 0;
        // Locale: a language, optionally followed by an rXX region.
        if let Some(p) = parts.first()
            && (p.len() == 2 || p.len() == 3)
            && p.bytes().all(|b| b.is_ascii_lowercase())
        {
            c.language = pack(p, b'a');
            i = 1;
            if let Some(r) = parts.get(1)
                && r.len() == 3
                && r.starts_with('r')
                && r[1..].bytes().all(|b| b.is_ascii_uppercase())
            {
                c.country = pack(&r[1..], b'0');
                i = 2;
            }
        }
        for &p in &parts[i..] {
            match p {
                "ldltr" => c.layout_dir = LAYOUTDIR_LTR,
                "ldrtl" => c.layout_dir = LAYOUTDIR_RTL,
                "port" => c.orientation = ORIENTATION_PORT,
                "land" => c.orientation = ORIENTATION_LAND,
                "night" => c.night = UI_MODE_NIGHT_YES,
                "notnight" => c.night = UI_MODE_NIGHT_NO,
                _ => {
                    if let Some(d) = [120, 160, 213, 240, 320, 480, 640, DENSITY_ANY, DENSITY_NONE]
                        .into_iter()
                        .find(|&d| density_name(d) == Some(p))
                    {
                        c.density = d;
                    } else if let Some(v) = p.strip_prefix('v').and_then(|v| v.parse::<u16>().ok()) {
                        c.sdk = v;
                    } else if let Some(d) = p.strip_suffix("dpi").and_then(|v| v.parse::<u16>().ok()) {
                        c.density = d;
                    } else {
                        bail!("unsupported resource qualifier `{p}` in `{qualifiers}`");
                    }
                }
            }
        }
        Ok(c)
    }

    /// `ConfigDescription::ApplyVersionForCompatibility`: the platform version a
    /// qualifier first appeared in becomes part of the config (it names the
    /// compiled file's directory, e.g. `drawable-hdpi-v4`).
    pub fn with_compat_version(mut self) -> Config {
        let min = if self.density == DENSITY_ANY {
            21
        } else if self.night != 0 {
            8
        } else if self.layout_dir != 0 {
            17
        } else if self.density != 0 {
            4
        } else {
            0
        };
        self.sdk = self.sdk.max(min);
        self
    }

    /// The qualifier string, in `aapt2`'s order (empty for the default config).
    pub fn qualifiers(&self) -> String {
        let mut parts: Vec<String> = Vec::new();
        if self.language[0] != 0 {
            parts.push(unpack(self.language, b'a'));
            if self.country[0] != 0 {
                parts.push(format!("r{}", unpack(self.country, b'0')));
            }
        }
        match self.layout_dir {
            LAYOUTDIR_LTR => parts.push("ldltr".into()),
            LAYOUTDIR_RTL => parts.push("ldrtl".into()),
            _ => {}
        }
        match self.orientation {
            ORIENTATION_PORT => parts.push("port".into()),
            ORIENTATION_LAND => parts.push("land".into()),
            _ => {}
        }
        match self.night {
            UI_MODE_NIGHT_YES => parts.push("night".into()),
            UI_MODE_NIGHT_NO => parts.push("notnight".into()),
            _ => {}
        }
        if self.density != 0 {
            parts.push(density_name(self.density).map(str::to_string).unwrap_or_else(|| format!("{}dpi", self.density)));
        }
        if self.sdk != 0 {
            parts.push(format!("v{}", self.sdk));
        }
        parts.join("-")
    }

    /// `ResTable_config::diff`: which kinds of qualifier differ (type spec flag bits).
    pub fn diff(&self, o: &Config) -> u32 {
        let mut m = 0;
        if self.language != o.language || self.country != o.country {
            m |= CONFIG_LOCALE;
        }
        if self.orientation != o.orientation {
            m |= CONFIG_ORIENTATION;
        }
        if self.density != o.density {
            m |= CONFIG_DENSITY;
        }
        if self.sdk != o.sdk {
            m |= CONFIG_VERSION;
        }
        if self.night != o.night {
            m |= CONFIG_UI_MODE;
        }
        if self.layout_dir != o.layout_dir {
            m |= CONFIG_LAYOUTDIR;
        }
        m
    }

    /// The 64-byte `ResTable_config`.
    pub fn to_bytes(self) -> [u8; 64] {
        let mut b = [0u8; 64];
        b[0..4].copy_from_slice(&64u32.to_le_bytes());
        // imsi (mcc, mnc) at 4..8: unused.
        b[8..10].copy_from_slice(&self.language);
        b[10..12].copy_from_slice(&self.country);
        b[12] = self.orientation;
        // touchscreen at 13.
        b[14..16].copy_from_slice(&self.density.to_le_bytes());
        // input at 16..20, screen size at 20..24.
        b[24..26].copy_from_slice(&self.sdk.to_le_bytes());
        // minorVersion at 26..28.
        b[28] = self.layout_dir; // screenLayout
        b[29] = self.night; // uiMode
        b
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn qualifiers_round_trip() {
        for q in ["", "night", "night-v31", "pt-rBR", "fil", "bqi", "zh-rTW", "hdpi", "anydpi-v26", "nodpi", "v27"] {
            assert_eq!(Config::parse(q).unwrap().qualifiers(), q);
        }
        assert_eq!(Config::parse("hdpi").unwrap().with_compat_version().qualifiers(), "hdpi-v4");
        assert_eq!(Config::parse("night").unwrap().with_compat_version().qualifiers(), "night-v8");
        assert!(Config::parse("sw600dp").is_err());
    }

    #[test]
    fn sort_order_matches_aapt2() {
        let mut v: Vec<Config> = ["ar", "pa-rPK", "bqi", "da", "be", "fil", "zh-rCN"].iter().map(|q| Config::parse(q).unwrap()).collect();
        v.sort();
        let q: Vec<String> = v.iter().map(Config::qualifiers).collect();
        // The order aapt2 wrote for Coverture's own locales.
        assert_eq!(q, ["bqi", "fil", "da", "be", "ar", "pa-rPK", "zh-rCN"]);
    }

    #[test]
    fn three_letter_language_packs() {
        // "fil" packs to 0x80 | ('l'-'a')<<2 | ('i'-'a')>>3, ('i'-'a')<<5 | ('f'-'a')
        assert_eq!(pack("fil", b'a'), [0x80 | (11 << 2) | (8 >> 3), ((8u32 << 5) | 5) as u8]);
        assert_eq!(unpack(pack("fil", b'a'), b'a'), "fil");
    }
}
