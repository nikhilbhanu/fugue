//! The built-in library (docs/DESIGN.md §20): every item stands on its own,
//! a line that uses one becomes an ordinary process under the user's name, and
//! the tools that edit such a line.

use fugue_compiler::library::{self, items};
use fugue_compiler::surface::TopItem;
use fugue_eval::arrangement::build_arrangement_from_module;

#[track_caller]
fn module(src: &str) -> fugue_compiler::ir_graph::Module {
    fugue_compiler::compile_to_module(src).unwrap_or_else(|e| panic!("{}\n{src}", fugue_compiler::render_diagnostics(src, &e)))
}

/// `seconds` of `src`.
#[track_caller]
fn render(src: &str, seconds: f32) -> Vec<f32> {
    let mut engine = build_arrangement_from_module(&module(src), 48_000.0).expect("builds");
    let mut out = vec![0.0; (seconds * 48_000.0) as usize * engine.output_arity()];
    engine.step_block(&mut out);
    out
}

fn peak(x: &[f32]) -> f32 {
    x.iter().fold(0.0, |m, s| s.abs().max(m))
}

/// The score lines that play `item` under the name `x`.
fn part(item: &library::Item) -> &'static str {
    match item.ports.iter().any(|p| p == "note" || p == "trig" || p == "gate") {
        true if item.ports.iter().any(|p| p == "note") => "\"c2 ~ e2 g2\" -> x -> out\n",
        true => "\"1 ~ 1 1\" -> x -> out\n",
        false => {
            "process src(note, trig) { out = karplus(note, 0.99, trig) * 0.2 }\n\"e2 g2 a2 b2\" -> src -> x -> out\n"
        }
    }
}

/// Every file of the folder is an item, and is a patch that compiles by itself:
/// a line that says what it is, one process of the file's name, and a score.
#[test]
fn every_item_is_a_patch_of_its_own() {
    let root = concat!(env!("CARGO_MANIFEST_DIR"), "/library");
    let mut files = Vec::new();
    for ns in std::fs::read_dir(root).unwrap().map(|e| e.unwrap()).filter(|e| e.path().is_dir()) {
        for file in std::fs::read_dir(ns.path()).unwrap() {
            let file = file.unwrap().path();
            let item = file.file_stem().unwrap().to_string_lossy().into_owned();
            files.push(format!("{}.{item}", ns.file_name().to_string_lossy()));
        }
    }
    let mut names: Vec<&str> = items().iter().map(|i| i.name).collect();
    files.sort();
    names.sort_unstable();
    assert_eq!(files, names, "the folder and the table in library.rs");

    for item in items() {
        let (ns, name) = item.name.split_once('.').expect("two words");
        assert!(library::NAMESPACES.iter().any(|(n, _)| *n == ns), "{ns}");
        assert!(item.source.starts_with("// ") && item.about.len() > 10 && item.about.len() < 110, "{}", item.about);
        let file = fugue_compiler::parser::parse(item.source).unwrap();
        let processes: Vec<_> = file
            .items
            .iter()
            .filter_map(|i| if let TopItem::Process(d) = i { Some(d.name.as_str()) } else { None })
            .collect();
        assert_eq!(processes, [name], "{}", item.name);
        assert!(item.source.lines().any(|l| l.contains("->") && !l.starts_with("//")), "{}: no route", item.name);
        let whole = render(item.source, 0.1);
        assert!(whole.iter().all(|s| s.is_finite()), "{}", item.name);
        assert!(!item.knobs.is_empty(), "{}: something to turn", item.name);
    }
}

