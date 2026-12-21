//! # Coverture's generated DEX classes
//!
//! [`all_classes`] returns the [`ClassSpec`] of every class in the APK's
//! `classes.dex` (written by `dexgen`, packaged by `apkbuild`). Two groups:
//!
//! - **Components** ([`components`]): the classes named in
//!   `android/AndroidManifest.xml`. Their names are kept from the original
//!   Kotlin app (widgets, shortcuts, Tasker configs and media-button routing
//!   refer to them). Each has a public no-arg constructor, loads
//!   `lib`[`LIBRARY_NAME`]`.so` in its static initializer, and forwards its
//!   lifecycle to Rust.
//! - **Helpers** ([`helpers`], package [`HELPER_PACKAGE`]): small classes Rust
//!   instantiates through JNI to receive callbacks (listeners, runnables,
//!   framework abstract classes that `java.lang.reflect.Proxy` can't
//!   implement). Each carries a `long nativeHandle` set by its constructor
//!   (the last constructor parameter), so Rust can find the owning object.
//!
//! ## Conventions
//!
//! - `SuperThenNative` lifecycle methods call `super` first, then a
//!   `private native` method named `native` + the capitalised method name
//!   (`onCreate` → `nativeOnCreate`). Used where the framework requires the
//!   super call (it throws `SuperNotCalledException` otherwise) or where super
//!   does needed work (e.g. `onSaveInstanceState` saving window state).
//! - Plain `Native` methods replace the framework implementation entirely.
//!   Rust can still run the framework's version through JNI's
//!   `CallNonvirtual<Type>Method` with the superclass (e.g. to fall back to
//!   `Activity.onBackPressed`, or `View.onKeyDown` for unhandled keys).
//! - No native method is overloaded, so the JNI short name
//!   ([`jni::short_name`]) is always the symbol to export.
//! - A native method that the framework calls but Rust doesn't export throws
//!   `UnsatisfiedLinkError` *at call time*; `apkbuild jni-symbols` lists all of
//!   them with Rust signatures.
//!
//! ## Adding a class or method
//!
//! Add a `ClassSpec` to [`components::all`] or [`helpers::all`] (or a method
//! to an existing one), e.g.
//!
//! ```
//! use dexgen::{ClassSpec, ConstructorSpec, FieldSpec, MethodSpec};
//! let spec = ClassSpec::new("org.oxycblt.auxio.rust.NativeAudioFocusListener", "java.lang.Object")
//!     .implements("android.media.AudioManager$OnAudioFocusChangeListener")
//!     .field(FieldSpec::instance("nativeHandle", "long"))
//!     .constructor(ConstructorSpec::new(&[] as &[&str], &["nativeHandle"]))
//!     .method(MethodSpec::native("onAudioFocusChange", &["int"], "void"));
//! let symbols = stubs::native_symbols_of(&[spec]);
//! assert_eq!(symbols[0].symbol, "Java_org_oxycblt_auxio_rust_NativeAudioFocusListener_onAudioFocusChange");
//! ```
//!
//! then implement the printed symbol in Rust. `cargo test -p coverture-stubs`
//! checks the new spec compiles to a valid DEX and has no overloaded natives;
//! `cargo run -p apkbuild -- check-stubs` additionally checks every
//! superclass/interface/overridden method against the SDK's `android.jar`.

pub mod components;
pub mod helpers;
pub mod jni;

pub use dexgen::{ClassSpec, ConstructorSpec, FieldSpec, MethodSpec};

/// The native library every component loads: `libcoverture.so`.
pub const LIBRARY_NAME: &str = "coverture";

/// Java package of the generic helper classes.
pub const HELPER_PACKAGE: &str = "org.oxycblt.auxio.rust";

/// Every class of `classes.dex`: components first, then helpers.
pub fn all_classes() -> Vec<ClassSpec> {
    let mut v = components::all();
    v.extend(helpers::all());
    v
}

