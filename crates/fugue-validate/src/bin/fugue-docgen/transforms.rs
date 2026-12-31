//! Pattern-combinator emitter.
//!
//! The combinators (`rev`, `fast(n)`, `every(n, f)`, `voicing`, …) are
//! dispatched by a `match (name, arity)` in the lowerer — there's no
//! enumerable table to read, so the documented list is hand-authored here.
//!
//! The anti-drift seam is `probes`: every documented combinator carries a
//! minimal `.fugue` patch that uses it, and the coverage test compiles each
//! one through the real front-end. A renamed, removed, or re-aritied combinator
//! fails to compile and thus fails `check` — the docs can't claim a
//! combinator the lowerer won't accept. (The reverse — a combinator the lowerer
//! gained but the docs missed — is benign and not gated.)

use crate::marker::{escape_html, Directive};

#[derive(Clone, Copy, PartialEq)]
enum Cat {
    Rhythm,
    Tonal,
}

/// A documented combinator: its rendered call form, category, one-line effect,
/// and a `route` line that exercises it in `probe_src`. `pitch` selects the
/// probe voice (a pitched `note` voice vs. a gate-only drum).
struct Comb {
    call: &'static str,
    cat: Cat,
    note: &'static str,
    /// A `.fugue` route line exercising this combinator — consumed only by the
    /// compile-probe test, not at render time.
    #[cfg_attr(not(test), allow(dead_code))]
    route: &'static str,
    /// Probe voice selector (pitched vs. gate-only); test-only, like `route`.
    #[cfg_attr(not(test), allow(dead_code))]
    pitch: bool,
}

const fn c(call: &'static str, cat: Cat, note: &'static str, route: &'static str, pitch: bool) -> Comb {
    Comb { call, cat, note, route, pitch }
}

