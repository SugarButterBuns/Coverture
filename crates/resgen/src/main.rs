//! resgen: converts the original Android resources into assets for the Rust/Slint app.
//!
//! ```text
//! cargo run -p resgen -- <strings|icons|palettes|check|all> [--res <android res dir>] [--out <crates/app>]
//! ```
//! Defaults: `--res ../original/app/src/main/res` (relative to the workspace root) and
//! `--out crates/app`. Output is deterministic; files are only rewritten when their content changes.

mod android_str;
mod check;
mod colors;
mod icons;
mod palettes;
mod plural;
mod strings;

use std::path::{Path, PathBuf};
use std::process::ExitCode;

pub struct Ctx {
    pub res: PathBuf,
    pub out: PathBuf,
}

impl Ctx {
    /// Write `content` to `path` (creating parent dirs) unless it already has that content.
    pub fn write(&self, path: &Path, content: &str) -> Result<(), String> {
        if std::fs::read(path).ok().as_deref() == Some(content.as_bytes()) {
            return Ok(());
        }
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
        }
        std::fs::write(path, content).map_err(|e| format!("{}: {e}", path.display()))
    }

    /// `values/../java/...` of the original app module.
    pub fn src_main(&self) -> PathBuf {
        self.res.parent().map(Path::to_path_buf).unwrap_or_default()
    }
}

/// Escape for a gettext .po quoted string.
pub fn po_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            '\r' => out.push_str("\\r"),
            c => out.push(c),
        }
    }
    out
}

/// Escape for a Slint string literal: `\\`, `\"`, `\n`; other control characters as `\u{..}`.
pub fn slint_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            c if c.is_control() => out.push_str(&format!("\\u{{{:x}}}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

fn usage() -> ExitCode {
    eprintln!(
        "usage: cargo run -p resgen -- <strings|icons|palettes|check|all> [--res <android res dir>] [--out <crates/app dir>]\n\
         \n  strings   strings.xml -> translations/<lang>/LC_MESSAGES/coverture.po, translations/coverture.pot,\n\
         \x20           ui/generated/strings.slint, src/generated/string_keys.rs\n\
         \x20 icons     drawable/*.xml vector drawables -> ui/icons/*.svg\n\
         \x20 palettes  colors_ui*.xml -> src/generated/palettes.rs\n\
         \x20 check     validate outputs (.po with rspolib, plural rules, SVGs rendered with resvg)\n\
         \x20 all       strings + icons + palettes + check"
    );
    ExitCode::from(2)
}

fn main() -> ExitCode {
    let workspace = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let workspace = workspace.canonicalize().unwrap_or(workspace);
    let mut res = workspace.join("../original/app/src/main/res");
    let mut out = workspace.join("crates/app");
    let mut cmd = None;
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--res" => match args.next() {
                Some(v) => res = PathBuf::from(v),
                None => return usage(),
            },
            "--out" => match args.next() {
                Some(v) => out = PathBuf::from(v),
                None => return usage(),
            },
            "-h" | "--help" => return usage(),
            c if cmd.is_none() && ["strings", "icons", "palettes", "check", "all"].contains(&c) => {
                cmd = Some(c.to_owned())
            }
            _ => return usage(),
        }
    }
    let Some(cmd) = cmd else { return usage() };
    if !res.join("values/strings.xml").exists() {
        eprintln!("error: {} does not look like an Android res directory", res.display());
        return ExitCode::FAILURE;
    }
    let ctx = Ctx { res, out };
    match run(&ctx, &cmd) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

fn run(ctx: &Ctx, cmd: &str) -> Result<(), String> {
    let all = cmd == "all";
    if all || cmd == "strings" {
        let s = strings::run(ctx)?;
        println!(
            "strings: {} translatable + {} non-translatable strings, {} plurals, {} languages, {} dropped translations",
            s.strings,
            s.untranslatable,
            s.plurals,
            s.languages.len(),
            s.dropped.len()
        );
        for (l, n, p) in &s.per_lang {
            println!("  {l}: {n} strings, {p} plurals");
        }
        for r in &s.renames {
            println!("  renamed Slint identifier: {r}");
        }
    }
    if all || cmd == "icons" {
        let s = icons::run(ctx)?;
        println!("icons: {} SVGs written ({} monochrome, {} multi-colour)", s.written.len(), s.mono, s.multi.len());
        for m in &s.multi {
            println!("  multi-colour: {m}");
        }
        for w in &s.notes {
            println!("  note: {w}");
        }
    }
    if all || cmd == "palettes" {
        let s = palettes::run(ctx)?;
        println!("palettes: {} accents ({}), {} roles, {} black-override roles", s.accents.len(), s.accents.join(", "), s.roles, s.black_roles);
        for n in &s.notes {
            println!("  note: {n}");
        }
    }
    if all || cmd == "check" {
        check::run(ctx)?;
    }
    Ok(())
}
