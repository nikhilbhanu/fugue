//! Once an engine is built, nothing a host does to it panics or puts a sample
//! that is not finite in its output: any block length, live input, knob, key, event,
//! fader or seek, and a migration from an engine of any other shape, by a plan
//! made against another one still. What cannot run is refused when it is built.
//!
//! A panic in wasm ends the page's audio for good. A test build has overflow
//! checks and debug assertions on, so arithmetic that would only wrap in the
//! page fails here too.
//!
//! Shown to fail: with `apply_migration` indexing by its plan, a plan made
//! against another engine is out of bounds
//! (`whatever_a_host_does_an_engine_plays_on`); with `Cycle::reduce_wide`
//! narrowing by `as i64` alone, the quote 64 groups deep has a denominator of
//! zero and its first block never ends (`patterns_past_what_a_cycle_holds_play`). With
//! `check_arity` comparing nothing, a stage short of an edge is built
//! (`a_stage_wired_on_other_ports_than_it_declares_is_refused`).

use fugue_eval::BuildError;
#[cfg(feature = "hot-swap")]
use fugue_eval::arrangement::Migration;
use fugue_eval::arrangement::{ArrangementEngine, Host, TransportSnapshot, build_arrangement, build_arrangement_from_module};
use fugue_eval::limiter::Limiter;
use fugue_module::module::{Cycle, PatternExpr};
#[cfg(feature = "hot-swap")]
use fugue_midi::{Event, Pedal, Timed};
use fugue_module::{Edge, Module, NodeId, Op};

const RATE: f32 = 48_000.0;

/// Pools of 1 to 8, chords, masks, pans, sends, sidechains, LFOs on knobs,
/// drones, live input, mono and stereo.
const SOURCES: [&str; 5] = [
    include_str!("../../../examples/songs/undertow.fugue"),
    include_str!("../../../examples/songs/slipstream.fugue"),
    include_str!("../../../examples/guitar/play-along.fugue"),
    include_str!("../../../crates/fugue-compiler/library/rig/triplet_haze.fugue"),
    include_str!("../../../examples/sketches/night-field.fugue"),
];

fn module(src: &str) -> Module {
    fugue_compiler::compile_to_module(src).unwrap_or_else(|e| panic!("{src}\n{e:?}"))
}

fn build(src: &str) -> ArrangementEngine {
    build_arrangement_from_module(&module(src), RATE).unwrap()
}

#[cfg(feature = "hot-swap")]
struct Rng(u64);

#[cfg(feature = "hot-swap")]
impl Rng {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 16) as usize % n
    }
    fn of<T: Copy>(&mut self, from: &[T]) -> T {
        from[self.below(from.len())]
    }
}

