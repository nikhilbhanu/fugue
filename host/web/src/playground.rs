//! Checks on the web demo's committed files (`host/web/static/`)
//! that need no browser. The browser tests live in `tests/playground/`.

use std::collections::BTreeSet;
use std::path::PathBuf;

fn static_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("static")
}

fn read(rel: &str) -> String {
    std::fs::read_to_string(static_dir().join(rel)).unwrap_or_else(|e| panic!("{rel}: {e}"))
}

#[test]
fn the_committed_pages_and_their_assets_exist() {
    // The generated engine bindings and the song sets come from build.sh and
    // are not committed; everything else a page loads is.
    for rel in [
        "index.html", "main.js", "style.css", "engine-core.js", "processor.js", "steps.js", "knobs.js", "format.js", "piece.js",
        "worklet-polyfill.js", "nav.js", "cheatsheet.html", "og.png",
        "learn/index.html",
        "vendor/codemirror.js", "vendor/goatcounter-count.js", "vendor/fonts.css", "vendor/LICENSES.txt",
        "vendor/fonts/bricolage-grotesque.woff2", "vendor/fonts/space-grotesk.woff2",
        "vendor/fonts/jetbrains-mono.woff2", "vendor/fonts/jetbrains-mono-italic.woff2",
        "vendor/fonts/caveat.woff2",
    ] {
        assert!(static_dir().join(rel).is_file(), "missing static file `{rel}`");
    }
}

/// Both pages carry the visit counter's address.
#[test]
fn the_page_counts_its_visits() {
    for page in ["index.html", "learn/index.html"] {
        assert!(read(page).contains("data-goatcounter=\"https://fuguefm.goatcounter.com/count\""), "{page} has lost its visit counter");
    }
}

/// The names inside `<code>` chips of the cheat sheet between two markers,
/// up to the first `(` (a stage row reads `lpf(fc:Hz, q)`).
fn cheat_names(sheet: &str, from: &str, to: &str) -> BTreeSet<String> {
    let start = sheet.find(from).unwrap_or_else(|| panic!("no `{from}` in cheatsheet.html"));
    let end = start + sheet[start..].find(to).unwrap_or_else(|| panic!("no `{to}`"));
    let mut names = BTreeSet::new();
    for chunk in sheet[start..end].split("<code").skip(1) {
        let text = &chunk[chunk.find('>').expect("a code tag") + 1..];
        let text = text.trim_start_matches("|&gt; ");
        let name: String = text.chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '_').collect();
        let after = &text[name.len()..];
        if !name.is_empty() && (after.starts_with('(') || after.starts_with('<')) {
            names.insert(name);
        }
    }
    names
}

#[test]
fn the_editor_highlights_exactly_the_builtin_names() {
    // main.js's FUGUE_STDLIB colours built-in names. The stage and transform
    // tables of the cheat sheet are generated from the compiler, so the list
    // must hold every name they show and nothing else (plus the bank helpers,
    // which the checker names in crates/fugue-compiler/src/check.rs).
    let main = read("main.js");
    let start = main.find("const FUGUE_STDLIB = new Set([").expect("FUGUE_STDLIB");
    let end = start + main[start..].find("]);").expect("end of FUGUE_STDLIB");
    let listed: BTreeSet<String> = main[start..end]
        .lines()
        .skip(1)
        .filter(|l| !l.trim_start().starts_with("//"))
        .flat_map(|l| l.split(','))
        .map(|w| w.trim().trim_matches('"').to_string())
        .filter(|w| !w.is_empty())
        .collect();

    let sheet = read("cheatsheet.html");
    let mut want = cheat_names(&sheet, "<!-- docgen:stages", "<!-- /docgen:stages");
    let mut rest = sheet.as_str();
    while let Some(at) = rest.find("<!-- docgen:transforms") {
        rest = &rest[at..];
        want.extend(cheat_names(rest, "<!-- docgen:transforms", "<!-- /docgen:transforms"));
        rest = &rest[1..];
    }
    for w in ["par", "sum", "mix", "fan", "hadamard", "householder"] {
        want.insert(w.to_string());
    }
    let missing: Vec<_> = want.difference(&listed).collect();
    let extra: Vec<_> = listed.difference(&want).collect();
    assert!(missing.is_empty() && extra.is_empty(), "not highlighted: {missing:?}; not built in: {extra:?}");
}
