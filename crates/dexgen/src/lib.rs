//! # dexgen — a tiny, pure-Rust DEX writer for JNI stub classes
//!
//! Android can only start application components (activities, services,
//! providers, receivers) that exist as DEX classes. Coverture's code is all
//! Rust, so the APK carries a small `classes.dex` whose classes are generated
//! from declarative [`ClassSpec`]s: every method is either `native`
//! (implemented in Rust through JNI) or a minimal trampoline that calls
//! `super` and/or a `native` method. No Java source, `javac` or `d8` involved.
//!
//! ```
//! use dexgen::{ClassSpec, ConstructorSpec, FieldSpec, MethodSpec};
//!
//! let activity = ClassSpec::new("com.example.Main", "android.app.Activity")
//!     .load_library("example")
//!     .constructor(ConstructorSpec::default())
//!     .method(MethodSpec::super_then_native("onCreate", &["android.os.Bundle"], "void", "nativeOnCreate"))
//!     .method(MethodSpec::native("onBackPressed", &[] as &[&str], "void"));
//! let runnable = ClassSpec::new("com.example.NativeRunnable", "java.lang.Object")
//!     .implements("java.lang.Runnable")
//!     .field(FieldSpec::instance("nativeHandle", "long"))
//!     .constructor(ConstructorSpec::new(&[] as &[&str], &["nativeHandle"]))
//!     .method(MethodSpec::native("run", &[] as &[&str], "void"));
//! let dex: Vec<u8> = dexgen::write_dex(&[activity, runnable]).unwrap();
//! dexgen::verify::check(&dex).unwrap();
//! ```
//!
//! ## What gets generated
//!
//! | Spec | Generated code |
//! |---|---|
//! | `load_library: Some(lib)` | `static { System.loadLibrary(lib); }` |
//! | [`ConstructorSpec`] `{ super_params, fields }` | `<init>(super_params..., field types...)`: `invoke-direct` the super constructor with the leading arguments, then `iput*` each trailing argument into its field |
//! | [`MethodKind::Native`] | method with `ACC_NATIVE`, no code |
//! | [`MethodKind::SuperThenNative`] | `invoke-super` with all arguments, then `invoke-direct` the generated `private native` method, then return (its result, if non-void) |
//! | [`MethodKind::NativeOnly`] | `invoke-direct`/`invoke-static` the generated `private native` method and return its result |
//!
//! [`ClassSpec::native_methods`] lists every native method (explicit and
//! generated) — i.e. what Rust must implement.
//!
//! ## File layout decisions (DEX format version 035)
//!
//! Version 035 is accepted by every Android release (minSdk 24 needs ≤ 037)
//! and we use nothing newer (no default/static interface methods, no
//! invoke-custom). The file is written in this order, which matches what
//! `dx`/`d8` produce and what ART's `DexFileVerifier` expects:
//!
//! ```text
//! header (0x70 bytes)
//! string_ids  type_ids  proto_ids  field_ids  method_ids  class_defs
//! --- data section (data_off) ---
//! code_item*        4-byte aligned, one per non-native method
//! type_list*        4-byte aligned, de-duplicated (proto params + interfaces)
//! string_data_item* in string_id order (uleb128 utf16 length + MUTF-8 + NUL)
//! class_data_item*  one per class with members
//! map_list          4-byte aligned, last; so data_size is a multiple of 4
//! ```
//!
//! Sorting, as required by the spec and enforced by ART's verifier:
//! - `string_ids` by UTF-16 code unit order of the contents (not UTF-8 bytes);
//! - `type_ids` by string index; `proto_ids` by (return type index, parameter
//!   type index list); `field_ids` by (class, name, type); `method_ids` by
//!   (class, name, proto);
//! - `class_defs`: a class defined in the file comes after its superclass and
//!   interfaces if those are also defined in the file (topological order);
//! - within each `class_data_item`, fields and methods by ascending index,
//!   delta-encoded with uleb128; direct methods (static, private,
//!   constructors) and virtual methods in separate lists.
//!
//! Code generation details:
//! - Registers: locals first, then the `ins` (`this`, then parameters; `long`
//!   and `double` take two registers). Trampolines need only as many locals as
//!   the return value's width.
//! - Invokes use format 35c when there are ≤ 5 argument words in registers
//!   ≤ v15, otherwise the `/range` form (3rc) — the arguments are always the
//!   contiguous `ins`, so no moves are needed.
//! - `iput` only addresses v0–v15, so constructors whose `ins` reach past v15
//!   copy `this` and each value into three scratch locals first (after the
//!   super constructor call, when `this` is initialized).
//! - No debug info, annotations, source file or static initial values:
//!   statics are zero-initialized; stack traces show no line numbers.
//! - Header: `checksum` is Adler-32 of bytes `[12..]`, `signature` is SHA-1 of
//!   bytes `[32..]` (signature first, then checksum, since the checksum covers
//!   the signature).
//!
//! [`verify::check`] re-parses a file and validates these invariants; the
//! test suite also runs the SDK's `dexdump` on the output when it is installed.

pub mod code;
pub mod encoding;
pub mod spec;
pub mod types;
pub mod verify;
mod writer;

pub use spec::{access, ClassSpec, ConstructorSpec, FieldSpec, MethodKind, MethodSpec, NativeMethod};
pub use writer::{write_dex, Error};

#[cfg(test)]
mod tests;