#[cfg(feature = "hot-swap")]
#[test]
fn whatever_a_host_does_an_engine_plays_on() {
    // Each file, and each again at another tempo, `undertow` with a smaller pool too.
    let edited = SOURCES.map(|s| s.replace("voices 8", "voices 2").replace("tempo", "tempo = 61bpm //"));
    let modules: Vec<Module> = SOURCES.into_iter().chain(edited.iter().map(String::as_str)).map(module).collect();
    let mut rng = Rng(0x5EED);
    let fresh = |rng: &mut Rng| build_arrangement_from_module(&modules[rng.below(modules.len())], RATE).unwrap();
    let mut e = fresh(&mut rng);
    let mut plan: Option<Migration> = None;
    let mut buf = vec![0.0_f32; 2 * 9_000];
    let mut heard = 0.0_f32;
    for step in 0..6_000 {
        match rng.below(20) {
            0 => {
                // The usual swap, or the last one's plan again.
                let mut next = fresh(&mut rng);
                next.restore_transport(e.transport_snapshot());
                next.restore_voice_mix(&e.voice_mix_snapshot());
                let planned = next.plan_migration(&e);
                let stale = plan.replace(planned).filter(|_| rng.below(2) == 0);
                next.apply_migration(&mut e, stale.as_ref().or(plan.as_ref()).unwrap());
                e = next;
            }
            1 => {
                let sample_n = rng.of(&[0, 1, 47_999, 1 << 32, 1 << 40, 1 << 53, u64::MAX]);
                let cycle_per_sample = rng.of(&[e.transport_snapshot().cycle_per_sample, 0.0, -1.0, 1e-30, f64::NAN]);
                e.restore_transport(TransportSnapshot { sample_n, cycle_per_sample });
            }
            2 => e.arm(rng.of(&[None, Some(0), Some(3), Some(5), Some(usize::MAX)]), rng.below(2) == 0),
            // More keys than a pool or the held list takes.
            3 => (0..rng.below(40)).for_each(|_| e.note_on(rng.below(256) as u8)),
            4 => (0..rng.below(40)).for_each(|_| e.note_off(rng.below(256) as u8)),
            5 => e.all_notes_off(),
            6 => {
                let (i, on) = (rng.of(&[0, 1, 5, usize::MAX]), rng.below(2) == 0);
                e.set_voice_gain(i, rng.of(&[0.0, 1.0, 4.0, -1.0, f32::NAN, f32::INFINITY]));
                e.set_voice_mute(i, on);
                e.set_voice_solo(rng.below(9), !on);
            }
            7..=9 => {
                let knobs = &e.manifest().knobs;
                let (name, range) = match knobs.get(rng.below(knobs.len() + 1)) {
                    Some(k) => (k.address.clone(), k.spec.range.unwrap_or((0.0, 1.0))),
                    None => ("no.such".into(), (0.0, 1.0)),
                };
                let (lo, hi) = (range.0 as f32, range.1 as f32);
                let _ = e.set_param(&name, rng.of(&[lo, hi, lo, hi, -1e30, 1e30, f32::NAN, f32::INFINITY]));
            }
            10 => {
                e.tap().iter().for_each(|v| assert!(v.is_finite(), "step {step}: the tap reads {v}"));
                let at = e.transport_snapshot().sample_n;
                let _ = e.events(rng.below(20), at, rng.of(&[at, 0, at + 1, at + 96_000]));
            }
            11..=14 => (0..rng.below(60)).for_each(|_| {
                let (process, channel) = (rng.of(&[0, 1, 2, 5, u16::MAX]), rng.of(&[0, 0, 9, 15, 16, 255]));
                let (key, any) = (rng.below(256) as u8, rng.of(&[0.0, 1.0, 0.5, -3.0, 127.9, 1e30, f32::NAN, f32::NEG_INFINITY]));
                let event = match rng.below(7) {
                    0..=1 => Event::KeyDown { process, channel, key, strength: any },
                    2 => Event::KeyUp { process, channel, key },
                    3 => Event::Bend { process, channel, semitones: any },
                    4 => Event::Knob { knob: rng.of(&[0, 1, 2, 3, 9, u16::MAX]), position: any },
                    5 => Event::Pedal { process, channel, pedal: Pedal::Soft, down: true },
                    _ => Event::Silence { process, channel },
                };
                e.schedule(rng.of(&[0, 9, u64::MAX]), Timed { at: rng.of(&[0, 1, 9, 77, 300, 5_000, 1 << 40, u64::MAX]), event });
            }),
            _ => {}
        }
        // Any length, a whole number of frames or not.
        let len = rng.of(&[0, 1, 2, 7, 128, 255, 256, 256, 256, 257, 1_000]);
        let len = if step % 500 == 0 { buf.len() } else { len };
        let out = &mut buf[..len];
        match rng.below(3) {
            0 => e.step_block(out),
            _ => {
                let live: Vec<f32> =
                    (0..rng.below(300)).map(|_| rng.of(&[0.3, -1.0, 8.0, f32::NAN, f32::NEG_INFINITY])).collect();
                e.step_block_live(&live, out);
            }
        }
        for x in out {
            assert!(x.is_finite(), "step {step}: {x}");
            heard = heard.max(x.abs());
        }
    }
    assert!(heard > 0.1, "it played: {heard}");
}

/// One voice, `pattern` its drive.
fn driven(tempo: &str, pattern: &str) -> String {
    format!(
        "tempo = {tempo}bpm\nprocess v(gate, trig) {{\n    \
         out = sine(220Hz) * adsr(1ms, 40ms, 0.5, 6ms, gate, trig)\n}}\n{pattern} -> v\nv -> out\n"
    )
}

