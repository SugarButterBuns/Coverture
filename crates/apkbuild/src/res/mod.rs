//! Android resource compiler in Rust: what `aapt2 compile` + `aapt2 link` did
//! for Coverture. It reads `android/res` (plus an overlay for debug builds) and
//! the manifest, and produces the binary manifest, `resources.arsc` and the
//! compiled files under `res/`, resolving `@android:` references and attribute
//! formats from the platform's `android.jar`.
//!
//! It covers the resource kinds Coverture uses (strings, colors, dimensions,
//! booleans, integers, attrs, styles, ids, XML and image files; locale, night,
//! density, layout direction, orientation and version qualifiers) and rejects
//! anything else, so a new kind of resource fails the build instead of being
//! dropped.

mod bin;
mod config;
mod framework;
mod table;
mod value;
mod values;
mod xml;

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;

use anyhow::{bail, ensure, Context, Result};

pub use framework::Framework;

use config::Config;
use table::Val;
use value::{AttrDef, Item, RefName, Resolve};
use values::Pending;
use xml::{Element, NS_ANDROID};

const PACKAGE_ID: u8 = 0x7f;

/// What the linker writes into the manifest.
pub struct Options<'a> {
    /// The application ID: the manifest package and the resource table's package.
    pub package: &'a str,
    pub version_code: u32,
    pub version_name: &'a str,
    pub min_sdk: u16,
    pub target_sdk: u32,
    /// Adds `android:debuggable="true"`.
    pub debug: bool,
}

/// A resource file: where it goes in the APK and what it holds.
enum FileData {
    Xml(Element),
    Copy(Vec<u8>),
}

enum Def {
    Value(Pending),
    File { path: String, data: FileData },
    Id,
}

struct Defined {
    def: Def,
    /// The version qualifier before collapsing (the higher one wins a collision).
    sdk: u16,
    origin: String,
}

/// type → name → config → definition
type Defs = BTreeMap<String, BTreeMap<String, BTreeMap<Config, Defined>>>;

fn insert(defs: &mut Defs, ty: &str, name: &str, config: Config, d: Defined, overlay: bool, min_sdk: u16) -> Result<()> {
    // Versions the minimum SDK already guarantees are dropped (aapt2's VersionCollapser).
    let key = if config.sdk <= min_sdk { Config { sdk: 0, ..config } } else { config };
    let slot = defs.entry(ty.to_string()).or_default().entry(name.to_string()).or_default();
    match slot.get(&key) {
        Some(old) if !overlay && old.sdk == d.sdk => {
            bail!("{ty}/{name} ({}) is defined twice: {} and {}", key.qualifiers(), old.origin, d.origin)
        }
        Some(old) if !overlay && old.sdk > d.sdk => {}
        _ => {
            slot.insert(key, d);
        }
    }
    Ok(())
}

fn load_dir(dir: &Path, defs: &mut Defs, overlay: bool, min_sdk: u16) -> Result<()> {
    let mut subdirs: Vec<_> = std::fs::read_dir(dir).with_context(|| format!("reading {}", dir.display()))?.flatten().collect();
    subdirs.sort_by_key(|e| e.file_name());
    for sub in subdirs {
        if !sub.file_type()?.is_dir() {
            continue;
        }
        let dir_name = sub.file_name().to_string_lossy().into_owned();
        let (ty, qualifiers) = dir_name.split_once('-').unwrap_or((&dir_name, ""));
        let config = Config::parse(qualifiers).with_context(|| format!("resource directory {dir_name}"))?.with_compat_version();
        let mut files: Vec<_> = std::fs::read_dir(sub.path())?.flatten().collect();
        files.sort_by_key(|e| e.file_name());
        for f in files {
            let file_name = f.file_name().to_string_lossy().into_owned();
            let origin = format!("{dir_name}/{file_name}");
            let path = f.path();
            if ty == "values" {
                if !file_name.ends_with(".xml") {
                    continue;
                }
                let text = std::fs::read_to_string(&path).with_context(|| format!("reading {}", path.display()))?;
                for (rty, name, val) in values::parse(&text, &origin)? {
                    insert(defs, rty, &name, config, Defined { def: Def::Value(val), sdk: config.sdk, origin: origin.clone() }, overlay, min_sdk)?;
                }
                continue;
            }
            ensure!(
                matches!(ty, "drawable" | "layout" | "mipmap" | "xml" | "color" | "anim" | "animator" | "font" | "raw"),
                "unsupported resource directory {dir_name}"
            );
            let name = file_name.split('.').next().unwrap_or(&file_name).to_string();
            let apk_dir = match config.qualifiers().as_str() {
                "" => ty.to_string(),
                q => format!("{ty}-{q}"),
            };
            let apk_path = format!("res/{apk_dir}/{file_name}");
            let data = if file_name.ends_with(".xml") && ty != "raw" {
                let text = std::fs::read_to_string(&path).with_context(|| format!("reading {}", path.display()))?;
                FileData::Xml(xml::parse(&text, &origin)?)
            } else {
                FileData::Copy(std::fs::read(&path).with_context(|| format!("reading {}", path.display()))?)
            };
            insert(defs, ty, &name, config, Defined { def: Def::File { path: apk_path, data }, sdk: config.sdk, origin }, overlay, min_sdk)?;
        }
    }
    Ok(())
}

