//! Stage-table emitter.
//!
//! The compiler's registry (`fugue_compiler::stdlib_sigs::registry`) is the single
//! source of truth for every stage's call: its arguments' names and units, as
//! `StageSig::call` prints them. What it does *not* record is how a stage
//! groups in the docs, whether it is shown piped, and its note — that editorial
//! layer is the hand-written [`SIDECAR`] below.
//!
//! [`coverage`] keeps the two honest: it fails (and so fails `check`) the
//! instant a stage is added to or removed from the registry without a matching
//! sidecar edit.

use crate::marker::{escape_html, Directive};
use fugue_compiler::ir::StageSig;
use fugue_compiler::stdlib_sigs::registry;
use std::collections::{BTreeMap, HashSet};

/// Editorial grouping for the stage tables. Orthogonal to the registry.
#[derive(Clone, Copy, PartialEq)]
enum Group {
    Sources,
    Filters,
    Envelopes,
    Shaping,
    Dynamics,
    Delay,
    Modulation,
    Stereo,
    Composite,
    Math,
    /// Aliases / primitives a user never types directly. Carried in the
    /// sidecar (so coverage stays exhaustive) but never rendered.
    Hidden,
}

impl Group {
    fn title(self) -> &'static str {
        match self {
            Group::Sources => "Sources",
            Group::Filters => "Filters",
            Group::Envelopes => "Envelopes",
            Group::Shaping => "Saturation & shaping",
            Group::Dynamics => "Dynamics",
            Group::Delay => "Delay & reverb",
            Group::Modulation => "Modulation",
            Group::Stereo => "Stereo (mono → stereo)",
            Group::Composite => "Composite voices",
            Group::Math => "Math & utility",
            Group::Hidden => "(hidden)",
        }
    }
}

/// Visible groups, in render order (Math/utility trails as the catch-all).
const VISIBLE: &[Group] = &[
    Group::Sources,
    Group::Filters,
    Group::Envelopes,
    Group::Shaping,
    Group::Dynamics,
    Group::Delay,
    Group::Modulation,
    Group::Stereo,
    Group::Composite,
    Group::Math,
];

fn group_by_key(key: &str) -> Option<Group> {
    Some(match key {
        "sources" => Group::Sources,
        "filters" => Group::Filters,
        "envelopes" => Group::Envelopes,
        "shaping" => Group::Shaping,
        "dynamics" => Group::Dynamics,
        "delay" => Group::Delay,
        "modulation" => Group::Modulation,
        "stereo" => Group::Stereo,
        "composite" => Group::Composite,
        "math" => Group::Math,
        _ => return None,
    })
}

/// One stage's editorial facts.
struct Doc {
    name: &'static str,
    group: Group,
    /// Reads the audio wire from `|>` as its first argument; rendered with a
    /// leading `|> ` and the first arg elided.
    piped: bool,
    note: Option<&'static str>,
}

const fn d(name: &'static str, group: Group, piped: bool, note: Option<&'static str>) -> Doc {
    Doc { name, group, piped, note }
}

