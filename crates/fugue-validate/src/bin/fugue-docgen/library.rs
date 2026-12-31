//! Library-table emitter: every built-in item, its ports, what its file says it
//! is, and its knobs with their ranges and defaults (`fugue_compiler::library::items`).

use crate::marker::Directive;
use fugue_compiler::library::{items, Item};
use fugue_compiler::surface::Taper;

fn call(i: &Item) -> String {
    let voices = if i.voices > 1 { format!(" voices {}", i.voices) } else { String::new() };
    format!("{}({}){voices}", i.name, i.ports.join(", "))
}

fn knobs(i: &Item) -> String {
    let each = i.knobs.iter().map(|k| {
        let whole = if k.taper == Taper::Step { " in whole numbers" } else { "" };
        format!("`{}` {} to {}{whole}, {}", k.name, k.lo, k.hi, k.default)
    });
    each.collect::<Vec<_>>().join("; ")
}

pub fn emit(dir: &Directive) -> Result<String, String> {
    if let Some(other) = dir.args.get("fmt") {
        return Err(format!("unknown library fmt `{other}` (there is only md)"));
    }
    let rows: Vec<_> = items().iter().map(|i| format!("| `{}` | {} | {} |", call(i), i.about, knobs(i))).collect();
    Ok(format!("| Item | What it is | Knobs: lowest to highest, and where each starts |\n|---|---|---|\n{}", rows.join("\n")))
}