/// A use of an item renames what its file has at the top level, wherever the word
/// stands: a knob, a port or a line of the process by the same name would be renamed
/// with it.
#[test]
fn no_item_has_one_name_for_two_things() {
    for item in items() {
        let file = fugue_compiler::parser::parse(item.source).unwrap();
        let mut top: Vec<&str> = Vec::new();
        let mut inside: Vec<&str> = Vec::new();
        for line in &file.items {
            match line {
                TopItem::Function(f) => top.push(f.name.as_str()),
                TopItem::Binding { lhs, .. } => top.extend(lhs.iter().map(String::as_str)),
                TopItem::Process(p) => {
                    inside.extend(p.args.iter().map(String::as_str));
                    inside.extend(p.body.iter().flat_map(|s| s.binds()).map(|(name, _)| name.as_str()));
                }
                _ => {}
            }
        }
        assert!(!inside.is_empty(), "{}", item.name);
        let both: Vec<_> = top.iter().filter(|name| inside.contains(name)).collect();
        assert!(both.is_empty(), "{}: {both:?} at the top level and in the process", item.name);
    }
}

/// The functions that ship as text are those that the compiler keeps the names of.
#[test]
fn the_functions_that_ship() {
    let file = fugue_compiler::parser::parse(library::FUNCTIONS).unwrap();
    let mut names: Vec<_> =
        file.items.iter().filter_map(|i| if let TopItem::Function(f) = i { Some(f.name.as_str()) } else { None }).collect();
    names.sort_unstable();
    assert_eq!(names, library::FUNCTION_NAMES);
}

/// A rig is swapped for another by one word, so what they share has one name and
/// one range: a level in and out, and the pots of an amp from 0 to 1.
#[test]
fn the_rigs_share_their_knobs() {
    for item in items().iter().filter(|i| i.name.starts_with("rig.")) {
        let range = |name: &str| item.knobs.iter().find(|k| k.name == name).map(|k| (k.lo.as_str(), k.hi.as_str()));
        assert!(range("trim").is_some(), "{} has no `trim`", item.name);
        assert_eq!(range("level"), Some(("0", "1")), "{}'s `level`", item.name);
        for pot in ["drive", "tone", "treble", "mid", "bass"] {
            assert_eq!(range(pot).unwrap_or(("0", "1")), ("0", "1"), "{}'s `{pot}`", item.name);
        }
    }
}

/// Every item sounds from one line, at the ends of every knob too, and its
/// messages and knobs point at that line. The limit only tells sound from silence: the quietest
/// item, `fx.room`, peaks at 0.030.
#[test]
fn every_item_plays_from_one_line() {
    for item in items() {
        let line = format!("process x = {}", item.name);
        let src = format!("{line}\n{}", part(&item));
        assert!(peak(&render(&src, 1.0)) > 1e-3, "{} is silent", item.name);
        let m = module(&src);
        let x = &m.exports.processes[0];
        assert_eq!((x.name.as_str(), x.item.as_deref(), x.voices), ("x", Some(item.name), item.voices));
        assert_eq!(x.knobs.len(), item.knobs.len());
        for k in &x.knobs {
            assert_eq!(&src[k.span.start as usize..k.span.end as usize], item.name, "{}", k.param);
        }
        for k in &item.knobs {
            for end in [&k.lo, &k.hi] {
                let set = format!("{line} {{ {} = {end} }}\n{}", k.name, part(&item));
                let out = render(&set, 0.1);
                assert!(out.iter().all(|s| s.is_finite()), "{}: {} = {end}", item.name, k.name);
            }
        }
    }
}

/// The settings an item's comment offers compile, sound, and are for that item. The quietest, a
/// `drums.hat` with `level = 0.02`, peaks at 0.020, and the loudest, a `drums.kick`, at 0.50.
#[test]
fn the_presets_in_a_comment_play() {
    let mut found = 0;
    for item in items() {
        for line in item.source.lines().filter_map(|l| l.strip_prefix("//   ")).filter(|l| l.contains(" { ")) {
            let preset = line.split("  //").next().unwrap();
            assert!(preset.starts_with(item.name), "{}: {preset}", item.name);
            let out = render(&format!("process x = {preset}\n{}", part(&item)), 0.2);
            assert!(peak(&out) > 1e-3 && peak(&out) < 1.0, "{preset}");
            found += 1;
        }
    }
    assert!(found >= 26, "{found}");
}

