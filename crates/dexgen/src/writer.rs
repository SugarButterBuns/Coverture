//! Lowering of [`ClassSpec`]s to DEX structures, and the file writer.
//!
//! See the crate documentation for the file layout.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt;

use sha1::{Digest, Sha1};

use crate::code::{self, Code, FieldKey, Insn, InvokeKind, MethodKey, ProtoKey};
use crate::encoding::{adler32, cmp_utf16, mutf8, write_uleb128};
use crate::spec::{access, ClassSpec, MethodKind};
use crate::types::{descriptor, is_valid_descriptor, is_valid_simple_name, reg_width};

/// Error returned for an invalid spec (or, in theory, an index overflow).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Error(pub String);

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Error {}

macro_rules! bail {
    ($($t:tt)*) => { return Err(Error(format!($($t)*))) };
}

const NO_INDEX: u32 = 0xffff_ffff;
const HEADER_SIZE: u32 = 0x70;

// map_list item type codes.
const TYPE_HEADER_ITEM: u16 = 0x0000;
const TYPE_STRING_ID_ITEM: u16 = 0x0001;
const TYPE_TYPE_ID_ITEM: u16 = 0x0002;
const TYPE_PROTO_ID_ITEM: u16 = 0x0003;
const TYPE_FIELD_ID_ITEM: u16 = 0x0004;
const TYPE_METHOD_ID_ITEM: u16 = 0x0005;
const TYPE_CLASS_DEF_ITEM: u16 = 0x0006;
const TYPE_MAP_LIST: u16 = 0x1000;
const TYPE_TYPE_LIST: u16 = 0x1001;
const TYPE_CLASS_DATA_ITEM: u16 = 0x2000;
const TYPE_CODE_ITEM: u16 = 0x2001;
const TYPE_STRING_DATA_ITEM: u16 = 0x2002;

/// A lowered method definition.
#[derive(Debug, Clone)]
struct MethodDef {
    key: MethodKey,
    access: u32,
    code: Option<Code>,
}

#[derive(Debug, Clone)]
struct FieldDef {
    key: FieldKey,
    access: u32,
}

#[derive(Debug, Clone)]
struct ClassDef {
    desc: String,
    access: u32,
    superclass: String,
    interfaces: Vec<String>,
    fields: Vec<FieldDef>,
    methods: Vec<MethodDef>,
}

fn proto_of<S: AsRef<str>>(params: &[S], ret: &str) -> ProtoKey {
    ProtoKey { ret: descriptor(ret), params: params.iter().map(|p| descriptor(p.as_ref())).collect() }
}

fn is_direct(access_flags: u32) -> bool {
    access_flags & (access::STATIC | access::PRIVATE | access::CONSTRUCTOR) != 0
}