#[test]
fn patterns_past_what_a_cycle_holds_play() {
    // The first step lasts `1 / width^depth` of a cycle: 2⁻⁶⁴, for one.
    let nested = |width: usize, depth: usize| format!("\"{}1{}\"", "[".repeat(depth), (" 1".repeat(width - 1) + "]").repeat(depth));
    let slow = format!("\"1\"{}", " |> slow(1021)".repeat(12));
    let late = format!("\"1 1\"{}", " |> late(1/1021) |> late(1/1019) |> late(1/1013)".repeat(4));
    let cases = [
        ("120", nested(2, 64)),
        ("120", nested(3, 24)),
        ("120", nested(3, 41)),
        ("1000", nested(7, 60)),
        ("120", format!("\"1\"{}", " |> slow(1021)".repeat(4))),
        ("120", slow.clone()),
        ("0.0000001", slow),
        ("0.0000000000000000000000000000001", "\"1 1\"".into()),
        ("120", late),
    ];
    for (tempo, pattern) in cases {
        let mut e = build(&driven(tempo, &pattern));
        for at in [0, 96_000 - 64, 1 << 32, u64::MAX] {
            e.restore_transport(TransportSnapshot { sample_n: at, ..e.transport_snapshot() });
            let mut out = [f32::NAN; 128];
            for _ in 0..20 {
                e.step_block(&mut out);
                assert!(out.iter().all(|x| x.is_finite()), "{tempo} {pattern}");
            }
            e.events(0, at, at.saturating_add(1_000));
            e.tap();
        }
    }
}

#[test]
fn what_cannot_run_is_refused_when_it_is_built() {
    // 65,536 steps a cycle, and `rev` reads it whole.
    let dense = build_arrangement_from_module(&module(&driven("120", "\"1*256\" |> fast(256) |> rev")), RATE);
    assert!(matches!(dense, Err(BuildError::Pattern { message, at: Some(_) }) if message.contains("more than 65536 steps in one block")));
    let good = module(&driven("120", "\"1\""));
    for rate in [0.0, -48_000.0, f32::NAN, f32::INFINITY, 1e9, 1e-9] {
        assert!(matches!(build_arrangement_from_module(&good, rate), Err(BuildError::Invalid(_))), "{rate} Hz");
    }
    for rate in [1e3, 8e3, 192e3, 1e6] {
        let mut out = [f32::NAN; 4_096];
        for src in SOURCES {
            build_arrangement_from_module(&module(src), rate).unwrap().step_block(&mut out);
            assert!(out.iter().all(|x| x.is_finite()), "{rate} Hz");
        }
    }
    let mut fast = good.clone();
    fast.transport.as_mut().unwrap().bpm = 1e30;
    assert!(matches!(build_arrangement_from_module(&fast, RATE), Err(BuildError::Arrangement(_))));

    // `f32` reads these three as numbers.
    for atom in ["nan", "inf", "1e39"] {
        let masked = driven("120", "\"1\"").replace("v -> out", &format!("v * \"{atom}\" -> out"));
        let refused = build_arrangement_from_module(&module(&masked), RATE);
        assert!(matches!(refused, Err(BuildError::Pattern { .. })), "{atom}");
    }
    let dense = module(&driven("120", &format!("\"1\"{}", " |> fast(1024)".repeat(3))));
    assert!(matches!(build_arrangement_from_module(&dense, RATE), Err(BuildError::Pattern { .. })));
    let doubled = driven("120", &format!("\"1\"{}", " |> off(1/8, rev)".repeat(40)));
    assert!(fugue_compiler::compile_to_module(&doubled).is_err());
}

/// Two processes, the second with two audio ports of which it reads one, a
/// signal on a knob, a trig route and a chunk.
const ROUTED: &str = "process a(note, gate, trig) { r = param.lin(0, 1) 0.5\n out = saw(note) * ar(1ms, 9ms, gate) * r }
process b(x: audio, y: audio) { out = x }
\"c4 e4 <g4 a4>\" |> chunk(4, rev) -> a.note
\"1 0 1\" |> slow(3/2) -> a.trig
sine(3Hz) * 0.2 + 0.5 -> a.r
a -> b.x
a -> b.y
b -> out
";

fn refused(what: &str, damage: impl FnOnce(&mut Module)) -> BuildError {
    let mut m = module(ROUTED);
    build_arrangement_from_module(&m, RATE).unwrap();
    damage(&mut m);
    // As a host has it: from its bytes.
    let m = Module::from_bytes(&m.to_bytes()).unwrap();
    build_arrangement_from_module(&m, RATE).err().unwrap_or_else(|| panic!("{what}: it was built"))
}

