//! gettext `Plural-Forms` per language, with the mapping from gettext form index to the CLDR
//! quantity category Android uses (`zero`/`one`/`two`/`few`/`many`/`other`), for integer counts.

pub struct PluralRule {
    pub nplurals: usize,
    /// C-like expression accepted by Slint's plural rule parser.
    pub expr: &'static str,
    /// CLDR category for each gettext index.
    pub cats: &'static [&'static str],
}

const ONE_OTHER: PluralRule = PluralRule { nplurals: 2, expr: "(n != 1)", cats: &["one", "other"] };
const ZERO_ONE_OTHER: PluralRule = PluralRule { nplurals: 2, expr: "(n > 1)", cats: &["one", "other"] };
const OTHER_ONLY: PluralRule = PluralRule { nplurals: 1, expr: "0", cats: &["other"] };
/// es, it, pt-PT: one (n = 1), many (multiples of a million), other.
const ONE_MANY_OTHER: PluralRule = PluralRule {
    nplurals: 3,
    expr: "(n == 1 ? 0 : n != 0 && n % 1000000 == 0 ? 1 : 2)",
    cats: &["one", "many", "other"],
};
/// fr, pt (Brazil): one (n = 0, 1), many (multiples of a million), other.
const ZERO_ONE_MANY_OTHER: PluralRule = PluralRule {
    nplurals: 3,
    expr: "((n == 0 || n == 1) ? 0 : n % 1000000 == 0 ? 1 : 2)",
    cats: &["one", "many", "other"],
};
/// ru, uk, be: integers are one/few/many (other is fractions only).
const EAST_SLAVIC: PluralRule = PluralRule {
    nplurals: 3,
    expr: "(n % 10 == 1 && n % 100 != 11 ? 0 : n % 10 >= 2 && n % 10 <= 4 && (n % 100 < 10 || n % 100 >= 20) ? 1 : 2)",
    cats: &["one", "few", "many"],
};
/// hr, sr, bs: one/few/other.
const SOUTH_SLAVIC: PluralRule = PluralRule {
    nplurals: 3,
    expr: "(n % 10 == 1 && n % 100 != 11 ? 0 : n % 10 >= 2 && n % 10 <= 4 && (n % 100 < 10 || n % 100 >= 20) ? 1 : 2)",
    cats: &["one", "few", "other"],
};

pub fn rule_for(lang: &str) -> Option<PluralRule> {
    let base = lang.split(['_', '-']).next().unwrap_or(lang);
    Some(match lang {
        "pt_PT" => ONE_MANY_OTHER,
        _ => match base {
            "az" | "bg" | "da" | "de" | "el" | "en" | "et" | "fi" | "gl" | "hu" | "ia" | "ka" | "ml"
            | "mr" | "nb" | "ne" | "nl" | "nn" | "no" | "or" | "sq" | "sv" | "ta" | "tr" => ONE_OTHER,
            "fa" | "hi" | "pa" => ZERO_ONE_OTHER,
            "es" | "it" => ONE_MANY_OTHER,
            "fr" | "pt" => ZERO_ONE_MANY_OTHER,
            "ja" | "ko" | "zh" | "th" | "lo" | "vi" | "id" | "bqi" => OTHER_ONLY,
            "ru" | "uk" | "be" => EAST_SLAVIC,
            "hr" | "sr" | "bs" => SOUTH_SLAVIC,
            "fil" => PluralRule {
                nplurals: 2,
                expr: "(n % 10 != 4 && n % 10 != 6 && n % 10 != 9 ? 0 : 1)",
                cats: &["one", "other"],
            },
            "pl" => PluralRule {
                nplurals: 3,
                expr: "(n == 1 ? 0 : n % 10 >= 2 && n % 10 <= 4 && (n % 100 < 12 || n % 100 > 14) ? 1 : 2)",
                cats: &["one", "few", "many"],
            },
            "cs" | "sk" => PluralRule {
                nplurals: 3,
                expr: "(n == 1 ? 0 : n >= 2 && n <= 4 ? 1 : 2)",
                cats: &["one", "few", "other"],
            },
            "lt" => PluralRule {
                nplurals: 3,
                expr: "(n % 10 == 1 && (n % 100 < 11 || n % 100 > 19) ? 0 : n % 10 >= 2 && (n % 100 < 11 || n % 100 > 19) ? 1 : 2)",
                cats: &["one", "few", "other"],
            },
            "lv" => PluralRule {
                nplurals: 3,
                expr: "(n % 10 == 0 || (n % 100 >= 11 && n % 100 <= 19) ? 0 : n % 10 == 1 && n % 100 != 11 ? 1 : 2)",
                cats: &["zero", "one", "other"],
            },
            "sl" => PluralRule {
                nplurals: 4,
                expr: "(n % 100 == 1 ? 0 : n % 100 == 2 ? 1 : n % 100 == 3 || n % 100 == 4 ? 2 : 3)",
                cats: &["one", "two", "few", "other"],
            },
            "ro" => PluralRule {
                nplurals: 3,
                expr: "(n == 1 ? 0 : n == 0 || (n % 100 >= 1 && n % 100 <= 19) ? 1 : 2)",
                cats: &["one", "few", "other"],
            },
            "he" | "iw" => PluralRule {
                nplurals: 3,
                expr: "(n == 1 ? 0 : n == 2 ? 1 : 2)",
                cats: &["one", "two", "other"],
            },
            "ar" => PluralRule {
                nplurals: 6,
                expr: "(n == 0 ? 0 : n == 1 ? 1 : n == 2 ? 2 : n % 100 >= 3 && n % 100 <= 10 ? 3 : n % 100 >= 11 ? 4 : 5)",
                cats: &["zero", "one", "two", "few", "many", "other"],
            },
            "cy" => PluralRule {
                nplurals: 6,
                expr: "(n == 0 ? 0 : n == 1 ? 1 : n == 2 ? 2 : n == 3 ? 3 : n == 6 ? 4 : 5)",
                cats: &["zero", "one", "two", "few", "many", "other"],
            },
            _ => return None,
        },
    })
}