/// Validates a spec and lowers it to concrete definitions with bodies.
fn lower(spec: &ClassSpec) -> Result<ClassDef, Error> {
    let cls = &spec.name;
    let this = descriptor(cls);
    if !is_valid_descriptor(&this, false) || !this.starts_with('L') {
        bail!("class `{cls}`: invalid class name");
    }
    let superclass = descriptor(&spec.superclass);
    if !is_valid_descriptor(&superclass, false) || !superclass.starts_with('L') {
        bail!("class `{cls}`: invalid superclass `{}`", spec.superclass);
    }
    if superclass == this {
        bail!("class `{cls}` extends itself");
    }
    if spec.access & (access::INTERFACE | access::ABSTRACT) != 0 {
        bail!("class `{cls}`: interfaces/abstract classes are not supported");
    }
    let mut interfaces = Vec::new();
    for i in &spec.interfaces {
        let d = descriptor(i);
        if !is_valid_descriptor(&d, false) || !d.starts_with('L') {
            bail!("class `{cls}`: invalid interface `{i}`");
        }
        if interfaces.contains(&d) {
            bail!("class `{cls}`: interface `{i}` listed twice");
        }
        interfaces.push(d);
    }

    // Fields.
    let mut fields: Vec<FieldDef> = Vec::new();
    for f in &spec.fields {
        let ty = descriptor(&f.ty);
        if !is_valid_simple_name(&f.name) {
            bail!("class `{cls}`: invalid field name `{}`", f.name);
        }
        if !is_valid_descriptor(&ty, false) {
            bail!("class `{cls}`: field `{}` has invalid type `{}`", f.name, f.ty);
        }
        if fields.iter().any(|o| o.key.name == f.name) {
            bail!("class `{cls}`: duplicate field `{}`", f.name);
        }
        fields.push(FieldDef { key: FieldKey { class: this.clone(), name: f.name.clone(), ty }, access: f.access });
    }

    let mut methods: Vec<MethodDef> = Vec::new();
    let add_method = |m: MethodDef, methods: &mut Vec<MethodDef>| -> Result<(), Error> {
        if let Some(existing) = methods.iter().find(|o| o.key.name == m.key.name && o.key.proto == m.key.proto) {
            // Two trampolines may share one generated native.
            let both_generated_natives = existing.code.is_none()
                && m.code.is_none()
                && existing.access == m.access
                && m.access & access::PRIVATE != 0;
            if both_generated_natives {
                return Ok(());
            }
            bail!("class `{cls}`: duplicate method `{}{}`", m.key.name, method_desc(&m.key.proto));
        }
        methods.push(m);
        Ok(())
    };

    // Static initializer.
    if let Some(lib) = &spec.load_library {
        if lib.is_empty() {
            bail!("class `{cls}`: empty load_library name");
        }
        let load = MethodKey {
            class: "Ljava/lang/System;".into(),
            name: "loadLibrary".into(),
            proto: proto_of(&["java.lang.String"], "void"),
        };
        let code = Code {
            registers: 1,
            ins: 0,
            outs: 1,
            insns: vec![
                Insn::ConstString { reg: 0, value: lib.clone() },
                Insn::Invoke { kind: InvokeKind::Static, method: load, first: 0, words: 1 },
                Insn::ReturnVoid,
            ],
        };
        add_method(
            MethodDef {
                key: MethodKey { class: this.clone(), name: "<clinit>".into(), proto: proto_of::<&str>(&[], "void") },
                access: access::STATIC | access::CONSTRUCTOR,
                code: Some(code),
            },
            &mut methods,
        )?;
    }

    // Constructors.
    for c in &spec.constructors {
        let mut params: Vec<String> = Vec::new();
        for p in &c.super_params {
            let d = descriptor(p);
            if !is_valid_descriptor(&d, false) {
                bail!("class `{cls}`: constructor has invalid parameter type `{p}`");
            }
            params.push(d);
        }
        let super_words: u16 = params.iter().map(|p| reg_width(p)).sum();
        let mut assigned: Vec<FieldKey> = Vec::new();
        for name in &c.fields {
            let Some(f) = fields.iter().find(|f| &f.key.name == name) else {
                bail!("class `{cls}`: constructor assigns unknown field `{name}`");
            };
            if f.access & access::STATIC != 0 {
                bail!("class `{cls}`: constructor assigns static field `{name}`");
            }
            params.push(f.key.ty.clone());
            assigned.push(f.key.clone());
        }
        let proto = ProtoKey { ret: "V".into(), params: params.clone() };
        let ins = 1 + proto.param_words();
        if ins > 255 {
            bail!("class `{cls}`: constructor has too many parameters");
        }
        // iput needs 4-bit registers: if the ins reach past v15, copy `this`
        // and each value into low scratch registers first.
        let locals: u16 = if ins > 16 { 3 } else { 0 };
        let this_reg = locals;
        let mut insns = vec![Insn::Invoke {
            kind: InvokeKind::Direct,
            method: MethodKey {
                class: superclass.clone(),
                name: "<init>".into(),
                proto: ProtoKey { ret: "V".into(), params: params[..c.super_params.len()].to_vec() },
            },
            first: this_reg,
            words: 1 + super_words,
        }];
        let mut reg = this_reg + 1 + super_words;
        if locals > 0 && !assigned.is_empty() {
            insns.push(Insn::Move { ty: this.clone(), dst: 0, src: this_reg });
        }
        for f in &assigned {
            if locals > 0 {
                insns.push(Insn::Move { ty: f.ty.clone(), dst: 1, src: reg });
                insns.push(Insn::Iput { value: 1, obj: 0, field: f.clone() });
            } else {
                insns.push(Insn::Iput { value: reg, obj: this_reg, field: f.clone() });
            }
            reg += reg_width(&f.ty);
        }
        insns.push(Insn::ReturnVoid);
        let outs = code::outs_of(&insns);
        add_method(
            MethodDef {
                key: MethodKey { class: this.clone(), name: "<init>".into(), proto },
                access: c.effective_access() | access::CONSTRUCTOR,
                code: Some(Code { registers: locals + ins, ins, outs, insns }),
            },
            &mut methods,
        )?;
    }

    // Methods.
    let mut generated_natives: Vec<MethodDef> = Vec::new();
    for m in &spec.methods {
        if !is_valid_simple_name(&m.name) {
            bail!("class `{cls}`: invalid method name `{}`", m.name);
        }
        let mut params = Vec::new();
        for p in &m.params {
            let d = descriptor(p);
            if !is_valid_descriptor(&d, false) {
                bail!("class `{cls}`: method `{}` has invalid parameter type `{p}`", m.name);
            }
            params.push(d);
        }
        let ret = descriptor(&m.ret);
        if !is_valid_descriptor(&ret, true) {
            bail!("class `{cls}`: method `{}` has invalid return type `{}`", m.name, m.ret);
        }
        let proto = ProtoKey { ret: ret.clone(), params };
        let is_static = m.access & access::STATIC != 0;
        let ins = proto.param_words() + if is_static { 0 } else { 1 };
        if ins > 255 {
            bail!("class `{cls}`: method `{}` has too many parameters", m.name);
        }
        if m.access & access::ABSTRACT != 0 {
            bail!("class `{cls}`: method `{}` must not be abstract", m.name);
        }
        let key = MethodKey { class: this.clone(), name: m.name.clone(), proto: proto.clone() };
        match &m.kind {
            MethodKind::Native => {
                add_method(MethodDef { key, access: m.access | access::NATIVE, code: None }, &mut methods)?;
            }
            MethodKind::SuperThenNative { native_name } | MethodKind::NativeOnly { native_name } => {
                let with_super = matches!(m.kind, MethodKind::SuperThenNative { .. });
                if with_super && is_static {
                    bail!("class `{cls}`: static method `{}` cannot call super", m.name);
                }
                if !is_valid_simple_name(native_name) {
                    bail!("class `{cls}`: invalid native method name `{native_name}`");
                }
                if native_name == &m.name {
                    bail!("class `{cls}`: method `{}` cannot forward to a native of the same name", m.name);
                }
                let native_access = access::PRIVATE | access::NATIVE | (m.access & access::STATIC);
                let native_key = MethodKey { class: this.clone(), name: native_name.clone(), proto: proto.clone() };
                let ret_words = reg_width(&ret);
                let first = ret_words; // ins follow the locals
                let mut insns = Vec::new();
                if with_super {
                    insns.push(Insn::Invoke {
                        kind: InvokeKind::Super,
                        method: MethodKey { class: superclass.clone(), name: m.name.clone(), proto: proto.clone() },
                        first,
                        words: ins,
                    });
                }
                insns.push(Insn::Invoke {
                    kind: if is_static { InvokeKind::Static } else { InvokeKind::Direct },
                    method: native_key.clone(),
                    first,
                    words: ins,
                });
                if ret == "V" {
                    insns.push(Insn::ReturnVoid);
                } else {
                    insns.push(Insn::MoveResult { ty: ret.clone(), reg: 0 });
                    insns.push(Insn::Return { ty: ret.clone(), reg: 0 });
                }
                let outs = code::outs_of(&insns);
                add_method(
                    MethodDef {
                        key,
                        access: m.access & !access::NATIVE,
                        code: Some(Code { registers: ret_words + ins, ins, outs, insns }),
                    },
                    &mut methods,
                )?;
                generated_natives.push(MethodDef { key: native_key, access: native_access, code: None });
            }
        }
    }
    for n in generated_natives {
        add_method(n, &mut methods)?;
    }

    Ok(ClassDef { desc: this, access: spec.access, superclass, interfaces, fields, methods })
}

