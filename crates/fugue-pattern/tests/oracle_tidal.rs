//! K-Pattern oracle — rational-exact differential test vs frozen TidalCycles
//! golden traces (docs/DESIGN.md §5). The pattern-world twin of the Faust oracle.
//!
//! Where the Faust oracle compares DSP against an SNR threshold (floating
//! point), the pattern engine emits **discrete rational events**, so this
//! oracle is **exact equality**: build the same pattern from a shared spec,
//! query the same span, diff the `[whole, part, value]` lists with zero
//! tolerance. Any divergence is a bug or a logged divergence row
//! (`docs/DIVERGENCES.md`).
//!
//! The reference is **TidalCycles** — the canonical pattern algebra fugue
//! implements. Tidal is a Haskell library, so rather than shelling to it at
//! test time, the corpus below is queried once against a real Tidal build (the
//! harness at `oracle/tidal/`, GHC + the `tidal` package) and its events are
//! **frozen** into `tests/goldens/pattern_tidal.txt`, which is committed. The
//! test then diffs the live fugue engine against those committed traces — fully
//! hermetic, no GHC/Tidal needed. The goldens carry their own provenance
//! header; regenerate them with the command in `generate_goldens` below
//! whenever the corpus changes.
//!
//! Comparison is exact on `(value, whole, part)` **up to part-coalescing**:
//! Tidal's `within` / `inside` split a part at the window boundary into adjacent
//! fragments of the same whole, where fugue keeps one part; [`coalesce`] merges
//! such fragments on both sides before diffing (same onsets = same wholes =
//! audibly identical).
//!
//! The corpus covers what `.fugue` source can reach. The surface's derived
//! transforms (`palindrome`, `iter`, `off`, `every`, `early`) are built here
//! the way `crates/fugue-compiler/src/lower.rs` lowers them — out of `cat` / `rev` /
//! `late` / `stack` / `when` — while the Tidal side runs Tidal's own
//! `palindrome` / `iter` / `off` / `every` / `rotL`. That checks the recipes,
//! not `lower.rs`, which this crate cannot call:
//! `crates/fugue-eval/tests/shift_direction.rs` compiles `late`, `early`,
//! `iter` and `off` and holds them to the same goldens. Mini-notation strings
//! go through both parsers (`oracle_mini`).

use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::{Arc, OnceLock};

use fugue_pattern::combinators::{
    cat, chunk, fast, fastcat, late, pure, rev, slow, stack, swing_by, when, within,
};
use fugue_pattern::{mininotation, Cycle, Pattern, Span, State};

