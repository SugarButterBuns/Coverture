//! Declarative class specifications.
//!
//! Every type name in a spec is written in **Java source form**: `int`, `long`,
//! `boolean`, `void`, `java.lang.String`, `int[]`, `java.lang.String[][]`,
//! and nested classes with `$` (`android.media.session.MediaSession$Callback`).
//! [`crate::types::descriptor`] converts them to DEX/JNI descriptors.

use crate::types;

/// DEX/JVM access flags (`access_flags` in the DEX spec).
pub mod access {
    pub const PUBLIC: u32 = 0x1;
    pub const PRIVATE: u32 = 0x2;
    pub const PROTECTED: u32 = 0x4;
    pub const STATIC: u32 = 0x8;
    pub const FINAL: u32 = 0x10;
    pub const SYNCHRONIZED: u32 = 0x20;
    pub const VOLATILE: u32 = 0x40;
    pub const TRANSIENT: u32 = 0x80;
    pub const NATIVE: u32 = 0x100;
    pub const INTERFACE: u32 = 0x200;
    pub const ABSTRACT: u32 = 0x400;
    pub const SYNTHETIC: u32 = 0x1000;
    pub const CONSTRUCTOR: u32 = 0x10000;
}

/// One class to generate.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClassSpec {
    /// Fully qualified Java name, e.g. `org.oxycblt.auxio.MainActivity`.
    pub name: String,
    /// Fully qualified superclass name, e.g. `android.app.Activity`.
    pub superclass: String,
    /// Fully qualified names of implemented interfaces.
    pub interfaces: Vec<String>,
    /// Class access flags ([`access::PUBLIC`] by default).
    pub access: u32,
    pub fields: Vec<FieldSpec>,
    /// Constructors. Android components need a public no-argument constructor:
    /// use [`ConstructorSpec::default`].
    pub constructors: Vec<ConstructorSpec>,
    pub methods: Vec<MethodSpec>,
    /// If set, a `static {}` initializer calls `System.loadLibrary(<this>)`.
    pub load_library: Option<String>,
}

impl ClassSpec {
    /// A public class with no members.
    pub fn new(name: impl Into<String>, superclass: impl Into<String>) -> Self {
        ClassSpec {
            name: name.into(),
            superclass: superclass.into(),
            interfaces: Vec::new(),
            access: access::PUBLIC,
            fields: Vec::new(),
            constructors: Vec::new(),
            methods: Vec::new(),
            load_library: None,
        }
    }

    pub fn implements(mut self, interface: impl Into<String>) -> Self {
        self.interfaces.push(interface.into());
        self
    }

    pub fn field(mut self, field: FieldSpec) -> Self {
        self.fields.push(field);
        self
    }

    pub fn constructor(mut self, ctor: ConstructorSpec) -> Self {
        self.constructors.push(ctor);
        self
    }

    pub fn method(mut self, method: MethodSpec) -> Self {
        self.methods.push(method);
        self
    }

    pub fn load_library(mut self, name: impl Into<String>) -> Self {
        self.load_library = Some(name.into());
        self
    }

    /// Every `native` method the generated class declares, including the
    /// private natives implied by [`MethodKind::SuperThenNative`] and
    /// [`MethodKind::NativeOnly`]. These are exactly the functions the Rust
    /// side must export (see `coverture-stubs` for the JNI symbol names).
    pub fn native_methods(&self) -> Vec<NativeMethod> {
        let mut out: Vec<NativeMethod> = Vec::new();
        let mut push = |name: &str, m: &MethodSpec, access: u32| {
            let nm = NativeMethod {
                class: self.name.clone(),
                name: name.to_string(),
                params: m.params.clone(),
                ret: m.ret.clone(),
                is_static: m.access & access::STATIC != 0,
                access,
            };
            if !out.iter().any(|o| o.name == nm.name && o.descriptor() == nm.descriptor()) {
                out.push(nm);
            }
        };
        for m in &self.methods {
            match &m.kind {
                MethodKind::Native => push(&m.name, m, m.access | access::NATIVE),
                MethodKind::SuperThenNative { native_name } | MethodKind::NativeOnly { native_name } => push(
                    native_name,
                    m,
                    access::PRIVATE | access::NATIVE | (m.access & access::STATIC),
                ),
            }
        }
        out
    }
}

/// A field declaration.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FieldSpec {
    pub name: String,
    /// Java type, e.g. `long`.
    pub ty: String,
    /// Access flags; include [`access::STATIC`] for a static field.
    pub access: u32,
}

impl FieldSpec {
    /// A public, non-final instance field (Rust may rewrite it, e.g. to zero a
    /// released handle).
    pub fn instance(name: impl Into<String>, ty: impl Into<String>) -> Self {
        FieldSpec { name: name.into(), ty: ty.into(), access: access::PUBLIC }
    }