fn method_desc(p: &ProtoKey) -> String {
    format!("({}){}", p.params.concat(), p.ret)
}

/// Orders class definitions so that a superclass or interface defined in the
/// same file precedes its subclasses (required by the DEX format).
fn order_classes(classes: Vec<ClassDef>) -> Result<Vec<ClassDef>, Error> {
    let index: HashMap<String, usize> = classes.iter().enumerate().map(|(i, c)| (c.desc.clone(), i)).collect();
    if index.len() != classes.len() {
        let mut seen = BTreeSet::new();
        for c in &classes {
            if !seen.insert(&c.desc) {
                bail!("class `{}` defined twice", c.desc);
            }
        }
    }
    let mut state = vec![0u8; classes.len()]; // 0 new, 1 visiting, 2 done
    let mut order = Vec::new();
    fn visit(
        i: usize,
        classes: &[ClassDef],
        index: &HashMap<String, usize>,
        state: &mut [u8],
        order: &mut Vec<usize>,
    ) -> Result<(), Error> {
        match state[i] {
            2 => return Ok(()),
            1 => bail!("class hierarchy cycle involving `{}`", classes[i].desc),
            _ => {}
        }
        state[i] = 1;
        let c = &classes[i];
        for dep in std::iter::once(&c.superclass).chain(c.interfaces.iter()) {
            if let Some(&j) = index.get(dep) {
                visit(j, classes, index, state, order)?;
            }
        }
        state[i] = 2;
        order.push(i);
        Ok(())
    }
    for i in 0..classes.len() {
        visit(i, &classes, &index, &mut state, &mut order)?;
    }
    let mut slots: Vec<Option<ClassDef>> = classes.into_iter().map(Some).collect();
    Ok(order.into_iter().map(|i| slots[i].take().unwrap()).collect())
}