struct Resolver<'a> {
    fw: &'a Framework,
    package: &'a str,
    ids: HashMap<(String, String), u32>,
    attrs: HashMap<u32, AttrDef>,
}

impl Resolve for Resolver<'_> {
    fn resolve(&self, r: &RefName<'_>) -> Result<u32> {
        let (ty, name) = (r.ty, r.name);
        match r.package {
            Some("android") => self.fw.id(ty, name).with_context(|| format!("@android:{ty}/{name} is not a public platform resource")),
            Some(p) if p != self.package => bail!("unknown package `{p}` in a reference to {ty}/{name}"),
            _ => self.ids.get(&(ty.to_string(), name.to_string())).copied().with_context(|| format!("resource {ty}/{name} not found")),
        }
    }
    fn attr_def(&self, id: u32) -> Option<AttrDef> {
        if id >> 24 == PACKAGE_ID as u32 { self.attrs.get(&id).cloned() } else { self.fw.attr(id).cloned() }
    }
}

impl Resolver<'_> {
    /// A style parent: `Name`, `@style/Name`, `android:Name`, `@android:style/Name`.
    fn style(&self, s: &str) -> Result<u32> {
        let s = s.trim().trim_start_matches('@');
        let (package, rest) = match s.split_once(':') {
            Some((p, r)) => (Some(p), r),
            None => (None, s),
        };
        let name = rest.strip_prefix("style/").unwrap_or(rest);
        self.resolve(&RefName { package, ty: "style", name, is_attr: false, create: false })
    }
    /// A style item's attribute: `name` (ours) or `android:name`.
    fn item_attr(&self, s: &str) -> Result<u32> {
        let (package, name) = match s.split_once(':') {
            Some((p, n)) => (Some(p), n),
            None => (None, s),
        };
        self.resolve(&RefName { package, ty: "attr", name, is_attr: false, create: false })
    }
}

