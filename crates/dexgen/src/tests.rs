//! Whole-file tests: structure (via `verify`), exact bytecode of the
//! trampolines, error reporting, and `dexdump` from the Android SDK.

use crate::{access, verify, write_dex, ClassSpec, ConstructorSpec, FieldSpec, MethodSpec};
use std::path::PathBuf;

const NONE: &[&str] = &[];

fn sample() -> Vec<ClassSpec> {
    vec![
        // Subclass first on purpose: the writer must reorder class_defs.
        ClassSpec::new("com.example.Sub", "com.example.Base")
            .constructor(ConstructorSpec::default())
            .method(MethodSpec::native("tick", NONE, "void")),
        ClassSpec::new("com.example.Base", "android.app.Activity")
            .load_library("example")
            .constructor(ConstructorSpec::default())
            .method(MethodSpec::super_then_native("onCreate", &["android.os.Bundle"], "void", "nativeOnCreate"))
            .method(MethodSpec::super_then_native(
                "onActivityResult",
                &["int", "int", "android.content.Intent"],
                "void",
                "nativeOnActivityResult",
            ))
            .method(MethodSpec::native("onBackPressed", NONE, "void"))
            .method(MethodSpec::native("helper", &["long", "double", "java.lang.String[]"], "int").static_())
            .method(MethodSpec::native_only("query", &["long", "int"], "long", "nativeQuery"))
            .method(MethodSpec::native_only("make", &["int"], "java.lang.Object", "nativeMake").static_())
            .method(MethodSpec::super_then_native("onKeyDown", &["int", "android.view.KeyEvent"], "boolean", "nativeOnKey"))
            .method(MethodSpec::native_only("onKeyUp", &["int", "android.view.KeyEvent"], "boolean", "nativeOnKey")),
        ClassSpec::new("com.example.Handler", "java.lang.Object")
            .implements("java.lang.reflect.InvocationHandler")
            .field(FieldSpec::instance("nativeHandle", "long"))
            .field(FieldSpec::static_("counter", "int"))
            .constructor(ConstructorSpec::new(NONE, &["nativeHandle"]))
            .method(MethodSpec::native(
                "invoke",
                &["java.lang.Object", "java.lang.reflect.Method", "java.lang.Object[]"],
                "java.lang.Object",
            )),
        ClassSpec::new("com.example.View", "android.view.SurfaceView")
            .implements("android.view.SurfaceHolder$Callback")
            .implements("android.view.Choreographer$FrameCallback")
            .field(FieldSpec::instance("nativeHandle", "long"))
            .field(FieldSpec::instance("flag", "boolean"))
            .field(FieldSpec::instance("name", "java.lang.String"))
            .constructor(ConstructorSpec::new(&["android.content.Context"], &["nativeHandle", "flag", "name"]))
            .method(MethodSpec::native("doFrame", &["long"], "void"))
            .method(MethodSpec::native(
                "surfaceChanged",
                &["android.view.SurfaceHolder", "int", "int", "int"],
                "void",
            )),
    ]
}

fn find<'a>(classes: &'a [verify::ClassInfo], desc: &str) -> &'a verify::ClassInfo {
    classes.iter().find(|c| c.descriptor == desc).unwrap_or_else(|| panic!("{desc} missing"))
}

fn method<'a>(c: &'a verify::ClassInfo, name: &str) -> &'a verify::MethodInfo {
    c.methods.iter().find(|m| m.name == name).unwrap_or_else(|| panic!("{name} missing"))
}

