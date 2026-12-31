//! `--fits`: a patch weighed against a machine. The numbers behind it are
//! counted by `scripts/lab/device_cost.py`; here is what is made of them.

use std::path::Path;
use std::process::Command;

use fugue_host::fits::{Machine, SOURCES, Use, as_json, check, report, verdict};
use fugue_stdlib::registry::STAGES;
use serde_json::Value;

const ONE_VOICE: &str = "process bass(note, gate, trig) { out = (saw(note) |> lpf(900Hz, 0.7)) * adsr(5ms, 80ms, 0.4, 90ms, gate, trig) }\n\"a1 e2\" -> bass\nbass -> out";
const SMALL: &str = "core = m7, clock = 480MHz, ram = 512KB, program = 1MB";

fn example(name: &str) -> String {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples").join(name).to_string_lossy().into_owned()
}

fn weigh(source: &str, machine: &str) -> [Use; 3] {
    check(&fugue_compiler::compile_to_module(source).expect("compiles"), &Machine::parse(machine).expect("a machine")).expect("weighed")
}

fn undertow() -> String {
    std::fs::read_to_string(example("songs/undertow.fugue")).unwrap()
}

#[test]
fn a_voice_fits_a_small_machine_and_undertow_does_not() {
    let voice = weigh(ONE_VOICE, SMALL);
    assert_eq!(verdict(&voice), Some(true));
    let song = weigh(&undertow(), SMALL);
    assert_eq!(verdict(&song), Some(false));
    let [program, ram, cpu] = &song;
    assert_eq!((program.fits(), ram.fits(), cpu.fits()), (Some(true), Some(false), Some(false)));
    // What costs the most is named, with its place in the patch.
    assert_eq!(ram.parts[0].0, "fdn8 in `space`");
    assert!(cpu.parts[..3].iter().any(|p| p.0 == "phaser in `epiano`"));
    for u in &song {
        assert!(u.parts.windows(2).all(|p| p[0].1 >= p[1].1), "{} is not sorted", u.what);
    }
}

/// More voices, a smaller block and a second engine each cost what they should.
#[test]
fn what_is_asked_for_is_paid_for() {
    let needs = |source: &str, more: &str| weigh(source, &format!("{SMALL}{more}")).map(|u| u.needs[1]);
    let one = needs(ONE_VOICE, "");
    let pool = ONE_VOICE.replace("trig) {", "trig) voices 4 {");
    let four = needs(&pool, "");
    assert!(four[1] > one[1]);
    let saw = |source: &str| weigh(source, SMALL)[2].parts.iter().find(|p| p.0 == "saw in `bass`").unwrap().1;
    assert!((saw(&pool) / saw(ONE_VOICE) - 4.0).abs() < 1e-9);
    assert!(needs(ONE_VOICE, ", block = 8")[2] > 1.2 * one[2]);
    let swapped = needs(&undertow(), ", hot-swap = yes")[1] / needs(&undertow(), "")[1];
    assert!((1.8..2.1).contains(&swapped), "{swapped}");
    assert!(needs(ONE_VOICE, ", opt-level = s")[0] < 0.8 * one[0]);
    assert!(needs(ONE_VOICE, ", opt-level = s")[2] > one[2]);
    // The stages that count in `f64` cost more where that is done in software.
    let filter = "process main(in: audio) { out = in |> lpf(900Hz, 0.7) }\nlive -> main\nmain -> out";
    let single = weigh(filter, "core = m33, clock = 480MHz, ram = 512KB, program = 1MB");
    assert!(single[2].needs[0] > weigh(filter, SMALL)[2].needs[0]);
}

/// What nothing hears takes room and no time.
#[test]
fn a_process_that_is_not_heard_is_not_in_the_load() {
    let loads = |source: &str| weigh(source, SMALL)[2].parts.iter().filter(|p| p.0 != "patterns").map(|p| p.1).sum::<f64>();
    let copied = format!("{ONE_VOICE}\nprocess two = bass\n\"a1\" -> two\n0.5 + sine(2Hz) * 0.1 -> three.k\nprocess three {{ k = param.lin(0, 1) 0.5\n out = saw(3Hz) * k }}\n");
    assert_eq!(loads(&copied), loads(ONE_VOICE));
    assert!(loads(&format!("{copied}two -> out\nthree -> out")) > 2.0 * loads(ONE_VOICE));
    assert!(weigh(&copied, SMALL)[1].needs[1] > weigh(ONE_VOICE, SMALL)[1].needs[1]);
}