#[rustfmt::skip]
const COMBINATORS: &[Comb] = &[
    // ── Rhythm & structure (route a gate quote to a drum voice) ──────────
    c("rev",            Cat::Rhythm, "reverse each cycle",
      r#""1 ~ 1 ~" |> rev -> d"#, false),
    c("degrade",        Cat::Rhythm, "drop ~50% of events (cycle-stable)",
      r#""1 ~ 1 ~" |> degrade -> d"#, false),
    c("degrade_by(p)",  Cat::Rhythm, "drop a fraction p of events",
      r#""1 ~ 1 ~" |> degrade_by(0.3) -> d"#, false),
    c("fast(n)",        Cat::Rhythm, "n× faster (n may be a/b)",
      r#""1 ~ 1 ~" |> fast(2) -> d"#, false),
    c("slow(n)",        Cat::Rhythm, "n× slower",
      r#""1 ~ 1 ~" |> slow(2) -> d"#, false),
    c("late(t)",        Cat::Rhythm, "shift later by t cycles",
      r#""1 ~ 1 ~" |> late(1/8) -> d"#, false),
    c("early(t)",       Cat::Rhythm, "shift earlier by t cycles",
      r#""1 ~ 1 ~" |> early(1/8) -> d"#, false),
    c("iter(n)",        Cat::Rhythm, "rotate start by 1/n each cycle",
      r#""1 ~ 1 ~" |> iter(4) -> d"#, false),
    c("palindrome",     Cat::Rhythm, "play the cycle, then its reverse",
      r#""1 ~ 1 ~" |> palindrome -> d"#, false),
    c("every(n, f)",    Cat::Rhythm, "apply f every nth cycle",
      r#""1 ~ 1 ~" |> every(2, rev) -> d"#, false),
    c("off(t, f)",      Cat::Rhythm, "layer a copy shifted by t, transformed by f",
      r#""1 ~ 1 ~" |> off(1/8, rev) -> d"#, false),
    c("chunk(n, f)",    Cat::Rhythm, "apply f to one of n slots, advancing each cycle",
      r#""1 ~ 1 ~" |> chunk(4, rev) -> d"#, false),
    c("swing_by(x, n)", Cat::Rhythm, "delay the off-beat of each of n pairs by x of a pair: swing_by(1/6, 4) swings eighths like a triplet",
      r#""1*8" |> swing_by(1/16, 4) -> d"#, false),
    c("swing(n)",       Cat::Rhythm, "Tidal's swing, swing_by(1/3, n): very hard. For triplet swing write swing_by(1/6, n)",
      r#""1*8" |> swing(4) -> d"#, false),
    c("legato(x)",      Cat::Rhythm, "hold each note x times as long: legato(1/2) is staccato",
      r#""c3 e3" |> legato(1/2) -> v"#, true),

    // ── Tonal (route a pitch/chord quote to a note voice) ────────────────
    c("octave(k)",            Cat::Tonal, "shift pitch by k octaves",
      r#""c4 e4 g4" |> octave(1) -> v"#, true),
    c(r#"scale("tonic:mode")"#, Cat::Tonal, "map scale degrees into a named scale",
      r#""0 1 2" |> scale("c:minor") -> v"#, true),
    c("voicing",              Cat::Tonal, "expand each chord atom into its tones",
      r#""<Cmaj7>" |> voicing -> v"#, true),
    c("n(i)",                 Cat::Tonal, "pick chord-tone i (i may be a quoted pattern)",
      r#""<Cmaj7>" |> n("0 1 2") -> v"#, true),
];

/// Wrap a combinator's `route` line in a minimal compilable patch. The voice is
/// pitched (`note`) or gate-only (`trig`) depending on what the route targets.
#[cfg(test)]
fn probe_src(route: &str, pitch: bool) -> String {
    let voice = if pitch {
        "process v(note, gate, trig) { out = saw_naive(note) * adsr(3ms, 120ms, 0.2, 220ms, gate, trig) * 0.4 }\nv -> out"
    } else {
        "process d = drums.kick"
    };
    format!("tempo = 120bpm\n{voice}\n{route}\n")
}

/// Every combinator's probe patch — the inputs the coverage test compiles.
#[cfg(test)]
fn probes() -> Vec<(&'static str, String)> {
    COMBINATORS.iter().map(|cb| (cb.call, probe_src(cb.route, cb.pitch))).collect()
}

fn render(cat: Cat) -> String {
    let mut out = String::from("| Combinator | Effect |\n|---|---|\n");
    for cb in COMBINATORS.iter().filter(|cb| cb.cat == cat) {
        out.push_str(&format!("| `{}` | {} |\n", cb.call, cb.note));
    }
    out.trim_end().to_string()
}

/// Rows for the playground's `cs-table` (a click-to-copy combinator + effect).
fn render_html(cat: Cat) -> String {
    COMBINATORS
        .iter()
        .filter(|cb| cb.cat == cat)
        .map(|cb| {
            format!(
                "    <tr><td><code class=\"cs-copy\">{}</code></td><td>{}</td></tr>",
                escape_html(cb.call),
                escape_html(cb.note)
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn cat_arg(dir: &Directive) -> Result<Cat, String> {
    match dir.args.get("cat").map(String::as_str) {
        Some("rhythm") => Ok(Cat::Rhythm),
        Some("tonal") => Ok(Cat::Tonal),
        Some(other) => Err(format!("unknown combinator cat `{other}` (use rhythm|tonal)")),
        None => Err("transforms html emit needs cat=rhythm or cat=tonal".into()),
    }
}

pub fn emit(dir: &Directive) -> Result<String, String> {
    if dir.args.get("fmt").map(String::as_str) == Some("html") {
        return Ok(render_html(cat_arg(dir)?));
    }
    match dir.args.get("cat").map(String::as_str) {
        Some("rhythm") => Ok(render(Cat::Rhythm)),
        Some("tonal") => Ok(render(Cat::Tonal)),
        Some(other) => Err(format!("unknown combinator cat `{other}` (use rhythm|tonal)")),
        None => Ok(format!(
            "**Rhythm & structure**\n\n{}\n\n**Tonal**\n\n{}",
            render(Cat::Rhythm),
            render(Cat::Tonal)
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The load-bearing test: every documented combinator compiles through the
    /// real front-end. This is what keeps the docs from naming a combinator the
    /// lowerer would reject.
    #[test]
    fn every_documented_combinator_compiles() {
        for (name, src) in probes() {
            if let Err(diags) = fugue_compiler::compile_to_module(&src) {
                let msgs: Vec<_> = diags.iter().map(|d| d.message.as_str()).collect();
                panic!("combinator `{name}` probe failed to compile:\n{src}\n--> {msgs:?}");
            }
        }
    }

    #[test]
    fn cat_filter_partitions_all() {
        let rhythm = render(Cat::Rhythm).lines().count();
        let tonal = render(Cat::Tonal).lines().count();
        // 2 header lines per table; rows = total combinators.
        assert_eq!((rhythm - 2) + (tonal - 2), COMBINATORS.len());
    }
}