/// A pattern spec built identically on both sides. Integer values only —
/// enough to pin the time algebra, which is what the oracle gates.
#[derive(Clone)]
enum Spec {
    Pure(i64),
    Fastcat(Vec<Spec>),
    Slowcat(Vec<Spec>),
    Stack(Vec<Spec>),
    Fast(i64, Box<Spec>),
    Slow(i64, Box<Spec>),
    Rev(Box<Spec>),
    /// Shift later / earlier by `num/den` cycles (`early` is a negative `late`).
    Late(i64, i64, Box<Spec>),
    Early(i64, i64, Box<Spec>),
    /// `iter n p` — rotate left by 1/n each cycle.
    Iter(i64, Box<Spec>),
    /// `palindrome p` — slowcat [p, rev p].
    Palindrome(Box<Spec>),
    /// `off (n/d) rev p` — stack [p, rev (late (n/d) p)].
    OffRev(i64, i64, Box<Spec>),
    /// `every n rev p` — rev on cycles where c % n == 0.
    EveryRev(i64, Box<Spec>),
    /// `chunk n rev p` — rev the advancing slot.
    ChunkRev(i64, Box<Spec>),
    /// `within (bn/bd, en/ed) rev p` — rev only inside the window.
    WithinRev(i64, i64, i64, i64, Box<Spec>),
    /// `swingBy (xn/xd) n p` — push the off-beat of each subdivision pair.
    SwingBy(i64, i64, i64, Box<Spec>),
    /// A mini-notation string: fugue's `mininotation::parse` against Tidal's
    /// own `parseBP` (integer atoms only).
    Mini(&'static str),
    /// A quote with an `a(k,n)`, as Tidal parses it, and the plain steps that
    /// fugue's compiler writes it out as, which are what this crate parses. That
    /// the compiler writes just these is a test in `crates/fugue-compiler/src/euclid.rs`.
    Written(&'static str, &'static str),
}

use Spec::*;

/// A query span as exact `(b_num, b_den, e_num, e_den)` cycles.
type Span4 = (i64, i64, i64, i64);

fn seq(items: &[i64]) -> Spec {
    Fastcat(items.iter().map(|&n| Pure(n)).collect())
}

/// Build the fugue pattern from a spec.
fn build(spec: &Spec) -> Arc<dyn Pattern<i64>> {
    match spec {
        Pure(n) => Arc::new(pure(*n)),
        Fastcat(cs) => Arc::new(fastcat(cs.iter().map(build).collect())),
        Slowcat(cs) => Arc::new(cat(cs.iter().map(build).collect())),
        Stack(cs) => Arc::new(stack(cs.iter().map(build).collect())),
        Fast(n, c) => Arc::new(fast(Cycle::from_int(*n), build(c))),
        Slow(n, c) => Arc::new(slow(Cycle::from_int(*n), build(c))),
        Rev(c) => Arc::new(rev(build(c))),
        Late(n, d, c) => Arc::new(late(Cycle::new(*n, *d), build(c))),
        Early(n, d, c) => Arc::new(late(Cycle::new(-*n, *d), build(c))),
        // The four below are the recipes `lower.rs` writes (see the module docs).
        Iter(n, c) => {
            let p = build(c);
            Arc::new(cat(
                (0..*n)
                    .map(|i| Arc::new(late(Cycle::new(-i, *n), Arc::clone(&p))) as Arc<dyn Pattern<i64>>)
                    .collect(),
            ))
        }
        Palindrome(c) => {
            let p = build(c);
            Arc::new(cat(vec![Arc::clone(&p), Arc::new(rev(p))]))
        }
        OffRev(n, d, c) => {
            let p = build(c);
            let overlay = Arc::new(rev(Arc::new(late(Cycle::new(*n, *d), Arc::clone(&p)))));
            Arc::new(stack(vec![p, overlay]))
        }
        EveryRev(n, c) => {
            let (p, n) = (build(c), *n);
            Arc::new(when(move |c| c.rem_euclid(n) == 0, |p| Arc::new(rev(p)) as Arc<dyn Pattern<i64>>, p))
        }
        ChunkRev(n, c) => {
            Arc::new(chunk(*n, |p| Arc::new(rev(p)) as Arc<dyn Pattern<i64>>, build(c)))
        }
        WithinRev(bn, bd, en, ed, c) => Arc::new(within(
            Cycle::new(*bn, *bd),
            Cycle::new(*en, *ed),
            |p| Arc::new(rev(p)) as Arc<dyn Pattern<i64>>,
            build(c),
        )),
        SwingBy(xn, xd, n, c) => Arc::new(swing_by(Cycle::new(*xn, *xd), *n, build(c))),
        Mini(src) | Written(_, src) => match mininotation::parse(src, |a| {
            a.parse::<i64>().map(Some).map_err(|e| e.to_string())
        }) {
            Ok(p) => p,
            Err(e) => panic!("fugue rejected mini-notation `{src}`: {e}"),
        },
    }
}

/// Serialise the spec to the JSON the Tidal harness parses (also the stable key
/// half of each golden entry).
fn to_json(spec: &Spec) -> String {
    fn list(cs: &[Spec]) -> String {
        cs.iter().map(to_json).collect::<Vec<_>>().join(",")
    }
    match spec {
        Pure(n) => format!("[\"pure\",{n}]"),
        Fastcat(cs) => format!("[\"fastcat\",{}]", list(cs)),
        Slowcat(cs) => format!("[\"slowcat\",{}]", list(cs)),
        Stack(cs) => format!("[\"stack\",{}]", list(cs)),
        Fast(n, c) => format!("[\"fast\",{n},{}]", to_json(c)),
        Slow(n, c) => format!("[\"slow\",{n},{}]", to_json(c)),
        Rev(c) => format!("[\"rev\",{}]", to_json(c)),
        Late(n, d, c) => format!("[\"late\",\"{n}/{d}\",{}]", to_json(c)),
        Early(n, d, c) => format!("[\"early\",\"{n}/{d}\",{}]", to_json(c)),
        Iter(n, c) => format!("[\"iter\",{n},{}]", to_json(c)),
        Palindrome(c) => format!("[\"palindrome\",{}]", to_json(c)),
        OffRev(n, d, c) => format!("[\"offrev\",\"{n}/{d}\",{}]", to_json(c)),
        EveryRev(n, c) => format!("[\"everyrev\",{n},{}]", to_json(c)),
        ChunkRev(n, c) => format!("[\"chunkrev\",{n},{}]", to_json(c)),
        WithinRev(bn, bd, en, ed, c) => {
            format!("[\"withinrev\",\"{bn}/{bd}\",\"{en}/{ed}\",{}]", to_json(c))
        }
        SwingBy(xn, xd, n, c) => format!("[\"swingby\",\"{xn}/{xd}\",{n},{}]", to_json(c)),
        // The corpus strings hold no `"` or `\\`, so no JSON escaping is needed.
        Mini(src) | Written(src, _) => format!("[\"mini\",\"{src}\"]"),
    }
}

/// A comparable event: value, optional whole, part — each span as exact
/// `(start, end)` reduced `Cycle`s.
type Ev = (i64, Option<(Cycle, Cycle)>, (Cycle, Cycle));

fn frac(s: &str) -> Cycle {
    let (n, d) = s.split_once('/').expect("frac n/d");
    Cycle::new(n.parse().expect("num"), d.parse().expect("den"))
}

fn span_pair(s: &str) -> (Cycle, Cycle) {
    let (b, e) = s.split_once("..").expect("span b..e");
    (frac(b), frac(e))
}

fn sort_key(e: &Ev) -> (Cycle, Cycle, Cycle, Cycle, i64) {
    let (vs, ve) = e.2;
    let (ws, we) = e.1.unwrap_or((Cycle::ZERO, Cycle::ZERO));
    (vs, ve, ws, we, e.0)
}

/// Merge adjacent events that share a value and whole and whose parts are
/// contiguous (`a.end == b.start`) into one. Tidal's `within` / `inside` split a
/// part at the window boundary into fragments of the same whole; fugue keeps the
/// part whole. The two forms are audibly identical (same onsets = same wholes),
/// so the oracle compares both sides up to this coalescing.
fn coalesce(evs: Vec<Ev>) -> Vec<Ev> {
    let mut sorted = evs;
    sorted.sort_by_key(sort_key);
    let mut out: Vec<Ev> = Vec::with_capacity(sorted.len());
    for ev in sorted {
        if let Some(last) = out.last_mut() {
            // same value, same whole, contiguous parts → extend the part.
            if last.0 == ev.0 && last.1 == ev.1 && last.2.1 == ev.2.0 {
                last.2.1 = ev.2.1;
                continue;
            }
        }
        out.push(ev);
    }
    out
}

fn fugue_events(spec: &Spec, span: Span) -> Vec<Ev> {
    let mut evs: Vec<Ev> = build(spec)
        .query(State::new(span))
        .into_iter()
        .map(|e| {
            (
                e.value,
                e.whole.map(|w| (w.start, w.end)),
                (e.part.start, e.part.end),
            )
        })
        .collect();
    evs.sort_by_key(sort_key);
    evs
}

// ── golden traces ───────────────────────────────────────────────────────────

fn cyc(c: Cycle) -> String {
    format!("{}/{}", c.num(), c.den())
}

fn span_str(s: (Cycle, Cycle)) -> String {
    format!("{}..{}", cyc(s.0), cyc(s.1))
}

/// Serialise one event to the `EV value whole part` golden line.
fn ev_line(e: &Ev) -> String {
    let (v, w, p) = e;
    let ws = match w {
        Some(sp) => span_str(*sp),
        None => "~".to_string(),
    };
    format!("EV {v} {ws} {}", span_str(*p))
}

/// The stable key identifying one (spec, span) case in the goldens file.
fn make_key(spec: &Spec, span: Span4) -> String {
    let (bn, bd, en, ed) = span;
    format!("{} | {bn}/{bd}..{en}/{ed}", to_json(spec))
}

fn goldens_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/goldens/pattern_tidal.txt")
}

