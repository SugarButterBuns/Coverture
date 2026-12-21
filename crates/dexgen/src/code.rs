//! Symbolic Dalvik bytecode for the handful of instruction shapes the
//! generated methods need, and its encoding once pool indices are known.

use crate::types;

/// A proto (method signature) by descriptors.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ProtoKey {
    pub ret: String,
    pub params: Vec<String>,
}

impl ProtoKey {
    pub fn shorty(&self) -> String {
        let mut s = String::new();
        s.push(types::shorty_char(&self.ret));
        for p in &self.params {
            s.push(types::shorty_char(p));
        }
        s
    }

    pub fn param_words(&self) -> u16 {
        self.params.iter().map(|p| types::reg_width(p)).sum()
    }
}

/// A field reference by descriptors.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct FieldKey {
    pub class: String,
    pub name: String,
    pub ty: String,
}

/// A method reference by descriptors.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct MethodKey {
    pub class: String,
    pub name: String,
    pub proto: ProtoKey,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InvokeKind {
    Super,
    Direct,
    Static,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Insn {
    ReturnVoid,
    /// `return`/`return-wide`/`return-object` of register `reg`, chosen by `ty`.
    Return { ty: String, reg: u16 },
    /// `move-result*` into `reg`, chosen by `ty`.
    MoveResult { ty: String, reg: u16 },
    /// `move*/from16 dst, src`, chosen by `ty`.
    Move { ty: String, dst: u16, src: u16 },
    ConstString { reg: u16, value: String },
    /// Invoke with the argument registers `first .. first+words`.
    Invoke { kind: InvokeKind, method: MethodKey, first: u16, words: u16 },
    /// `iput* value, obj, field`, chosen by the field type.
    Iput { value: u16, obj: u16, field: FieldKey },
}

/// A method body before index resolution.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Code {
    pub registers: u16,
    pub ins: u16,
    pub outs: u16,
    pub insns: Vec<Insn>,
}

/// Resolves pool references while encoding.
pub trait Resolver {
    fn string(&self, s: &str) -> u32;
    fn field(&self, f: &FieldKey) -> u32;
    fn method(&self, m: &MethodKey) -> u32;
}

#[derive(Debug)]
pub struct EncodeError(pub String);

fn kind_of(ty: &str) -> u8 {
    // 0 = single, 1 = wide, 2 = object
    match ty.as_bytes()[0] {
        b'J' | b'D' => 1,
        b'L' | b'[' => 2,
        _ => 0,
    }
}

fn u16_idx(idx: u32, what: &str) -> Result<u16, EncodeError> {
    u16::try_from(idx).map_err(|_| EncodeError(format!("{what} index {idx} does not fit in 16 bits")))
}

/// Encodes instructions into 16-bit code units.
pub fn encode(insns: &[Insn], r: &dyn Resolver) -> Result<Vec<u16>, EncodeError> {
    let mut out: Vec<u16> = Vec::new();
    for insn in insns {
        match insn {
            Insn::ReturnVoid => out.push(0x0e),
            Insn::Return { ty, reg } => {
                let op = [0x0f, 0x10, 0x11][kind_of(ty) as usize];
                out.push(reg8(*reg)? << 8 | op);
            }
            Insn::MoveResult { ty, reg } => {
                let op = [0x0a, 0x0b, 0x0c][kind_of(ty) as usize];
                out.push(reg8(*reg)? << 8 | op);
            }
            Insn::Move { ty, dst, src } => {
                let op = [0x02, 0x05, 0x08][kind_of(ty) as usize];
                out.push(reg8(*dst)? << 8 | op);
                out.push(*src);
            }
            Insn::ConstString { reg, value } => {
                let idx = r.string(value);
                if idx <= 0xffff {
                    out.push(reg8(*reg)? << 8 | 0x1a);
                    out.push(idx as u16);
                } else {
                    out.push(reg8(*reg)? << 8 | 0x1b);
                    out.push(idx as u16);
                    out.push((idx >> 16) as u16);
                }
            }
            Insn::Invoke { kind, method, first, words } => {
                let idx = u16_idx(r.method(method), "method")?;
                let base = match kind {
                    InvokeKind::Super => 0x6f,
                    InvokeKind::Direct => 0x70,
                    InvokeKind::Static => 0x71,
                };
                let (first, words) = (*first, *words);
                if words <= 5 && (words == 0 || first + words - 1 <= 15) {
                    // Format 35c: A|G|op BBBB F|E|D|C
                    let reg = |i: u16| if i < words { first + i } else { 0 };
                    let g = if words == 5 { reg(4) } else { 0 };
                    out.push(words << 12 | g << 8 | base);
                    out.push(idx);
                    out.push(reg(3) << 12 | reg(2) << 8 | reg(1) << 4 | reg(0));
                } else {
                    // Format 3rc: AA|op BBBB CCCC
                    if words > 255 {
                        return Err(EncodeError(format!("{words} argument words exceed 255")));
                    }
                    out.push(words << 8 | (base + 6));
                    out.push(idx);
                    out.push(first);
                }
            }
            Insn::Iput { value, obj, field } => {
                let idx = u16_idx(r.field(field), "field")?;
                let op = match field.ty.as_bytes()[0] {
                    b'J' | b'D' => 0x5a,
                    b'L' | b'[' => 0x5b,
                    b'Z' => 0x5c,
                    b'B' => 0x5d,
                    b'C' => 0x5e,
                    b'S' => 0x5f,
                    _ => 0x59,
                };
                if *value > 15 || *obj > 15 {
                    return Err(EncodeError("iput registers must be < 16".into()));
                }
                out.push(obj << 12 | value << 8 | op);
                out.push(idx);
            }
        }
    }
    Ok(out)
}

