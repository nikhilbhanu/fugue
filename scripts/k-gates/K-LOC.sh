#!/usr/bin/env bash
# K-LOC: the engine stays small. Counts the lines of Rust under `src/` of the
# seven engine crates that are not blank, not comment and not test code, prints
# them by crate with the five largest files, and fails over CAP.
#
# Not counted: `fugue-midi`, `fugue-validate`, the hosts, and what is written in
# fugue (`crates/fugue-compiler/library/`).
#
# Test code is what `#[cfg(test)]` stands on: one item, a `mod` or a `fn`,
# to its own closing brace, and the file of a `mod tests;`. Each run first counts
# a fixture with all three and code after them (`self_test`), against a cap it
# meets and one a line lower.

set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/../.."

exec python3 - <<'PY'
import re, sys, tempfile
from pathlib import Path

# The most lines the engine may have, so that it grows only by decision. A move of
# the cap is recorded in docs/CHANGELOG.md.
CAP = 17_000

CRATES = ["fugue-compiler", "fugue-module", "fugue-kernel", "fugue-stdlib", "fugue-eval", "fugue-pattern", "fugue-tonal"]

# Comments (block ones nest in Rust; the engine has none that do), then the
# literals whose braces and slashes are not code.
TOKEN = re.compile(
    r'(?P<comment>//[^\n]*|/\*.*?\*/)|b?r(?P<h>#*)".*?"(?P=h)|b?"(?:\\.|[^"\\])*"|b?\'(?:\\[^\n]+?|[^\\\n])\'', re.S)
TEST = re.compile(r"#\[cfg\((?:test|all\(test\b[^\]]*)\)\]")


def item_end(code, at):
    """Where the item at `at` ends: its `;`, or the brace that closes its body."""
    depth = 0
    for i in range(at, len(code)):
        depth += (code[i] in "([{") - (code[i] in ")]}")
        if depth == 0 and code[i] in ";}":
            return i + 1
    sys.exit("K-LOC: a #[cfg(test)] item has no end")


def read(path):
    """The file's code without its tests, and the files its test modules are in."""
    blank = lambda m: re.sub(r"\S", " " if m["comment"] else "s", m[0])
    code, elsewhere = TOKEN.sub(blank, path.read_text()), []
    while m := TEST.search(code):
        end = item_end(code, m.end())
        if mod := re.search(r"\bmod (\w+)\s*;$", code[m.end():end]):
            home = path.parent if path.name in ("lib.rs", "mod.rs") else path.with_suffix("")
            elsewhere += [home / f"{mod[1]}.rs", home / mod[1] / "mod.rs"]
        code = code[:m.start()] + code[end:]
    return code, elsewhere


def count(src):
    files = {p: read(p) for p in sorted(src.rglob("*.rs"))}
    tests = {t for _, elsewhere in files.values() for t in elsewhere}
    return {p: sum(1 for line in code.splitlines() if line.strip()) for p, (code, _) in files.items() if p not in tests}


def self_test():
    with tempfile.TemporaryDirectory() as d:
        src = Path(d)
        (src / "lib.rs").write_text('''//! Doc.
#[cfg(test)]
mod early {
    const BRACE: (&str, char) = ("}", '}'); // }
    fn hidden() {}
}

/* not
   code */
pub fn one<'a>(x: &'a str) -> [u8; 2] {
    let raw = r#"{ " // a line of code
"#;
    [0, 1] // five lines and a brace
}

#[cfg(test)]
#[allow(dead_code)]
pub fn helper(x: [u8; 2]) {
    drop(x);
}
pub mod deep;
#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests;
pub const LAST: u8 = 1;
''')
        (src / "tests.rs").write_text("fn hidden() {}\n")
        (src / "deep.rs").write_text("fn shown() {}\n#[cfg(test)]\nmod tests;\n")
        (src / "deep").mkdir()
        (src / "deep" / "tests.rs").write_text("fn hidden() {}\n")
        n = sum(count(src).values())
        if n != 8 or over(n, 8) or not over(n, 7):
            sys.exit(f"K-LOC: the self-test failed: {n} lines counted of 8, or the cap let one over")


def over(total, cap):
    return total > cap


self_test()
files = {}
for crate in CRATES:
    counted = count(Path("crates") / crate / "src")
    if not counted:
        sys.exit(f"K-LOC: no Rust in crates/{crate}/src")
    print(f"{crate:<15} {sum(counted.values()):>6}")
    files |= counted
total = sum(files.values())
print(f"{'total':<15} {total:>6}   (cap {CAP})\n")
for path in sorted(files, key=files.get, reverse=True)[:5]:
    print(f"{files[path]:>6}  {path}")
if over(total, CAP):
    sys.exit(f"\nK-LOC: {total - CAP} lines over the cap. Take something out, or raise it and say why in docs/CHANGELOG.md.")
print("\nK-LOC: under the cap")
PY
