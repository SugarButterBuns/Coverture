//! JNI naming: the symbol names the VM looks up for `native` methods, and
//! Rust signature hints for implementing them.
//!
//! ART resolves a native method by trying the *short name*
//! `Java_<mangled class>_<mangled method>` first and then the *long name*
//! `<short name>__<mangled argument descriptors>`. The long name is only
//! needed for overloaded native methods, which the stub classes avoid (a test
//! checks this), so Rust should export the short name.

/// Mangles a class name, method name or descriptor fragment per the JNI spec:
/// `.` and `/` become `_`, `_` → `_1`, `;` → `_2`, `[` → `_3`, ASCII letters and
/// digits are kept, and every other UTF-16 code unit becomes `_0xxxx`
/// (lowercase hex), e.g. `$` → `_00024`.
pub fn mangle(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for u in s.encode_utf16() {
        match u {
            0x30..=0x39 | 0x41..=0x5a | 0x61..=0x7a => out.push(u as u8 as char),
            0x2e | 0x2f => out.push('_'),
            0x5f => out.push_str("_1"),
            0x3b => out.push_str("_2"),
            0x5b => out.push_str("_3"),
            _ => out.push_str(&format!("_0{u:04x}")),
        }
    }
    out
}

/// JNI short symbol name for `method` of `class` (Java dotted name, nested
/// classes with `$`): `Java_org_oxycblt_auxio_MainActivity_nativeOnCreate`.
pub fn short_name(class: &str, method: &str) -> String {
    format!("Java_{}_{}", mangle(class), mangle(method))
}

/// JNI long symbol name (short name + `__` + mangled argument descriptors),
/// e.g. `Java_a_B_f__ILjava_lang_String_2` for `f(ILjava/lang/String;)V`.
pub fn long_name(class: &str, method: &str, descriptor: &str) -> String {
    let args = descriptor.strip_prefix('(').and_then(|d| d.split(')').next()).unwrap_or("");
    format!("{}__{}", short_name(class, method), mangle(args))
}

/// The `jni-sys` type name for a descriptor (`jobject`, `jint`, `jstring`,
/// `jintArray`, ...); `()` for `V`.
pub fn jni_type(desc: &str) -> &'static str {
    match desc {
        "V" => "()",
        "Z" => "jboolean",
        "B" => "jbyte",
        "C" => "jchar",
        "S" => "jshort",
        "I" => "jint",
        "J" => "jlong",
        "F" => "jfloat",
        "D" => "jdouble",
        "Ljava/lang/String;" => "jstring",
        "Ljava/lang/Class;" => "jclass",
        "Ljava/lang/Throwable;" => "jthrowable",
        "[Z" => "jbooleanArray",
        "[B" => "jbyteArray",
        "[C" => "jcharArray",
        "[S" => "jshortArray",
        "[I" => "jintArray",
        "[J" => "jlongArray",
        "[F" => "jfloatArray",
        "[D" => "jdoubleArray",
        d if d.starts_with("[L") || d.starts_with("[[") => "jobjectArray",
        _ => "jobject",
    }
}

/// Splits a method descriptor's argument part into single descriptors.
pub fn split_params(descriptor: &str) -> Vec<String> {
    let inner = descriptor.strip_prefix('(').and_then(|d| d.split(')').next()).unwrap_or("");
    let b = inner.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        let start = i;
        while b[i] == b'[' {
            i += 1;
        }
        if b[i] == b'L' {
            while b[i] != b';' {
                i += 1;
            }
        }
        i += 1;
        out.push(inner[start..i].to_string());
    }
    out
}

/// A Rust declaration (for `jni-sys` types) implementing the native method,
/// e.g.
/// `extern "system" fn Java_x_Y_run(env: *mut JNIEnv, this: jobject)`.
pub fn rust_signature(class: &str, method: &str, descriptor: &str, is_static: bool) -> String {
    let mut s = format!(
        "#[unsafe(no_mangle)] pub extern \"system\" fn {}(env: *mut JNIEnv, {}",
        short_name(class, method),
        if is_static { "class: jclass" } else { "this: jobject" }
    );
    for (i, p) in split_params(descriptor).iter().enumerate() {
        s.push_str(&format!(", a{i}: {}", jni_type(p)));
    }
    s.push(')');
    let ret = &descriptor[descriptor.find(')').map(|i| i + 1).unwrap_or(descriptor.len())..];
    if ret != "V" {
        s.push_str(" -> ");
        s.push_str(jni_type(ret));
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mangling() {
        assert_eq!(short_name("org.oxycblt.auxio.MainActivity", "nativeOnCreate"), "Java_org_oxycblt_auxio_MainActivity_nativeOnCreate");
        assert_eq!(short_name("a.b_c.D", "do_it"), "Java_a_b_1c_D_do_1it");
        assert_eq!(short_name("a.Outer$Inner", "f"), "Java_a_Outer_00024Inner_f");
        assert_eq!(mangle("\u{e9}"), "_000e9");
        assert_eq!(mangle("\u{1f600}"), "_0d83d_0de00");
        assert_eq!(
            long_name("a.B", "f", "(I[Ljava/lang/String;J)V"),
            "Java_a_B_f__I_3Ljava_lang_String_2J"
        );
        assert_eq!(long_name("a.B", "f", "()V"), "Java_a_B_f__");
    }

    #[test]
    fn signatures() {
        assert_eq!(split_params("(I[JLa/B;[[La/C;Z)V"), ["I", "[J", "La/B;", "[[La/C;", "Z"]);
        assert_eq!(
            rust_signature("a.B", "f", "(ILjava/lang/String;[I)Z", false),
            "#[unsafe(no_mangle)] pub extern \"system\" fn Java_a_B_f(env: *mut JNIEnv, this: jobject, a0: jint, a1: jstring, a2: jintArray) -> jboolean"
        );
        assert_eq!(
            rust_signature("a.B", "g", "()V", true),
            "#[unsafe(no_mangle)] pub extern \"system\" fn Java_a_B_g(env: *mut JNIEnv, class: jclass)"
        );
    }
}
