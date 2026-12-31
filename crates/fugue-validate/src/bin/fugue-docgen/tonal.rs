//! Scale + chord dictionary emitter.
//!
//! Emits the identifier vocabulary — the chord-quality and scale-mode *names* a
//! user types — as a run of chips. The names come from a curated list here, and
//! [`coverage`] resolves every one through `fugue-tonal` (the same dictionary
//! the lowerer uses for `scale("c:minor")` / `voicing`), so a renamed or removed
//! name fails `check` rather than leaving a dead identifier. Intervals are
//! intentionally not shown — that's theory the reader looks up, and the surface
//! only needs the spelling.

use crate::marker::{escape_html, Directive};

/// Scale modes to document, canonical spelling, in a teaching order. Each must
/// resolve via [`fugue_tonal::scale_steps`].
const SCALES: &[&str] = &[
    "major",
    "minor",
    "dorian",
    "phrygian",
    "lydian",
    "mixolydian",
    "locrian",
    "harmonicminor",
    "melodicminor",
    "majpent",
    "minpent",
    "chromatic",
];

/// Chord qualities to document — the suffix after the root (`Cm7` → `m7`).
/// `maj` is the bare-root major triad. Each must resolve via
/// [`fugue_tonal::chord_intervals`].
const CHORDS: &[&str] = &[
    "maj", "m", "7", "maj7", "m7", "6", "m6", "9", "maj9", "m9", "11", "m11", "add9", "sus2",
    "sus4", "dim", "dim7", "m7b5", "aug",
];

/// Fail if any documented scale or chord no longer resolves in `fugue-tonal`.
pub fn coverage() -> Result<(), String> {
    let mut errs = Vec::new();
    for s in SCALES {
        if fugue_tonal::scale_steps(s).is_none() {
            errs.push(format!("documented scale `{s}` no longer resolves in fugue-tonal"));
        }
    }
    for c in CHORDS {
        if fugue_tonal::chord_intervals(c).is_none() {
            errs.push(format!("documented chord quality `{c}` no longer resolves in fugue-tonal"));
        }
    }
    if errs.is_empty() { Ok(()) } else { Err(errs.join("\n")) }
}

/// Emit the identifier vocabulary — the names a user types — as a single run of
/// chips. Intervals are deliberately omitted (theory the reader can look up; not
/// what the surface needs). `fmt=html` makes each a click-to-copy chip.
pub fn emit(dir: &Directive) -> Result<String, String> {
    coverage()?;
    let names: &[&str] = match dir.args.get("kind").map(String::as_str) {
        Some("scales") => SCALES,
        Some("chords") => CHORDS,
        Some(other) => return Err(format!("unknown tonal kind `{other}` (use scales|chords)")),
        None => return Err("tonal emitter needs kind=scales or kind=chords".into()),
    };
    let html = dir.args.get("fmt").map(String::as_str) == Some("html");
    let chip = |n: &str| {
        if html {
            format!("<code class=\"cs-copy\">{}</code>", escape_html(n))
        } else {
            format!("`{n}`")
        }
    };
    Ok(names.iter().map(|n| chip(n)).collect::<Vec<_>>().join(" "))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_documented_name_resolves() {
        coverage().unwrap();
    }

    #[test]
    fn emits_name_chips_without_intervals() {
        let mut args = std::collections::HashMap::new();
        args.insert("kind".to_string(), "chords".to_string());
        let md = emit(&Directive { name: "tonal".into(), args }).unwrap();
        assert!(md.starts_with("`maj` `m` `7` `maj7`"), "got: {md}");
        assert!(!md.contains('|'), "name run must not carry an interval table: {md}");
        assert!(!md.contains('0'), "intervals must be gone: {md}");
    }

    #[test]
    fn html_chips_are_clickable() {
        let mut args = std::collections::HashMap::new();
        args.insert("kind".to_string(), "scales".to_string());
        args.insert("fmt".to_string(), "html".to_string());
        let html = emit(&Directive { name: "tonal".into(), args }).unwrap();
        assert!(html.contains("<code class=\"cs-copy\">dorian</code>"), "got: {html}");
    }
}
