//! ISO-8601 dates of variable precision (`Date.kt`).

use std::fmt;

use crate::util::{to_int_or_null, unicode_digit_value};

/// An ISO-8601/RFC 3339 date with variable precision (year … second).
///
/// Equality, hashing and ordering are over the components present: a date with more precision
/// sorts after an otherwise-equal date with less (`2016-08-16T00:01:02 > 2016-08-16`).
#[derive(Clone, PartialEq, Eq, Hash, PartialOrd, Ord, serde::Serialize, serde::Deserialize)]
#[serde(try_from = "Vec<i32>", into = "Vec<i32>")]
pub struct Date {
    tokens: Vec<i32>,
}

impl fmt::Debug for Date {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Date({self})")
    }
}

impl Date {
    /// The year.
    pub fn year(&self) -> i32 {
        self.tokens[0]
    }
    /// The month (1-12), if known.
    pub fn month(&self) -> Option<i32> {
        self.tokens.get(1).copied()
    }
    /// The day (1-31), if known.
    pub fn day(&self) -> Option<i32> {
        self.tokens.get(2).copied()
    }
    /// The hour (0-23), if known.
    pub fn hour(&self) -> Option<i32> {
        self.tokens.get(3).copied()
    }
    /// The minute (0-59), if known.
    pub fn minute(&self) -> Option<i32> {
        self.tokens.get(4).copied()
    }
    /// The second (0-59), if known.
    pub fn second(&self) -> Option<i32> {
        self.tokens.get(5).copied()
    }

    /// The validated components (year first).
    pub fn components(&self) -> &[i32] {
        &self.tokens
    }

    /// `Date.from(year: Int)`. Eight-digit "years" (`20160816`) are treated as packed dates.
    pub fn from_year(year: i32) -> Option<Date> {
        if (10_000_000..=100_000_000).contains(&year) {
            let s = year.to_string();
            let p = |r: std::ops::Range<usize>| s[r].parse::<i32>().unwrap_or(0);
            Date::from_ymd(p(0..4), p(4..6), p(6..8))
        } else {
            Date::from_tokens(&[year])
        }
    }

    /// `Date.from(year, month, day)`.
    pub fn from_ymd(year: i32, month: i32, day: i32) -> Option<Date> {
        Date::from_tokens(&[year, month, day])
    }

    /// `Date.from(year, month, day, hour, minute)`.
    pub fn from_ymdhm(year: i32, month: i32, day: i32, hour: i32, minute: i32) -> Option<Date> {
        Date::from_tokens(&[year, month, day, hour, minute])
    }

    /// `Date.from(timestamp: String)`: parse a (reduced precision) ISO-8601 timestamp using the
    /// mutagen-derived regex `^(\d{4})([-.](\d{2})([-.](\d{2})([T ](\d{2})([:.](\d{2})([:.](\d{2})(Z)?)?)?)?)?)?$`,
    /// falling back to an integer year.
    pub fn parse(timestamp: &str) -> Option<Date> {
        match match_iso8601(timestamp) {
            Some(tokens) => Date::from_tokens(&tokens),
            None => to_int_or_null(timestamp).and_then(Date::from_year),
        }
    }

    /// Create from previously-validated components (used by the cache).
    pub(crate) fn from_raw_tokens(tokens: Vec<i32>) -> Option<Date> {
        Date::from_tokens(&tokens)
    }

    fn from_tokens(src: &[i32]) -> Option<Date> {
        let ranges: [std::ops::RangeInclusive<i32>; 6] =
            [1..=i32::MAX, 1..=12, 1..=31, 0..=23, 0..=59, 0..=59];
        let mut tokens = Vec::with_capacity(6);
        for (i, range) in ranges.iter().enumerate() {
            match src.get(i) {
                Some(v) if range.contains(v) => tokens.push(*v),
                _ => break,
            }
        }
        if tokens.is_empty() { None } else { Some(Date { tokens }) }
    }
}

/// Match the ISO-8601 regex, returning the integer groups (year, month, day, hour, minute,
/// second) that participated. Mirrors the regex exactly, including its nesting: each optional
/// group may only be present if all enclosing ones are, and the match must consume everything.
fn match_iso8601(s: &str) -> Option<Vec<i32>> {
    let chars: Vec<char> = s.chars().collect();
    let digits = |at: usize, n: usize| -> Option<i32> {
        if at + n > chars.len() {
            return None;
        }
        let mut v = 0i32;
        for c in &chars[at..at + n] {
            v = v * 10 + unicode_digit_value(*c)? as i32;
        }
        Some(v)
    };
    let mut out = vec![digits(0, 4)?];
    let mut pos = 4;
    // (separator set, digits) for month, day, hour, minute, second
    let groups: [&[char]; 5] = [&['-', '.'], &['-', '.'], &['T', ' '], &[':', '.'], &[':', '.']];
    for seps in groups {
        if pos == chars.len() {
            return Some(out);
        }
        if !seps.contains(&chars[pos]) {
            return None;
        }
        out.push(digits(pos + 1, 2)?);
        pos += 3;
    }
    if pos < chars.len() && chars[pos] == 'Z' {
        pos += 1;
    }
    if pos == chars.len() { Some(out) } else { None }
}

impl TryFrom<Vec<i32>> for Date {
    type Error = &'static str;

