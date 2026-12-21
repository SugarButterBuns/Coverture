//! Reader for Android's SharedPreferences XML files (`shared_prefs/<name>.xml`, written by
//! `XmlUtils.writeMapXml`), used to import the original app's settings once.
//!
//! The format is a `<map>` of `<boolean|int|long|float name=".." value=".."/>`,
//! `<string name="..">text</string>`, `<set name=".."><string>..</string>...</set>` and
//! `<null name=".."/>` elements. This is a small hand-written parser for exactly that.

use std::collections::BTreeMap;

use super::store::Value;

#[derive(Debug)]
enum Token {
    Open { name: String, attrs: Vec<(String, String)>, self_closing: bool },
    Close(String),
    Text(String),
}

fn decode_entities(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        rest = &rest[i..];
        let Some(end) = rest.find(';') else {
            out.push_str(rest);
            return out;
        };
        let entity = &rest[1..end];
        let decoded = match entity {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            e if e.starts_with("#x") || e.starts_with("#X") => {
                u32::from_str_radix(&e[2..], 16).ok().and_then(char::from_u32)
            }
            e if e.starts_with('#') => e[1..].parse::<u32>().ok().and_then(char::from_u32),
            _ => None,
        };
        match decoded {
            Some(c) => {
                out.push(c);
                rest = &rest[end + 1..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

fn tokenize(xml: &str) -> Option<Vec<Token>> {
    let mut tokens = Vec::new();
    let mut rest = xml;
    while !rest.is_empty() {
        if let Some(after) = rest.strip_prefix("<?") {
            rest = &after[after.find("?>")? + 2..];
        } else if let Some(after) = rest.strip_prefix("<!--") {
            rest = &after[after.find("-->")? + 3..];
        } else if let Some(after) = rest.strip_prefix("<![CDATA[") {
            let end = after.find("]]>")?;
            tokens.push(Token::Text(after[..end].to_owned()));
            rest = &after[end + 3..];
        } else if let Some(after) = rest.strip_prefix("<!") {
            rest = &after[after.find('>')? + 1..];
        } else if let Some(after) = rest.strip_prefix("</") {
            let end = after.find('>')?;
            tokens.push(Token::Close(after[..end].trim().to_owned()));
            rest = &after[end + 1..];
        } else if let Some(after) = rest.strip_prefix('<') {
            // Find the end of the tag, honouring quoted attribute values.
            let mut quote: Option<char> = None;
            let mut end = None;
            for (i, c) in after.char_indices() {
                match quote {
                    Some(q) if c == q => quote = None,
                    Some(_) => {}
                    None if c == '"' || c == '\'' => quote = Some(c),
                    None if c == '>' => {
                        end = Some(i);
                        break;
                    }
                    None => {}
                }
            }
            let end = end?;
            let mut body = &after[..end];
            let self_closing = body.ends_with('/');
            if self_closing {
                body = &body[..body.len() - 1];
            }
            let body = body.trim();
            let name_end = body.find(|c: char| c.is_whitespace()).unwrap_or(body.len());
            let name = body[..name_end].to_owned();
            let mut attrs = Vec::new();
            let mut a = body[name_end..].trim_start();
            while !a.is_empty() {
                let eq = a.find('=')?;
                let key = a[..eq].trim().to_owned();
                let v = a[eq + 1..].trim_start();
                let q = v.chars().next()?;
                if q != '"' && q != '\'' {
                    return None;
                }
                let close = v[1..].find(q)? + 1;
                attrs.push((key, decode_entities(&v[1..close])));
                a = v[close + 1..].trim_start();
            }
            tokens.push(Token::Open { name, attrs, self_closing });
            rest = &after[end + 1..];
        } else {
            let end = rest.find('<').unwrap_or(rest.len());
            tokens.push(Token::Text(decode_entities(&rest[..end])));
            rest = &rest[end..];
        }
    }
    Some(tokens)
}

fn attr<'a>(attrs: &'a [(String, String)], key: &str) -> Option<&'a str> {
    attrs.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str())
}

/// Parse a SharedPreferences XML document. Returns `None` if it is malformed. Unknown elements
/// and unparsable values are skipped; `<null>` entries are omitted.
pub fn parse_shared_prefs(xml: &str) -> Option<BTreeMap<String, Value>> {
    let tokens = tokenize(xml)?;
    let mut map = BTreeMap::new();
    let mut it = tokens.into_iter().peekable();
    // Skip to <map>.
    loop {
        match it.next()? {
            Token::Open { name, self_closing, .. } if name == "map" => {
                if self_closing {
                    return Some(map);
                }
                break;
            }
            _ => {}
        }
    }
    while let Some(tok) = it.next() {
        match tok {
            Token::Close(n) if n == "map" => return Some(map),
            Token::Open { name, attrs, self_closing } => {
                let Some(key) = attr(&attrs, "name").map(str::to_owned) else {
                    if !self_closing {
                        skip_element(&mut it, &name);
                    }
                    continue;
                };
                let value = attr(&attrs, "value");
                let parsed = match name.as_str() {
                    "boolean" => value.and_then(|v| v.parse::<bool>().ok()).map(Value::Bool),
                    "int" => value.and_then(|v| v.trim().parse::<i32>().ok()).map(Value::Int),
                    "long" => value.and_then(|v| v.trim().parse::<i64>().ok()).map(Value::Long),
                    "float" => value.and_then(|v| v.trim().parse::<f32>().ok()).map(Value::Float),
                    "string" => {
                        if self_closing {
                            Some(Value::Str(String::new()))
                        } else {
                            Some(Value::Str(collect_text(&mut it, "string")))
                        }
                    }
                    "set" => {
                        let mut items = Vec::new();
                        if !self_closing {
                            loop {
                                match it.next() {
                                    Some(Token::Open { name, self_closing, .. }) if name == "string" => {
                                        items.push(if self_closing {
                                            String::new()
                                        } else {
                                            collect_text(&mut it, "string")
                                        });
                                    }
                                    Some(Token::Close(n)) if n == "set" => break,
                                    Some(_) => {}
                                    None => return None,
                                }
                            }
                        }
                        Some(Value::StrSet(items))
                    }
                    _ => {
                        if !self_closing {
                            skip_element(&mut it, &name);
                        }
                        None
                    }
                };
                if !self_closing && matches!(name.as_str(), "boolean" | "int" | "long" | "float") {
                    skip_element(&mut it, &name);
                }
                if let Some(v) = parsed {
                    map.insert(key, v);
                }
            }
            _ => {}
        }
    }
    None
}

fn collect_text(it: &mut impl Iterator<Item = Token>, element: &str) -> String {
    let mut text = String::new();
    for tok in it.by_ref() {
        match tok {
            Token::Text(t) => text.push_str(&t),
            Token::Close(n) if n == element => break,
            _ => {}
        }
    }
    text
}

fn skip_element(it: &mut impl Iterator<Item = Token>, element: &str) {
    let mut depth = 1usize;
    for tok in it.by_ref() {
        match tok {
            Token::Open { name, self_closing: false, .. } if name == element => depth += 1,
            Token::Close(n) if n == element => {
                depth -= 1;
                if depth == 0 {
                    return;
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_android_output() {
        let xml = r#"<?xml version='1.0' encoding='utf-8' standalone='yes' ?>
<map>
    <string name="auxio_music_locations2">content://com.android.externalstorage.documents/tree/primary%3AMusic</string>
    <int name="KEY_THEME2" value="2" />
    <boolean name="auxio_round_covers" value="false" />
    <float name="auxio_pre_amp_with" value="-1.5" />
    <long name="some_long" value="12345678901" />
    <string name="auxio_separators">;&amp;,</string>
    <string name="empty"></string>
    <null name="nothing" />
    <set name="a_set">
        <string>one</string>
        <string>two &lt;2&gt;</string>
    </set>
</map>
"#;
        let map = parse_shared_prefs(xml).unwrap();
        assert_eq!(map.get("KEY_THEME2"), Some(&Value::Int(2)));
        assert_eq!(map.get("auxio_round_covers"), Some(&Value::Bool(false)));
        assert_eq!(map.get("auxio_pre_amp_with"), Some(&Value::Float(-1.5)));
        assert_eq!(map.get("some_long"), Some(&Value::Long(12_345_678_901)));
        assert_eq!(map.get("auxio_separators"), Some(&Value::Str(";&,".into())));
        assert_eq!(map.get("empty"), Some(&Value::Str(String::new())));
        assert_eq!(map.get("nothing"), None);
        assert_eq!(map.get("a_set"), Some(&Value::StrSet(vec!["one".into(), "two <2>".into()])));
        assert_eq!(
            map.get("auxio_music_locations2"),
            Some(&Value::Str("content://com.android.externalstorage.documents/tree/primary%3AMusic".into()))
        );
        assert!(parse_shared_prefs("<map><int name=\"x\" value=\"1\"/>").is_none());
        assert_eq!(parse_shared_prefs("<map/>").unwrap().len(), 0);
    }
}