#[rustfmt::skip]
const SIDECAR: &[Doc] = &[
    // ── Sources ──────────────────────────────────────────────────────────
    d("saw",        Group::Sources, false, None),
    d("saw_naive",  Group::Sources, false, Some("cheap; aliases above ~2 kHz")),
    d("square",     Group::Sources, false, None),
    d("tri",        Group::Sources, false, Some("bipolar ±1; an LFO at sub-audio rates")),
    d("pulse",      Group::Sources, false, Some("width 0..1 duty")),
    d("sine",       Group::Sources, false, Some("bipolar ±1; an LFO at sub-audio rates")),
    d("phasor",     Group::Sources, false, Some("raw 0..1 ramp")),
    d("noise",      Group::Sources, false, Some("white; seed is a const, and 0 is silent")),
    d("noise_pink", Group::Sources, false, Some("pink, -3 dB/oct")),

    // ── Filters ──────────────────────────────────────────────────────────
    d("lpf",           Group::Filters, true, None),
    d("hpf",           Group::Filters, true, None),
    d("bpf",           Group::Filters, true, None),
    d("ladder",        Group::Filters, true, Some("4-pole ladder low-pass; self-osc near q=1")),
    d("onepole_lp",    Group::Filters, true, Some("pole 0..1, not Hz: nearer 1 is darker")),
    d("allpass_fc",    Group::Filters, true, None),
    d("peak",          Group::Filters, true, Some("parametric bell; gain in dB")),
    d("dc_block",      Group::Filters, true, Some("removes DC offset")),

    // ── Envelopes ────────────────────────────────────────────────────────
    d("ar",         Group::Envelopes, false, None),
    d("adsr",       Group::Envelopes, false, Some("attack on gate-rise or trig-edge; struck by `trig` alone it finishes the attack, then releases")),
    d("env_follow", Group::Envelopes, true, Some("amplitude follower")),
    d("smooth",     Group::Envelopes, true, Some("one-pole glide, 99% of the way after `time`")),

    // ── Saturation & shaping ─────────────────────────────────────────────
    d("tanh",        Group::Shaping, true, Some("soft clip")),
    d("tape_sat",    Group::Shaping, true, Some("asymmetric")),

    // ── Dynamics ─────────────────────────────────────────────────────────
    d("comp_gain", Group::Dynamics, false, Some("a gain ≤ 1, not audio: x * comp_gain(x, …); hard knee")),

    // ── Delay & reverb ───────────────────────────────────────────────────
    d("delay",        Group::Delay, true, Some("fractional, by a parabola through three samples; at most 1.365 s, as all of these but `scan`, `tape` and `fdn8`")),
    d("delay_fb",     Group::Delay, true, Some("feedback, below 1")),
    d("delay_thiran", Group::Delay, true, Some("fractional, by an all-pass: level at every pitch, so a string looped through it keeps its top")),
    d("delay_mod",    Group::Delay, true, Some("modulated tap")),
    d("scan",         Group::Delay, true, Some("the last `len` (a constant or a part of `bar`, at most 4 s), read `pos` back; records while `rec` is above 0.5, else keeps what it has; `pos` wraps at `len`, with a 3.5 ms fade; while recording, a `pos` falling into the head is blended across it (5 ms)")),
    d("tape",         Group::Delay, true, Some("a loop `len` long: `rec` 1 records, 0 keeps what is there; `trig` jumps the playing to `pos`; `speed` 1 as played, 0.5 half, -1 backwards")),
    d("allpass_1",    Group::Delay, true, Some("Schroeder allpass")),
    d("fdn8",         Group::Delay, true, Some("8-line FDN, wet only; damp in Hz; fb below 1 sets the decay")),

    // ── Modulation ───────────────────────────────────────────────────────
    d("tremolo", Group::Modulation, true, None),
    d("vibrato", Group::Modulation, true, None),
    d("chorus",  Group::Modulation, true, None),
    d("flanger", Group::Modulation, true, Some("feedback, below 1")),
    d("phaser",  Group::Modulation, true, None),

    // ── Stereo (mono → stereo; expand to paired mono nodes at lowering) ──
    d("pan",      Group::Stereo, true, Some("equal-power; pos -1..1")),
    d("binaural", Group::Stereo, true, Some("spherical-head spatialiser; az/el -1..1")),

    // ── Composite voices (event-driven; NOT piped) ───────────────────────
    d("karplus", Group::Composite, false, Some("decay is bare, below 1")),

    // ── Math & utility ───────────────────────────────────────────────────
    d("sin",   Group::Math, false, None),
    d("cos",   Group::Math, false, None),
    d("exp",   Group::Math, false, None),
    d("ln",    Group::Math, false, Some("natural log")),
    d("tan",   Group::Math, false, None),
    d("sqrt",  Group::Math, false, None),
    d("pow",   Group::Math, false, Some("x to the power y")),
    d("abs",   Group::Math, false, None),
    d("floor", Group::Math, false, Some("round toward -inf")),
    d("min",   Group::Math, false, None),
    d("max",   Group::Math, false, None),

    // ── Hidden: aliases & primitives (never rendered, kept for coverage) ──
    d("binaural_ear", Group::Hidden, false, None), // the `binaural` macro emits two
];

/// Escape a Markdown table cell: a literal `|` (e.g. the `|>` pipe) must be
/// `\|` even inside a code span, or GFM reads it as a column break.
fn cell(s: &str) -> String {
    s.replace('|', "\\|")
}

/// One group as a packed `cs-stages` table row, matching the playground's
/// `cheatsheet.html` shape: `<th>` = group, `<td>` = click-to-copy sig chips.
/// The DOM→Markdown converter (`cheatToMarkdown`) turns each row into a
/// Markdown bullet (the group in bold, then each sig as inline code), so the
/// `<th>` / `<code class="cs-copy">` structure is load-bearing — keep it.
fn render_group_html(g: Group, reg: &BTreeMap<String, StageSig>) -> String {
    let chips: Vec<String> = SIDECAR
        .iter()
        .filter(|d| d.group == g)
        .map(|d| format!("<code class=\"cs-copy\">{}</code>", escape_html(&reg[d.name].call(d.name, d.piped))))
        .collect();
    format!(
        "    <tr><th>{}</th><td>\n      {}\n    </td></tr>",
        escape_html(&g.title().to_lowercase()),
        chips.join(" ")
    )
}

