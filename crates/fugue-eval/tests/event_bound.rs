//! `event_bound` is never lower than what a query really puts in its buffer.
//!
//! The engine reserves each pattern's buffer to that bound when it is built;
//! a query that holds more, even for a moment, allocates on the audio thread
//! (CLAUDE.md N4), or leaves an event out. `pattern_build` is private to the crate, so this compiles
//! its source as a module of the test.

extern crate alloc;

#[allow(dead_code, reason = "the engine uses more of it than this test does")]
#[path = "../src/pattern_build.rs"]
mod pattern_build;

use std::path::Path;

use fugue_module::module::PatternExpr;
use fugue_pattern::{Cycle, EVENT_INLINE_CAP, Event, EventBuf, Pattern, Span, State};
use pattern_build::{AtomRole, MAX_EVENTS, build_pattern_f32, event_bound};

/// A buffer with room for exactly `room` events more: it starts with as many as
/// it holds inline.
fn full_but_for(room: usize) -> EventBuf<f32> {
    let mut out = EventBuf::with_capacity(EVENT_INLINE_CAP + room);
    let part = Span::new(Cycle::ZERO, Cycle::ONE);
    let held = Event { whole: None, part, value: 0.0, src: None, seed_site: None, hold: Cycle::ONE };
    out.extend(std::iter::repeat_n(held, EVENT_INLINE_CAP));
    out
}

/// Whether `pattern`'s query over `span` fits in `room` events; a query only
/// ever appends.
fn fits(pattern: &dyn Pattern<f32>, span: Span, room: usize) -> bool {
    let mut out = full_but_for(room);
    let before = out.capacity();
    pattern.query_into(State::new(span), &mut out);
    out.capacity() == before
}

/// The most events the query over `span` ever has in its buffer.
fn peak(pattern: &dyn Pattern<f32>, span: Span) -> usize {
    let (mut low, mut high) = (0, 1);
    while !fits(pattern, span, high) {
        (low, high) = (high, high * 2);
    }
    while low < high {
        let mid = (low + high) / 2;
        if fits(pattern, span, mid) { high = mid } else { low = mid + 1 }
    }
    low
}

/// What the engine asks for, as `(name, parts of a cycle, parts in a block)`:
/// 128 frames at 120 bpm; the native player's 512 at the fastest tempo there is,
/// 1000 bpm, both at 48 kHz; and 4,096 frames at 8 kHz and 1000 bpm, over two cycles.
const BLOCKS: [(&str, i64, i64); 3] =
    [("128 frames at 120 bpm", 1500, 2), ("512 frames at 1000 bpm", 45, 2), ("4096 frames at 8 kHz and 1000 bpm", 15, 32)];

/// A `*N`, an alternation or a `chunk` differs from cycle to cycle.
const CYCLES: i64 = 12;

/// One line for each block length at which `expr` holds more than its bound for
/// that length, over blocks that start on every `step`th part of the first
/// [`CYCLES`] cycles: some lie across a cycle line. A pattern whose bound is
/// over [`MAX_EVENTS`] is none the engine plays.
fn undercounts(label: &str, expr: &PatternExpr, step: impl Fn(i64) -> i64) -> Vec<String> {
    // `Value` reads the token 0 as a number, so no role has more events.
    let pattern = build_pattern_f32(expr, AtomRole::Value).unwrap_or_else(|e| panic!("{label}: {e}"));
    let mut bad = Vec::new();
    for (block, parts, long) in BLOCKS {
        let bound = event_bound(expr, Cycle::new(long, parts));
        assert!(bound <= MAX_EVENTS, "{label}: refused");
        let mut most = bound;
        let mut n = 0;
        while n < CYCLES * parts {
            // The last part before a cycle line is always one.
            for n in [n, n - n % parts + parts - 1] {
                let span = Span::new(Cycle::new(n, parts), Cycle::new(n + long, parts));
                if !fits(&*pattern, span, most) {
                    most = peak(&*pattern, span);
                }
            }
            n += step(parts);
        }
        if most > bound {
            bad.push(format!("{label}: bound {bound}, {most} events in {block}"));
        }
    }
    bad
}