/// A table is in the RAM once for each place that reads it, since a compiled patch has it
/// so often, and not once for each voice.
#[test]
fn a_table_is_counted_where_it_is_read() {
    let ram = |entries: usize, voices: usize, picks: &str, more: &str| {
        let source = format!("wave = par(i, {entries}, sin(6.2831853 * i / {entries}))\nprocess v(note, gate) voices {voices} {{ p = phasor(note) * 9\n out = ({picks}) * gate }}\n\"c4\" -> v\nv -> out");
        weigh(&source, &format!("{SMALL}{more}"))[1].needs[1]
    };
    let table = |voices, picks, more| ram(4096, voices, picks, more) - ram(96, voices, picks, more);
    assert_eq!(table(1, "wave[p]", ""), 16_000.0);
    assert_eq!(table(8, "wave[p]", ""), 16_000.0);
    assert_eq!(table(1, "wave[p] + wave[p + 1]", ""), 32_000.0);
    assert_eq!(table(1, "wave[p]", ", hot-swap = yes"), 32_000.0);
    // As it is once the patch is read.
    let m = fugue_compiler::compile_to_module("wave = par(i, 96, i)\nprocess v { p = phasor(1Hz)\n out = wave[p] + wave[p + 1] }\nv -> out").unwrap();
    let read = fugue_module::Module::from_bytes(&m.to_bytes()).unwrap();
    let mut tables: Vec<_> = read.signal.graph.nodes.iter().filter_map(|n| if let fugue_module::Op::Pick { table, .. } = &n.op { Some(table.as_ptr()) } else { None }).collect();
    tables.dedup();
    assert_eq!(tables.len(), 2);
}

/// A machine whose memory is in pieces needs one that is as long as this.
#[test]
fn the_longest_single_block_is_named() {
    let block = |source: &str| weigh(source, SMALL)[1].block.clone().unwrap();
    // Eight lines of 64 KB, and not one of 512.
    let room = "process room(in: audio) { out = in |> fdn8(4.0, 3kHz, 0.4) }\nlive -> room\nroom -> out";
    assert_eq!(block(room), ("fdn8 in `room`".into(), 65_536.0));
    // Four voices have a line each.
    let echo = "process v(note, gate) voices 4 { out = (saw(note) * gate) |> delay(300ms) }\n\"c4\" -> v\nv -> out";
    assert_eq!(block(echo), ("delay in `v`".into(), 65_536.0));
    let table = "wave = par(i, 4096, i)\nprocess v { p = phasor(1Hz)\n out = wave[p] }\nv -> out";
    assert_eq!(block(table), ("a table".into(), 16_384.0));

    let machine = Machine::parse(SMALL).unwrap();
    let uses = check(&fugue_compiler::compile_to_module(room).unwrap(), &machine).unwrap();
    assert!(report(&uses, &machine).contains("  64 KB the longest single block (fdn8 in `room`)\n"), "{}", report(&uses, &machine));
    let said = as_json(&uses, &machine);
    assert_eq!((&said["uses"][1]["block"]["needs"], &said["uses"][2]["block"]), (&serde_json::json!(65_536.0), &Value::Null));
}

/// What the program around the engine takes is not there for the patch.
#[test]
fn the_hosts_own_program_is_counted() {
    let small = "core = m7, clock = 480MHz, ram = 512KB, opt-level = s";
    let program = |more: &str| {
        let [program, ..] = weigh(ONE_VOICE, &format!("{small}, {more}"));
        (program.fits(), program.needs[1])
    };
    let (alone, needs) = program("program = 480KB");
    assert_eq!((alone, program("program = 480KB, host = 0")), (Some(true), (Some(true), needs)));
    assert_eq!(program("program = 480KB, host = 95KB"), (Some(true), needs + 95.0 * 1024.0));
    // One byte more than is left, and one that is left.
    let left = 480 * 1024 - needs as usize;
    assert_eq!(program(&format!("program = 480KB, host = {left}")).0, Some(true));
    assert_eq!(program(&format!("program = 480KB, host = {}", left + 1)).0, Some(false));
    let machine = Machine::parse(&format!("{small}, program = 480KB, host = 95KB")).unwrap();
    let uses = check(&fugue_compiler::compile_to_module(ONE_VOICE).unwrap(), &machine).unwrap();
    assert!(report(&uses, &machine).contains("of 480 KB, the host's own program 95 KB of it\n"), "{}", report(&uses, &machine));
    assert_eq!(as_json(&uses, &machine)["machine"]["host"], 95 * 1024);
}