#[test]
fn sample_structure() {
    let dex = write_dex(&sample()).unwrap();
    let classes = verify::check(&dex).unwrap();
    assert_eq!(classes.len(), 4);
    let order: Vec<&str> = classes.iter().map(|c| c.descriptor.as_str()).collect();
    let pos = |d: &str| order.iter().position(|x| *x == d).unwrap();
    assert!(pos("Lcom/example/Base;") < pos("Lcom/example/Sub;"));

    let base = find(&classes, "Lcom/example/Base;");
    assert_eq!(base.superclass, "Landroid/app/Activity;");

    // static { System.loadLibrary("example"); }
    let clinit = method(base, "<clinit>");
    assert_eq!(clinit.access, access::STATIC | access::CONSTRUCTOR);
    let (regs, ins, outs, insns) = clinit.code.clone().unwrap();
    assert_eq!((regs, ins, outs), (1, 0, 1));
    assert_eq!(insns.len(), 6); // const-string (2 units), invoke-static (3), return-void (1)
    assert_eq!(insns[0], 0x001a);
    assert_eq!(insns[2], 0x1071);
    assert_eq!(insns[4], 0x0000);
    assert_eq!(insns[5], 0x000e);

    // onCreate: invoke-super {v0, v1}; invoke-direct {v0, v1}; return-void
    let on_create = method(base, "onCreate");
    assert_eq!(on_create.access, access::PUBLIC);
    assert_eq!(on_create.descriptor, "(Landroid/os/Bundle;)V");
    let (regs, ins, outs, insns) = on_create.code.clone().unwrap();
    assert_eq!((regs, ins, outs), (2, 2, 2));
    assert_eq!(insns[0], 0x206f);
    assert_eq!(insns[2], 0x0010);
    assert_eq!(insns[3], 0x2070);
    assert_eq!(insns[5], 0x0010);
    assert_eq!(insns[6], 0x000e);
    let native = method(base, "nativeOnCreate");
    assert_eq!(native.access, access::PRIVATE | access::NATIVE);
    assert!(native.code.is_none());

    // onActivityResult(int,int,Intent): 4 ins, 35c with v0..v3
    let (regs, ins, _, insns) = method(base, "onActivityResult").code.clone().unwrap();
    assert_eq!((regs, ins), (4, 4));
    assert_eq!(insns[0], 0x406f);
    assert_eq!(insns[2], 0x3210);

    // query(long,int)long, NativeOnly: locals 2 for the wide result.
    let (regs, ins, outs, insns) = method(base, "query").code.clone().unwrap();
    assert_eq!((regs, ins, outs), (6, 4, 4));
    assert_eq!(insns[0], 0x4070); // invoke-direct {v2, v3, v4, v5}
    assert_eq!(insns[2], 0x5432);
    assert_eq!(insns[3], 0x000b); // move-result-wide v0
    assert_eq!(insns[4], 0x0010); // return-wide v0

    // static make(int)Object -> invoke-static {v1}; move-result-object v0; return-object v0
    let make = method(base, "make");
    assert_eq!(make.access, access::PUBLIC | access::STATIC);
    let (regs, ins, _, insns) = make.code.clone().unwrap();
    assert_eq!((regs, ins), (2, 1));
    assert_eq!(insns, vec![0x1071, insns[1], 0x0001, 0x000c, 0x0011]);
    assert_eq!(method(base, "nativeMake").access, access::PRIVATE | access::STATIC | access::NATIVE);

    // Shared generated native for onKeyDown/onKeyUp.
    assert_eq!(base.methods.iter().filter(|m| m.name == "nativeOnKey").count(), 1);

    // Static native with wide params.
    let helper = method(base, "helper");
    assert_eq!(helper.access, access::PUBLIC | access::STATIC | access::NATIVE);
    assert_eq!(helper.descriptor, "(JD[Ljava/lang/String;)I");

    // Handler: interface + iput-wide of the handle.
    let handler = find(&classes, "Lcom/example/Handler;");
    assert_eq!(handler.interfaces, vec!["Ljava/lang/reflect/InvocationHandler;"]);
    assert!(handler.fields.contains(&("nativeHandle".into(), "J".into(), access::PUBLIC)));
    assert!(handler.fields.contains(&("counter".into(), "I".into(), access::PUBLIC | access::STATIC)));
    let init = method(handler, "<init>");
    assert_eq!(init.descriptor, "(J)V");
    assert_eq!(init.access, access::PUBLIC | access::CONSTRUCTOR);
    let (regs, ins, outs, insns) = init.code.clone().unwrap();
    assert_eq!((regs, ins, outs), (3, 3, 1));
    assert_eq!(insns[0], 0x1070); // invoke-direct {v0} Object.<init>
    assert_eq!(insns[3], 0x015a); // iput-wide v1, v0
    assert_eq!(insns[5], 0x000e);

    // View: super(Context) then three stores of different kinds.
    let view = find(&classes, "Lcom/example/View;");
    let init = method(view, "<init>");
    assert_eq!(init.descriptor, "(Landroid/content/Context;JZLjava/lang/String;)V");
    let (_, _, _, insns) = init.code.clone().unwrap();
    assert_eq!(insns[0], 0x2070);
    assert_eq!(insns[3], 0x025a); // iput-wide v2, v0
    assert_eq!(insns[5], 0x045c); // iput-boolean v4, v0
    assert_eq!(insns[7], 0x055b); // iput-object v5, v0
}

