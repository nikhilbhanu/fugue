//! Formatting changes no patch. Over everything written in fugue in this
//! repository, as it is and with its white space redrawn at random: the
//! compiled `Module` is the same (source positions aside), every comment is
//! there and in order, and formatting twice is formatting once. The page's
//! knobs are checked with the page's own pattern in
//! `tests/sessions/page.test.mjs`.

mod corpus;

use corpus::corpus;
use fugue_compiler::fmt::format;
use fugue_compiler::lexer::lex;

/// A compiled module as text, its source positions zeroed.
fn module(src: &str) -> Result<String, String> {
    let m = fugue_compiler::compile_to_module(src).map_err(|d| fugue_compiler::render_diagnostics(src, &d))?;
    let mut s = format!("{m:?}");
    for key in ["start: ", "end: ", "offset: Some("] {
        let mut parts = s.split(key);
        let mut out = parts.next().unwrap_or("").to_string();
        for t in parts {
            out += key;
            out += t.trim_start_matches(|c: char| c.is_ascii_digit());
        }
        s = out;
    }
    Ok(s)
}

/// The comments of a source, read with no help from the formatter.
fn comments(src: &str) -> Vec<&str> {
    let (mut out, mut rest) = (Vec::new(), src);
    while let Some(i) = rest.find(['"', '/']) {
        rest = &rest[i..];
        let n = if rest.starts_with("//") {
            rest.find('\n').unwrap_or(rest.len())
        } else if rest.starts_with("/*") {
            rest.find("*/").unwrap() + 2
        } else if rest.starts_with('"') {
            rest = &rest[rest[1..].find('"').unwrap() + 2..];
            continue;
        } else {
            rest = &rest[1..];
            continue;
        };
        out.push(rest[..n].trim_end());
        rest = &rest[n..];
    }
    out
}

/// What `fmt` breaks when it is given `src`.
fn fault(src: &str, fmt: &dyn Fn(&str) -> String) -> Option<String> {
    let out = fmt(src);
    match (module(src), module(&out)) {
        (Err(e), _) | (_, Err(e)) => Some(e),
        (Ok(a), Ok(b)) if a != b => Some("the module changed".into()),
        _ if comments(src) != comments(&out) => Some("the comments changed".into()),
        _ if fmt(&out) != out => Some("twice is not once".into()),
        _ => None,
    }
}

fn formatted(src: &str) -> String {
    format(src).unwrap_or_else(|e| e.message)
}

/// Numbers from a fixed seed: a failure repeats.
struct Rng(u64);

impl Rng {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 20) as usize % n
    }
    fn pick<'a>(&mut self, of: &[&'a str]) -> &'a str {
        of[self.below(of.len())]
    }
}

/// The same tokens and comments with every gap redrawn, so that the layout is
/// tried on input no person wrote, and the test still says something once
/// every file is formatted.
fn scrambled(src: &str, rng: &mut Rng) -> String {
    let (mut out, mut end, mut param, mut open) = (String::new(), 0, false, 0i32);
    for t in lex(src).unwrap() {
        let gap = &src[end..t.span.start];
        let word = &src[t.span.clone()];
        // Where a line ends means something: a knob's default follows its range
        // on the same line, a `-`, `(` or `[` first on a line of the score starts
        // a statement, and what cannot go on from the line above stays on a new one.
        let fixed = param || open == 0 && ["-", "(", "["].contains(&word);
        let ends = src[..end].ends_with(|c: char| c.is_ascii_alphanumeric() || "_\")]}".contains(c));
        let starts = word.starts_with(|c: char| c.is_ascii_alphanumeric() || "_\"@".contains(c));
        if gap.trim().is_empty() && !fixed && gap.contains('\n') && ends && starts {
            out += rng.pick(&["\n", "\n\n\n  ", " // b\n", " /* a */ \n"]);
        } else if gap.trim().is_empty() && !fixed {
            out += rng.pick(&[" ", " ", " ", "\n", "  ", "\n\n\n  ", " /* a */ ", " // b\n"]);
        } else {
            out += gap;
        }
        open += i32::from(["(", "[", "{"].contains(&word)) - i32::from([")", "]", "}"].contains(&word));
        param = word == "param" || param && word != "=";
        out += word;
        end = t.span.end;
    }
    out
}

