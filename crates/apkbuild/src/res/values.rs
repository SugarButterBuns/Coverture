//! Reading `res/values*/*.xml`. Values stay as text here: they can be typed
//! only once every resource has its ID.

use anyhow::{bail, Context, Result};

use super::value::*;

/// A value from a values file, not yet resolved.
#[derive(Clone, Debug)]
pub enum Pending {
    /// A `<string>`: the text as written (to spot references) and flattened.
    Str { raw: String, text: String },
    /// A `<color>`, `<dimen>`, `<bool>` or `<integer>`: text and accepted formats.
    Typed { text: String, format: u32 },
    Attr(u32),
    Style { parent: Option<String>, items: Vec<(String, String)> },
}

fn format_mask(spec: &str) -> Result<u32> {
    let mut m = 0;
    for f in spec.split('|') {
        m |= match f.trim() {
            "reference" => FMT_REFERENCE,
            "string" => FMT_STRING,
            "integer" => FMT_INTEGER,
            "boolean" => FMT_BOOLEAN,
            "color" => FMT_COLOR,
            "float" => FMT_FLOAT,
            "dimension" => FMT_DIMENSION,
            "fraction" => FMT_FRACTION,
            other => bail!("unsupported attr format `{other}`"),
        };
    }
    Ok(m)
}

/// All text inside an element, which must not contain other elements.
fn text_of(n: roxmltree::Node, what: &str) -> Result<String> {
    if let Some(c) = n.children().find(|c| c.is_element()) {
        bail!("{what}: <{}> inside <{}> is not supported", c.tag_name().name(), n.tag_name().name());
    }
    Ok(n.children().filter(|c| c.is_text()).filter_map(|c| c.text()).collect())
}

/// `(type, name, value)` for every resource in one values file.
pub fn parse(text: &str, what: &str) -> Result<Vec<(&'static str, String, Pending)>> {
    let doc = roxmltree::Document::parse(text).with_context(|| format!("parsing {what}"))?;
    let root = doc.root_element();
    if root.tag_name().name() != "resources" {
        bail!("{what}: root element is not <resources>");
    }
    let mut out = Vec::new();
    for n in root.children().filter(|c| c.is_element()) {
        let tag = n.tag_name().name();
        if tag == "eat-comment" {
            continue;
        }
        let name = n.attribute("name").with_context(|| format!("{what}: <{tag}> without a name"))?.to_string();
        let ctx = || format!("{what}: <{tag} name=\"{name}\">");
        let typed = |format: u32| -> Result<Pending> { Ok(Pending::Typed { text: flatten_text(&text_of(n, what)?)?, format }) };
        let (ty, val) = match tag {
            "string" => {
                let raw = text_of(n, what)?;
                let text = flatten_text(&raw).with_context(ctx)?;
                ("string", Pending::Str { raw, text })
            }
            "color" => ("color", typed(FMT_COLOR)?),
            "dimen" => ("dimen", typed(FMT_DIMENSION | FMT_FLOAT | FMT_FRACTION)?),
            "bool" => ("bool", typed(FMT_BOOLEAN)?),
            "integer" => ("integer", typed(FMT_INTEGER)?),
            "attr" => {
                if n.children().any(|c| c.is_element()) {
                    bail!("{}: enum/flag attributes are not supported", ctx());
                }
                let format = format_mask(n.attribute("format").unwrap_or("reference|string|integer|boolean|color|float|dimension|fraction"))
                    .with_context(ctx)?;
                ("attr", Pending::Attr(format))
            }
            "style" => {
                let mut items = Vec::new();
                for item in n.children().filter(|c| c.is_element()) {
                    if item.tag_name().name() != "item" {
                        bail!("{}: unexpected <{}>", ctx(), item.tag_name().name());
                    }
                    let attr = item.attribute("name").with_context(|| format!("{}: <item> without a name", ctx()))?;
                    items.push((attr.to_string(), flatten_text(&text_of(item, what)?).with_context(ctx)?));
                }
                ("style", Pending::Style { parent: n.attribute("parent").map(str::to_string), items })
            }
            other => bail!("{what}: <{other}> resources are not supported"),
        };
        out.push((ty, name, val));
    }
    Ok(out)
}