#[test]
fn a_machine_fugue_cannot_run_on_is_refused_with_the_reason() {
    let refused = |machine: &str| Machine::parse(machine).expect_err("refused");
    let rest = "clock = 133MHz, ram = 264KB, program = 2MB";
    assert!(refused(&format!("core = m0+, {rest}")).contains("a Cortex-M0+ has no floating-point unit"));
    assert!(refused(&format!("core = m4, fpu = none, {rest}")).contains("fugue needs a floating-point unit"));
    assert!(refused(&format!("core = m4, fpu = double, {rest}")).contains("has no double-precision unit"));
    assert!(refused(&format!("core = a53, {rest}")).contains("`a53` has not been measured"));
    assert!(refused("core = m7, ram = 1MB, program = 2MB").contains("the machine has no `clock`"));
    assert!(refused(&format!("core = m7, colour = red, {rest}")).contains("no `colour` in a machine"));
    assert!(refused("core = m7, clock = fast, ram = 1MB, program = 2MB").contains("`fast` is not a frequency"));
    for bad in ["ram", "ram = -1", "ram = nan", "ram = 0", "block = 0", "host = much", "hot-swap = maybe", "opt-level = 2"] {
        refused(&format!("core = m7, {rest}, {bad}"));
    }
}

/// A file is the same pairs, a line each.
#[test]
fn a_machine_is_read_from_lines_or_from_commas() {
    let file = "# a board\ncore = cortex-m7   # with a cache\nclock = 480 MHz\nram = 512 KB\nprogram = 1MB\n";
    assert_eq!(Machine::parse(file), Machine::parse(SMALL));
    assert_eq!(Machine::parse(SMALL).unwrap().ram, 512 * 1024);
}

/// A stage without a row in the table would be weighed as nothing.
#[test]
fn every_stage_has_a_cost_on_every_core() {
    let table: Value = serde_json::from_str(include_str!("../src/device_cost.json")).unwrap();
    for (name, build) in table["builds"].as_object().unwrap() {
        for stage in STAGES {
            let row = &build["nodes"][stage.name];
            for how in ["still", "moving"] {
                assert!(row[how][1].as_f64().is_some_and(|n| n > 0.0), "{name}: `{0}` {how}: run scripts/lab/device_cost.py --stage {0}", stage.name);
            }
            let on_loop = if SOURCES.contains(&stage.name) { "loop-moving" } else { "loop" };
            assert!(stage.name.starts_with("noise") || row[on_loop].as_f64().is_some_and(|n| n > 0.0), "{name}: `{0}` in a loop: run scripts/lab/device_cost.py --stage {0}", stage.name);
        }
        assert!(["none", "quote", "transform", "bracket"].iter().all(|s| build["stack"][s].as_f64().is_some_and(|n| n > 0.0)) && build["checked"]["patches"].as_f64().is_some_and(|n| n >= 8.0), "{name}");
    }
    assert_eq!(table["builds"].as_object().unwrap().len(), 6);
}

/// The exit code says which: 0 it fits, 5 it does not, 6 too close to say, 2 no such machine.
#[test]
fn the_command_answers_with_its_exit_code() {
    let dir = tempfile::tempdir().unwrap();
    let patch = dir.path().join("bass.fugue");
    std::fs::write(&patch, ONE_VOICE).unwrap();
    let patch = patch.to_string_lossy().into_owned();
    let run = |file: &str, machine: &str| {
        let o = Command::new(env!("CARGO_BIN_EXE_fugue-play")).args([file, "--json", "--fits", machine]).output().unwrap();
        let said: Value = serde_json::from_slice(&o.stdout).unwrap_or_default();
        (o.status.code(), String::from_utf8_lossy(&o.stderr).into_owned(), said)
    };
    let (code, text, said) = run(&patch, SMALL);
    assert_eq!((code, &said["ok"]), (Some(0), &Value::Bool(true)), "{text}");
    assert!(text.contains("bass.fugue: fits\n") && text.contains("What takes the CPU:"), "{text}");

    let (code, text, said) = run(&example("songs/undertow.fugue"), SMALL);
    assert_eq!((code, &said["fits"]), (Some(5), &Value::Bool(false)), "{text}");
    assert_eq!(said["uses"][1]["what"], "RAM");

    // A clock between the best and the worst of the estimate.
    let needs = run(&patch, SMALL).2["uses"][2]["needs"][1].as_f64().unwrap();
    let machine = dir.path().join("machine");
    std::fs::write(&machine, format!("core = m7\nclock = {needs}Hz\nram = 1MB\nprogram = 1MB\n")).unwrap();
    let (code, text, said) = run(&patch, &machine.to_string_lossy());
    assert_eq!((code, &said["fits"]), (Some(6), &Value::Null), "{text}");
    assert!(text.contains("too close to say"), "{text}");

    let (code, text, _) = run(&patch, "core = m0, clock = 48MHz, ram = 32KB, program = 256KB");
    assert_eq!(code, Some(2));
    assert!(text.contains("--fits: a Cortex-M0 has no floating-point unit"), "{text}");
}
