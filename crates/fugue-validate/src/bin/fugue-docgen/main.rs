//! `fugue-docgen` — single-source-of-truth doc generator.
//!
//! The reference docs carry fenced regions whose facts the compiler already
//! knows (stage arity, argument dimensions, operator precedence, chord/scale
//! tables). Hand-maintaining those is how docs drift from the build. This tool
//! regenerates each region *in place* from the compiler's own tables, leaving
//! all surrounding prose untouched.
//!
//! ```text
//! <!-- docgen:stages group=filters -->   ← open marker (names the emitter)
//! ...generated table (rewritten each run)...
//! <!-- /docgen:stages -->                ← close marker
//! ```
//!
//! Markdown and HTML both use `<!-- -->`, so the same markers work in either;
//! the targets are `docs/CHEATSHEET.md` and the page's `host/web/static/cheatsheet.html`.
//!
//! Modes:
//!   - `check` (default) — regenerate in memory and diff against disk. Any
//!     drift exits non-zero. A test does the same.
//!   - `write` — rewrite the generated regions on disk.
//!   - `print <emitter> [k=v ...]` — dump one emitter's output to stdout (for
//!     eyeballing a section while authoring).

mod example;
mod library;
mod marker;
mod mininotation;
mod precedence;
mod stages;
mod tonal;
mod transforms;
mod wrong_names;

use marker::Directive;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// Docs that carry generated regions. Each is a normal authored file; only the
/// `<!-- docgen:… -->` regions inside it are rewritten.
const TARGETS: &[&str] = &[
    "docs/CHEATSHEET.md",
    "host/web/static/cheatsheet.html",
];

/// Route a directive to its emitter by name.
fn dispatch(dir: &Directive) -> Result<String, String> {
    match dir.name.as_str() {
        "stages" => stages::emit(dir),
        "precedence" => precedence::emit(dir),
        "tonal" => tonal::emit(dir),
        "transforms" => transforms::emit(dir),
        "mininotation" => mininotation::emit(dir),
        "example" => example::emit(dir),
        "library" => library::emit(dir),
        "wrong-names" => wrong_names::emit(dir),
        other => Err(format!("unknown docgen emitter `{other}`")),
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let mode = args.get(1).map(String::as_str).unwrap_or("check");
    let code = match mode {
        "check" => run(false),
        "write" => run(true),
        "print" => print_one(&args[2..]),
        other => {
            eprintln!("usage: fugue-docgen [check | write | print <emitter> [k=v ...]]");
            eprintln!("unknown mode `{other}`");
            2
        }
    };
    std::process::exit(code);
}

/// Expand every target. In `write` mode, rewrite drifted files; otherwise
/// report drift and exit non-zero. Exit: 0 = clean, 1 = drift (check only),
/// 2 = I/O or emitter error.
fn run(write: bool) -> i32 {
    let root = workspace_root();
    let mut drift = false;
    let mut failed = false;
    for rel in TARGETS {
        let path = root.join(rel);
        let src = match std::fs::read_to_string(&path) {
            Ok(s) => s,
            Err(e) => {
                eprintln!("{rel}: {e}");
                failed = true;
                continue;
            }
        };
        let out = match marker::expand(&src, &dispatch) {
            Ok(o) => o,
            Err(e) => {
                eprintln!("{rel}: {e}");
                failed = true;
                continue;
            }
        };
        if out == src {
            continue;
        }
        if write {
            match std::fs::write(&path, &out) {
                Ok(()) => println!("wrote {rel}"),
                Err(e) => {
                    eprintln!("{rel}: {e}");
                    failed = true;
                }
            }
        } else {
            eprintln!("DRIFT: {rel} — generated regions are stale; run `cargo run -p fugue-validate --bin fugue-docgen -- write`");
            drift = true;
        }
    }
    if failed {
        2
    } else if drift {
        1
    } else {
        0
    }
}

/// `print <emitter> [k=v ...]` — run one emitter and print its body.
fn print_one(args: &[String]) -> i32 {
    let Some(name) = args.first() else {
        eprintln!("usage: print <emitter> [k=v ...]");
        return 2;
    };
    let mut a = HashMap::new();
    for kv in &args[1..] {
        if let Some((k, v)) = kv.split_once('=') {
            a.insert(k.to_string(), v.to_string());
        }
    }
    match dispatch(&Directive { name: name.clone(), args: a }) {
        Ok(s) => {
            println!("{s}");
            0
        }
        Err(e) => {
            eprintln!("{e}");
            2
        }
    }
}

/// Repo root, relative to this crate's manifest (`crates/fugue-validate`).
fn workspace_root() -> PathBuf {
    let here = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    here.canonicalize().unwrap_or(here)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Anti-drift gate. Every generated region in every target doc must already
    /// equal what the emitters produce, so doc drift fails `cargo test --workspace`.
    /// Fix a failure with `cargo run -p fugue-validate --bin fugue-docgen -- write`.
    #[test]
    fn targets_have_no_drift() {
        let root = workspace_root();
        for rel in TARGETS {
            let path = root.join(rel);
            let src = std::fs::read_to_string(&path)
                .unwrap_or_else(|e| panic!("docgen target `{rel}` unreadable: {e}"));
            let out = marker::expand(&src, &dispatch)
                .unwrap_or_else(|e| panic!("docgen target `{rel}`: {e}"));
            assert!(
                out == src,
                "DRIFT in `{rel}`: generated regions are stale.\n\
                 Run `cargo run -p fugue-validate --bin fugue-docgen -- write` to regenerate."
            );
        }
    }
}