/// Links the resources and manifest. Returns the APK entries: the binary
/// `AndroidManifest.xml`, `resources.arsc` and the files under `res/`.
pub fn link(res_dirs: &[&Path], manifest: &str, fw: &Framework, o: &Options) -> Result<Vec<(String, Vec<u8>)>> {
    let mut defs = Defs::new();
    for (i, dir) in res_dirs.iter().enumerate() {
        load_dir(dir, &mut defs, i > 0, o.min_sdk)?;
    }
    // `@+id/` in XML files declares ids.
    let mut new_ids = BTreeSet::new();
    for names in defs.values() {
        for configs in names.values() {
            for d in configs.values() {
                if let Def::File { data: FileData::Xml(e), .. } = &d.def {
                    xml::new_ids(e, &mut new_ids);
                }
            }
        }
    }
    for id in new_ids {
        let slot = defs.entry("id".into()).or_default().entry(id).or_default();
        slot.entry(Config::default()).or_insert(Defined { def: Def::Id, sdk: 0, origin: "@+id".into() });
    }

    // IDs: types in name order (as aapt2's type enum), entries by name.
    let mut r = Resolver { fw, package: o.package, ids: HashMap::new(), attrs: HashMap::new() };
    for (ti, (ty, names)) in defs.iter().enumerate() {
        for (ei, (name, configs)) in names.iter().enumerate() {
            let id = (PACKAGE_ID as u32) << 24 | ((ti as u32 + 1) << 16) | ei as u32;
            r.ids.insert((ty.clone(), name.clone()), id);
            if let Some(Defined { def: Def::Value(Pending::Attr(format)), .. }) = configs.get(&Config::default()) {
                r.attrs.insert(id, AttrDef { format: *format, symbols: Vec::new() });
            }
        }
    }

    let mut files: Vec<(String, Vec<u8>)> = Vec::new();
    let mut types = Vec::new();
    for (ty, names) in &defs {
        let mut entries = Vec::new();
        for (name, configs) in names {
            let mut values = BTreeMap::new();
            for (config, d) in configs {
                let ctx = || format!("{ty}/{name} ({}) from {}", config.qualifiers(), d.origin);
                let v = match &d.def {
                    Def::Id => Val::Id,
                    Def::File { path, data } => {
                        let bytes = match data {
                            FileData::Xml(e) => xml::compile(e, &r, false, &d.origin)?,
                            FileData::Copy(b) => b.clone(),
                        };
                        files.push((path.clone(), bytes));
                        Val::File(path.clone())
                    }
                    Def::Value(Pending::Attr(format)) => Val::Attr(*format),
                    Def::Value(Pending::Str { raw, text }) => {
                        let reference = if raw.trim_start().starts_with(['@', '?']) { value::try_reference(raw, &r).with_context(ctx)? } else { None };
                        Val::Item(reference.unwrap_or_else(|| Item::Str(text.clone())))
                    }
                    Def::Value(Pending::Typed { text, format }) => Val::Item(
                        value::parse_for_format(text, *format, &r)
                            .with_context(ctx)?
                            .with_context(|| format!("{}: `{text}` is not a valid {ty}", ctx()))?,
                    ),
                    Def::Value(Pending::Style { parent, items }) => {
                        let parent = match parent.as_deref() {
                            Some("") => 0,
                            Some(p) => r.style(p).with_context(ctx)?,
                            // No parent: the dotted prefix, if it is one of ours.
                            None => name.rsplit_once('.').and_then(|(p, _)| r.ids.get(&("style".into(), p.into())).copied()).unwrap_or(0),
                        };
                        let mut out = Vec::new();
                        for (attr, text) in items {
                            let id = r.item_attr(attr).with_context(ctx)?;
                            let def = r.attr_def(id).with_context(|| format!("{}: {attr} has no definition", ctx()))?;
                            let item = value::parse_for_attr(text, &def, &r).with_context(|| format!("{}: item {attr}", ctx()))?;
                            out.push((id, item));
                        }
                        out.sort_by_key(|(id, _)| *id);
                        if let Some(w) = out.windows(2).find(|w| w[0].0 == w[1].0) {
                            bail!("{}: attribute 0x{:08x} set twice", ctx(), w[0].0);
                        }
                        Val::Style { parent, items: out }
                    }
                };
                values.insert(*config, v);
            }
            entries.push(table::Entry { name: name.clone(), values });
        }
        types.push(table::Type { name: ty.clone(), entries });
    }
    let arsc = table::write(PACKAGE_ID, o.package, &types);

    let mut m = xml::parse(manifest, "AndroidManifest.xml")?;
    fix_manifest(&mut m, fw, o)?;
    let manifest = xml::compile(&m, &r, true, "AndroidManifest.xml")?;

    let mut out = vec![("AndroidManifest.xml".to_string(), manifest), ("resources.arsc".to_string(), arsc)];
    files.sort_by(|a, b| a.0.cmp(&b.0));
    out.extend(files);
    Ok(out)
}

