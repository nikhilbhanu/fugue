//! In-place doc-region replacement.
//!
//! A target doc (Markdown or HTML — both use `<!-- -->`) carries fenced
//! regions whose body docgen owns:
//!
//! ```text
//! <!-- docgen:NAME key=val ... -->
//! ...generated body (replaced on every run)...
//! <!-- /docgen:NAME -->
//! ```
//!
//! [`expand`] walks the text, calls an emitter for each region, and returns the
//! rewritten text. The hand-written prose *around* the markers is never touched,
//! so a doc stays a normal authored file — only the marked facts regenerate.

use std::collections::HashMap;

/// A parsed open marker: the emitter name plus its `key=value` args.
pub struct Directive {
    pub name: String,
    pub args: HashMap<String, String>,
}

/// Parse an open marker line (`<!-- docgen:NAME a=b -->`). Returns `None` for
/// anything else, including the matching close marker.
pub fn open_tag(line: &str) -> Option<Directive> {
    let inner = line.trim().strip_prefix("<!-- docgen:")?.strip_suffix("-->")?.trim();
    let mut toks = inner.split_whitespace();
    let name = toks.next()?.to_string();
    if name.starts_with('/') {
        return None; // a close marker — not an emitter directive
    }
    let mut args = HashMap::new();
    for tok in toks {
        if let Some((k, v)) = tok.split_once('=') {
            args.insert(k.to_string(), v.to_string());
        }
    }
    Some(Directive { name, args })
}

/// Does `line` close the region named `name`?
pub fn is_close(line: &str, name: &str) -> bool {
    line.trim() == format!("<!-- /docgen:{name} -->")
}

/// Escape a string for an HTML text node / `<code>` body. Shared by the
/// `fmt=html` emitters that target the playground page.
pub fn escape_html(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

/// `` `x` `` as a `<code>` tag, in text that is escaped already.
pub fn code(s: &str) -> String {
    s.split('`').enumerate().map(|(i, p)| if i % 2 == 1 { format!("<code>{p}</code>") } else { p.into() }).collect()
}

/// Rewrite `src`, replacing each region's body with its emitter's output.
/// `emit` dispatches by directive name and returns the body to splice in
/// (without surrounding marker lines). Round-trips exactly when every region's
/// emitter reproduces its current body — that equality is the `check` invariant.
pub fn expand(
    src: &str,
    emit: &dyn Fn(&Directive) -> Result<String, String>,
) -> Result<String, String> {
    // `split('\n')` (not `lines()`) so trailing-newline state round-trips exactly.
    let lines: Vec<&str> = src.split('\n').collect();
    let mut out: Vec<String> = Vec::with_capacity(lines.len());
    let mut i = 0;
    while i < lines.len() {
        let line = lines[i];
        out.push(line.to_string());
        if let Some(dir) = open_tag(line) {
            // Find the matching close before emitting, so an unterminated region
            // is an error rather than swallowing the rest of the file.
            let mut j = i + 1;
            while j < lines.len() && !is_close(lines[j], &dir.name) {
                j += 1;
            }
            if j >= lines.len() {
                return Err(format!("unclosed docgen region `{}`", dir.name));
            }
            let body = emit(&dir)?;
            for bl in body.split('\n') {
                out.push(bl.to_string());
            }
            out.push(lines[j].to_string()); // the close marker, verbatim
            i = j + 1; // skip the old body we just replaced
            continue;
        }
        i += 1;
    }
    Ok(out.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn echo(dir: &Directive) -> Result<String, String> {
        Ok(format!("EMIT:{}", dir.args.get("x").map(|s| s.as_str()).unwrap_or("-")))
    }

    #[test]
    fn replaces_region_body_only() {
        let src = "intro\n<!-- docgen:t x=9 -->\nOLD\nbody\n<!-- /docgen:t -->\noutro\n";
        let got = expand(src, &echo).unwrap();
        assert_eq!(got, "intro\n<!-- docgen:t x=9 -->\nEMIT:9\n<!-- /docgen:t -->\noutro\n");
    }

    #[test]
    fn idempotent_when_body_matches() {
        let src = "<!-- docgen:t x=1 -->\nEMIT:1\n<!-- /docgen:t -->\n";
        let once = expand(src, &echo).unwrap();
        assert_eq!(once, src, "a fresh region must round-trip (the check invariant)");
    }

    #[test]
    fn unclosed_region_errors() {
        let src = "<!-- docgen:t -->\nbody but no close\n";
        assert!(expand(src, &echo).is_err());
    }

    #[test]
    fn untouched_file_roundtrips() {
        let src = "just prose\nno markers here\n";
        assert_eq!(expand(src, &echo).unwrap(), src);
    }
}