/// A brace value is the knob's default, spanned at its entry; the others keep
/// the item's. `voices` on the line wins over the item's own.
#[test]
fn the_braces_set_defaults() {
    let src = "process k = drums.kick { decay = 0.2s; drive = 3 }\n\"1\" -> k\nk -> out";
    let m = module(src);
    let of = |name: &str| m.signal.params.params.iter().find(|p| p.name == name).unwrap().default;
    assert_eq!((of("k.decay"), of("k.drive"), of("k.freq")), (0.2, 3.0, 77.0));
    let spans: Vec<_> =
        m.exports.processes[0].knobs.iter().map(|k| &src[k.span.start as usize..k.span.end as usize]).collect();
    assert_eq!((spans[0], spans[5], spans[12], spans[13]), ("drums.kick", "decay = 0.2s", "drive = 3", "drums.kick"));

    // By a name for a constant, or worked out.
    let named = module("long = 0.1s\nprocess k = drums.kick { decay = long * 2 }\n\"1\" -> k\nk -> out");
    assert_eq!(named.signal.params.params.iter().find(|p| p.name == "k.decay").unwrap().default, 0.2);

    let voices = |clause: &str| module(&format!("process p = synth.analog_poly{clause}\n\"c3\" -> p")).exports.processes[0].voices;
    assert_eq!((voices(""), voices(" voices 2"), voices(" voices 3 { slop = 0 }")), (6, 2, 3));
}

/// A knob of a copy is spanned on the copy's own line: at its entry in the braces, or
/// at the name of the original, where an entry would go. What the original sets is a
/// default like any other, and its item is the copy's.
#[test]
fn a_copys_knobs_are_on_its_line() {
    let src = "process a(gate) { x = param.lin(0, 1) 0.5\n y = param.lin(0, 1) 0.5\n out = gate * x * y }\n\
        process b = a { x = 0.2 }\nprocess c = b { y = 0.3 }\nprocess low = drums.kick { freq = 45Hz }\nprocess k = low { drive = 3 }\n\
        \"1\" -> c -> out\n\"1\" -> k -> out";
    let m = module(src);
    let of = |name: &str| m.signal.params.params.iter().find(|p| p.name == name).unwrap().default;
    assert_eq!([of("a.x"), of("b.x"), of("c.x"), of("b.y"), of("c.y")], [0.5, 0.2, 0.2, 0.5, 0.3]);
    assert_eq!([of("low.freq"), of("k.freq"), of("low.drive"), of("k.drive")], [45.0, 45.0, 0.5, 3.0]);
    let knobs = |process: &str| -> Vec<&str> {
        let p = m.exports.processes.iter().find(|p| p.name == process).unwrap();
        p.knobs.iter().map(|k| &src[k.span.start as usize..k.span.end as usize]).collect()
    };
    assert_eq!(knobs("a"), ["x = param.lin(0, 1) 0.5", "y = param.lin(0, 1) 0.5"]);
    assert_eq!((knobs("b"), knobs("c")), (vec!["x = 0.2", "a"], vec!["b", "y = 0.3"]));
    assert_eq!((knobs("k")[0], knobs("k")[12]), ("low", "drive = 3"));
    let item = |process: &str| m.exports.processes.iter().find(|p| p.name == process).unwrap().item.as_deref();
    assert_eq!([item("b"), item("low"), item("k")], [None, Some("drums.kick"), Some("drums.kick")]);
}

/// The user's names are never the library's: a process called as a namespace,
/// a stage or another item changes nothing in an item's body.
#[test]
fn an_items_body_means_the_built_ins() {
    let plain = render("process x = rig.texas_blues\nprocess a(note, trig) { out = karplus(note, 0.99, trig) }\n\"e2\" -> a\na -> x -> out", 0.2);
    let shadowed = "process x = rig.texas_blues\nprocess a(note, trig) { out = karplus(note, 0.99, trig) }\n\
        process lpf(in: audio) { out = in }\nprocess rig(in: audio) { out = in }\n\"e2\" -> a\na -> x -> out\na -> lpf -> rig -> bin\n\
        process bin(in: audio) { out = in * 0 }\n\
        bin -> out";
    assert!(peak(&plain) > 1e-3);
    assert_eq!(plain, render(shadowed, 0.2));
    // `rig`, `drums`: any name goes on the left, and in the score.
    module("process rig = rig.texas_blues { drive = 0.35; bass = 0.6 }\nlive -> rig -> out");
    module("process drums = drums.kick\nholes = \"1 0\"\n\"1 1\" -> drums\n3 -> drums.drive\ndrums * holes -> out");
}