#[test]
fn deterministic() {
    assert_eq!(write_dex(&sample()).unwrap(), write_dex(&sample()).unwrap());
}

#[test]
fn many_parameters_use_range_and_scratch_registers() {
    let params: Vec<String> = (0..10).map(|_| "long".to_string()).collect();
    let fields: Vec<String> = (0..4).map(|i| format!("f{i}")).collect();
    let mut spec = ClassSpec::new("a.Big", "java.lang.Object");
    for f in &fields {
        spec = spec.field(FieldSpec::instance(f.clone(), "long"));
    }
    spec = spec
        .method(MethodSpec::native_only("many", &params, "void", "nativeMany"))
        .method(MethodSpec::super_then_native("toString", NONE, "java.lang.String", "nativeToString"));
    // A constructor storing nine longs: its ins (19) reach past v15.
    let mut ctor_fields = fields.clone();
    for i in 4..9 {
        let name = format!("g{i}");
        spec = spec.field(FieldSpec::instance(name.clone(), "long"));
        ctor_fields.push(name);
    }
    spec = spec.constructor(ConstructorSpec::new(NONE, &ctor_fields));
    let dex = write_dex(&[spec]).unwrap();
    let classes = verify::check(&dex).unwrap();
    let c = &classes[0];
    let (regs, ins, _, insns) = method(c, "many").code.clone().unwrap();
    assert_eq!((regs, ins), (21, 21));
    assert_eq!(insns[0], 0x1576); // invoke-direct/range, 21 words
    assert_eq!(insns[2], 0); // starting at v0
    let (regs, ins, _, insns) = method(c, "<init>").code.clone().unwrap();
    assert_eq!(ins, 19);
    assert_eq!(regs, 22); // 3 scratch locals
    assert_eq!(insns[0], 0x1070); // invoke-direct {v3} Object.<init>
    assert_eq!(insns[2], 0x0003);
    assert_eq!(insns[3], 0x0008); // move-object/from16 v0, v3
    assert_eq!(insns[4], 3);
    assert_eq!(insns[5], 0x0105); // move-wide/from16 v1, v4
    assert_eq!(insns[6], 4);
    assert_eq!(insns[7], 0x015a); // iput-wide v1, v0
}

#[test]
fn errors() {
    let dup = ClassSpec::new("a.A", "java.lang.Object")
        .method(MethodSpec::native("x", NONE, "void"))
        .method(MethodSpec::native("x", NONE, "void"));
    assert!(write_dex(&[dup]).unwrap_err().0.contains("duplicate method"));

    let clash = ClassSpec::new("a.A", "java.lang.Object")
        .method(MethodSpec::native("nativeX", NONE, "void"))
        .method(MethodSpec::super_then_native("x", NONE, "void", "nativeX"));
    assert!(write_dex(&[clash]).is_err());

    let unknown = ClassSpec::new("a.A", "java.lang.Object").constructor(ConstructorSpec::new(NONE, &["nope"]));
    assert!(write_dex(&[unknown]).unwrap_err().0.contains("unknown field"));

    let st = ClassSpec::new("a.A", "java.lang.Object")
        .method(MethodSpec::super_then_native("x", NONE, "void", "y").static_());
    assert!(write_dex(&[st]).unwrap_err().0.contains("cannot call super"));

    let bad = ClassSpec::new("a.A", "java.lang.Object").method(MethodSpec::native("x", &["void"], "void"));
    assert!(write_dex(&[bad]).is_err());

    let twice = [ClassSpec::new("a.A", "java.lang.Object"), ClassSpec::new("a.A", "java.lang.Object")];
    assert!(write_dex(&twice).unwrap_err().0.contains("defined twice"));

    let cycle = [ClassSpec::new("a.A", "a.B"), ClassSpec::new("a.B", "a.A")];
    assert!(write_dex(&cycle).unwrap_err().0.contains("cycle"));
}

