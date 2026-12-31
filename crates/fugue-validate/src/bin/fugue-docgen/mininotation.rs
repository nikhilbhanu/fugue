//! Mini-notation token emitter.
//!
//! The in-quote pattern grammar (`crates/fugue-pattern/src/mininotation.rs`) is
//! a parser, not an enumerable table, so the documented token set is curated
//! here — but every token carries a `probe` quote that is compiled through the
//! real front-end by the coverage test, so a token that stops parsing fails
//! `check` rather than shipping a dead row. Same anti-drift seam as the
//! pattern-transform emitter.

use crate::marker::{escape_html, Directive};

/// A mini-notation token: its display form, what it does, and a quote body that
/// exercises it (compiled by the coverage test inside a minimal patch).
struct MiniTok {
    token: &'static str,
    meaning: &'static str,
    #[cfg_attr(not(test), allow(dead_code))]
    probe: &'static str,
}

const fn t(token: &'static str, meaning: &'static str, probe: &'static str) -> MiniTok {
    MiniTok { token, meaning, probe }
}

#[rustfmt::skip]
const TOKENS: &[MiniTok] = &[
    t("1 2 3", "sequence — steps split the cycle evenly",        "1 2 3"),
    t("~",     "rest (a silent step)",                            "1 ~ 1 ~"),
    t("a _",   "tie — hold the previous step across this one",   "1 _ 1 1"),
    t("[a b]", "subdivide one step into a sub-sequence",         "[1 1] ~"),
    t("[a,b]", "both at once: a chord on `voices N`; a side may be a row of steps", "[1,1 1] ~"),
    t("<a b>", "alternate — one per cycle",                      "<1 ~>"),
    t("a*N",   "play the step N× inside its slot, N whole (`<a b>*2` plays a b each cycle)", "1*4"),
    t("a(3,8)", "three strikes spread as evenly as they go over eight steps", "1(3,8)"),
    t("a(3,8,2)", "the same, turned two steps to the left; -2 turns it to the right", "1(3,8,2) 1(3,8,-1)"),
    t("a?",    "drop the step ~50% of cycles (a?p for prob p)",  "1? 1? 1 1"),
];

/// Escape a Markdown table cell (a literal `|` would read as a column break).
fn cell(s: &str) -> String {
    s.replace('|', "\\|")
}

fn render_md() -> String {
    let mut out = String::from("| Token | Meaning |\n|---|---|\n");
    for tk in TOKENS {
        out.push_str(&format!("| `{}` | {} |\n", cell(tk.token), cell(tk.meaning)));
    }
    out.trim_end().to_string()
}

/// Rows for the playground's `cs-table`. Two `<td>`s per row, the first a
/// click-to-copy token — `cheatToMarkdown` renders it as `- token — meaning`.
fn render_html() -> String {
    TOKENS
        .iter()
        .map(|tk| {
            format!(
                "    <tr><td><code class=\"cs-copy\">{}</code></td><td>{}</td></tr>",
                escape_html(tk.token),
                escape_html(tk.meaning)
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

pub fn emit(dir: &Directive) -> Result<String, String> {
    match dir.args.get("fmt").map(String::as_str) {
        Some("html") => Ok(render_html()),
        Some(other) => Err(format!("unknown mininotation fmt `{other}` (use html or omit for md)")),
        None => Ok(render_md()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every documented token parses through the real front-end. A token that
    /// stops parsing (grammar change) fails here, not in the docs.
    #[test]
    fn every_token_parses() {
        for tk in TOKENS {
            let src = format!(
                "tempo = 120bpm\nprocess d = drums.kick\n\"{}\" -> d\n",
                tk.probe
            );
            if let Err(diags) = fugue_compiler::compile_to_module(&src) {
                let msgs: Vec<_> = diags.iter().map(|d| d.message.as_str()).collect();
                panic!("mini-notation token `{}` probe failed: \"{}\"\n--> {msgs:?}", tk.token, tk.probe);
            }
        }
    }

    #[test]
    fn html_rows_are_copyable_and_escaped() {
        let html = render_html();
        assert!(html.contains("<code class=\"cs-copy\">&lt;a b&gt;</code>"), "got: {html}");
    }
}