fn patterns(src: &str) -> Vec<PatternExpr> {
    let module = fugue_compiler::compile_to_module(src).unwrap_or_else(|e| panic!("{src}\n{e:?}"));
    module.patterns.into_iter().map(|p| p.expr).collect()
}

fn quote(q: &str) -> PatternExpr {
    let voice = "process v(note, gate) voices 8 { out = saw(note) * ar(2ms, 50ms, gate) }";
    patterns(&format!("{voice}\n{q} -> v\n")).remove(0)
}

fn check(quotes: &[&str]) {
    let bad: Vec<String> = quotes.iter().flat_map(|q| undercounts(q, &quote(q), |_| 1)).collect();
    assert!(bad.is_empty(), "the bound is too low\n{}", bad.join("\n"));
}

/// Each transform by itself.
#[test]
fn the_bound_covers_every_transform() {
    check(&[
        r#""1""#,
        r#""a3 c4 e4""#,
        r#""a3*8 ~""#,
        r#""<a3 [c4 e4]*3 ~>*4""#,
        r#""a3 _ [c4 e4 g4]?""#,
        r#""a3 c4" |> fast(3/2)"#,
        r#""a3 c4" |> fast(150)"#,
        r#""a3 c4 e4 g4" |> slow(3/2)"#,
        r#""a3 c4 e4 g4" |> slow(2/3)"#,
        r#""a3 c4" |> late(1/3)"#,
        r#""a3 c4" |> early(1/3) |> rev"#,
        r#""a3 c4" |> palindrome"#,
        r#""a3 c4 e4" |> iter(3)"#,
        r#""a3 c4" |> off(1/8, rev) |> off(1/16, fast(2))"#,
        r#""a3 c4" |> off(0, fast(4))"#,
        r#""a3 c4" |> every(3, fast(5))"#,
        r#""a3*8" |> degrade_by(0.2)"#,
        r#""a3*8" |> swing(4)"#,
        r#""a3*8" |> swing_by(1/2, 3)"#,
        r#""a3*8" |> chunk(4, fast(2))"#,
        r#""a3*8 ~" |> chunk(2, rev)"#,
        r#""0 2 4" |> scale("C:major") |> octave(1)"#,
        r#""Cm11" |> voicing"#,
        r#""<Cm11 F7>" |> voicing |> off(1/64, rev)"#,
        r#""Cm9 Fm11" |> voicing |> fast(3)"#,
        r#""Cm7 F7 Bb7" |> n("0 1 2 3")"#,
        r#""<Cm7 F7>" |> n(0) |> fast(5)"#,
    ]);
}

/// The sides of a `,` land on one instant, so a block holds all of them however
/// short it is.
#[test]
fn the_bound_covers_a_chord() {
    let sixteen = ["c4"; 16].join(",");
    check(&[
        r#""[c4,e4]""#,
        r#""[c4,e4,g4] [d4,f4]*3""#,
        r#""[c4 d4 e4, <g4 [a4,b4]>] ~""#,
        r#""[[c4,e4,g4] [c4,e4,g4],[c3 _ g3]]*2 [b3,d4]?""#,
        &format!(r#""[{sixteen}]""#),
        &format!(r#""<[{sixteen}] e4>*2""#),
        r#""[0,2,4]" |> scale("C:major") |> octave(1)"#,
        r#""[Cm11,F7]" |> voicing"#,
        r#""<Cm7 F7>" |> n("[0,1,2,3] [0,2]")"#,
    ]);
}

/// A `legato` adds no event: a note that runs on past its step starts once.
#[test]
fn the_bound_covers_a_legato() {
    check(&[
        r#""a3 b3 c4" |> legato(1/2)"#,
        r#""a3*8" |> legato(1024) |> fast(20)"#,
        r#""[a3,c4,e4](3,8)" |> legato(3) |> off(1/16, legato(5/2)) |> every(2, rev)"#,
        r#""<Cm7 F7>" |> voicing |> legato(7/3) |> chunk(4, fast(4))"#,
    ]);
}

/// A strike of `a(k,n)` is a step of its own.
#[test]
fn the_bound_covers_a_euclid() {
    check(&[
        r#""a3(3,8)""#,
        r#""a3(64,64)*2""#,
        r#""a3(60,64)*4 b3""#,
        r#""<a3 b3*3>(5,8)*2 c4( 7 , 9 )""#,
        r#""[a3 b3 c4 d4](16,16)*3""#,
        r#""[a3,c4,e4](11,24)? e4""#,
        r#""0(5,8)" |> scale("C:major") |> fast(20)"#,
        r#""Cm11(12,16)" |> voicing |> fast(3)"#,
        r#""<Cm7 F7>(3,8)" |> n("0(5,8) [0,2](40,64)*3")"#,
    ]);
}

/// Every song, sketch and library item, as it is written.
#[test]
fn the_bound_covers_every_pattern_in_the_tree() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut folders = vec![root.join("examples"), root.join("crates/fugue-compiler/library")];
    let (mut bad, mut counted) = (Vec::new(), 0);
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(&folder).expect("a folder of patches") {
            let path = entry.expect("an entry").path();
            if path.is_dir() {
                folders.push(path);
            } else if path.extension().is_some_and(|e| e == "fugue") {
                for expr in patterns(&std::fs::read_to_string(&path).expect("a patch")) {
                    counted += 1;
                    bad.extend(undercounts(&path.display().to_string(), &expr, |_| 1));
                }
            }
        }
    }
    assert!(counted > 100, "{counted} patterns");
    assert!(bad.is_empty(), "the bound is too low\n{}", bad.join("\n"));
}

