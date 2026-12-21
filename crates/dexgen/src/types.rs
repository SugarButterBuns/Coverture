//! Java type names <-> DEX descriptors.

/// Converts a Java source type name to a descriptor:
/// `int` -> `I`, `java.lang.String[]` -> `[Ljava/lang/String;`,
/// `android.media.session.MediaSession$Callback` -> `Landroid/media/session/MediaSession$Callback;`.
pub fn descriptor(java: &str) -> String {
    let java = java.trim();
    let mut base = java;
    let mut dims = 0;
    while let Some(b) = base.strip_suffix("[]") {
        base = b.trim_end();
        dims += 1;
    }
    let mut out = "[".repeat(dims);
    match base {
        "void" => out.push('V'),
        "boolean" => out.push('Z'),
        "byte" => out.push('B'),
        "short" => out.push('S'),
        "char" => out.push('C'),
        "int" => out.push('I'),
        "long" => out.push('J'),
        "float" => out.push('F'),
        "double" => out.push('D'),
        class => {
            out.push('L');
            out.push_str(&class.replace('.', "/"));
            out.push(';');
        }
    }
    out
}

/// `(params)ret` method descriptor from Java type names.
pub fn method_descriptor<S: AsRef<str>>(params: &[S], ret: &str) -> String {
    let mut d = String::from("(");
    for p in params {
        d.push_str(&descriptor(p.as_ref()));
    }
    d.push(')');
    d.push_str(&descriptor(ret));
    d
}

/// Shorty character of a descriptor (`L` for all references, arrays included).
pub fn shorty_char(desc: &str) -> char {
    match desc.as_bytes()[0] {
        b'[' | b'L' => 'L',
        c => c as char,
    }
}

/// Number of 32-bit registers a value of this descriptor occupies.
pub fn reg_width(desc: &str) -> u16 {
    match desc.as_bytes()[0] {
        b'J' | b'D' => 2,
        b'V' => 0,
        _ => 1,
    }
}

/// Checks that a descriptor is well formed (`V` only allowed if `allow_void`).
pub fn is_valid_descriptor(desc: &str, allow_void: bool) -> bool {
    let b = desc.as_bytes();
    let mut i = 0;
    while i < b.len() && b[i] == b'[' {
        i += 1;
    }
    if i > 255 || i >= b.len() {
        return false;
    }
    match b[i] {
        b'V' => allow_void && i == 0 && b.len() == 1,
        b'Z' | b'B' | b'S' | b'C' | b'I' | b'J' | b'F' | b'D' => i + 1 == b.len(),
        b'L' => {
            let body = &desc[i + 1..];
            let Some(name) = body.strip_suffix(';') else { return false };
            !name.is_empty()
                && name.split('/').all(is_valid_simple_name)
        }
        _ => false,
    }
}

/// A DEX "SimpleName" restricted to what Java source can produce plus `$`.
pub fn is_valid_simple_name(s: &str) -> bool {
    !s.is_empty()
        && s.chars().all(|c| c.is_alphanumeric() || c == '_' || c == '$' || c == '-')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn descriptors() {
        assert_eq!(descriptor("void"), "V");
        assert_eq!(descriptor("long"), "J");
        assert_eq!(descriptor("int[]"), "[I");
        assert_eq!(descriptor("java.lang.String[][]"), "[[Ljava/lang/String;");
        assert_eq!(
            descriptor("android.media.session.MediaSession$Callback"),
            "Landroid/media/session/MediaSession$Callback;"
        );
        assert_eq!(
            method_descriptor(&["int", "int", "android.content.Intent"], "void"),
            "(IILandroid/content/Intent;)V"
        );
        assert_eq!(method_descriptor::<&str>(&[], "boolean"), "()Z");
    }

    #[test]
    fn validity() {
        assert!(is_valid_descriptor("Ljava/lang/Object;", false));
        assert!(is_valid_descriptor("[[J", false));
        assert!(!is_valid_descriptor("V", false));
        assert!(is_valid_descriptor("V", true));
        assert!(!is_valid_descriptor("[V", true));
        assert!(!is_valid_descriptor("Ljava//Object;", false));
        assert!(!is_valid_descriptor("Lfoo", false));
        assert!(!is_valid_descriptor("Q", false));
    }

    #[test]
    fn widths_and_shorty() {
        assert_eq!(reg_width("J"), 2);
        assert_eq!(reg_width("D"), 2);
        assert_eq!(reg_width("[J"), 1);
        assert_eq!(reg_width("I"), 1);
        assert_eq!(shorty_char("[I"), 'L');
        assert_eq!(shorty_char("Z"), 'Z');
    }
}