/// What `aapt2 link`'s manifest fixer adds: version, platform version,
/// `<uses-sdk>`, `debuggable`, and the renamed package.
fn fix_manifest(m: &mut Element, fw: &Framework, o: &Options) -> Result<()> {
    ensure!(m.name == "manifest" && m.ns.is_none(), "AndroidManifest.xml: root element is not <manifest>");
    let android = Some(NS_ANDROID);
    let original = m.attr(None, "package").context("AndroidManifest.xml: no package")?.value.clone();
    if original != o.package {
        // Relative class names would have to be qualified with the original package.
        fn relative(e: &Element) -> bool {
            e.attrs.iter().any(|a| a.ns.as_deref() == Some(NS_ANDROID) && a.name == "name" && a.value.starts_with('.'))
                || e.children.iter().any(relative)
        }
        ensure!(!relative(m), "AndroidManifest.xml: relative class names are not supported with a renamed package");
        m.set_attr(None, "package", o.package, None);
    }
    if m.attr(android, "versionCode").is_none() {
        m.set_attr(android, "versionCode", &o.version_code.to_string(), None);
    }
    if m.attr(android, "versionName").is_none() {
        m.set_attr(android, "versionName", o.version_name, None);
    }
    let code = fw.version_code.to_string();
    m.set_attr(android, "compileSdkVersion", &code, None);
    m.set_attr(android, "compileSdkVersionCodename", &fw.version_name, None);
    m.set_attr(None, "platformBuildVersionCode", &code, None);
    m.set_attr(None, "platformBuildVersionName", &fw.version_name, None);
    ensure!(!m.children.iter().any(|c| c.name == "uses-sdk"), "AndroidManifest.xml: <uses-sdk> is set by the build");
    let mut uses_sdk = Element { ns: None, name: "uses-sdk".into(), line: 0, ns_decls: Vec::new(), attrs: Vec::new(), children: Vec::new() };
    uses_sdk.set_attr(android, "minSdkVersion", &o.min_sdk.to_string(), None);
    uses_sdk.set_attr(android, "targetSdkVersion", &o.target_sdk.to_string(), None);
    m.children.insert(0, uses_sdk);
    if o.debug {
        let app = m.children.iter_mut().find(|c| c.name == "application").context("AndroidManifest.xml: no <application>")?;
        app.set_attr(android, "debuggable", "true", None);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn string_pools_round_trip() {
        let long = "x".repeat(300);
        for utf8 in [true, false] {
            let mut p = bin::StringPool::new();
            for s in ["", "Coverture", "Lädt…", "警告：请小心", &long] {
                p.add(s);
            }
            let mut b = bin::Buf::new();
            p.write(&mut b, utf8);
            assert_eq!(b.len() % 4, 0);
            assert_eq!(bin::read_pool(&b.0).unwrap(), ["", "Coverture", "Lädt…", "警告：请小心", long.as_str()]);
        }
    }

    /// Links Coverture's own resources against the installed platform (skipped
    /// without an SDK). The output was checked byte for byte against aapt2's.
    #[test]
    fn links_the_app_resources() {
        let Some(jar) = crate::sdk::sdk_root()
            .ok()
            .map(|r| r.join("platforms").join(format!("android-{}", crate::sdk::COMPILE_SDK)).join("android.jar"))
            .filter(|j| j.is_file())
        else {
            eprintln!("no android.jar: skipped");
            return;
        };
        let fw = Framework::load(&std::fs::read(jar).unwrap()).unwrap();
        // Attributes added in API 33/35 are listed twice; the final ID must win.
        assert_eq!(fw.id("attr", "enableOnBackInvokedCallback"), Some(0x0101_066c));
        assert!(fw.attr(fw.id("attr", "layout_width").unwrap()).unwrap().symbols.iter().any(|(n, v)| n == "match_parent" && *v == u32::MAX));

        let android = crate::build::workspace_root().join("android");
        let manifest = std::fs::read_to_string(android.join("AndroidManifest.xml")).unwrap().replace("${applicationId}", "io.example");
        let o = Options { package: "io.example", version_code: 7, version_name: "7.0", min_sdk: 24, target_sdk: 36, debug: true };
        let out = link(&[&android.join("res")], &manifest, &fw, &o).unwrap();
        let names: Vec<&str> = out.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(&names[..2], ["AndroidManifest.xml", "resources.arsc"]);
        assert!(names.contains(&"res/layout/widget_default.xml"));
        assert!(names.contains(&"res/drawable-hdpi-v4/ic_song_bitmap_24.png"));
        let m = &out[0].1;
        let has = |needle: &[u8]| m.windows(needle.len()).any(|w| w == needle);
        assert!(has(&0x0101_066cu32.to_le_bytes()), "manifest uses the final enableOnBackInvokedCallback ID");
        assert!(has(&0x0101_000fu32.to_le_bytes()), "debug manifest has android:debuggable");
    }
}