/// Parse one `EV value whole part` line into an [`Ev`].
fn parse_ev(line: &str) -> Ev {
    let mut it = line.split_whitespace();
    let value: i64 = it.next().unwrap().parse().unwrap();
    let whole = match it.next().unwrap() {
        "~" => None,
        w => Some(span_pair(w)),
    };
    let part = span_pair(it.next().unwrap());
    (value, whole, part)
}

/// Load the committed goldens into `key → sorted events`, parsing the file once
/// and caching it (every `oracle_*` test calls this). A `KEY <key>` line opens a
/// case (even one with zero events); `EV …` lines fill it; `#` comments and
/// blanks are ignored.
fn load_goldens() -> &'static HashMap<String, Vec<Ev>> {
    static GOLDENS: OnceLock<HashMap<String, Vec<Ev>>> = OnceLock::new();
    GOLDENS.get_or_init(|| {
        let text = fs::read_to_string(goldens_path()).unwrap_or_else(|e| {
            panic!(
                "missing goldens at {} ({e}); regenerate — see generate_goldens",
                goldens_path().display()
            )
        });
        let mut map: HashMap<String, Vec<Ev>> = HashMap::new();
        let mut current: Option<String> = None;
        for line in text.lines() {
            if let Some(key) = line.strip_prefix("KEY ") {
                current = Some(key.to_string());
                map.entry(key.to_string()).or_default();
            } else if let Some(ev) = line.strip_prefix("EV ") {
                let key = current.as_ref().expect("EV line before any KEY");
                map.get_mut(key).unwrap().push(parse_ev(ev));
            }
        }
        map
    })
}