    fn try_from(tokens: Vec<i32>) -> Result<Self, Self::Error> {
        let date = Date::from_raw_tokens(tokens.clone()).ok_or("invalid date")?;
        if date.tokens.len() == tokens.len() { Ok(date) } else { Err("invalid date") }
    }
}

impl From<Date> for Vec<i32> {
    fn from(d: Date) -> Self {
        d.tokens
    }
}

impl fmt::Display for Date {
    /// ISO-8601 with the precision that exists, e.g. `2016`, `2016-08`, `2016-08-16`,
    /// `2016-08-16T00Z`, `2016-08-16T00:01Z`, `2016-08-16T00:01:02Z`, exactly as the original.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fn fixed(n: i32, len: usize) -> String {
            let s = format!("{n:0>len$}");
            s.chars().take(len).collect()
        }
        f.write_str(&fixed(self.year(), 4))?;
        let Some(m) = self.month() else { return Ok(()) };
        write!(f, "-{}", fixed(m, 2))?;
        let Some(d) = self.day() else { return Ok(()) };
        write!(f, "-{}", fixed(d, 2))?;
        let Some(h) = self.hour() else { return Ok(()) };
        write!(f, "T{}", fixed(h, 2))?;
        let Some(mi) = self.minute() else { return f.write_str("Z") };
        write!(f, ":{}", fixed(mi, 2))?;
        let Some(s) = self.second() else { return f.write_str("Z") };
        write!(f, ":{}", fixed(s, 2))?;
        f.write_str("Z")
    }
}

/// A range of dates (earliest, latest) derived from several songs.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct DateRange {
    /// Earliest date.
    pub min: Date,
    /// Latest date (may equal `min`).
    pub max: Date,
}

impl DateRange {
    /// Create a range. Panics if `min > max` (as the original `check` does).
    pub fn new(min: Date, max: Date) -> Self {
        assert!(min <= max, "Min date must be <= max date");
        DateRange { min, max }
    }

    /// Build from an iterator of dates; `None` if empty.
    pub fn from_dates<'a>(dates: impl IntoIterator<Item = &'a Date>) -> Option<Self> {
        let mut it = dates.into_iter();
        let first = it.next()?;
        let (mut min, mut max) = (first, first);
        for d in it {
            if d < min {
                min = d;
            }
            if d > max {
                max = d;
            }
        }
        Some(DateRange { min: min.clone(), max: max.clone() })
    }

    /// Ranges compare by their minimum only (`Date.Range.compareTo`).
    pub fn compare(&self, other: &DateRange) -> std::cmp::Ordering {
        self.min.cmp(&other.min)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(s: &str) -> Date {
        Date::parse(s).unwrap()
    }

    // Ported from DateTest.kt
    #[test]
    fn equality_and_ordering() {
        assert_ne!(d("2016-08-16T00:01:02"), d("2016-08-16"));
        assert!(d("2016-08-16T00:01:02") < d("2016-09-16T00:01:02"));
        assert!(d("2016-08-16T00:02:02") > d("2016-08-16T00:01:02"));
        assert!(d("2016-08-16T00:01:02") > d("2016-08-16"));
    }

    #[test]
    fn from_values() {
        assert_eq!(Date::from_year(2016).unwrap().to_string(), "2016");
        assert_eq!(Date::from_ymd(2016, 8, 16).unwrap().to_string(), "2016-08-16");
        assert_eq!(Date::from_ymdhm(2016, 8, 16, 0, 1).unwrap().to_string(), "2016-08-16T00:01Z");
    }

    #[test]
    fn year_dates() {
        assert_eq!(Date::from_year(20160816).unwrap().to_string(), "2016-08-16");
        assert_eq!(d("20160816").to_string(), "2016-08-16");
    }

    #[test]
    fn timestamps() {
        assert_eq!(d("2016-08-16T00:01:02").to_string(), "2016-08-16T00:01:02Z");
        assert_eq!(d("2016-08-16 00:01:02").to_string(), "2016-08-16T00:01:02Z");
        assert_eq!(d("2016-08-16T00:01:02Z").to_string(), "2016-08-16T00:01:02Z");
        assert_eq!(d("2016.08.16").to_string(), "2016-08-16");
    }

    #[test]
    fn lesser_precision() {
        assert_eq!(d("2016").to_string(), "2016");
        assert_eq!(d("2016-08").to_string(), "2016-08");
        assert_eq!(d("2016-08-16").to_string(), "2016-08-16");
        assert_eq!(d("2016-08-16T00:01").to_string(), "2016-08-16T00:01Z");
        assert_eq!(d("2016-08-16T00").to_string(), "2016-08-16T00Z");
    }

    #[test]
    fn wack() {
        assert_eq!(Date::from_year(0), None);
        assert_eq!(Date::parse(""), None);
        assert_eq!(Date::parse("2016-08-16:00:01:02"), None);
        assert_eq!(d("2016-11-32 25:43:01").to_string(), "2016-11");
        assert_eq!(d("2004-00-00").to_string(), "2004");
        assert_eq!(Date::parse("1999/2000"), None);
        assert_eq!(Date::parse("-5"), None);
        assert_eq!(d("12345").to_string(), "1234", "toStringFixed truncates");
    }

    #[test]
    fn ranges() {
        let r = DateRange::from_dates([&d("2001"), &d("1999-02"), &d("2000")]).unwrap();
        assert_eq!(r.min, d("1999-02"));
        assert_eq!(r.max, d("2001"));
        assert!(DateRange::from_dates([]).is_none());
    }
}