#[test]
fn corruption_is_detected() {
    let mut dex = write_dex(&sample()).unwrap();
    dex[0x80] ^= 1;
    assert!(verify::check(&dex).is_err());
}

#[test]
fn native_methods_listing() {
    let natives = sample()[1].native_methods();
    let names: Vec<&str> = natives.iter().map(|n| n.name.as_str()).collect();
    assert_eq!(
        names,
        ["nativeOnCreate", "nativeOnActivityResult", "onBackPressed", "helper", "nativeQuery", "nativeMake", "nativeOnKey"]
    );
    assert!(natives[3].is_static);
    assert_eq!(natives[0].descriptor(), "(Landroid/os/Bundle;)V");
}

/// Locates `dexdump` in the Android SDK build-tools, if installed.
pub fn find_dexdump() -> Option<PathBuf> {
    let mut roots = Vec::new();
    for var in ["ANDROID_HOME", "ANDROID_SDK_ROOT"] {
        if let Some(v) = std::env::var_os(var) {
            roots.push(PathBuf::from(v));
        }
    }
    if let Some(v) = std::env::var_os("LOCALAPPDATA") {
        roots.push(PathBuf::from(v).join("Android").join("Sdk"));
    }
    if let Some(v) = std::env::var_os("HOME") {
        roots.push(PathBuf::from(v).join("Android").join("Sdk"));
    }
    for root in roots {
        let Ok(rd) = std::fs::read_dir(root.join("build-tools")) else { continue };
        let mut versions: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
        versions.sort();
        for v in versions.into_iter().rev() {
            for exe in ["dexdump.exe", "dexdump"] {
                let p = v.join(exe);
                if p.is_file() {
                    return Some(p);
                }
            }
        }
    }
    None
}

#[test]
fn dexdump_accepts_output() {
    let Some(dexdump) = find_dexdump() else {
        eprintln!("dexdump not found; skipping");
        return;
    };
    let dir = std::env::temp_dir().join(format!("dexgen-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("classes.dex");
    std::fs::write(&path, write_dex(&sample()).unwrap()).unwrap();
    let out = std::process::Command::new(&dexdump).arg("-d").arg(&path).output().unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    let _ = std::fs::remove_dir_all(&dir);
    assert!(out.status.success(), "dexdump failed: {stderr}");
    assert!(!stderr.to_lowercase().contains("fail") && !stderr.contains("ERROR"), "dexdump: {stderr}");
    for needle in [
        "Class descriptor  : 'Lcom/example/Base;'",
        "invoke-super {v0, v1}, Landroid/app/Activity;.onCreate:(Landroid/os/Bundle;)V",
        "invoke-direct {v0, v1}, Lcom/example/Base;.nativeOnCreate:(Landroid/os/Bundle;)V",
        "const-string v0, \"example\"",
        "invoke-static {v0}, Ljava/lang/System;.loadLibrary:(Ljava/lang/String;)V",
        "iput-wide v1, v0, Lcom/example/Handler;.nativeHandle:J",
        "iput-object v5, v0, Lcom/example/View;.name:Ljava/lang/String;",
        "move-result-wide v0",
        "Interfaces        -",
    ] {
        assert!(stdout.contains(needle), "dexdump output lacks `{needle}`:\n{stdout}");
    }
}
