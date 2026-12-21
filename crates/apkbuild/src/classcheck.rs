//! Checks the stub specs against the SDK's `android.jar`: superclasses and
//! interfaces exist (and are extendable/implementable), super constructors
//! exist, every declared method really overrides/implements a framework
//! method (a typo in a descriptor would otherwise silently create a method
//! the framework never calls), `SuperThenNative` targets a concrete super
//! method, and no abstract method is left unimplemented.
//!
//! Reads Java class files directly (constant pool, access flags, methods).

use std::collections::{HashMap, HashSet};

use anyhow::{bail, Context, Result};
use dexgen::{ClassSpec, MethodKind};

use crate::zip;

const ACC_PUBLIC: u16 = 0x1;
const ACC_PRIVATE: u16 = 0x2;
const ACC_PROTECTED: u16 = 0x4;
const ACC_STATIC: u16 = 0x8;
const ACC_FINAL: u16 = 0x10;
const ACC_INTERFACE: u16 = 0x200;
const ACC_ABSTRACT: u16 = 0x400;

#[derive(Debug, Clone)]
pub struct ClassFile {
    pub name: String,
    pub access: u16,
    pub superclass: Option<String>,
    pub interfaces: Vec<String>,
    /// `(name, descriptor, access)`.
    pub methods: Vec<(String, String, u16)>,
}

pub fn parse_class(d: &[u8]) -> Result<ClassFile> {
    let mut p = 0usize;
    let u8_ = |p: &mut usize| -> Result<u8> {
        let v = *d.get(*p).context("class: truncated")?;
        *p += 1;
        Ok(v)
    };
    let u16_ = |p: &mut usize| -> Result<u16> { Ok((u8_(p)? as u16) << 8 | u8_(p)? as u16) };
    let u32_ = |p: &mut usize| -> Result<u32> { Ok((u16_(p)? as u32) << 16 | u16_(p)? as u32) };
    if u32_(&mut p)? != 0xcafe_babe {
        bail!("class: bad magic");
    }
    p += 4; // minor, major
    let n = u16_(&mut p)? as usize;
    let mut utf8: Vec<Option<String>> = vec![None; n];
    let mut class_name_idx: Vec<u16> = vec![0; n];
    let mut i = 1;
    while i < n {
        let tag = u8_(&mut p)?;
        match tag {
            1 => {
                let len = u16_(&mut p)? as usize;
                let bytes = d.get(p..p + len).context("class: truncated utf8")?;
                utf8[i] = Some(String::from_utf8_lossy(bytes).into_owned());
                p += len;
            }
            7 => class_name_idx[i] = u16_(&mut p)?,
            8 | 16 | 19 | 20 => p += 2,
            15 => p += 3,
            3 | 4 | 9 | 10 | 11 | 12 | 17 | 18 => p += 4,
            5 | 6 => {
                p += 8;
                i += 1;
            }
            t => bail!("class: unknown constant tag {t}"),
        }
        i += 1;
    }
    let s = |idx: u16| -> Result<String> { utf8.get(idx as usize).cloned().flatten().context("class: bad utf8 index") };
    let class = |idx: u16| -> Result<String> { s(*class_name_idx.get(idx as usize).context("class: bad class index")?) };
    let access = u16_(&mut p)?;
    let name = class(u16_(&mut p)?)?;
    let super_idx = u16_(&mut p)?;
    let superclass = if super_idx == 0 { None } else { Some(class(super_idx)?) };
    let n_if = u16_(&mut p)?;
    let mut interfaces = Vec::new();
    for _ in 0..n_if {
        interfaces.push(class(u16_(&mut p)?)?);
    }
    let skip_members = |p: &mut usize, collect: bool| -> Result<Vec<(String, String, u16)>> {
        let count = u16_(p)?;
        let mut out = Vec::new();
        for _ in 0..count {
            let acc = u16_(p)?;
            let name = u16_(p)?;
            let desc = u16_(p)?;
            let attrs = u16_(p)?;
            for _ in 0..attrs {
                *p += 2;
                let len = u32_(p)? as usize;
                *p += len;
            }
            if collect {
                out.push((s(name)?, s(desc)?, acc));
            }
        }
        Ok(out)
    };
    skip_members(&mut p, false)?;
    let methods = skip_members(&mut p, true)?;
    Ok(ClassFile { name, access, superclass, interfaces, methods })
}

/// Lazily loads classes from a jar.
pub struct Jar {
    data: Vec<u8>,
    index: HashMap<String, zip::EntryLocation>,
    cache: HashMap<String, Option<ClassFile>>,
}

impl Jar {
    pub fn open(path: &std::path::Path) -> Result<Jar> {
        let data = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
        let index = zip::list(&data)?.into_iter().map(|e| (e.name.clone(), e)).collect();
        Ok(Jar { data, index, cache: HashMap::new() })
    }

