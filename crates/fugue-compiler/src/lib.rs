//! **fugue** — a small, opinionated DSP language built on the
//! [`fugue_kernel`] kernel. Faust-shaped surface, Rust-native.
//!
//! See `docs/CHEATSHEET.md` for the full reference, `docs/SPEC.md` for
//! the language's shape, and `docs/DESIGN.md` for the design notes.
//!
//! # The grammar at a glance
//!
//! ```text
//! tempo = 92bpm
//!
//! process kick(gate) {
//!     freq  = param.log(40Hz, 200Hz) 55Hz
//!     decay = param.log(80ms, 300ms) 108ms
//!     gain  = param.lin(0, 1)        0.57
//!
//!     env = ar(2ms, decay, gate)
//!     out = sine(freq) * env * gain
//! }
//!
//! "1 ~ ~ ~ 1 ~ ~ 1" -> kick
//! ```
//!
//! # Pipeline
//!
//! The surface lowers straight to `fugue_module::Module`:
//!
//! - `lexer` / `token` / `parser` / `surface` — the hand-written frontend.
//! - `plan` — resolves the arrangement: the voices, the parameter manifest and
//!   the score's routes. `names` writes in what each name of the file means,
//!   and expands `par` and the `sum` of a list.
//! - `check` — names, arities, units and bank widths.
//! - `lower` — the planned surface AST → `fugue_module::Module` (the graph IR
//!   plus transport / exports / patterns / schedule).
//!
//! For the standard library, see [`fugue_stdlib`].

#![cfg_attr(not(any(test, feature = "std")), no_std)]
#![cfg_attr(not(test), warn(clippy::std_instead_of_core, clippy::std_instead_of_alloc, clippy::alloc_instead_of_core))]
#![forbid(unsafe_code)]

#[macro_use]
extern crate alloc;

pub mod check;
mod euclid;
pub mod fmt;
pub mod ir;
pub mod library;
pub mod lower;
pub mod matrices;
mod names;
pub mod plan;
pub mod stdlib_sigs;
pub mod units;

// Hand-written frontend.
pub mod lexer;
pub mod parser;
pub mod surface;
pub mod token;

// Re-export the IR contract so consumers can write `fugue_compiler::Patch` and friends
// without depending on `fugue-module` directly.
use alloc::{string::{String, ToString}, vec::Vec};
pub use fugue_module as ir_graph;

/// Upper bounds on the literals that size an allocation, a loop or a
/// recursion while a patch compiles or its engine is built. Each sits far
/// above anything a patch in the tree uses (noted per item); past it the
/// compiler refuses the literal with a message naming the bound, instead of
/// running out of memory or stack.
pub mod limits {
    /// `voices N`: the polyphony pool, one engine clone per voice. Largest in
    /// the tree: 12.
    pub const VOICES: u32 = 64;
    /// `@n(x)`: samples of fixed delay, one buffer of that length. Matches the
    /// `tape` stage's buffer (`1 << 21`, about 43.7 s at 48 kHz). Largest in
    /// the tree: 432,000.
    pub const AT_DELAY_SAMPLES: u64 = 1 << 21;
    /// Lanes of a bank: `fan(N)`, `par(i, N, …)` of signals, and each side of a matrix,
    /// `hadamard`, `householder` or written out. Largest in the tree: 32.
    pub const LANES: usize = 64;
    /// Numbers in a table, a list of constants that is only picked from.
    pub const TABLE: usize = 1 << 12;
    /// Expressions worked out for the numbers of one file's tables, all of them
    /// together: a table of 4,096 sums of 32 sines is 1,200,000.
    pub const TABLE_WORK: usize = 1 << 21;
    /// Sums done to find how long one delay can get: its nodes, times every combination of
    /// the items it picks, or times its picks squared if that is more. Four lists of eight are 50,000.
    pub const TIME_WORK: usize = 1 << 18;
    /// `tempo`, in bpm. Largest in the tree: 240.
    pub const TEMPO_BPM: f64 = 1000.0;
    /// Every integer argument of a pattern combinator (`fast`'s ratio,
    /// `iter`, `every`, `chunk`, `swing_by`, `n`), each side of an `a/b`
    /// ratio included, so cycle arithmetic stays far from overflow and
    /// `iter(n)`'s n copies stay small. Largest in the tree: 100
    /// (`swing_by(4/100, 4)`).
    pub const PATTERN_INT: i64 = 1024;
    /// Nodes of one pattern's tree, or more: a quote with `a(k,n)` steps written
    /// out counts as its atoms. `off`, `every` and their like each
    /// hold two copies of what they apply to, so a pipeline of them doubles at
    /// every step. Largest in the tree: 57.
    pub const PATTERN_NODES: usize = 1 << 14;
    /// How deep one pattern's tree nests, its quote counted. The reader of a compiled patch
    /// stops at 264 levels (`DEPTH` in `fugue_module::wire`), and the list the patterns are
    /// in is one of them. Largest in the tree: 11.
    pub const PATTERN_NESTING: usize = 263;
    /// Characters of a quote with its `a(k,n)` steps written out, which multiply
    /// when they nest. No piece in the tree has one.
    pub const QUOTE: usize = 1 << 14;
    /// Nodes of one file's graphs, before voices are copied. A line of a 64-lane
    /// bank through a matrix is 8,000, so lines multiply. Largest in the tree: 2,148.
    pub const NODES: usize = 1 << 15;
    /// `octave(k)`: |k|. Ten octaves span the audible band.
    pub const OCTAVES: i64 = 10;
    /// Nesting depth of brackets, calls and unary minus in one expression,
    /// so the recursive parser and the passes after it cannot overflow the
    /// stack.
    pub const NESTING: usize = 256;
}