/// One item twice is two processes with knobs of their own.
#[test]
fn one_item_twice() {
    let both = "process a = drums.snare\nprocess b = drums.snare { freq = 330Hz }\n\"1 ~\" -> a\n\"~ 1\" -> b\na -> out\nb -> out";
    let m = module(both);
    let freq = |p: &str| m.signal.params.params.iter().find(|q| q.name == p).unwrap().default;
    assert_eq!((freq("a.freq"), freq("b.freq")), (180.0, 330.0));
    assert!(peak(&render(both, 2.0)) > 1e-2);
}

/// A note with a strike jumps to its pitch; one without glides there. The
/// filter is still, so that a crossing is a turn of the note and not a harmonic.
#[test]
fn the_acid_bass_slides_where_the_strike_rests() {
    let turns = |trig: &str| {
        let bass = "process b = synth.acid_bass { q = 0; env_amt = 0 }";
        let out = render(&format!("tempo = 120bpm\n{bass}\n\"a1 a3\" -> b.note\n\"{trig}\" -> b.trig\nb -> out"), 1.06);
        out[48_000..].windows(2).filter(|w| w[0] <= 0.0 && w[1] > 0.0).count()
    };
    // 60 ms at 220 Hz is 13 turns; on the way there from 55 Hz, about 7.
    let (struck, slid) = (turns("1 1"), turns("1 ~"));
    assert!((12..=14).contains(&struck) && (5..=9).contains(&slid), "struck {struck}, slid {slid}");
}

/// The clap strikes as often as `claps` says, `spread` apart.
#[test]
fn the_clap_claps_as_often_as_it_is_told() {
    for claps in 1..=4 {
        let set = format!("claps = {claps}; spread = 20ms; loose = 0; burst = 3ms; snap = 1");
        let out = render(&format!("tempo = 60bpm\nprocess c = drums.clap {{ {set} }}\n\"1\" -> c -> out"), 0.1);
        let rms: Vec<f32> = out.chunks(480).map(|x| (x.iter().map(|s| s * s).sum::<f32>() / 480.0).sqrt()).collect();
        let loud = rms.iter().fold(0.0, |a: f32, &b| a.max(b)) * 0.3;
        let hits: Vec<usize> = (0..rms.len()).filter(|&i| rms[i] > loud).collect();
        assert_eq!(hits, (0..claps).map(|i| i * 2).collect::<Vec<_>>(), "claps = {claps}: {rms:?}");
    }
}

/// A kick struck while it still rings goes on from where it stood: no step. The peak is to be over
/// half of `level`, and a step under a fiftieth of it: they measure 0.296 and 0.0035.
#[test]
fn a_ringing_kick_is_struck_without_a_step() {
    let boom = "freq = 45Hz; punch = 0; body = 0; tick = 0; air = 0; snap = 0; hold = 0.5; decay = 3s; level = 0.32";
    let out = render(&format!("tempo = 131bpm\nprocess k = drums.kick {{ {boom} }}\n\"1 1 1 1\" -> k -> out"), 1.8);
    let step = out.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0, f32::max);
    assert!(peak(&out) > 0.16 && step < 0.0064, "a step of {step} under a peak of {}", peak(&out));
}