    /// Loads `a/b/C` (internal name).
    pub fn class(&mut self, internal: &str) -> Result<Option<ClassFile>> {
        if let Some(c) = self.cache.get(internal) {
            return Ok(c.clone());
        }
        let parsed = match self.index.get(&format!("{internal}.class")) {
            None => None,
            Some(loc) => {
                let start = loc.data_offset as usize;
                let raw = &self.data[start..start + loc.compressed_size as usize];
                let bytes = if loc.method == 8 {
                    miniz_oxide::inflate::decompress_to_vec(raw).map_err(|e| anyhow::anyhow!("inflate: {e:?}"))?
                } else {
                    raw.to_vec()
                };
                Some(parse_class(&bytes)?)
            }
        };
        self.cache.insert(internal.to_string(), parsed.clone());
        Ok(parsed)
    }

    /// The class and its superclasses, most derived first.
    fn chain(&mut self, internal: &str) -> Result<Vec<ClassFile>> {
        let mut out = Vec::new();
        let mut next = Some(internal.to_string());
        while let Some(n) = next {
            let c = self.class(&n)?.with_context(|| format!("{n} not found in android.jar"))?;
            next = c.superclass.clone();
            out.push(c);
        }
        Ok(out)
    }

    /// All interfaces implemented by `roots` (transitively).
    fn all_interfaces(&mut self, roots: &[String]) -> Result<Vec<ClassFile>> {
        let mut seen = HashSet::new();
        let mut stack: Vec<String> = roots.to_vec();
        let mut out = Vec::new();
        while let Some(n) = stack.pop() {
            if !seen.insert(n.clone()) {
                continue;
            }
            let c = self.class(&n)?.with_context(|| format!("{n} not found in android.jar"))?;
            stack.extend(c.interfaces.iter().cloned());
            out.push(c);
        }
        Ok(out)
    }
}

fn internal(java: &str) -> String {
    java.replace('.', "/")
}

/// Checks `specs`; returns a list of problems (empty = all good).
pub fn check(jar: &mut Jar, specs: &[ClassSpec]) -> Result<Vec<String>> {
    let mut problems = Vec::new();
    let ours: HashSet<String> = specs.iter().map(|s| internal(&s.name)).collect();
    for spec in specs {
        let cls = &spec.name;
        let sup = internal(&spec.superclass);
        if ours.contains(&sup) {
            problems.push(format!("{cls}: extending another generated class is not checked"));
            continue;
        }
        let chain = match jar.chain(&sup) {
            Ok(c) => c,
            Err(e) => {
                problems.push(format!("{cls}: {e}"));
                continue;
            }
        };
        let direct_super = &chain[0];
        if direct_super.access & ACC_FINAL != 0 {
            problems.push(format!("{cls}: superclass {sup} is final"));
        }
        if direct_super.access & ACC_INTERFACE != 0 {
            problems.push(format!("{cls}: superclass {sup} is an interface"));
        }
        for i in &spec.interfaces {
            match jar.class(&internal(i))? {
                None => problems.push(format!("{cls}: interface {i} not found")),
                Some(c) if c.access & ACC_INTERFACE == 0 => problems.push(format!("{cls}: {i} is not an interface")),
                _ => {}
            }
        }
        // Super constructors.
        for ctor in &spec.constructors {
            let desc = dexgen::types::method_descriptor(&ctor.super_params, "void");
            let ok = direct_super
                .methods
                .iter()
                .any(|(n, d, a)| n == "<init>" && *d == desc && a & (ACC_PUBLIC | ACC_PROTECTED) != 0);
            if !ok {
                problems.push(format!("{cls}: {sup} has no accessible constructor {desc}"));
            }
        }
        let mut iface_roots: Vec<String> = spec.interfaces.iter().map(|i| internal(i)).collect();
        for c in &chain {
            iface_roots.extend(c.interfaces.iter().cloned());
        }
        let ifaces = match jar.all_interfaces(&iface_roots) {
            Ok(i) => i,
            Err(e) => {
                problems.push(format!("{cls}: {e}"));
                continue;
            }
        };
        // Overrides.
        let mut defined: HashSet<(String, String)> = HashSet::new();
        for m in &spec.methods {
            let desc = m.descriptor();
            defined.insert((m.name.clone(), desc.clone()));
            let is_static = m.access & dexgen::access::STATIC != 0;
            let in_chain = chain.iter().find_map(|c| {
                c.methods.iter().find(|(n, d, a)| *n == m.name && *d == desc && a & ACC_PRIVATE == 0).map(|x| (c, x))
            });
            let in_iface = ifaces.iter().any(|c| c.methods.iter().any(|(n, d, _)| *n == m.name && *d == desc));
            match in_chain {
                Some((c, (_, _, a))) => {
                    if a & ACC_FINAL != 0 {
                        problems.push(format!("{cls}.{}{desc}: overrides final {}", m.name, c.name));
                    }
                    if (a & ACC_STATIC != 0) != is_static {
                        problems.push(format!("{cls}.{}{desc}: static-ness differs from {}", m.name, c.name));
                    }
                    if matches!(m.kind, MethodKind::SuperThenNative { .. }) && a & ACC_ABSTRACT != 0 {
                        problems.push(format!("{cls}.{}{desc}: super method in {} is abstract", m.name, c.name));
                    }
                }
                None if in_iface => {
                    if matches!(m.kind, MethodKind::SuperThenNative { .. }) {
                        problems.push(format!("{cls}.{}{desc}: no superclass implementation to call", m.name));
                    }
                }
                None => problems.push(format!("{cls}.{}{desc}: overrides/implements nothing in android.jar", m.name)),
            }
        }
        // Unimplemented abstract methods.
        let mut concrete: HashSet<(String, String)> = defined;
        for c in &chain {
            for (n, d, a) in &c.methods {
                if a & ACC_ABSTRACT == 0 {
                    concrete.insert((n.clone(), d.clone()));
                }
            }
        }
        for c in &ifaces {
            for (n, d, a) in &c.methods {
                if a & (ACC_ABSTRACT | ACC_STATIC) == 0 {
                    concrete.insert((n.clone(), d.clone())); // default method
                }
            }
        }
        let mut missing = Vec::new();
        for c in chain.iter().chain(ifaces.iter()) {
            for (n, d, a) in &c.methods {
                if a & ACC_ABSTRACT != 0 && !concrete.contains(&(n.clone(), d.clone())) {
                    missing.push(format!("{n}{d} (from {})", c.name));
                }
            }
        }
        missing.sort();
        missing.dedup();
        for m in missing {
            problems.push(format!("{cls}: abstract method not implemented: {m}"));
        }
    }
    Ok(problems)
}