/// Diff every case of one corpus group against the committed Tidal goldens.
fn check_group(name: &str) {
    let goldens = load_goldens();
    let (_, cases) = corpus()
        .into_iter()
        .find(|(n, _)| *n == name)
        .unwrap_or_else(|| panic!("no corpus group {name}"));
    for (spec, span) in cases {
        let key = make_key(&spec, span);
        let reference = goldens.get(&key).unwrap_or_else(|| {
            panic!("no golden for `{key}` — regenerate goldens (see generate_goldens)")
        });
        let fugue = coalesce(fugue_events(
            &spec,
            Span::new(Cycle::new(span.0, span.1), Cycle::new(span.2, span.3)),
        ));
        let reference = coalesce(reference.clone());
        assert_eq!(
            fugue, reference,
            "\nK-Pattern divergence for `{key}`\n  fugue: {fugue:?}\n  tidal: {reference:?}"
        );
    }
}

// The whole cycle and a few multi-cycle / fractional windows.
const C01: Span4 = (0, 1, 1, 1);
const C03: Span4 = (0, 1, 3, 1);
const C02: Span4 = (0, 1, 2, 1);

/// The full oracle corpus, grouped by combinator. The single source of truth
/// the per-combinator tests *and* the golden generator both iterate.
fn corpus() -> Vec<(&'static str, Vec<(Spec, Span4)>)> {
    vec![
        ("oracle_pure", vec![(Pure(5), C01), (Pure(5), C03)]),
        (
            "oracle_fastcat",
            vec![
                (seq(&[1, 2]), C01),
                (seq(&[1, 2, 3]), C01),
                (seq(&[1, 2, 3]), C03),
                // Fractional window straddling the grid.
                (seq(&[1, 2, 3, 4]), (1, 4, 7, 4)),
            ],
        ),
        (
            "oracle_stack",
            vec![
                (Stack(vec![Pure(1), seq(&[2, 3])]), C01),
                (Stack(vec![seq(&[1, 2]), seq(&[3, 4, 5])]), C01),
            ],
        ),
        (
            "oracle_fast_slow",
            vec![
                (Fast(2, Box::new(seq(&[1, 2]))), C01),
                (Fast(2, Box::new(seq(&[1, 2]))), C02),
                (Slow(2, Box::new(seq(&[1, 2]))), C02),
                (Slow(3, Box::new(seq(&[1, 2, 3]))), C03),
            ],
        ),
        (
            "oracle_rev",
            vec![
                (Rev(Box::new(seq(&[1, 2, 3]))), C01),
                (Rev(Box::new(seq(&[1, 2, 3]))), C03),
            ],
        ),
        (
            "oracle_slowcat",
            vec![
                // The advancing semantics: a cycle-varying child read at
                // successive cycles each appearance.
                (Slowcat(vec![Pure(1), Pure(2)]), C03),
                (
                    Slowcat(vec![Slowcat(vec![Pure(10), Pure(20)]), Pure(99)]),
                    (0, 1, 4, 1),
                ),
                (Slowcat(vec![seq(&[1, 2]), seq(&[3, 4])]), C02),
                // slowcat nested under fast — the join must still advance.
                (Fast(2, Box::new(Slowcat(vec![Pure(1), Pure(2)]))), C02),
            ],
        ),
        (
            "oracle_late_early",
            vec![
                (Late(1, 4, Box::new(seq(&[1, 2]))), C01),
                (Late(1, 4, Box::new(seq(&[1, 2]))), C02),
                (Early(1, 4, Box::new(seq(&[1, 2, 3]))), C01),
                // Whole-cycle and >1 shifts.
                (Late(3, 1, Box::new(seq(&[1, 2]))), C03),
                (Early(2, 3, Box::new(seq(&[1, 2, 3]))), C02),
            ],
        ),
        (
            "oracle_iter",
            vec![
                // iter rotates left by 1/n each cycle.
                (Iter(4, Box::new(seq(&[1, 2, 3, 4]))), (0, 1, 4, 1)),
                (Iter(2, Box::new(seq(&[1, 2, 3]))), C02),
            ],
        ),
        (
            "oracle_palindrome_off",
            vec![
                // Both lowerings must match Tidal's own (advancing) forms
                // across multiple cycles.
                (Palindrome(Box::new(seq(&[1, 2]))), C02),
                (Palindrome(Box::new(seq(&[1, 2, 3]))), (0, 1, 4, 1)),
                (Palindrome(Box::new(Slowcat(vec![Pure(1), Pure(2)]))), (0, 1, 4, 1)),
                (OffRev(1, 4, Box::new(seq(&[1, 2]))), C01),
                (OffRev(1, 2, Box::new(seq(&[1, 2, 3]))), C02),
            ],
        ),
        (
            "oracle_every",
            vec![
                // `every n` must select the same cycles as Tidal.
                (EveryRev(2, Box::new(seq(&[1, 2]))), (0, 1, 4, 1)),
                (EveryRev(3, Box::new(seq(&[1, 2, 3]))), (0, 1, 6, 1)),
                (EveryRev(4, Box::new(seq(&[1, 2]))), (0, 1, 4, 1)),
            ],
        ),
        (
            "oracle_within_chunk",
            vec![
                // within applies the transform only inside its window; chunk
                // rotates that window across the cycle (advancing slowcat).
                (WithinRev(0, 1, 1, 2, Box::new(seq(&[1, 2, 3, 4]))), C01),
                (WithinRev(1, 2, 1, 1, Box::new(seq(&[1, 2, 3, 4]))), C01),
                (ChunkRev(2, Box::new(seq(&[1, 2, 3, 4]))), C02),
                (ChunkRev(4, Box::new(seq(&[1, 2, 3, 4]))), (0, 1, 4, 1)),
            ],
        ),
        (
            "oracle_swing_by",
            vec![
                // The shuffle: push the off-beat of each subdivision pair. In
                // the first two each step fills a whole pair, so they check that
                // on-beats stay put; the third has off-beats to push.
                (SwingBy(1, 3, 4, Box::new(seq(&[1, 2, 3, 4]))), C01),
                (
                    SwingBy(1, 4, 8, Box::new(seq(&[1, 2, 3, 4, 5, 6, 7, 8]))),
                    C01,
                ),
                (SwingBy(1, 3, 2, Box::new(seq(&[1, 2, 3, 4]))), C02),
            ],
        ),
        (
            "oracle_nested",
            vec![
                (Fast(2, Box::new(Rev(Box::new(seq(&[1, 2]))))), C01),
                (
                    Stack(vec![Fast(2, Box::new(Pure(1))), Rev(Box::new(seq(&[2, 3])))]),
                    C01,
                ),
            ],
        ),
        (
            "oracle_mini",
            vec![
                // Mini-notation, parsed by both sides. `*N` is Tidal's `fast N`
                // on the step, so an alternation under `*` advances every
                // repeat (`<1 2>*2` = `1 2` each cycle), not N frozen copies.
                (Mini("1 2 3"), C01),
                (Mini("1*3"), C01),
                (Mini("<1 2>*2"), C02),
                (Mini("<1 2>*2"), (1, 4, 7, 4)),
                (Mini("<1 2 3>*2"), C03),
                (Mini("<1 2>*3"), C02),
                (Mini("[1 2]*2"), C01),
                (Mini("[1 <2 3>]*2"), C02),
                (Mini("<1 [2 3]>*2"), C02),
                (Mini("<1 2>*2 3"), C02),
                (Mini("<<1 2> 3>*2"), (0, 1, 4, 1)),
                (Mini("[<1 2>*2]*2"), C02),
                (Mini("1*2 _ 3"), C01),
                // Alternation, nesting, rests and ties without `*`.
                (Mini("1 <2 3>"), C02),
                (Mini("<1 2 3>"), (0, 1, 4, 1)),
                (Mini("<[1 2] 3>"), C02),
                (Mini("<<1 2> 3>"), (0, 1, 4, 1)),
                (Mini("~ 1"), C01),
                (Mini("1 ~ ~ 1 ~ ~ 1 ~"), C01),
                (Mini("1 _ 2"), C01),
                (Mini("1 _ _ 2"), C01),
                (Mini("[1 _] 2"), C01),
                (Mini("<1 _ 2>"), C03),
                (Mini("<1 2 _>*2"), C03),
            ],
        ),
        (
            "oracle_chord",
            vec![
                (Mini("[1,2]"), C02),
                (Mini("[1 2, 3 4 5]"), C01),
                (Mini("0 [1 _ 2, <3 4>, 5*2]"), C02),
                (Mini("[1,2]*2 3"), C01),
                (Mini("<[1,2] 3>*3"), C02),
                (Mini("[1 [2,3],4]"), (1, 4, 7, 4)),
                (Mini("[1,]"), C01),
            ],
        ),
        (
            "oracle_euclid",
            vec![
                (Written("1(3,8)", "[1 ~ ~ 1 ~ ~ 1 ~]"), C02),
                (Written("1(3,4)", "[1 1 1 ~]"), C01),
                (Written("1(5,8)", "[1 ~ 1 1 ~ 1 1 ~]"), C01),
                (Written("1(7,16)", "[1 ~ ~ 1 ~ 1 ~ 1 ~ ~ 1 ~ 1 ~ 1 ~]"), C01),
                (Written("1(4,4)", "[1 1 1 1]"), C01),
                (Written("<1 2>(3,8)", "[<1 2> ~ ~ <1 2> ~ ~ <1 2> ~]"), C03),
                (Written("[1 2](3,5) 3", "[[1 2] ~ [1 2] ~ [1 2]] 3"), C02),
                (Written("[1,2](2,5)", "[[1,2] ~ [1,2] ~ ~]"), C01),
                (Written("1(3,8)*2 2", "[1 ~ ~ 1 ~ ~ 1 ~]*2 2"), C01),
                // Turned to the left. Not with a `<a b>`: there Tidal plays the next
                // cycle's on a step that went past the front (`docs/DIVERGENCES.md`).
                (Written("1(3,8,2)", "[~ 1 ~ ~ 1 ~ 1 ~]"), C02),
                (Written("1(3,8,-1)", "[~ 1 ~ ~ 1 ~ ~ 1]"), C02),
                (Written("1(5,8,10)", "[1 1 ~ 1 1 ~ 1 ~]"), C01),
                (Written("[1 2](3,8,2)*2 3", "[~ [1 2] ~ ~ [1 2] ~ [1 2] ~]*2 3"), C01),
            ],
        ),
    ]
}

