//! Compiling XML files (layouts, drawables, `xml/`, the manifest) into Android's
//! binary XML, as `aapt2 compile` + `aapt2 link` do: attribute values are typed
//! from the attribute's format, attributes are sorted by resource ID (the
//! runtime's attribute lookup depends on it), and comments, whitespace and the
//! `tools:` namespace are dropped.

use std::collections::{BTreeSet, HashMap};

use anyhow::{bail, Context, Result};

use super::bin::*;
use super::value::{parse_for_attr, parse_for_format, Item, RefName, Resolve, FMT_ANY, TYPE_STRING};

pub const NS_ANDROID: &str = "http://schemas.android.com/apk/res/android";
pub const NS_RES_AUTO: &str = "http://schemas.android.com/apk/res-auto";
const NS_TOOLS: &str = "http://schemas.android.com/tools";
const NS_AAPT: &str = "http://schemas.android.com/aapt";
const NS_XML: &str = "http://www.w3.org/XML/1998/namespace";

#[derive(Clone, Debug)]
pub struct Attr {
    pub ns: Option<String>,
    pub name: String,
    pub value: String,
    /// A value fixed by the linker instead of parsed from `value`.
    pub typed: Option<Item>,
}

#[derive(Clone, Debug)]
pub struct Element {
    pub ns: Option<String>,
    pub name: String,
    pub line: u32,
    /// Namespaces declared on this element: (prefix, URI).
    pub ns_decls: Vec<(String, String)>,
    pub attrs: Vec<Attr>,
    pub children: Vec<Element>,
}

impl Element {
    pub fn attr(&self, ns: Option<&str>, name: &str) -> Option<&Attr> {
        self.attrs.iter().find(|a| a.ns.as_deref() == ns && a.name == name)
    }
    /// Sets an attribute's text, adding the attribute if needed.
    pub fn set_attr(&mut self, ns: Option<&str>, name: &str, value: &str, typed: Option<Item>) {
        match self.attrs.iter_mut().find(|a| a.ns.as_deref() == ns && a.name == name) {
            Some(a) => {
                a.value = value.to_string();
                a.typed = typed;
            }
            None => self.attrs.push(Attr { ns: ns.map(str::to_string), name: name.to_string(), value: value.to_string(), typed }),
        }
    }
}

fn dropped_ns(uri: &str) -> bool {
    uri == NS_TOOLS || uri == NS_AAPT || uri == NS_XML
}

/// Parses an XML file into an owned tree.
pub fn parse(text: &str, what: &str) -> Result<Element> {
    let doc = roxmltree::Document::parse(text).with_context(|| format!("parsing {what}"))?;
    convert(&doc, doc.root_element(), None, what)
}

fn convert(doc: &roxmltree::Document, n: roxmltree::Node, parent: Option<roxmltree::Node>, what: &str) -> Result<Element> {
    let line = doc.text_pos_at(n.range().start).row;
    // roxmltree lists every namespace in scope; keep the ones this element adds.
    let inherited: Vec<(Option<&str>, &str)> =
        parent.map(|p| p.namespaces().map(|ns| (ns.name(), ns.uri())).collect()).unwrap_or_default();
    let ns_decls = n
        .namespaces()
        .filter(|ns| !dropped_ns(ns.uri()) && !inherited.contains(&(ns.name(), ns.uri())))
        .map(|ns| (ns.name().unwrap_or("").to_string(), ns.uri().to_string()))
        .collect();
    let attrs = n
        .attributes()
        .filter(|a| !a.namespace().is_some_and(dropped_ns))
        .map(|a| Attr { ns: a.namespace().map(str::to_string), name: a.name().to_string(), value: a.value().to_string(), typed: None })
        .collect();
    let mut children = Vec::new();
    for c in n.children() {
        if c.is_element() {
            if c.tag_name().namespace().is_some_and(dropped_ns) {
                continue;
            }
            children.push(convert(doc, c, Some(n), what)?);
        } else if c.is_text() && !c.text().unwrap_or("").trim().is_empty() {
            bail!("{what}: text content inside <{}> is not supported", n.tag_name().name());
        }
    }
    Ok(Element {
        ns: n.tag_name().namespace().map(str::to_string),
        name: n.tag_name().name().to_string(),
        line,
        ns_decls,
        attrs,
        children,
    })
}

