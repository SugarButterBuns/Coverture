//! `log` facade → logcat (`__android_log_write`), and a panic hook that logs panics.

use std::ffi::{CString, c_char, c_int};

use log::{Level, LevelFilter, Log, Metadata, Record};

#[link(name = "log")]
unsafe extern "C" {
    fn __android_log_write(prio: c_int, tag: *const c_char, text: *const c_char) -> c_int;
}

const ANDROID_LOG_VERBOSE: c_int = 2;
const ANDROID_LOG_DEBUG: c_int = 3;
const ANDROID_LOG_INFO: c_int = 4;
const ANDROID_LOG_WARN: c_int = 5;
const ANDROID_LOG_ERROR: c_int = 6;

/// The logcat tag prefix; records get `Coverture` or `Coverture/<target crate>`.
const TAG: &str = "Coverture";

struct Logcat;

/// Writes `text` to logcat, splitting it into chunks below logcat's ~4 KiB line limit.
pub(crate) fn write(prio: c_int, tag: &str, text: &str) {
    let tag = CString::new(tag.replace('\0', "?")).unwrap_or_default();
    let mut rest = text;
    while !rest.is_empty() {
        let mut end = rest.len().min(3800);
        if end < rest.len() {
            // Prefer splitting at a newline, and never inside a UTF-8 sequence.
            if let Some(nl) = rest[..end].rfind('\n').filter(|&n| n > 0) {
                end = nl;
            }
            while !rest.is_char_boundary(end) {
                end -= 1;
            }
        }
        let chunk = CString::new(rest[..end].replace('\0', "?")).unwrap_or_default();
        unsafe { __android_log_write(prio, tag.as_ptr(), chunk.as_ptr()) };
        rest = rest[end..].strip_prefix('\n').unwrap_or(&rest[end..]);
    }
}

impl Log for Logcat {
    fn enabled(&self, metadata: &Metadata) -> bool {
        // Slint, femtovg, symphonia and jni (thread attach) are chatty at debug level.
        let t = metadata.target();
        if t.starts_with("femtovg") || t.starts_with("i_slint") || t.starts_with("symphonia") || t == "jni" || t.starts_with("jni::") {
            return metadata.level() <= Level::Info;
        }
        true
    }

    fn log(&self, record: &Record) {
        if !self.enabled(record.metadata()) {
            return;
        }
        let prio = match record.level() {
            Level::Error => ANDROID_LOG_ERROR,
            Level::Warn => ANDROID_LOG_WARN,
            Level::Info => ANDROID_LOG_INFO,
            Level::Debug => ANDROID_LOG_DEBUG,
            Level::Trace => ANDROID_LOG_VERBOSE,
        };
        let krate = record.target().split("::").next().unwrap_or("");
        let tag = match krate {
            "" | "coverture_android" | "coverture" => TAG.to_string(),
            k => format!("{TAG}/{k}"),
        };
        write(prio, &tag, &record.args().to_string());
    }

    fn flush(&self) {}
}

static LOGGER: Logcat = Logcat;

/// Installs the logcat logger and the panic hook (idempotent).
pub(crate) fn init() {
    if log::set_logger(&LOGGER).is_ok() {
        log::set_max_level(if cfg!(debug_assertions) { LevelFilter::Debug } else { LevelFilter::Info });
        let default_hook = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            let thread = std::thread::current();
            let name = thread.name().unwrap_or("<unnamed>");
            let backtrace = std::backtrace::Backtrace::force_capture();
            write(ANDROID_LOG_ERROR, TAG, &format!("panic in thread '{name}': {info}\n{backtrace}"));
            default_hook(info);
        }));
    }
}