/// `chunk` and `swing` keep steps of two versions of their child at once, and
/// `rev` reads the cycles on both sides of a line whole, so steps that last a
/// cycle and start off its line are there twice or more.
#[test]
fn the_bound_covers_layers_that_overlap() {
    let off = r#""a3" |> off(1/8, rev) |> off(1/16, rev) |> off(1/32, rev)"#;
    let chord = r#""Cm11" |> voicing"#;
    let quotes: Vec<String> = [
        (off, "rev"),
        (off, "late(1/3) |> rev"),
        (off, "chunk(2, late(1/2))"),
        (off, "late(1/2) |> swing(1)"),
        (chord, "chunk(2, late(1/2))"),
        (chord, "chunk(2, late(1/2)) |> chunk(4, late(1/4))"),
        (chord, "late(1/3) |> rev"),
        (chord, "late(1/2) |> swing(1)"),
    ]
    .iter()
    .map(|(layers, then)| format!("{layers} |> {then}"))
    .collect();
    check(&quotes.iter().map(String::as_str).collect::<Vec<_>>());
}

/// What a quote may start as, and every transform there is.
const STARTS: [&str; 6] = [
    r#""a3""#,
    r#""[a3,c4,e4]""#,
    r#""a3(3,8) <b3 c4*3>?""#,
    r#""<a3 _ [c4 d4]>*2""#,
    r#""<Cm11 F7>" |> voicing"#,
    r#""<Cm7 F7>*2" |> n("0 [1,2]")"#,
];
const TRANSFORMS: [&str; 18] = [
    "rev", "off(1/8, rev)", "off(1/16, fast(2))", "chunk(4, rev)", "chunk(2, late(1/2))", "swing(4)",
    "swing_by(1/2, 1)", "fast(3)", "fast(3/2)", "slow(2)", "slow(2/3)", "every(2, off(1/3, rev))", "late(1/3)",
    "palindrome", "iter(3)", "degrade_by(0.3)", "legato(5/2)", "octave(1)",
];

/// Every start under every transform, and under every two; then three deep, a
/// draw of them.
#[test]
fn the_bound_covers_transforms_of_transforms() {
    let mut chains: Vec<Vec<usize>> = (0..TRANSFORMS.len()).map(|a| vec![a]).collect();
    chains.extend((0..TRANSFORMS.len().pow(2)).map(|n| vec![n % TRANSFORMS.len(), n / TRANSFORMS.len()]));
    // A stride with no factor in common with the count of them visits each once.
    chains.extend((0..300_usize).map(|n| {
        let at = n * 1_009 % TRANSFORMS.len().pow(3);
        vec![at % TRANSFORMS.len(), at / TRANSFORMS.len() % TRANSFORMS.len(), at / TRANSFORMS.len().pow(2)]
    }));
    let mut bad = Vec::new();
    for (i, start) in STARTS.iter().enumerate() {
        // Three deep, each start has chains of its own.
        for chain in chains.iter().enumerate().filter(|(n, c)| c.len() < 3 || n % STARTS.len() == i).map(|(_, c)| c) {
            let q = chain.iter().fold(start.to_string(), |q, &t| format!("{q} |> {}", TRANSFORMS[t]));
            // Off the grid of the steps.
            bad.extend(undercounts(&q, &quote(&q), |parts| parts / 17 + 1));
        }
    }
    assert!(bad.is_empty(), "{} are too low\n{}", bad.len(), bad.join("\n"));
}