/// A native method the Rust library must export.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NativeSymbol {
    /// Java name of the declaring class.
    pub class: String,
    /// Java method name.
    pub method: String,
    /// Method descriptor, e.g. `(Landroid/os/Bundle;)V`.
    pub descriptor: String,
    pub is_static: bool,
    /// JNI short name to export, e.g. `Java_org_oxycblt_auxio_MainActivity_nativeOnCreate`.
    pub symbol: String,
    /// A ready-to-paste Rust function header using `jni-sys` types.
    pub rust_signature: String,
}

/// The native symbols of `classes`.
pub fn native_symbols_of(classes: &[ClassSpec]) -> Vec<NativeSymbol> {
    classes
        .iter()
        .flat_map(|c| c.native_methods())
        .map(|n| {
            let descriptor = n.descriptor();
            NativeSymbol {
                symbol: jni::short_name(&n.class, &n.name),
                rust_signature: jni::rust_signature(&n.class, &n.name, &descriptor, n.is_static),
                class: n.class,
                method: n.name,
                descriptor,
                is_static: n.is_static,
            }
        })
        .collect()
}

/// The native symbols of [`all_classes`].
pub fn native_symbols() -> Vec<NativeSymbol> {
    native_symbols_of(&all_classes())
}

/// Java type names used by the specs.
pub mod t {
    pub const VOID: &str = "void";
    pub const BOOLEAN: &str = "boolean";
    pub const INT: &str = "int";
    pub const LONG: &str = "long";
    pub const FLOAT: &str = "float";
    pub const INT_ARRAY: &str = "int[]";
    pub const OBJECT: &str = "java.lang.Object";
    pub const OBJECT_ARRAY: &str = "java.lang.Object[]";
    pub const STRING: &str = "java.lang.String";
    pub const STRING_ARRAY: &str = "java.lang.String[]";
    pub const CHAR_SEQUENCE: &str = "java.lang.CharSequence";
    pub const METHOD: &str = "java.lang.reflect.Method";
    pub const BUNDLE: &str = "android.os.Bundle";
    pub const HANDLER: &str = "android.os.Handler";
    pub const RESULT_RECEIVER: &str = "android.os.ResultReceiver";
    pub const PFD: &str = "android.os.ParcelFileDescriptor";
    pub const IBINDER: &str = "android.os.IBinder";
    pub const CONTEXT: &str = "android.content.Context";
    pub const INTENT: &str = "android.content.Intent";
    pub const CONTENT_VALUES: &str = "android.content.ContentValues";
    pub const CONFIGURATION: &str = "android.content.res.Configuration";
    pub const URI: &str = "android.net.Uri";
    pub const CURSOR: &str = "android.database.Cursor";
    pub const APPWIDGET_MANAGER: &str = "android.appwidget.AppWidgetManager";
    pub const BROWSER_ROOT: &str = "android.service.media.MediaBrowserService$BrowserRoot";
    pub const BROWSER_RESULT: &str = "android.service.media.MediaBrowserService$Result";
    pub const AUDIO_DEVICE_INFO_ARRAY: &str = "android.media.AudioDeviceInfo[]";
    pub const VIEW: &str = "android.view.View";
    pub const SURFACE_HOLDER: &str = "android.view.SurfaceHolder";
    pub const MOTION_EVENT: &str = "android.view.MotionEvent";
    pub const KEY_EVENT: &str = "android.view.KeyEvent";
    pub const WINDOW_INSETS: &str = "android.view.WindowInsets";
    pub const EDITOR_INFO: &str = "android.view.inputmethod.EditorInfo";
    pub const INPUT_CONNECTION: &str = "android.view.inputmethod.InputConnection";
}

/// `nativeOnCreate` for `onCreate`.
pub fn native_name_for(method: &str) -> String {
    let mut c = method.chars();
    match c.next() {
        Some(f) => format!("native{}{}", f.to_ascii_uppercase(), c.as_str()),
        None => "native".into(),
    }
}

/// `public void <name>(<params>) { super.<name>(...); native<Name>(...); }`.
pub fn lifecycle(name: &str, params: &[&str]) -> MethodSpec {
    MethodSpec::super_then_native(name, params, t::VOID, &native_name_for(name))
}

#[cfg(test)]
mod tests;
