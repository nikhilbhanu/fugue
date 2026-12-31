//! Operator-precedence emitter.
//!
//! Renders the exact Pratt table the parser climbs
//! (`fugue_compiler::parser::precedence_table`), grouped into tiers loosest-binding
//! first. This is the fact that decides whether `a |> b * c` parses as
//! `a |> (b * c)`, so it must come from the parser, never a hand-typed guess.

use crate::marker::Directive;
use fugue_compiler::parser::precedence_table;

pub fn emit(_dir: &Directive) -> Result<String, String> {
    let rows = precedence_table();
    if rows.is_empty() {
        return Err("parser precedence table is empty".into());
    }

    // Group consecutive ops that share a binding tier (same min binding power).
    // `precedence_table` is already sorted loosest-first.
    let mut tiers: Vec<(Vec<&'static str>, &'static str)> = Vec::new();
    let mut cur: Option<u8> = None;
    for op in &rows {
        let key = op.lbp.min(op.rbp);
        if cur == Some(key) {
            tiers.last_mut().unwrap().0.push(op.symbol);
        } else {
            cur = Some(key);
            tiers.push((vec![op.symbol], op.assoc()));
        }
    }

    let last = tiers.len();
    let mut out = String::from("| # | Operators | Assoc |\n|---|---|---|\n");
    for (i, (syms, assoc)) in tiers.iter().enumerate() {
        let rank = match i {
            0 => "1 (loosest)".to_string(),
            n if n + 1 == last => format!("{} (tightest)", n + 1),
            n => (n + 1).to_string(),
        };
        let ops = syms
            .iter()
            .map(|s| format!("`{}`", s.replace('|', "\\|")))
            .collect::<Vec<_>>()
            .join(" ");
        out.push_str(&format!("| {rank} | {ops} | {assoc} |\n"));
    }
    Ok(out.trim_end().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::marker::Directive;
    use std::collections::HashMap;

    fn dir() -> Directive {
        Directive { name: "precedence".into(), args: HashMap::new() }
    }

    #[test]
    fn pipeline_is_loosest_and_multiplication_tightest() {
        let table = emit(&dir()).unwrap();
        // `|>` must be the first (loosest) tier.
        let first_line = table.lines().nth(2).unwrap();
        assert!(first_line.contains("1 (loosest)"), "got: {first_line}");
        assert!(first_line.contains("\\|>"), "pipeline must lead: {first_line}");
        // `*` `/` are the tightest binary tier; fugue has no `^`.
        let last_line = table.lines().last().unwrap();
        assert!(last_line.contains("tightest"));
        assert!(last_line.contains("`*` `/`"), "got: {last_line}");
        assert!(!table.contains('^'), "got: {table}");
    }
}