// ── per-combinator tests (diff each group vs the frozen goldens) ─────────────

macro_rules! oracle_tests {
    ($($name:ident),* $(,)?) => {
        $(#[test] fn $name() { check_group(stringify!($name)); })*
    };
}

oracle_tests!(
    oracle_pure,
    oracle_fastcat,
    oracle_stack,
    oracle_fast_slow,
    oracle_rev,
    oracle_slowcat,
    oracle_late_early,
    oracle_iter,
    oracle_palindrome_off,
    oracle_every,
    oracle_within_chunk,
    oracle_swing_by,
    oracle_nested,
    oracle_mini,
    oracle_chord,
    oracle_euclid,
);

// ── golden generation (run by hand against a real Tidal build) ───────────────

/// Run the Tidal reference harness over one case and return its sorted events.
fn run_tidal(bin: &str, spec: &Spec, span: Span4) -> Vec<Ev> {
    let (bn, bd, en, ed) = span;
    let out = Command::new(bin)
        .arg(to_json(spec))
        .args([bn, bd, en, ed].map(|x| x.to_string()))
        .output()
        .expect("spawn tidal-oracle");
    assert!(
        out.status.success(),
        "tidal-oracle failed for {}: {}",
        to_json(spec),
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8(out.stdout).expect("utf8");
    let mut evs: Vec<Ev> = stdout
        .lines()
        .filter_map(|l| l.strip_prefix("EV "))
        .map(parse_ev)
        .collect();
    evs.sort_by_key(sort_key);
    evs
}

/// Regenerate `tests/goldens/pattern_tidal.txt` from a real TidalCycles build.
/// Ignored by default (the test diffs the committed goldens and never needs Tidal).
///
/// To run:
/// ```text
/// (cd crates/fugue-pattern/oracle/tidal && cabal build)
/// TIDAL_ORACLE_BIN=$(cd crates/fugue-pattern/oracle/tidal && cabal list-bin tidal-oracle) \
///   cargo test -p fugue-pattern --test oracle_tidal -- --ignored generate_goldens
/// ```
#[test]
#[ignore = "regenerates goldens from a real Tidal build; needs TIDAL_ORACLE_BIN"]
fn generate_goldens() {
    let bin = std::env::var("TIDAL_ORACLE_BIN")
        .expect("set TIDAL_ORACLE_BIN to the built tidal-oracle binary (see this fn's docs)");
    let version = Command::new(&bin).arg("--version").output().expect("spawn tidal-oracle");
    let version = String::from_utf8(version.stdout).expect("utf8");
    let mut out = String::new();
    out.push_str(&format!(
        "# K-Pattern oracle goldens — frozen TidalCycles {} traces. DO NOT EDIT.\n",
        version.trim()
    ));
    out.push_str("# Generated by oracle_tidal::generate_goldens from crates/fugue-pattern/oracle/tidal.\n");
    out.push_str("# Each case: a `KEY <spec-json> | <span>` line then its sorted `EV value whole part` events.\n");
    for (group, cases) in corpus() {
        out.push_str(&format!("#\n# ── {group} ──\n"));
        for (spec, span) in cases {
            out.push_str(&format!("KEY {}\n", make_key(&spec, span)));
            for ev in run_tidal(&bin, &spec, span) {
                out.push_str(&ev_line(&ev));
                out.push('\n');
            }
        }
    }
    let path = goldens_path();
    fs::create_dir_all(path.parent().unwrap()).expect("mkdir goldens");
    fs::write(&path, out).expect("write goldens");
    eprintln!("wrote goldens to {}", path.display());
}