fn reg8(r: u16) -> Result<u16, EncodeError> {
    if r > 255 { Err(EncodeError(format!("register v{r} does not fit in 8 bits"))) } else { Ok(r) }
}

/// Maximum number of argument words over all invokes (the code item's `outs_size`).
pub fn outs_of(insns: &[Insn]) -> u16 {
    insns
        .iter()
        .filter_map(|i| match i {
            Insn::Invoke { words, .. } => Some(*words),
            _ => None,
        })
        .max()
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fixed;
    impl Resolver for Fixed {
        fn string(&self, _: &str) -> u32 {
            0x12
        }
        fn field(&self, _: &FieldKey) -> u32 {
            0x34
        }
        fn method(&self, _: &MethodKey) -> u32 {
            0x56
        }
    }

    fn mk(name: &str) -> MethodKey {
        MethodKey {
            class: "LA;".into(),
            name: name.into(),
            proto: ProtoKey { ret: "V".into(), params: vec![] },
        }
    }

    #[test]
    fn encodes_invoke_forms() {
        // invoke-super {v1, v2, v3}, meth@0x56  => 0x306f 0x0056 0x0321
        let code = encode(&[Insn::Invoke { kind: InvokeKind::Super, method: mk("a"), first: 1, words: 3 }], &Fixed).unwrap();
        assert_eq!(code, vec![0x306f, 0x0056, 0x0321]);
        // five args puts the last in G
        let code = encode(&[Insn::Invoke { kind: InvokeKind::Direct, method: mk("a"), first: 2, words: 5 }], &Fixed).unwrap();
        assert_eq!(code, vec![0x5670, 0x0056, 0x5432]);
        // six args -> invoke-direct/range {v2 .. v7}
        let code = encode(&[Insn::Invoke { kind: InvokeKind::Direct, method: mk("a"), first: 2, words: 6 }], &Fixed).unwrap();
        assert_eq!(code, vec![0x0676, 0x0056, 0x0002]);
        // high registers -> range even for few args
        let code = encode(&[Insn::Invoke { kind: InvokeKind::Static, method: mk("a"), first: 15, words: 2 }], &Fixed).unwrap();
        assert_eq!(code, vec![0x0277, 0x0056, 0x000f]);
        // no args
        let code = encode(&[Insn::Invoke { kind: InvokeKind::Static, method: mk("a"), first: 0, words: 0 }], &Fixed).unwrap();
        assert_eq!(code, vec![0x0071, 0x0056, 0x0000]);
    }

    #[test]
    fn encodes_simple_forms() {
        let f = FieldKey { class: "LA;".into(), name: "h".into(), ty: "J".into() };
        let code = encode(
            &[
                Insn::Iput { value: 2, obj: 1, field: f },
                Insn::ConstString { reg: 0, value: "x".into() },
                Insn::MoveResult { ty: "Z".into(), reg: 0 },
                Insn::Return { ty: "Z".into(), reg: 0 },
                Insn::MoveResult { ty: "J".into(), reg: 0 },
                Insn::Return { ty: "J".into(), reg: 0 },
                Insn::MoveResult { ty: "Ljava/lang/Object;".into(), reg: 0 },
                Insn::Return { ty: "[I".into(), reg: 0 },
                Insn::Move { ty: "Ljava/lang/Object;".into(), dst: 0, src: 300 },
                Insn::ReturnVoid,
            ],
            &Fixed,
        )
        .unwrap();
        assert_eq!(
            code,
            vec![0x125a, 0x0034, 0x001a, 0x0012, 0x000a, 0x000f, 0x000b, 0x0010, 0x000c, 0x0011, 0x0008, 300, 0x000e]
        );
    }
}