/// Sorted, de-duplicated constant pools and their index maps.
struct Pools {
    strings: Vec<String>,
    string_idx: HashMap<String, u32>,
    types: Vec<String>,
    type_idx: HashMap<String, u32>,
    protos: Vec<ProtoKey>,
    proto_idx: HashMap<ProtoKey, u32>,
    fields: Vec<FieldKey>,
    field_idx: HashMap<FieldKey, u32>,
    methods: Vec<MethodKey>,
    method_idx: HashMap<MethodKey, u32>,
}

impl code::Resolver for Pools {
    fn string(&self, s: &str) -> u32 {
        self.string_idx[s]
    }
    fn field(&self, f: &FieldKey) -> u32 {
        self.field_idx[f]
    }
    fn method(&self, m: &MethodKey) -> u32 {
        self.method_idx[m]
    }
}

impl Pools {
    fn build(classes: &[ClassDef]) -> Pools {
        let mut strings: BTreeSet<String> = BTreeSet::new();
        let mut types: BTreeSet<String> = BTreeSet::new();
        let mut protos: BTreeSet<ProtoKey> = BTreeSet::new();
        let mut fields: BTreeSet<FieldKey> = BTreeSet::new();
        let mut methods: BTreeSet<MethodKey> = BTreeSet::new();

        let mut add_proto = |p: &ProtoKey, types: &mut BTreeSet<String>, strings: &mut BTreeSet<String>| {
            strings.insert(p.shorty());
            types.insert(p.ret.clone());
            types.extend(p.params.iter().cloned());
            protos.insert(p.clone());
        };
        let mut add_method = |m: &MethodKey, types: &mut BTreeSet<String>, strings: &mut BTreeSet<String>| {
            types.insert(m.class.clone());
            strings.insert(m.name.clone());
            add_proto(&m.proto, types, strings);
            methods.insert(m.clone());
        };
        let mut add_field = |f: &FieldKey, types: &mut BTreeSet<String>, strings: &mut BTreeSet<String>| {
            types.insert(f.class.clone());
            types.insert(f.ty.clone());
            strings.insert(f.name.clone());
            fields.insert(f.clone());
        };

        for c in classes {
            types.insert(c.desc.clone());
            types.insert(c.superclass.clone());
            types.extend(c.interfaces.iter().cloned());
            for f in &c.fields {
                add_field(&f.key, &mut types, &mut strings);
            }
            for m in &c.methods {
                add_method(&m.key, &mut types, &mut strings);
                for insn in m.code.iter().flat_map(|c| c.insns.iter()) {
                    match insn {
                        Insn::Invoke { method, .. } => add_method(method, &mut types, &mut strings),
                        Insn::Iput { field, .. } => add_field(field, &mut types, &mut strings),
                        Insn::ConstString { value, .. } => {
                            strings.insert(value.clone());
                        }
                        _ => {}
                    }
                }
            }
        }
        strings.extend(types.iter().cloned());

        // string_ids: sorted by UTF-16 code units.
        let mut strings: Vec<String> = strings.into_iter().collect();
        strings.sort_by(|a, b| cmp_utf16(a, b));
        let string_idx: HashMap<String, u32> =
            strings.iter().enumerate().map(|(i, s)| (s.clone(), i as u32)).collect();

        // type_ids: sorted by string index.
        let mut types: Vec<String> = types.into_iter().collect();
        types.sort_by_key(|t| string_idx[t]);
        let type_idx: HashMap<String, u32> = types.iter().enumerate().map(|(i, s)| (s.clone(), i as u32)).collect();

        // proto_ids: by return type index, then argument type indices
        // (lexicographically, a prefix sorts first).
        let proto_sort_key =
            |p: &ProtoKey| (type_idx[&p.ret], p.params.iter().map(|t| type_idx[t]).collect::<Vec<u32>>());
        let mut protos: Vec<ProtoKey> = protos.into_iter().collect();
        protos.sort_by_key(proto_sort_key);
        let proto_idx: HashMap<ProtoKey, u32> =
            protos.iter().enumerate().map(|(i, p)| (p.clone(), i as u32)).collect();

        // field_ids: by defining class type, name string, type.
        let mut fields: Vec<FieldKey> = fields.into_iter().collect();
        fields.sort_by_key(|f| (type_idx[&f.class], string_idx[&f.name], type_idx[&f.ty]));
        let field_idx: HashMap<FieldKey, u32> =
            fields.iter().enumerate().map(|(i, f)| (f.clone(), i as u32)).collect();

        // method_ids: by defining class type, name string, proto.
        let mut methods: Vec<MethodKey> = methods.into_iter().collect();
        methods.sort_by_key(|m| (type_idx[&m.class], string_idx[&m.name], proto_idx[&m.proto]));
        let method_idx: HashMap<MethodKey, u32> =
            methods.iter().enumerate().map(|(i, m)| (m.clone(), i as u32)).collect();

        Pools { strings, string_idx, types, type_idx, protos, proto_idx, fields, field_idx, methods, method_idx }
    }
}

