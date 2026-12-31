//! Example-transclusion emitter.
//!
//! `<!-- docgen:example path=examples/learn/curriculum/07-arrange.fugue -->` inlines a
//! source file verbatim inside a fenced block. This is the *code* half of the
//! single-source-of-truth model: the snippet shown in the docs is byte-identical
//! to a real `.fugue` file that a test compiles, so it can't rot into something that no
//! longer compiles. (Registry *facts* are handled by the other emitters; this
//! handles whole code blocks.)

use crate::marker::Directive;
use std::path::{Path, PathBuf};

fn root() -> PathBuf {
    let here = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    here.canonicalize().unwrap_or(here)
}

pub fn emit(dir: &Directive) -> Result<String, String> {
    let rel = dir.args.get("path").ok_or("example emitter needs path=...")?;
    let text = std::fs::read_to_string(root().join(rel)).map_err(|e| format!("{rel}: {e}"))?;
    let lang = dir.args.get("lang").map(String::as_str).unwrap_or("fugue");
    let body = text.trim_end_matches('\n');
    Ok(format!("```{lang}\n{body}\n```"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn dir(path: &str) -> Directive {
        let mut args = HashMap::new();
        args.insert("path".into(), path.into());
        Directive { name: "example".into(), args }
    }

    #[test]
    fn transcludes_a_real_gated_example() {
        let out = emit(&dir("examples/learn/curriculum/07-arrange.fugue")).unwrap();
        assert!(out.starts_with("```fugue\n"));
        assert!(out.ends_with("\n```"));
        // The Rosetta the cheatsheet leans on — verify it's the file we expect.
        assert!(out.contains("voicing"), "should carry the chord-voicing line");
    }

    #[test]
    fn missing_path_errors() {
        let d = Directive { name: "example".into(), args: HashMap::new() };
        assert!(emit(&d).is_err());
    }
}
