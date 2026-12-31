//! `late`, `early`, `iter` and `off` move steps the way TidalCycles moves them.
//!
//! Each case is written as a `.fugue` quote, compiled, and read back as the
//! steps the engine will play, so the compiler's own lowering is what is
//! checked. What the steps must be is the frozen TidalCycles trace of the same
//! pattern (`crates/fugue-pattern/tests/goldens/pattern_tidal.txt`), never
//! fugue's output. `crates/fugue-pattern/tests/oracle_tidal.rs` builds these
//! four by hand and does not call the compiler.

use fugue_eval::arrangement::build_arrangement_from_module;

const GOLDENS: &str = include_str!("../../fugue-pattern/tests/goldens/pattern_tidal.txt");

/// Samples in a cycle at 120 bpm and 48 kHz: every step below starts and ends
/// on a twelfth of a cycle, 8000 samples.
const CYCLE: i64 = 96_000;

/// A step: its value, and where it starts and ends in samples.
type Step = (i64, i64, i64);

/// `"n/d"` of a cycle, in samples.
fn samples(frac: &str) -> i64 {
    let (n, d) = frac.split_once('/').expect("n/d");
    let n = n.parse::<i64>().expect("numerator") * CYCLE;
    let d = d.parse::<i64>().expect("denominator");
    assert_eq!(n % d, 0, "{frac} is on a whole sample");
    n / d
}

/// The steps Tidal starts in the golden's window, from its `EV value whole part` lines.
fn tidal(key: &str) -> Vec<Step> {
    let mut lines = GOLDENS.lines().skip_while(|l| l.strip_prefix("KEY ") != Some(key));
    lines.next().unwrap_or_else(|| panic!("no Tidal golden for `{key}`"));
    let mut steps: Vec<Step> = lines
        .map_while(|l| l.strip_prefix("EV "))
        .filter_map(|ev| {
            let f: Vec<&str> = ev.split_whitespace().collect();
            let (start, end) = f[1].split_once("..").expect("a whole");
            let starts_here = f[2].split_once("..").expect("a part").0 == start;
            starts_here.then(|| (f[0].parse().expect("value"), samples(start), samples(end)))
        })
        .collect();
    steps.sort_by_key(|s| (s.1, s.0));
    steps
}

/// The steps the engine starts in the first `cycles` cycles of `quote`.
fn fugue(quote: &str, cycles: i64) -> Vec<Step> {
    let src = format!("tempo = 120bpm\nprocess v() {{\n    x = param.lin(0.0, 9.0) 0.0\n    out = x\n}}\n{quote} -> v.x\n");
    let module = fugue_compiler::compile_to_module(&src).unwrap_or_else(|e| panic!("{src}\n{e:?}"));
    let engine = build_arrangement_from_module(&module, 48_000.0).expect("build");
    let to = cycles * CYCLE;
    let mut steps: Vec<Step> = engine
        .events(0, 0, to as u64)
        .iter()
        .map(|e| (e.value.expect("a step has a value") as i64, e.onset as i64, e.end as i64))
        .collect();
    steps.sort_by_key(|s| (s.1, s.0));
    steps
}

/// Whether the engine's sample is Tidal's instant. The scheduler plays an
/// instant on the last sample at or before it, on its grid of 1/2^24 cycle
/// (`sample_at` in `poly.rs`), so a third of a cycle comes one sample early.
fn on_time(played: i64, tidal: i64) -> bool {
    (0..=1).contains(&(tidal - played))
}

/// `cycles` is the golden's window, which starts at 0.
fn check(quote: &str, golden: &str, cycles: i64) {
    let want = tidal(&format!("{golden} | 0/1..{cycles}/1"));
    assert!(!want.is_empty(), "{golden}: Tidal plays something");
    let got = fugue(quote, cycles);
    let same = got.len() == want.len()
        && got.iter().zip(&want).all(|(g, w)| g.0 == w.0 && on_time(g.1, w.1) && on_time(g.2, w.2));
    assert!(same, "{quote}, as (value, start, end) in samples\n  fugue: {got:?}\n  tidal: {want:?}");
}

#[test]
fn late_moves_steps_later() {
    check(r#""1 2" |> late(1/4)"#, r#"["late","1/4",["fastcat",["pure",1],["pure",2]]]"#, 2);
}

#[test]
fn early_moves_steps_earlier() {
    let golden = |t: &str| format!(r#"["early","{t}",["fastcat",["pure",1],["pure",2],["pure",3]]]"#);
    check(r#""1 2 3" |> early(1/4)"#, &golden("1/4"), 1);
    check(r#""1 2 3" |> early(2/3)"#, &golden("2/3"), 2);
}

#[test]
fn iter_starts_each_cycle_one_step_further_on() {
    check(r#""1 2 3 4" |> iter(4)"#, r#"["iter",4,["fastcat",["pure",1],["pure",2],["pure",3],["pure",4]]]"#, 4);
    check(r#""1 2 3" |> iter(2)"#, r#"["iter",2,["fastcat",["pure",1],["pure",2],["pure",3]]]"#, 2);
}

/// The quarter-cycle case is the one that tells later from earlier; half a
/// cycle either way is the same steps.
#[test]
fn off_lays_its_copy_later() {
    check(r#""1 2" |> off(1/4, rev)"#, r#"["offrev","1/4",["fastcat",["pure",1],["pure",2]]]"#, 1);
    check(r#""1 2 3" |> off(1/2, rev)"#, r#"["offrev","1/2",["fastcat",["pure",1],["pure",2],["pure",3]]]"#, 2);
}