/// An accent is a step of `vel` that lands with the hit it is for: the hit is the
/// one a `level` that much lower gives, from its first sample, in every voice. The two are within 2e-7
/// of each other in all of them.
#[test]
fn an_accent_is_there_when_the_hit_is() {
    let rms = |x: &[f32]| (x.iter().map(|s| s * s).sum::<f32>() / x.len() as f32).sqrt();
    let mut tried = 0;
    for item in items().iter().filter(|i| !i.ports[0].contains("audio")) {
        let top: f32 = item.knobs.iter().find(|k| k.name == "level").unwrap().hi.parse().unwrap();
        let hit = if item.ports[0] == "note" { "a3" } else { "1" };
        for voices in if item.voices > 1 { &["", " voices 1"][..] } else { &[""] } {
            for (before, at) in [(0.15, 0.6), (0.6, 0.15)] {
                let play = |level: f32, score: &str| {
                    let head = format!("tempo = 120bpm\nprocess x = {}{voices} {{ level = {level} }}", item.name);
                    render(&format!("{head}\n\"~ {hit}\" -> x -> out\n{score}"), 1.5).split_off(48_000)
                };
                let (got, want) = (play(top, &format!("\"{before} {at}\" -> x.vel")), play(at * top, ""));
                // A string is heard a turn after it is struck.
                let on = want.iter().position(|s| s.abs() > 1e-4).unwrap();
                let first = |x: &[f32]| rms(&x[on..on + 144]);
                let off = [first(&got) / first(&want), peak(&got) / peak(&want)];
                let near = off.iter().all(|r| (r - 1.0).abs() < 1e-4);
                assert!(near, "{}{voices}, {before} to {at}: {off:?} times", item.name);
                tried += 1;
            }
        }
    }
    assert!(tried >= 30, "{tried}");
}

/// `level` is a fader: moved 62.5 ms after the strike, it moves what rings, and
/// a step of `vel` there does not. The quietest tail, `drums.clap`'s, peaks at 0.018, and the furthest from
/// half, `synth.analog_poly`'s, is 4.9e-4 of the peak off, half of what is let through.
#[test]
fn a_fader_moves_a_note_that_rings_and_a_strength_does_not() {
    for item in items().iter().filter(|i| !i.ports[0].contains("audio")) {
        let top: f32 = item.knobs.iter().find(|k| k.name == "level").unwrap().hi.parse().unwrap();
        let hit = if item.ports[0] == "note" { "a3" } else { "1" };
        let play = |score: &str| {
            let head = format!("tempo = 240bpm\nprocess x = {} {{ level = {top} }}", item.name);
            render(&format!("{head}\n\"{hit}\" -> x -> out\n{score}"), 0.15)
        };
        let want = play("");
        assert_eq!(play("\"[1 0.5 ~ ~] ~ ~ ~\" -> x.vel"), want, "{}", item.name);
        let got = play(&format!("\"[{top} {} ~ ~] ~ ~ ~\" -> x.level", top / 2.0));
        // The fader has arrived by 135 ms.
        let tail = want.len() / 10 * 9..;
        assert!(peak(&want[tail.clone()]) > 1e-4, "{} no longer rings", item.name);
        let off = got[tail.clone()].iter().zip(&want[tail]).map(|(g, w)| (g - w / 2.0).abs()).fold(0.0, f32::max);
        assert!(off < 1e-3 * peak(&want), "{}: {off}", item.name);
    }
}

/// A long boom under a hit of `vel` 0 is let go, not cut, wherever in its turn the hit finds it. The limits are
/// those of `a_ringing_kick_is_struck_without_a_step`; the largest step, at 136 bpm, measures 0.0029, and nothing is left at the end.
#[test]
fn a_silent_hit_lets_a_ringing_drum_go() {
    let boom = "freq = 45Hz; punch = 0; body = 0; tick = 0; air = 0; snap = 0; hold = 0.5; decay = 3s; level = 0.32";
    for bpm in [127, 131, 136, 141] {
        let score = "\"1 1\" -> k -> out\n\"1 0\" -> k.vel";
        let out = render(&format!("tempo = {bpm}bpm\nprocess k = drums.kick {{ {boom} }}\n{score}"), 1.5);
        let step = out.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0, f32::max);
        assert!(peak(&out) > 0.16 && step < 0.0064, "{bpm}: a step of {step} under a peak of {}", peak(&out));
        assert!(peak(&out[48_000 + 2_400..]) < 1e-3, "{bpm}: it rings on");
    }
}