#[cfg(test)]
mod tests {
    use super::*;
    use dexgen::{ClassSpec, ConstructorSpec, MethodSpec};

    const NONE: &[&str] = &[];

    fn jar() -> Option<Jar> {
        let sdk = crate::sdk::Sdk::locate().ok()?;
        Jar::open(&sdk.android_jar).ok()
    }

    #[test]
    fn detects_problems() {
        let Some(mut jar) = jar() else {
            eprintln!("android.jar not found; skipping");
            return;
        };
        let bad = vec![
            ClassSpec::new("a.A", "android.app.Activity")
                .constructor(ConstructorSpec::default())
                // typo: never called by the framework
                .method(MethodSpec::super_then_native("onCreat", &["android.os.Bundle"], "void", "x1"))
                // final in Activity
                .method(MethodSpec::native("getApplication", NONE, "android.app.Application")),
            // abstract query/getType/... not implemented
            ClassSpec::new("a.P", "android.content.ContentProvider")
                .constructor(ConstructorSpec::default())
                .method(MethodSpec::native("onCreate", NONE, "boolean")),
            // invoke-super on an abstract method
            ClassSpec::new("a.S", "android.service.media.MediaBrowserService")
                .constructor(ConstructorSpec::default())
                .method(MethodSpec::super_then_native(
                    "onLoadChildren",
                    &["java.lang.String", "android.service.media.MediaBrowserService$Result"],
                    "void",
                    "x2",
                )),
            ClassSpec::new("a.F", "java.lang.String"),
            ClassSpec::new("a.C", "java.lang.Object").constructor(ConstructorSpec::new(&["int"], NONE as &[&str])),
        ];
        let problems = check(&mut jar, &bad).unwrap();
        let has = |s: &str| problems.iter().any(|p| p.contains(s));
        assert!(has("a.A.onCreat(Landroid/os/Bundle;)V: overrides/implements nothing"), "{problems:#?}");
        assert!(has("a.A.getApplication()Landroid/app/Application;: overrides final"), "{problems:#?}");
        assert!(has("a.P: abstract method not implemented: query("), "{problems:#?}");
        assert!(has("a.S.onLoadChildren") && has("is abstract"), "{problems:#?}");
        assert!(has("a.F: superclass java/lang/String is final"), "{problems:#?}");
        assert!(has("a.C: java/lang/Object has no accessible constructor (I)V"), "{problems:#?}");
    }

    #[test]
    fn stubs_match_android_jar() {
        let Some(mut jar) = jar() else { return };
        let problems = check(&mut jar, &stubs::all_classes()).unwrap();
        assert!(problems.is_empty(), "{problems:#?}");
    }

    /// Documents framework facts the stub list relies on.
    #[test]
    fn framework_facts() {
        let Some(mut jar) = jar() else { return };
        let has = |jar: &mut Jar, class: &str, name: &str| {
            jar.class(class).unwrap().unwrap().methods.iter().any(|(n, _, _)| n == name)
        };
        // MediaSession.Callback has no repeat/shuffle callbacks (compat-only).
        assert!(!has(&mut jar, "android/media/session/MediaSession$Callback", "onSetShuffleMode"));
        assert!(!has(&mut jar, "android/media/session/MediaSession$Callback", "onSetRepeatMode"));
        // MediaBrowserService has onLoadItem; its onSearch is compat-only.
        assert!(has(&mut jar, "android/service/media/MediaBrowserService", "onLoadItem"));
        assert!(!has(&mut jar, "android/service/media/MediaBrowserService", "onSearch"));
    }
}