fn render_group(g: Group, reg: &BTreeMap<String, StageSig>) -> String {
    let mut out = String::from("| Call | Notes |\n|---|---|\n");
    for doc in SIDECAR.iter().filter(|doc| doc.group == g) {
        let call = cell(&reg[doc.name].call(doc.name, doc.piped));
        let note = doc.note.map(cell).unwrap_or_default();
        out.push_str(&format!("| `{call}` | {note} |\n"));
    }
    out.trim_end().to_string()
}

/// Each function that ships as text: its call, and the line above it in its file.
fn as_text() -> Vec<(&'static str, &'static str)> {
    let lines: Vec<&str> = fugue_compiler::library::FUNCTIONS.lines().collect();
    let each = lines.windows(2).filter_map(|w| {
        let call = &w[1][..=w[1].find(')')?];
        let note = w[0].strip_prefix("// ")?;
        let name = call.split('(').next()?;
        fugue_compiler::library::FUNCTION_NAMES.contains(&name).then_some((call, note))
    });
    each.collect()
}

/// Fail if the sidecar and registry disagree on which stages exist.
pub fn coverage() -> Result<(), String> {
    let reg = registry();
    let mut errs = Vec::new();
    let mut seen = HashSet::new();
    for doc in SIDECAR {
        if !seen.insert(doc.name) {
            errs.push(format!("duplicate sidecar entry `{}`", doc.name));
        }
        if !reg.contains_key(doc.name) {
            errs.push(format!("sidecar `{}` is not a registry stage", doc.name));
        }
    }
    for k in reg.keys() {
        if !SIDECAR.iter().any(|doc| doc.name == *k) {
            errs.push(format!("registry stage `{k}` missing from sidecar"));
        }
    }
    if errs.is_empty() { Ok(()) } else { Err(errs.join("\n")) }
}

/// Emit a stage table. `group=KEY` emits that one group; no `group` emits every
/// visible group under a bold heading. Coverage is verified first, so a stale
/// sidecar fails the emit (and thus `check`) rather than producing a partial
/// table.
pub fn emit(dir: &Directive) -> Result<String, String> {
    coverage()?;
    let reg = registry();
    // `fmt=html` emits the packed `cs-stages` rows for the playground page; the
    // default Markdown path serves the `.md` surfaces.
    if dir.args.get("fmt").map(String::as_str) == Some("html") {
        let mut rows: Vec<String> = VISIBLE.iter().map(|g| render_group_html(*g, &reg)).collect();
        let chips: Vec<String> = as_text().iter().map(|(call, _)| format!("<code class=\"cs-copy\">{call}</code>")).collect();
        rows.push(format!("    <tr><th>written in fugue</th><td>\n      {}\n    </td></tr>", chips.join(" ")));
        return Ok(rows.join("\n"));
    }
    match dir.args.get("group").map(String::as_str) {
        Some(key) => {
            let g = group_by_key(key).ok_or_else(|| format!("unknown stage group `{key}`"))?;
            Ok(render_group(g, &reg))
        }
        None => {
            let mut out = String::new();
            for g in VISIBLE {
                out.push_str(&format!("**{}**\n\n", g.title()));
                out.push_str(&render_group(*g, &reg));
                out.push_str("\n\n");
            }
            out.push_str("**Written in fugue**\n\n| Call | Notes |\n|---|---|\n");
            for (call, note) in as_text() {
                out.push_str(&format!("| `{call}` | {} |\n", cell(note)));
            }
            Ok(out.trim_end().to_string())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sidecar_matches_registry() {
        // The contract: every registry stage is documented, once, and every
        // documented stage exists. This is the anti-drift gate.
        coverage().unwrap();
    }

    #[test]
    fn table_cell_escapes_pipe() {
        assert_eq!(cell("|> lpf(fc:Hz, q)"), "\\|> lpf(fc:Hz, q)");
    }

    #[test]
    fn html_render_keeps_converter_shape() {
        // `cheatToMarkdown` keys on `<th>` + `<code class="cs-copy">`. Pin both.
        let mut args = std::collections::HashMap::new();
        args.insert("fmt".to_string(), "html".to_string());
        let html = emit(&Directive { name: "stages".into(), args }).unwrap();
        assert!(html.contains("<tr><th>sources</th><td>"), "got: {html}");
        assert!(html.contains("<code class=\"cs-copy\">saw(freq:Hz)</code>"));
        // The `>` of `|>` must be HTML-escaped inside the chip.
        assert!(html.contains("<code class=\"cs-copy\">|&gt; lpf(fc:Hz, q)</code>"));
        assert!(html.contains("<code class=\"cs-copy\">latch(x, t)</code>"));
    }

    #[test]
    fn every_shipped_function_has_its_line() {
        let told: Vec<&str> = as_text().iter().map(|(call, _)| call.split('(').next().unwrap()).collect();
        for name in fugue_compiler::library::FUNCTION_NAMES {
            assert!(told.contains(&name), "{name}");
        }
    }
}