#[test]
fn formatting_changes_no_patch() {
    let (mut bad, mut rng) = (Vec::new(), Rng(7));
    for (at, src) in corpus() {
        bad.extend(fault(&src, &formatted).map(|e| format!("{at}: {e}")));
        for _ in 0..2 {
            let s = scrambled(&src, &mut rng);
            bad.extend(fault(&s, &formatted).map(|e| format!("{at}, scrambled: {e}\n{s}")));
        }
    }
    bad.truncate(5);
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

/// Each guarantee, broken on purpose.
#[test]
fn a_formatter_that_changes_a_patch_is_caught() {
    let src = "process v(gate) {\n    a   = ar(5ms, 1s, gate)\n    out = a * 0.5 // c\n}\n\n\"1  1?\" -> v\nv -> out\n";
    let broken = |f: fn(String) -> String| {
        fault(src, &move |s| f(formatted(s))).unwrap_or_else(|| if f(formatted(src)) == formatted(src) { "" } else { "missed" }.into())
    };
    assert_eq!(broken(|s| s), "");
    assert_eq!(broken(|s| s.replace("5ms", "6ms")), "the module changed", "a number");
    assert_eq!(broken(|s| s.replace("1  1", "1 1")), "the module changed", "a quote's spacing");
    let swapped = |s: String| s.replace("    out = a * 0.5  // c\n", "").replace("    a ", "    out = a * 0.5  // c\n    a ");
    assert!(broken(swapped).contains("`a`"), "the order of two lines: {}", broken(swapped));
    assert_eq!(broken(|s| s.replace("// c", "")), "the comments changed", "a comment");
    assert_eq!(fault(src, &|s| format!("{s}\n")).unwrap_or_default(), "twice is not once");
}

/// Any text gets an answer: a layout that is its own layout, or the parser's
/// error. "Would change this file" is neither, so it fails here too.
#[test]
fn no_input_makes_it_panic() {
    let answer = |src: &str| match format(src) {
        Ok(out) => assert_eq!(formatted(&out), out, "twice is not once, from:\n{src}"),
        Err(e) => assert!(e.message.starts_with("parse: "), "{}, on:\n{src}", e.message),
    };
    let (all, mut rng) = (corpus(), Rng(11));
    let words = [
        "process", "feedback", "out", "param", "tempo", ".", "log", "let", "x", "voices", "audio", "(", ")", "(", ")", "[", "]",
        "{", "}", "=", "=", ",", ";", ":", "|>", "->", "->", "<", ">=", "+", "-", "*", "/", "@", "3", "0.5", "2kHz", "\"1  ~\"",
        "\"é\n\"", "// é", "/* a\n b */", "\n", "\n\n\n", "\r\n", "\"", "/*", "\u{feff}", "日",
    ];
    // Every place a file can be cut off while it is typed.
    for name in ["learn/curriculum/07-arrange", "rig/barberpole", "effects/delays"] {
        let (_, src) = all.iter().find(|(at, _)| at.contains(name)).unwrap();
        (0..src.len()).for_each(|n| answer(&String::from_utf8_lossy(&src.as_bytes()[..n])));
    }
    for _ in 0..4000 {
        let n = rng.below(40);
        answer(&String::from_utf8_lossy(&(0..n).map(|_| rng.below(256) as u8).collect::<Vec<_>>()));
        answer(&(0..n).map(|_| rng.pick(&words)).collect::<Vec<_>>().join(rng.pick(&["", " "])));
    }
    // Real files with a few tokens dropped, doubled or put in.
    for (_, src) in &all {
        let mut toks: Vec<&str> = lex(src).unwrap().iter().map(|t| &src[t.span.clone()]).collect();
        for _ in 0..4 {
            let i = rng.below(toks.len());
            match rng.below(3) {
                0 => drop(toks.remove(i)),
                1 => toks.insert(i, toks[i]),
                _ => toks.insert(i, rng.pick(&words)),
            }
            answer(&toks.join(rng.pick(&[" ", "\n"])));
        }
    }
}

/// `fugue-play --fmt --check` does the `.fugue` files; this is the rest of what a
/// reader sees.
#[test]
fn documents_and_sessions_are_in_the_canonical_layout() {
    for (at, src) in corpus().into_iter().filter(|(at, _)| !at.ends_with(".fugue")) {
        assert_eq!(src, formatted(&src), "{at} is not formatted; the second is how it should be");
    }
}