/// A diagnostic emitted from any stage of `compile`. The `span` is a byte
/// range into the source string.
#[derive(Debug, Clone, PartialEq)]
pub struct Diagnostic {
    pub message: String,
    pub span: surface::Span,
}

impl Diagnostic {
    pub(crate) fn new(span: surface::Span, message: impl Into<String>) -> Self {
        Self { message: message.into(), span }
    }
}

/// Parse + plan + lower a `.fugue` source into a `fugue_module::Module`
/// — the form the engine runs.
pub fn compile_to_module(src: &str) -> Result<fugue_module::Module, Vec<Diagnostic>> {
    let file = parser::parse(src).map_err(|e| vec![Diagnostic::new(e.span, format!("parse: {}", e.message))])?;
    lower::lower(&plan::plan(&file)?)
}

/// Parse, type-check, and lower fugue source into a `LoweredPatch`: the
/// module's signal graph (`Module::signal`, every voice's graph side by side)
/// without the score. Callers that need the arrangement — routes, patterns,
/// transport — use [`compile_to_module`].
pub fn compile(src: &str) -> Result<lower::LoweredPatch, Vec<Diagnostic>> {
    Ok(lower::LoweredPatch { ir: compile_to_module(src)?.signal })
}

/// Render a batch of surface diagnostics into a human-readable, multi-line
/// string with `line:col` and a caret underline — the form the playground and
/// `fugue-play` show the user. Rendering here, against the exact `src` that
/// failed, keeps every frontend free of span→coordinate mapping.
///
/// ```text
/// error: parse: unclosed `(`: expected `)`, found `}`
///   --> line 2, col 13
///   |
/// 2 |   out = sine(440
///   |             ^
/// ```
pub fn render_diagnostics(src: &str, diags: &[Diagnostic]) -> String {
    diags
        .iter()
        .map(|d| render_one(src, d))
        .collect::<Vec<_>>()
        .join("\n")
}

fn render_one(src: &str, d: &Diagnostic) -> String {
    // A span is a byte range; snap both ends back onto char boundaries so a
    // span that lands inside a multi-byte char cannot make a slice panic.
    let floor = |mut i: usize| {
        i = i.min(src.len());
        while !src.is_char_boundary(i) {
            i -= 1;
        }
        i
    };
    let start = floor(d.span.start);
    let end = floor(d.span.end.max(start));

    // The line containing the primary span start.
    let line_start = src[..start].rfind('\n').map(|i| i + 1).unwrap_or(0);
    let line_end = src[start..].find('\n').map(|i| start + i).unwrap_or(src.len());
    let line_text = &src[line_start..line_end];

    let line_no = src[..line_start].bytes().filter(|&b| b == b'\n').count() + 1;
    let lead = src[line_start..start].chars().count(); // chars before the caret
    let col = lead + 1; // 1-based

    // Caret width: char span of the offending slice, clamped to this line, ≥1.
    let span_chars = src[start..end].chars().count();
    let line_chars = line_text.chars().count();
    let carets = span_chars.min(line_chars.saturating_sub(lead)).max(1);

    let num = line_no.to_string();
    let gw = num.len();
    let ind = " ".repeat(gw);
    format!(
        "error: {msg}\n\
         {ind} --> line {line_no}, col {col}\n\
         {ind} |\n\
         {num} | {line_text}\n\
         {ind} | {caret_pad}{carets}",
        msg = d.message,
        caret_pad = " ".repeat(lead),
        carets = "^".repeat(carets),
    )
}

#[cfg(test)]
mod render_tests {
    use super::*;

    #[test]
    fn caret_lands_on_the_offending_span() {
        // span over "fg" on the second line (bytes 7..9).
        let src = "ab\ncde fg\n";
        let d = Diagnostic { message: "boom".into(), span: 7..9 };
        let r = render_diagnostics(src, &[d]);
        assert!(r.contains("error: boom"), "{r}");
        assert!(r.contains("--> line 2, col 5"), "{r}");
        // two carets under the two-char span.
        assert!(r.lines().last().unwrap().trim_start().ends_with("^^"), "{r}");
    }

    #[test]
    fn real_parse_error_renders_with_location_and_caret() {
        let src = "process k(trig) {\n  out = sine(440\n}\n";
        let errs = compile_to_module(src).expect_err("missing `)` must fail");
        let r = render_diagnostics(src, &errs);
        assert!(r.starts_with("error:"), "{r}");
        assert!(r.contains("--> line"), "{r}");
        assert!(r.contains('^'), "{r}");
        // The first line is the message itself.
        assert!(!r.contains("compile failed"), "{r}");
    }

    #[test]
    fn a_span_inside_a_multibyte_char_does_not_panic() {
        let src = "out = \"é\" é";
        for (a, b) in [(7, 8), (8, 9), (10, 12), (11, 40)] {
            let r = render_diagnostics(src, &[Diagnostic { message: "m".into(), span: a..b }]);
            assert!(r.contains("--> line 1"), "{r}");
        }
    }

    #[test]
    fn eof_span_does_not_panic() {
        let src = "process";
        let d = Diagnostic { message: "unexpected end".into(), span: src.len()..src.len() };
        let r = render_diagnostics(src, &[d]);
        assert!(r.contains("--> line 1"), "{r}");
    }
}