/// A stage fed on more or fewer ports than it declares: by an edge too few, by
/// one too many, and by the name of a stage with other ports in its place.
#[test]
fn a_stage_wired_on_other_ports_than_it_declares_is_refused() {
    let stage = |m: &Module, wanted: &str| {
        let is = |op: &Op| matches!(op, Op::Stage { name } if name == wanted);
        m.signal.graph.nodes.iter().find(|n| is(&n.op)).unwrap().id
    };
    let arity = |e: BuildError| match e {
        BuildError::Arity { expected, actual, .. } => (expected, actual),
        e => panic!("{e}"),
    };
    let fewer = refused("one edge of `ar` is gone", |m| {
        let ar = stage(m, "ar");
        m.signal.graph.edges.retain(|e| (e.to, e.port) != (ar, 2));
    });
    assert_eq!(arity(fewer), (3, 2));
    let more = refused("`saw` has an edge more", |m| {
        let saw = stage(m, "saw");
        let from = m.signal.graph.edges.iter().find(|e| e.to == saw).unwrap().from;
        m.signal.graph.edges.push(Edge { from, to: saw, port: 1 });
    });
    assert_eq!(arity(more), (1, 2));
    let other = refused("`lpf` stands where `saw` was", |m| {
        let saw = stage(m, "saw");
        m.signal.graph.nodes[saw.idx()].op = Op::Stage { name: "lpf".into() };
    });
    assert_eq!(arity(other), (3, 1));
}

#[test]
fn a_module_the_run_would_leave_a_list_on_is_refused() {
    let invalid = |what, damage: fn(&mut Module)| {
        let e = refused(what, damage);
        assert!(matches!(e, BuildError::Invalid(_)), "{what}: {e}");
    };
    // The port begins where the lanes end: a source is summed one past the last.
    invalid("a port of no lanes", |m| m.exports.processes[1].inputs[1] = 0);
    invalid("a port of three lanes", |m| m.exports.processes[1].inputs[1] = 3);
    // On 32 bits, the lanes add up to less than the first of them.
    invalid("a port of 2^32 - 1 lanes", |m| m.exports.processes[1].inputs[1] = u32::MAX);
    invalid("a signal of no channel", |m| m.schedule.as_mut().unwrap().signals[0].patch.graph.outputs.clear());
    invalid("a signal of two channels", |m| {
        let outs = &mut m.schedule.as_mut().unwrap().signals[0].patch.graph.outputs;
        outs.push(outs[0]);
    });
    invalid("a signal that reads an input", |m| {
        let graph = &mut m.schedule.as_mut().unwrap().signals[0].patch.graph;
        let id = NodeId(graph.nodes.iter().position(|n| matches!(n.op, Op::Const { .. })).unwrap() as u32);
        graph.nodes[id.idx()].op = Op::Input { idx: 0 };
        graph.inputs.push(id);
    });
    // One pattern a slot: there is no list so long.
    invalid("a chunk of 2^63 - 1 slots", |m| {
        let chunk = m.patterns.iter_mut().find_map(|p| if let PatternExpr::Chunk { n, .. } = &mut p.expr { Some(n) } else { None });
        *chunk.unwrap() = i64::MAX;
    });
}

/// `slow` by a fraction is `fast`: so dense a pattern takes the audio thread
/// hours to ask for one block of.
#[test]
fn a_pattern_made_dense_by_slow_is_refused() {
    let dense = |e| matches!(e, Err(BuildError::Pattern { .. }));
    let slowed = module(&driven("120", &format!("\"1\"{}", " |> slow(1/1024)".repeat(3))));
    assert!(dense(build_arrangement_from_module(&slowed, RATE).map(drop)));
    // Both signs turned over are the same ratio.
    for (num, den) in [(1 << 40, 1), (-(1 << 40), -1), (i64::MIN, -1)] {
        let mut m = module(ROUTED);
        let child = Box::new(m.patterns[0].expr.clone());
        m.patterns[0].expr = PatternExpr::Fast { factor: Cycle { num, den }, child };
        assert!(dense(build_arrangement_from_module(&m, RATE).map(drop)), "fast({num}/{den})");
    }
}

/// Where a quote is in its source is what a module says it is.
#[test]
fn a_quote_at_the_end_of_all_bytes_builds() {
    // The quote of each pattern in `ROUTED`, under its `chunk` or its `slow`.
    fn quote(e: &mut PatternExpr) -> (&mut String, &mut Option<u32>) {
        match e {
            PatternExpr::Mini { source, offset, .. } => (source, offset),
            PatternExpr::Chunk { child, .. } | PatternExpr::Slow { child, .. } => quote(child),
            e => panic!("{e:?}"),
        }
    }
    let mut m = module(ROUTED);
    m.patterns.iter_mut().for_each(|p| *quote(&mut p.expr).1 = Some(u32::MAX));
    let mut e = build_arrangement_from_module(&m, RATE).unwrap();
    e.step_block(&mut [0.0; 256]);
    e.events(0, 0, 1_000);
    *quote(&mut m.patterns[0].expr).0 = "1 1 (".into();
    let refused = build_arrangement_from_module(&m, RATE).err();
    assert!(matches!(refused, Some(BuildError::Pattern { .. })), "{refused:?}");
}

