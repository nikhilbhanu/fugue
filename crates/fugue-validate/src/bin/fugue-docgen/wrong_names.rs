//! Wrong-name emitter: the stage names people guess and what to write instead,
//! from the table the checker's own error message reads
//! (`fugue_compiler::check::WRONG_NAMES`).

use crate::marker::{code, escape_html, Directive};
use fugue_compiler::check::WRONG_NAMES;

pub fn emit(dir: &Directive) -> Result<String, String> {
    match dir.args.get("fmt").map(String::as_str) {
        Some("html") => {
            let rows = WRONG_NAMES.iter().map(|(names, advice)| {
                let guess = names.iter().map(|n| format!("<code>{n}</code>")).collect::<Vec<_>>().join(" / ");
                format!("    <tr><td class=\"cs-guess\">{guess}</td><td>{}</td></tr>", code(&escape_html(advice)))
            });
            return Ok(rows.collect::<Vec<_>>().join("\n"));
        }
        Some(other) => return Err(format!("unknown wrong-names fmt `{other}` (use html or omit for md)")),
        None => {}
    }
    let mut out = String::from("| natural guess | real form |\n|---|---|");
    for (names, advice) in WRONG_NAMES {
        let guess = names.iter().map(|n| format!("`{n}`")).collect::<Vec<_>>().join(" / ");
        out.push_str(&format!("\n| {guess} | {} |", advice.replace('|', "\\|")));
    }
    Ok(out)
}