fn align(buf: &mut Vec<u8>, to: usize) {
    while !buf.len().is_multiple_of(to) {
        buf.push(0);
    }
}

fn put_u16(buf: &mut Vec<u8>, v: u16) {
    buf.extend_from_slice(&v.to_le_bytes());
}

fn put_u32(buf: &mut Vec<u8>, v: u32) {
    buf.extend_from_slice(&v.to_le_bytes());
}

fn set_u32(buf: &mut [u8], at: usize, v: u32) {
    buf[at..at + 4].copy_from_slice(&v.to_le_bytes());
}

/// Generates a complete `classes.dex` (format version 035) for `specs`.
pub fn write_dex(specs: &[ClassSpec]) -> Result<Vec<u8>, Error> {
    let lowered = specs.iter().map(lower).collect::<Result<Vec<_>, _>>()?;
    let classes = order_classes(lowered)?;
    let pools = Pools::build(&classes);

    if pools.types.len() > 0xffff || pools.protos.len() > 0xffff {
        bail!("too many types or protos for one DEX file");
    }

    let n_strings = pools.strings.len() as u32;
    let n_types = pools.types.len() as u32;
    let n_protos = pools.protos.len() as u32;
    let n_fields = pools.fields.len() as u32;
    let n_methods = pools.methods.len() as u32;
    let n_classes = classes.len() as u32;

    let string_ids_off = HEADER_SIZE;
    let type_ids_off = string_ids_off + 4 * n_strings;
    let proto_ids_off = type_ids_off + 4 * n_types;
    let field_ids_off = proto_ids_off + 12 * n_protos;
    let method_ids_off = field_ids_off + 8 * n_fields;
    let class_defs_off = method_ids_off + 8 * n_methods;
    let data_off = class_defs_off + 32 * n_classes;

    // ---- Data section, built with absolute offsets starting at data_off. ----
    let mut data: Vec<u8> = Vec::new();
    let abs = |data: &Vec<u8>| data_off + data.len() as u32;

    // code_items (4-byte aligned), in class order then method order.
    let mut code_offs: HashMap<MethodKey, u32> = HashMap::new();
    let code_items_off = abs(&data);
    let mut n_code = 0u32;
    for c in &classes {
        for m in &c.methods {
            let Some(code) = &m.code else { continue };
            align(&mut data, 4);
            code_offs.insert(m.key.clone(), abs(&data));
            let insns = code::encode(&code.insns, &pools)
                .map_err(|e| Error(format!("{}->{}: {}", c.desc, m.key.name, e.0)))?;
            debug_assert!(code.ins <= code.registers);
            put_u16(&mut data, code.registers);
            put_u16(&mut data, code.ins);
            put_u16(&mut data, code.outs);
            put_u16(&mut data, 0); // tries_size
            put_u32(&mut data, 0); // debug_info_off
            put_u32(&mut data, insns.len() as u32);
            for u in insns {
                put_u16(&mut data, u);
            }
            n_code += 1;
        }
    }

    // type_lists (4-byte aligned), de-duplicated: proto parameter lists and
    // class interface lists.
    let mut lists: BTreeSet<Vec<u32>> = BTreeSet::new();
    for p in &pools.protos {
        if !p.params.is_empty() {
            lists.insert(p.params.iter().map(|t| pools.type_idx[t]).collect());
        }
    }
    for c in &classes {
        if !c.interfaces.is_empty() {
            lists.insert(c.interfaces.iter().map(|t| pools.type_idx[t]).collect());
        }
    }
    align(&mut data, 4);
    let type_lists_off = abs(&data);
    let mut list_offs: BTreeMap<Vec<u32>, u32> = BTreeMap::new();
    for l in &lists {
        align(&mut data, 4);
        list_offs.insert(l.clone(), abs(&data));
        put_u32(&mut data, l.len() as u32);
        for &t in l {
            put_u16(&mut data, t as u16);
        }
    }

    // string_data_items, in string_id order.
    let string_data_off = abs(&data);
    let mut string_offs = Vec::with_capacity(pools.strings.len());
    for s in &pools.strings {
        string_offs.push(abs(&data));
        let (bytes, units) = mutf8(s);
        write_uleb128(&mut data, units);
        data.extend_from_slice(&bytes);
        data.push(0);
    }

    // class_data_items.
    let class_data_off = abs(&data);
    let mut class_data_offs = Vec::with_capacity(classes.len());
    let mut n_class_data = 0u32;
    for c in &classes {
        if c.fields.is_empty() && c.methods.is_empty() {
            class_data_offs.push(0);
            continue;
        }
        class_data_offs.push(abs(&data));
        n_class_data += 1;
        let mut static_fields: Vec<(u32, u32)> = Vec::new();
        let mut instance_fields: Vec<(u32, u32)> = Vec::new();
        for f in &c.fields {
            let e = (pools.field_idx[&f.key], f.access);
            if f.access & access::STATIC != 0 { static_fields.push(e) } else { instance_fields.push(e) }
        }
        let mut direct: Vec<(u32, u32, u32)> = Vec::new();
        let mut virt: Vec<(u32, u32, u32)> = Vec::new();
        for m in &c.methods {
            let e = (pools.method_idx[&m.key], m.access, code_offs.get(&m.key).copied().unwrap_or(0));
            if is_direct(m.access) { direct.push(e) } else { virt.push(e) }
        }
        static_fields.sort();
        instance_fields.sort();
        direct.sort();
        virt.sort();
        for n in [static_fields.len(), instance_fields.len(), direct.len(), virt.len()] {
            write_uleb128(&mut data, n as u32);
        }
        for list in [&static_fields, &instance_fields] {
            let mut prev = 0;
            for &(idx, acc) in list.iter() {
                write_uleb128(&mut data, idx - prev);
                write_uleb128(&mut data, acc);
                prev = idx;
            }
        }
        for list in [&direct, &virt] {
            let mut prev = 0;
            for &(idx, acc, off) in list.iter() {
                write_uleb128(&mut data, idx - prev);
                write_uleb128(&mut data, acc);
                write_uleb128(&mut data, off);
                prev = idx;
            }
        }
    }

    // map_list, last.
    align(&mut data, 4);
    let map_off = abs(&data);
    let mut map: Vec<(u16, u32, u32)> = vec![(TYPE_HEADER_ITEM, 1, 0)];
    let mut add = |ty: u16, n: u32, off: u32| {
        if n > 0 {
            map.push((ty, n, off));
        }
    };
    add(TYPE_STRING_ID_ITEM, n_strings, string_ids_off);
    add(TYPE_TYPE_ID_ITEM, n_types, type_ids_off);
    add(TYPE_PROTO_ID_ITEM, n_protos, proto_ids_off);
    add(TYPE_FIELD_ID_ITEM, n_fields, field_ids_off);
    add(TYPE_METHOD_ID_ITEM, n_methods, method_ids_off);
    add(TYPE_CLASS_DEF_ITEM, n_classes, class_defs_off);
    add(TYPE_CODE_ITEM, n_code, code_items_off);
    add(TYPE_TYPE_LIST, lists.len() as u32, type_lists_off);
    add(TYPE_STRING_DATA_ITEM, n_strings, string_data_off);
    add(TYPE_CLASS_DATA_ITEM, n_class_data, class_data_off);
    add(TYPE_MAP_LIST, 1, map_off);
    put_u32(&mut data, map.len() as u32);
    for (ty, n, off) in map {
        put_u16(&mut data, ty);
        put_u16(&mut data, 0);
        put_u32(&mut data, n);
        put_u32(&mut data, off);
    }
    let file_size = data_off + data.len() as u32;

    // ---- Header and id sections. ----
    let mut out: Vec<u8> = Vec::with_capacity(file_size as usize);
    out.extend_from_slice(b"dex\n035\0");
    out.resize(HEADER_SIZE as usize, 0);
    set_u32(&mut out, 32, file_size);
    set_u32(&mut out, 36, HEADER_SIZE);
    set_u32(&mut out, 40, 0x1234_5678);
    // link_size/off stay 0.
    set_u32(&mut out, 52, map_off);
    let sections = [
        (n_strings, string_ids_off),
        (n_types, type_ids_off),
        (n_protos, proto_ids_off),
        (n_fields, field_ids_off),
        (n_methods, method_ids_off),
        (n_classes, class_defs_off),
    ];
    for (i, (n, off)) in sections.iter().enumerate() {
        set_u32(&mut out, 56 + 8 * i, *n);
        set_u32(&mut out, 60 + 8 * i, if *n > 0 { *off } else { 0 });
    }
    set_u32(&mut out, 104, file_size - data_off);
    set_u32(&mut out, 108, data_off);

    for off in &string_offs {
        put_u32(&mut out, *off);
    }
    for t in &pools.types {
        put_u32(&mut out, pools.string_idx[t]);
    }
    for p in &pools.protos {
        put_u32(&mut out, pools.string_idx[&p.shorty()]);
        put_u32(&mut out, pools.type_idx[&p.ret]);
        let params: Vec<u32> = p.params.iter().map(|t| pools.type_idx[t]).collect();
        put_u32(&mut out, if params.is_empty() { 0 } else { list_offs[&params] });
    }
    for f in &pools.fields {
        put_u16(&mut out, pools.type_idx[&f.class] as u16);
        put_u16(&mut out, pools.type_idx[&f.ty] as u16);
        put_u32(&mut out, pools.string_idx[&f.name]);
    }
    for m in &pools.methods {
        put_u16(&mut out, pools.type_idx[&m.class] as u16);
        put_u16(&mut out, pools.proto_idx[&m.proto] as u16);
        put_u32(&mut out, pools.string_idx[&m.name]);
    }
    for (c, cd_off) in classes.iter().zip(&class_data_offs) {
        put_u32(&mut out, pools.type_idx[&c.desc]);
        put_u32(&mut out, c.access);
        put_u32(&mut out, pools.type_idx[&c.superclass]);
        let ifaces: Vec<u32> = c.interfaces.iter().map(|t| pools.type_idx[t]).collect();
        put_u32(&mut out, if ifaces.is_empty() { 0 } else { list_offs[&ifaces] });
        put_u32(&mut out, NO_INDEX); // source_file_idx
        put_u32(&mut out, 0); // annotations_off
        put_u32(&mut out, *cd_off);
        put_u32(&mut out, 0); // static_values_off: statics are zero-initialized
    }
    assert_eq!(out.len() as u32, data_off, "id section size mismatch");
    out.extend_from_slice(&data);
    assert_eq!(out.len() as u32, file_size);

    // SHA-1 over everything after the signature field, then Adler-32 over
    // everything after the checksum field (which covers the signature).
    let sig = Sha1::digest(&out[32..]);
    out[12..32].copy_from_slice(&sig);
    let sum = adler32(&out[12..]);
    set_u32(&mut out, 8, sum);
    Ok(out)
}