/// A block so long that its lanes are more than a `usize` counts is refused for
/// its memory, or plays where nothing is as long as a block.
#[test]
fn no_block_length_ends_the_audio() {
    let mut two = module("process main { out = (0.5, 0.25) }\nmain -> out");
    let host = |block| Host { block, memory: usize::MAX, ..Host::default() };
    for block in [1 << 63, (1 << 63) - 1, (1 << 62) + 1, usize::MAX, 0] {
        let routed = build_arrangement(&module(ROUTED), host(block));
        assert!(block == 0 || matches!(routed, Err(BuildError::Memory { .. })), "{block}");
        let mut out = [0.0; 64];
        build_arrangement(&two, host(block)).unwrap().step_block(&mut out);
        assert_eq!(out[62..], [0.5, 0.25], "{block}");
    }
    two.signal.graph.outputs.clear();
    assert!(build_arrangement_from_module(&two, RATE).is_err());
}

#[test]
fn a_limiter_handed_frames_of_another_width_is_silent() {
    let mut l = Limiter::new(RATE, 2);
    for width in [0, 1, 3, 300] {
        let mut frame = vec![0.5; width];
        (0..100).for_each(|_| l.step(&mut frame));
        assert!(frame.iter().all(|x| *x == 0.0), "{width}");
    }
    let mut frame = [0.0; 2];
    for _ in 0..100 {
        frame = [0.5, 0.25];
        l.step(&mut frame);
    }
    assert_eq!(frame, [0.5, 0.25], "its own width plays");
    Limiter::new(RATE, 0).step(&mut []);
}

/// Past the end of the transport an instant has no sample.
#[test]
fn a_trig_past_the_end_of_the_transport_plays_on() {
    let mut e = build(ROUTED);
    for at in [u64::MAX, 1 << 40, (1 << 40) - 100] {
        e.restore_transport(TransportSnapshot { sample_n: at, ..e.transport_snapshot() });
        let mut out = [f32::NAN; 256];
        for _ in 0..1_500 {
            e.step_block(&mut out);
            assert!(out.iter().all(|x| x.is_finite()));
        }
    }
}

/// Bytes put in the place of others in a compiled patch: small numbers, and the
/// largest a count, a node, a ratio can be. What still reads is refused or plays.
#[cfg(feature = "hot-swap")]
#[test]
fn a_damaged_patch_is_refused_or_plays() {
    let bases: Vec<Vec<u8>> = [ROUTED, SOURCES[1], SOURCES[4]].map(|s| module(s).to_bytes()).into();
    let mut rng = Rng(0xDA_3A6E);
    let (mut read, mut played) = (0, 0);
    for round in 0..6_000 {
        // The small one mostly: a byte of it is more often a number that counts.
        let mut bytes = bases[if round % 8 == 0 { rng.below(3) } else { 0 }].clone();
        for _ in 0..=rng.below(3) {
            let at = 7 + rng.below(bytes.len() - 7);
            let number: &[u8] = rng.of(&[
                &[0][..], &[1], &[2], &[3], &[0x7F], &[0x80, 0x80, 4], &[0xFF, 0xFF, 0xFF, 0xFF, 0x0F],
                &[0xFE, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 1], &[0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 1],
            ]);
            bytes.splice(at..=at, number.iter().copied());
        }
        let Ok(m) = Module::from_bytes(&bytes) else { continue };
        read += 1;
        let host = Host { memory: 1 << 22, block: rng.of(&[1, 7, 128, 256]), ..Host::default() };
        let Ok(mut e) = build_arrangement(&m, host) else { continue };
        played += 1;
        let mut out = vec![0.0; 256 * e.output_arity()];
        let finite = |out: &[f32]| assert!(out.iter().all(|x| x.is_finite()), "round {round}");
        e.step_block_live(&[0.5; 256], &mut out);
        finite(&out);
        e.arm(Some(rng.below(3)), rng.below(2) == 0);
        (0..rng.below(20)).for_each(|k| e.note_on(k as u8));
        e.step_block(&mut out);
        finite(&out);
        e.tap();
        (0..e.manifest().routes.len()).for_each(|r| drop(e.events(r, 0, 1_000)));
        let mut next = build_arrangement(&m, host).unwrap();
        let plan = next.plan_migration(&e);
        next.apply_migration(&mut e, &plan);
        next.step_block(&mut out);
        finite(&out);
    }
    assert!(read > 1_000 && played > 500, "{read} read, {played} played");
}
