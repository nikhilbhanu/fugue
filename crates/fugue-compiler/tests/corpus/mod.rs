//! Everything written in fugue in this repository.

use std::path::{Path, PathBuf};

fn files(dir: &Path, out: &mut Vec<PathBuf>) {
    for e in std::fs::read_dir(dir).unwrap().flatten() {
        let (p, name) = (e.path(), e.file_name().to_string_lossy().into_owned());
        // `static` holds copies of examples, made by build.sh.
        if p.is_dir() && !["target", "node_modules", "static"].contains(&name.as_str()) && !name.starts_with('.') {
            files(&p, out);
        } else if p.extension().is_some_and(|x| x == "fugue" || x == "md" || x == "session") {
            out.push(p);
        }
    }
}

/// `(where, source)` of every `.fugue` file, every ```` ```fugue ```` block of
/// a Markdown file and every `source` of a session, by path. A block's place
/// is `file:line`, its first line.
pub fn corpus() -> Vec<(String, String)> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().unwrap();
    let mut found = Vec::new();
    files(&root, &mut found);
    found.sort();
    let mut all = Vec::new();
    for p in found {
        let (text, name) = (std::fs::read_to_string(&p).unwrap(), p.strip_prefix(&root).unwrap().display().to_string());
        if name.ends_with(".fugue") {
            all.push((name, text));
            continue;
        }
        let session = name.ends_with(".session");
        let mut block: Option<(usize, String)> = None;
        for (i, l) in text.lines().chain([""]).enumerate() {
            let (opens, line) = if session {
                (l.starts_with("source ") && l.split(' ').count() == 2, l.strip_prefix('|').map(|l| l.strip_prefix(' ').unwrap_or(l)))
            } else {
                (l.trim() == "```fugue", (l.trim() != "```").then_some(l))
            };
            match (&mut block, line) {
                _ if opens => block = Some((i + 2, String::new())),
                (Some((_, src)), Some(line)) => *src += &format!("{line}\n"),
                (Some(_), None) => all.extend(block.take().map(|(at, src)| (format!("{name}:{at}"), src))),
                _ => {}
            }
        }
    }
    all
}