/// The message names the limit, and the place is the quote's.
#[test]
fn a_pattern_is_refused_past_the_limit_and_says_so() {
    use fugue_eval::BuildError;
    use fugue_eval::arrangement::{Host, build_arrangement};
    let layers = |n: usize| " |> off(1/8, rev)".repeat(n);
    let build = |score: String, block| {
        let voice = "process v(note, gate) voices 8 { out = saw(note) * ar(2ms, 50ms, gate) }";
        let src = format!("{voice}\n{score}\n");
        let module = fugue_compiler::compile_to_module(&src).unwrap();
        build_arrangement(&module, Host { block, ..Host::default() }).map(drop).map_err(|e| (src, e))
    };
    // Each layer makes three of what is under it: 38,880 at most, then 116,640.
    build(format!("\"a3*240\"{} -> v -> out", layers(4)), 128).unwrap();
    for score in [format!("\"a3*240\"{} -> v -> out", layers(5)), format!("\"a3\" -> v\nv * (\"1*240\"{}) -> out", layers(5))] {
        let (src, error) = build(score, 128).unwrap_err();
        let BuildError::Pattern { message, at: Some(at) } = error else { panic!("{error}") };
        assert!(message.contains("more than 65536 steps in one block"), "{message}");
        assert!(src[at as usize..].contains("*240") && src[..at as usize].ends_with('"'), "at byte {at}");
    }
    // Just under the limit, at it and over. `rev` reads whole cycles, two when a block lies across
    // a cycle line; in each `fast(n)` reads n + 1 at most, of 256 steps.
    for (fast, bound, builds) in [(126, 65_024, true), (127, 65_536, true), (128, 65_537, false)] {
        let score = format!("\"a3*256\" |> fast({fast}) |> rev");
        assert_eq!(event_bound(&quote(&score), Cycle::new(1, 1_000)), bound, "fast({fast})");
        assert_eq!(build(format!("{score} -> v -> out"), 128).is_ok(), builds, "fast({fast})");
    }
    // A longer block may hold more.
    let fast = || "\"a3*64\" |> fast(1024) |> fast(128) -> v -> out".to_string();
    build(fast(), 128).unwrap();
    assert!(build(fast(), 4096).is_err());
}

/// Seven shifts and their undoing: exact, it is `"a3"`, and one cycle of it
/// holds two events at most. The times on the way do not fit a `Cycle`, and
/// rounded they touch a third. The engine's query leaves that one out.
#[test]
fn a_query_in_room_never_grows_its_buffer() {
    let by = ["355/977", "277/953", "166/991", "48/1009", "453/947", "174/967", "873/971"];
    let late: String = by.iter().map(|t| format!(" |> late({t})")).collect();
    let early: String = by.iter().rev().map(|t| format!(" |> early({t})")).collect();
    let expr = quote(&format!("\"a3\"{late}{early}"));
    let pattern = build_pattern_f32(&expr, AtomRole::Value).unwrap();
    let bound = event_bound(&expr, Cycle::ONE);
    let mut past = 0;
    for n in 0..2_000 {
        let span = Span::new(Cycle::from_int(n), Cycle::from_int(n + 1));
        past += usize::from(!fits(&*pattern, span, bound));
        let mut out = full_but_for(bound);
        let before = out.capacity();
        pattern.query_into(State::in_room(span), &mut out);
        assert_eq!(out.capacity(), before, "cycle {n}");
    }
    assert!(past > 0, "no cycle is rounded past the bound: this shows nothing");
}
