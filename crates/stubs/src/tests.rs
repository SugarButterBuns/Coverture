use crate::*;
use std::collections::HashSet;

#[test]
fn all_classes_compile_to_valid_dex() {
    let dex = dexgen::write_dex(&all_classes()).expect("specs are valid");
    let classes = dexgen::verify::check(&dex).expect("dex is well formed");
    assert_eq!(classes.len(), all_classes().len());
}

#[test]
fn no_overloaded_natives_and_unique_symbols() {
    let syms = native_symbols();
    let mut seen = HashSet::new();
    for s in &syms {
        assert!(seen.insert(s.symbol.clone()), "overloaded native (needs JNI long name): {}", s.symbol);
    }
    assert!(syms.iter().any(|s| s.symbol == "Java_org_oxycblt_auxio_Auxio_nativeOnCreate"));
    assert!(syms.iter().any(|s| s.symbol == "Java_org_oxycblt_auxio_MainActivity_nativeOnCreate"));
    assert!(syms.iter().any(|s| s.symbol == "Java_org_oxycblt_auxio_rust_NativeRunnable_run"));
}

#[test]
fn components_have_public_noarg_constructors() {
    for c in components::all() {
        assert!(c.constructors.iter().any(|k| k.super_params.is_empty() && k.fields.is_empty()), "{}", c.name);
        assert_eq!(c.load_library.as_deref(), Some(LIBRARY_NAME));
    }
}

#[test]
fn helpers_carry_native_handle() {
    for c in helpers::all() {
        assert!(c.name.starts_with(HELPER_PACKAGE));
        assert!(c.fields.iter().any(|f| f.name == helpers::HANDLE_FIELD && f.ty == "long"), "{}", c.name);
        assert!(c.constructors.iter().all(|k| k.fields.last().map(String::as_str) == Some(helpers::HANDLE_FIELD)));
    }
}

/// Every `org.oxycblt.*` class the manifest names exists, and vice versa for
/// components.
#[test]
fn manifest_components_exist() {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../android/AndroidManifest.xml");
    let Ok(manifest) = std::fs::read_to_string(path) else {
        eprintln!("manifest not found; skipping");
        return;
    };
    let names: HashSet<String> = all_classes().into_iter().map(|c| c.name).collect();
    let mut referenced = HashSet::new();
    for part in manifest.split("android:name=\"").skip(1) {
        let name = &part[..part.find('"').unwrap()];
        if name.starts_with("org.oxycblt.") {
            assert!(names.contains(name), "manifest names {name}, which has no stub");
            referenced.insert(name.to_string());
        }
    }
    for c in components::all() {
        assert!(referenced.contains(&c.name), "component {} is not in the manifest", c.name);
    }
}