    /// A public static field (zero/null-initialized).
    pub fn static_(name: impl Into<String>, ty: impl Into<String>) -> Self {
        FieldSpec { name: name.into(), ty: ty.into(), access: access::PUBLIC | access::STATIC }
    }
}

/// A constructor: `<init>(super_params..., <field types>...)`.
///
/// The body calls the superclass constructor taking exactly `super_params`
/// (forwarding the leading arguments), then stores each trailing argument in
/// the instance field named in `fields` (the parameter type is the field's
/// type), then returns.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ConstructorSpec {
    /// Access flags; `0` means public.
    pub access: u32,
    /// Java types of the leading parameters, forwarded to `super(...)`.
    pub super_params: Vec<String>,
    /// Names of instance fields receiving the trailing parameters, in order.
    pub fields: Vec<String>,
}

impl ConstructorSpec {
    pub fn new<S: AsRef<str>, F: AsRef<str>>(super_params: &[S], fields: &[F]) -> Self {
        ConstructorSpec {
            access: access::PUBLIC,
            super_params: super_params.iter().map(|s| s.as_ref().to_string()).collect(),
            fields: fields.iter().map(|s| s.as_ref().to_string()).collect(),
        }
    }

    pub(crate) fn effective_access(&self) -> u32 {
        if self.access == 0 { access::PUBLIC } else { self.access }
    }
}

/// What a generated method's body does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MethodKind {
    /// Declared `native`, implemented in Rust under this method's own name.
    Native,
    /// Concrete method whose body is `super.<name>(args)` followed by
    /// `<native_name>(args)` — a `private native` method with the same
    /// descriptor, declared automatically. For a non-void method the native's
    /// result is returned (the super call's result is discarded).
    SuperThenNative { native_name: String },
    /// Concrete method whose body is `return <native_name>(args)` (a
    /// `private native` with the same descriptor, declared automatically).
    /// Useful for keeping a non-native public signature (e.g. for reflection
    /// or `final`) while implementing it in Rust.
    NativeOnly { native_name: String },
}

/// A method declaration.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MethodSpec {
    pub name: String,
    /// Java parameter types.
    pub params: Vec<String>,
    /// Java return type (`void` for none).
    pub ret: String,
    /// Access flags. `PUBLIC` by default; add `STATIC` for a static method.
    /// `NATIVE` is added automatically for [`MethodKind::Native`].
    pub access: u32,
    pub kind: MethodKind,
}

impl MethodSpec {
    fn base<S: AsRef<str>>(name: &str, params: &[S], ret: &str, kind: MethodKind) -> Self {
        MethodSpec {
            name: name.to_string(),
            params: params.iter().map(|s| s.as_ref().to_string()).collect(),
            ret: ret.to_string(),
            access: access::PUBLIC,
            kind,
        }
    }

    /// `public native <ret> <name>(<params>)`.
    pub fn native<S: AsRef<str>>(name: &str, params: &[S], ret: &str) -> Self {
        Self::base(name, params, ret, MethodKind::Native)
    }

    /// `public <ret> <name>(<params>) { super.<name>(...); return <native_name>(...); }`.
    pub fn super_then_native<S: AsRef<str>>(name: &str, params: &[S], ret: &str, native_name: &str) -> Self {
        Self::base(name, params, ret, MethodKind::SuperThenNative { native_name: native_name.to_string() })
    }

    /// `public <ret> <name>(<params>) { return <native_name>(...); }`.
    pub fn native_only<S: AsRef<str>>(name: &str, params: &[S], ret: &str, native_name: &str) -> Self {
        Self::base(name, params, ret, MethodKind::NativeOnly { native_name: native_name.to_string() })
    }

    /// Makes the method static (not allowed with `SuperThenNative`).
    pub fn static_(mut self) -> Self {
        self.access |= access::STATIC;
        self
    }

    /// Replaces the access flags (`STATIC`/`NATIVE` are managed separately:
    /// `STATIC` is kept if already set).
    pub fn with_access(mut self, flags: u32) -> Self {
        self.access = flags | (self.access & access::STATIC);
        self
    }

    /// The method descriptor, e.g. `(Landroid/os/Bundle;)V`.
    pub fn descriptor(&self) -> String {
        types::method_descriptor(&self.params, &self.ret)
    }
}

/// A native method of a generated class (see [`ClassSpec::native_methods`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NativeMethod {
    /// Java name of the declaring class.
    pub class: String,
    pub name: String,
    pub params: Vec<String>,
    pub ret: String,
    pub is_static: bool,
    /// Full access flags as written to the DEX file.
    pub access: u32,
}

impl NativeMethod {
    /// The JNI/DEX method descriptor, e.g. `(Landroid/os/Bundle;)V`.
    pub fn descriptor(&self) -> String {
        types::method_descriptor(&self.params, &self.ret)
    }
}