/// `@+id/<name>` declarations anywhere in the tree.
pub fn new_ids(e: &Element, out: &mut BTreeSet<String>) {
    for a in &e.attrs {
        if let Some(r) = super::value::parse_ref(&a.value)
            && r.create
            && r.ty == "id"
            && r.package.is_none()
        {
            out.insert(r.name.to_string());
        }
    }
    for c in &e.children {
        new_ids(c, out);
    }
}

/// An attribute ready to write.
struct Compiled {
    ns: Option<String>,
    name: String,
    id: Option<u32>,
    item: Item,
}

fn compile_attrs(e: &Element, r: &dyn Resolve, what: &str) -> Result<Vec<Compiled>> {
    let mut out = Vec::new();
    for a in &e.attrs {
        let package = match a.ns.as_deref() {
            Some(NS_ANDROID) => Some(Some("android")),
            Some(NS_RES_AUTO) => Some(None),
            _ => None,
        };
        let ctx = || format!("{what}: <{}> attribute {}=\"{}\"", e.name, a.name, a.value);
        let (id, item) = match package {
            Some(package) => {
                let id = r.resolve(&RefName { package, ty: "attr", name: &a.name, is_attr: false, create: false }).with_context(ctx)?;
                let item = match &a.typed {
                    Some(t) => t.clone(),
                    None => {
                        let def = r.attr_def(id).with_context(|| format!("{}: attribute has no definition", ctx()))?;
                        parse_for_attr(&a.value, &def, r).with_context(ctx)?
                    }
                };
                (Some(id), item)
            }
            None => {
                let item = match &a.typed {
                    Some(t) => t.clone(),
                    None => parse_for_format(&a.value, FMT_ANY, r)
                        .with_context(ctx)?
                        .unwrap_or_else(|| Item::Str(a.value.clone())),
                };
                (None, item)
            }
        };
        out.push(Compiled { ns: a.ns.clone(), name: a.name.clone(), id, item });
    }
    // Attributes with IDs first, by ID; then by namespace and name.
    out.sort_by(|x, y| match (x.id, y.id) {
        (Some(a), Some(b)) => a.cmp(&b),
        (Some(_), None) => std::cmp::Ordering::Less,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (None, None) => (&x.ns, &x.name).cmp(&(&y.ns, &y.name)),
    });
    Ok(out)
}

/// The tree with every attribute compiled, in writing order.
struct Node<'a> {
    e: &'a Element,
    attrs: Vec<Compiled>,
    children: Vec<Node<'a>>,
}

fn compile_tree<'a>(e: &'a Element, r: &dyn Resolve, what: &str) -> Result<Node<'a>> {
    let attrs = compile_attrs(e, r, what)?;
    let children = e.children.iter().map(|c| compile_tree(c, r, what)).collect::<Result<_>>()?;
    Ok(Node { e, attrs, children })
}