/// Evaluator for the plural expression grammar accepted by Slint's `plural_rule_parser`
/// (i-slint-compiler 1.19 `translations.rs`): `n`, integers, `%`, comparisons, `&&`, `||`,
/// `?:` and parentheses. Used to validate the expressions we emit.
pub mod eval {
    #[derive(Clone, Copy, PartialEq, Debug)]
    enum V {
        Num(i64),
        Bool(bool),
    }
    struct P<'a> {
        s: &'a [u8],
        n: i64,
    }
    type R = Result<V, String>;
    impl P<'_> {
        fn ws(&mut self) {
            while let Some((c, rest)) = self.s.split_first() {
                if c.is_ascii_whitespace() {
                    self.s = rest;
                } else {
                    break;
                }
            }
        }
        fn eat(&mut self, t: &str) -> bool {
            self.ws();
            if self.s.starts_with(t.as_bytes()) {
                self.s = &self.s[t.len()..];
                true
            } else {
                false
            }
        }
        // <condition> ('?' <expr> ':' <expr>)?
        fn expr(&mut self) -> R {
            let c = self.cond()?;
            let V::Bool(b) = c else { return Ok(c) };
            if self.eat("?") {
                let t = self.expr()?;
                if !self.eat(":") {
                    return Err("expected ':'".into());
                }
                let f = self.expr()?;
                if std::mem::discriminant(&t) != std::mem::discriminant(&f) {
                    return Err("incompatible ternary types".into());
                }
                Ok(if b { t } else { f })
            } else {
                Ok(c)
            }
        }
        fn cond(&mut self) -> R {
            let a = self.and()?;
            if self.eat("||") {
                let b = self.cond()?;
                match (a, b) {
                    (V::Bool(a), V::Bool(b)) => Ok(V::Bool(a || b)),
                    _ => Err("|| on numbers".into()),
                }
            } else {
                Ok(a)
            }
        }
        fn and(&mut self) -> R {
            let a = self.cmp()?;
            if self.eat("&&") {
                let b = self.and()?;
                match (a, b) {
                    (V::Bool(a), V::Bool(b)) => Ok(V::Bool(a && b)),
                    _ => Err("&& on numbers".into()),
                }
            } else {
                Ok(a)
            }
        }
        fn cmp(&mut self) -> R {
            let a = self.value()?;
            for op in ["==", "!=", "<=", ">=", "<", ">"] {
                if self.eat(op) {
                    let b = self.cmp()?;
                    let (V::Num(a), V::Num(b)) = (a, b) else { return Err("comparison on bools".into()) };
                    return Ok(V::Bool(match op {
                        "==" => a == b,
                        "!=" => a != b,
                        "<=" => a <= b,
                        ">=" => a >= b,
                        "<" => a < b,
                        _ => a > b,
                    }));
                }
            }
            Ok(a)
        }
        fn value(&mut self) -> R {
            let a = self.term()?;
            if self.eat("%") {
                let b = self.term()?;
                let (V::Num(a), V::Num(b)) = (a, b) else { return Err("% on bools".into()) };
                Ok(V::Num(a % b))
            } else {
                Ok(a)
            }
        }
        fn term(&mut self) -> R {
            self.ws();
            match self.s.first() {
                Some(b'n') => {
                    self.s = &self.s[1..];
                    Ok(V::Num(self.n))
                }
                Some(b'(') => {
                    self.s = &self.s[1..];
                    let v = self.expr()?;
                    if !self.eat(")") {
                        return Err("expected ')'".into());
                    }
                    Ok(v)
                }
                Some(c) if c.is_ascii_digit() => {
                    let len = self.s.iter().take_while(|c| c.is_ascii_digit()).count();
                    let v = std::str::from_utf8(&self.s[..len]).unwrap().parse::<i32>().map_err(|e| e.to_string())?;
                    self.s = &self.s[len..];
                    Ok(V::Num(v as i64))
                }
                _ => Err(format!("unexpected token at {:?}", String::from_utf8_lossy(self.s))),
            }
        }
    }

    /// Evaluate `expr` for `n`, returning the form index.
    pub fn eval(expr: &str, n: i64) -> Result<usize, String> {
        let mut p = P { s: expr.as_bytes(), n };
        let v = p.expr()?;
        p.ws();
        if !p.s.is_empty() {
            return Err(format!("trailing characters {:?}", String::from_utf8_lossy(p.s)));
        }
        Ok(match v {
            V::Num(x) => x as usize,
            V::Bool(b) => b as usize,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Reference CLDR (v44+) integer plural categories, written straight from the CLDR rules.
    fn cldr(lang: &str, n: i64) -> &'static str {
        let (m10, m100) = (n % 10, n % 100);
        let million = n != 0 && n % 1_000_000 == 0;
        let base = lang.split('_').next().unwrap();
        match (lang, base) {
            ("pt_PT", _) | (_, "es" | "it") => {
                if n == 1 {
                    "one"
                } else if million {
                    "many"
                } else {
                    "other"
                }
            }
            (_, "fr" | "pt") => {
                if n == 0 || n == 1 {
                    "one"
                } else if million {
                    "many"
                } else {
                    "other"
                }
            }
            (_, "fa" | "hi" | "pa") => if n <= 1 { "one" } else { "other" },
            (_, "ja" | "ko" | "zh" | "th" | "lo" | "vi" | "id" | "bqi") => "other",
            (_, "ru" | "uk" | "be") => {
                if m10 == 1 && m100 != 11 {
                    "one"
                } else if (2..=4).contains(&m10) && !(12..=14).contains(&m100) {
                    "few"
                } else {
                    "many"
                }
            }
            (_, "hr" | "sr") => {
                if m10 == 1 && m100 != 11 {
                    "one"
                } else if (2..=4).contains(&m10) && !(12..=14).contains(&m100) {
                    "few"
                } else {
                    "other"
                }
            }
            (_, "fil") => if ![4, 6, 9].contains(&m10) { "one" } else { "other" },
            (_, "pl") => {
                if n == 1 {
                    "one"
                } else if (2..=4).contains(&m10) && !(12..=14).contains(&m100) {
                    "few"
                } else {
                    "many"
                }
            }
            (_, "cs" | "sk") => match n {
                1 => "one",
                2..=4 => "few",
                _ => "other",
            },
            (_, "lt") => {
                if (11..=19).contains(&m100) {
                    "other"
                } else if m10 == 1 {
                    "one"
                } else if m10 >= 2 {
                    "few"
                } else {
                    "other"
                }
            }
            (_, "lv") => {
                if m10 == 0 || (11..=19).contains(&m100) {
                    "zero"
                } else if m10 == 1 && m100 != 11 {
                    "one"
                } else {
                    "other"
                }
            }
            (_, "sl") => match m100 {
                1 => "one",
                2 => "two",
                3 | 4 => "few",
                _ => "other",
            },
            (_, "ro") => {
                if n == 1 {
                    "one"
                } else if n == 0 || (1..=19).contains(&m100) {
                    "few"
                } else {
                    "other"
                }
            }
            (_, "he") => match n {
                1 => "one",
                2 => "two",
                _ => "other",
            },
            (_, "ar") => match (n, m100) {
                (0, _) => "zero",
                (1, _) => "one",
                (2, _) => "two",
                (_, 3..=10) => "few",
                (_, 11..=99) => "many",
                _ => "other",
            },
            (_, "cy") => match n {
                0 => "zero",
                1 => "one",
                2 => "two",
                3 => "few",
                6 => "many",
                _ => "other",
            },
            _ => if n == 1 { "one" } else { "other" },
        }
    }

    #[test]
    fn rules_match_cldr() {
        let langs = [
            "ar", "ar_IQ", "az", "be", "bg", "bqi", "cs", "cy", "da", "de", "el", "es", "et", "fa", "fi", "fil", "fr",
            "gl", "he", "hi", "hr", "hu", "ia", "id", "it", "ja", "ka", "ko", "lo", "lt", "lv", "ml", "mr", "nb_NO",
            "ne", "nl", "nn", "or", "pa", "pa_PK", "pl", "pt", "pt_BR", "pt_PT", "ro", "ru", "sk", "sl", "sq", "sr",
            "sv", "ta", "th", "tr", "uk", "vi", "zh_CN", "zh_TW",
        ];
        let ns: Vec<i64> = (0..=2500).chain([1_000_000, 2_000_000, 1_000_001, 10_000_000, 100_011, 101, 111]).collect();
        for lang in langs {
            let rule = rule_for(lang).unwrap_or_else(|| panic!("no rule for {lang}"));
            assert_eq!(rule.cats.len(), rule.nplurals, "{lang}");
            for &n in &ns {
                let idx = eval::eval(rule.expr, n).unwrap_or_else(|e| panic!("{lang}: {e}"));
                assert!(idx < rule.nplurals, "{lang} n={n} idx={idx}");
                assert_eq!(rule.cats[idx], cldr(lang, n), "{lang} n={n}");
            }
        }
    }
}