/// Writes the binary XML for `root`. The manifest uses a UTF-16 string pool
/// (as aapt2 writes it); other files use UTF-8.
pub fn compile(root: &Element, r: &dyn Resolve, utf16: bool, what: &str) -> Result<Vec<u8>> {
    let tree = compile_tree(root, r, what)?;

    // String pool: attribute names that carry an ID first, sorted by ID and
    // matched by the resource map; then every other string, sorted.
    let mut with_id: Vec<(u32, String)> = Vec::new();
    let mut plain: BTreeSet<String> = BTreeSet::new();
    fn gather(n: &Node, with_id: &mut Vec<(u32, String)>, plain: &mut BTreeSet<String>) {
        for (p, u) in &n.e.ns_decls {
            plain.insert(p.clone());
            plain.insert(u.clone());
        }
        if let Some(ns) = &n.e.ns {
            plain.insert(ns.clone());
        }
        plain.insert(n.e.name.clone());
        for a in &n.attrs {
            match a.id {
                Some(id) => with_id.push((id, a.name.clone())),
                None => {
                    plain.insert(a.name.clone());
                }
            }
            if let Some(ns) = &a.ns {
                plain.insert(ns.clone());
            }
            if let Item::Str(s) = &a.item {
                plain.insert(s.clone());
            }
        }
        for c in &n.children {
            gather(c, with_id, plain);
        }
    }
    gather(&tree, &mut with_id, &mut plain);
    with_id.sort();
    with_id.dedup();
    let mut pool = StringPool::new();
    let mut id_index: HashMap<u32, u32> = HashMap::new();
    for (id, name) in &with_id {
        id_index.insert(*id, pool.push(name));
    }
    let mut plain_index: HashMap<String, u32> = HashMap::new();
    for s in &plain {
        plain_index.insert(s.clone(), pool.push(s));
    }
    let idx = |s: &str| plain_index[s];

    let mut out = Buf::new();
    let start = out.begin_chunk(RES_XML_TYPE, 8);
    pool.write(&mut out, !utf16);
    let map = out.begin_chunk(RES_XML_RESOURCE_MAP_TYPE, 8);
    for (id, _) in &with_id {
        out.u32(*id);
    }
    out.end_chunk(map);

    fn node_header(out: &mut Buf, ty: u16, line: u32) -> usize {
        let at = out.begin_chunk(ty, 16);
        out.u32(line);
        out.u32(NO_INDEX); // comment
        at
    }
    fn write(n: &Node, out: &mut Buf, idx: &dyn Fn(&str) -> u32, id_index: &HashMap<u32, u32>) {
        let line = n.e.line;
        for (p, u) in &n.e.ns_decls {
            let at = node_header(out, RES_XML_START_NAMESPACE_TYPE, line);
            out.u32(idx(p));
            out.u32(idx(u));
            out.end_chunk(at);
        }
        let ns = n.e.ns.as_deref().map(idx).unwrap_or(NO_INDEX);
        let at = node_header(out, RES_XML_START_ELEMENT_TYPE, line);
        out.u32(ns);
        out.u32(idx(&n.e.name));
        out.u16(20); // attributeStart
        out.u16(20); // attributeSize
        out.u16(n.attrs.len() as u16);
        let position = |pred: &dyn Fn(&Compiled) -> bool| n.attrs.iter().position(pred).map(|p| p as u16 + 1).unwrap_or(0);
        out.u16(position(&|a| a.ns.as_deref() == Some(NS_ANDROID) && a.name == "id"));
        out.u16(position(&|a| a.ns.is_none() && a.name == "class"));
        out.u16(position(&|a| a.ns.is_none() && a.name == "style"));
        for a in &n.attrs {
            out.u32(a.ns.as_deref().map(idx).unwrap_or(NO_INDEX));
            out.u32(match a.id {
                Some(id) => id_index[&id],
                None => idx(&a.name),
            });
            let (raw, ty, data) = match &a.item {
                Item::Str(s) => (idx(s), TYPE_STRING, idx(s)),
                Item::Prim(t, d) => (NO_INDEX, *t, *d),
            };
            out.u32(raw);
            out.u16(8);
            out.u8(0);
            out.u8(ty);
            out.u32(data);
        }
        out.end_chunk(at);
        for c in &n.children {
            write(c, out, idx, id_index);
        }
        let at = node_header(out, RES_XML_END_ELEMENT_TYPE, line);
        out.u32(ns);
        out.u32(idx(&n.e.name));
        out.end_chunk(at);
        for (p, u) in n.e.ns_decls.iter().rev() {
            let at = node_header(out, RES_XML_END_NAMESPACE_TYPE, line);
            out.u32(idx(p));
            out.u32(idx(u));
            out.end_chunk(at);
        }
    }
    write(&tree, &mut out, &idx, &id_index);
    out.end_chunk(start);
    Ok(out.0)
}
