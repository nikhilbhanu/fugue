//! Which stdlib stages, and which functions that ship as text, are checked
//! against Faust, and why the rest are not.
//!
//! A green `cargo test -p fugue-validate` only proves the oracle tests that
//! exist pass. This test walks `fugue_stdlib::STAGES` and
//! `fugue_compiler::library::FUNCTION_NAMES` and requires every name to sit in exactly
//! one of two lists:
//!
//! - [`ORACLED`] for a stage, [`AS_TEXT`] for a function: the test file that
//!   compares it with Faust. The file must exist and must call it, so a file
//!   named after a stage that only tests something nearby does not count.
//! - [`NO_FAUST_REFERENCE`]: the reason no Faust reference exists.
//!
//! A name in neither list, in both, or a list entry that names nothing that
//! ships fails the test.

use std::path::Path;

use fugue_stdlib::registry::STAGES;

/// `(stage, test file, text the file must contain)`. The text is the call
/// in the file's `.fugue` source, but the search covers the whole file, so
/// where Faust or Rust text there has the same call (`sin(`) it takes in
/// the `out = ` before the call. The tier a case asserts is not checked.
const ORACLED: &[(&str, &str, &str)] = &[
    ("saw_naive", "oracle_synth.rs", "saw_naive("),
    ("lpf", "oracle_synth.rs", "lpf("),
    ("tanh", "oracle_synth.rs", "tanh("),
    ("noise", "oracle_noise_only.rs", "noise("),
    ("onepole_lp", "oracle_interpreter.rs", "onepole_lp("),
    ("allpass_1", "oracle_delay_family.rs", "allpass_1("),
    ("delay_fb", "oracle_delay_family.rs", "delay_fb("),
    ("delay", "oracle_delay.rs", "delay("),
    ("scan", "oracle_delay.rs", "scan("),
    ("delay_thiran", "oracle_delay_thiran.rs", "delay_thiran("),
    ("delay_mod", "oracle_delay_mod.rs", "delay_mod("),
    ("allpass_fc", "oracle_allpass_fc.rs", "allpass_fc("),
    ("fdn8", "oracle_fdn8.rs", "fdn8("),
    ("comp_gain", "oracle_comp_gain.rs", "comp_gain("),
    ("sine", "oracle_sine.rs", "sine("),
    ("binaural_ear", "oracle_binaural_ear.rs", "binaural_ear("),
    ("hpf", "oracle_stages.rs", "hpf("),
    ("bpf", "oracle_stages.rs", "bpf("),
    ("peak", "oracle_stages.rs", "peak("),
    ("ladder", "oracle_stages.rs", "ladder("),
    ("dc_block", "oracle_stages.rs", "dc_block("),
    ("phasor", "oracle_stages.rs", "phasor("),
    ("saw", "oracle_stages.rs", "saw("),
    ("square", "oracle_stages.rs", "square("),
    ("tri", "oracle_stages.rs", "tri("),
    ("sin", "oracle_stages.rs", "out = sin("),
    ("cos", "oracle_stages.rs", "cos("),
    ("exp", "oracle_stages.rs", "exp("),
    ("tape_sat", "oracle_stages.rs", "tape_sat("),
    ("smooth", "oracle_stages.rs", "smooth("),
    ("env_follow", "oracle_stages.rs", "env_follow("),
    ("ar", "oracle_stages.rs", "ar("),
    ("tremolo", "oracle_stages.rs", "tremolo("),
    ("vibrato", "oracle_stages.rs", "vibrato("),
    ("chorus", "oracle_stages.rs", "chorus("),
    ("flanger", "oracle_stages.rs", "flanger("),
    ("phaser", "oracle_stages.rs", "phaser("),
];

/// The same for the functions that ship as text (`crates/fugue-compiler/library/functions.txt`).
const AS_TEXT: &[(&str, &str, &str)] = &[
    ("clamp", "oracle_stages.rs", "clamp("),
    ("lerp", "oracle_stages.rs", "lerp("),
    ("bit_crush", "oracle_stages.rs", "bit_crush("),
    ("comb_ff", "oracle_delay_family.rs", "comb_ff("),
    ("mod", "oracle_functions.rs", "out = mod("),
    ("fract", "oracle_functions.rs", "fract("),
    ("round", "oracle_functions.rs", "round("),
    ("ceil", "oracle_functions.rs", "ceil("),
    ("sign", "oracle_functions.rs", "out = sign("),
    ("latch", "oracle_functions.rs", "latch("),
    ("up", "oracle_functions.rs", "xs = up("),
    ("down", "oracle_functions.rs", "out = down("),
    ("rc_low", "oracle_functions.rs", "rc_low("),
    ("rc_high", "oracle_functions.rs", "rc_high("),
    ("diodes", "oracle_functions.rs", "diodes("),
    ("rails", "oracle_functions.rs", "rails("),
];

/// `(stage or function, why there is no Faust reference)`.
const NO_FAUST_REFERENCE: &[(&str, &str)] = &[
    ("karplus", "fugue's own string (its own noise burst, without its mean, linear-interpolated read); oracle_karplus_strong.rs checks the loop shape"),
    ("tape", "record/replay loop with an f64 play head; no library equivalent (DIVERGENCES.md, `tape`)"),
    ("pulse", "variable-duty BLEP pulse; the Faust library has no BLEP pulse with a duty input"),
    ("noise_pink", "Voss-McCartney over xorshift; no.pink_noise filters Faust's own white noise"),
    ("adsr", "exponential time-to-99% segments; en.adsr is linear (11.3 dB) and en.adsre another curve (27.4 dB): DIVERGENCES.md"),
];

#[test]
fn everything_that_ships_is_oracled_or_says_why_not() {
    let tests_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests");
    let mut problems: Vec<String> = Vec::new();

    let stages = STAGES.iter().map(|m| (m.name, "ORACLED", ORACLED));
    let functions = fugue_compiler::library::FUNCTION_NAMES.iter().map(|&n| (n, "AS_TEXT", AS_TEXT));
    for (name, list, rows) in stages.chain(functions) {
        let oracled = rows.iter().filter(|(n, ..)| *n == name).count();
        let exempt = NO_FAUST_REFERENCE.iter().filter(|(n, _)| *n == name).count();
        if oracled + exempt != 1 {
            problems.push(format!("{name}: listed {oracled} time(s) in {list} and {exempt} in NO_FAUST_REFERENCE; needs exactly one"));
        }
    }

    let registered = |name: &str| STAGES.iter().any(|m| m.name == name);
    for &(name, ..) in ORACLED.iter().filter(|(name, ..)| !registered(name)) {
        problems.push(format!("ORACLED names `{name}`, which is not a registered stage"));
    }
    for &(name, ..) in AS_TEXT.iter().filter(|(name, ..)| !fugue_compiler::library::FUNCTION_NAMES.contains(name)) {
        problems.push(format!("AS_TEXT names `{name}`, which does not ship as text"));
    }
    for &(name, file, needle) in ORACLED.iter().chain(AS_TEXT) {
        match std::fs::read_to_string(tests_dir.join(file)) {
            Err(_) => problems.push(format!("{name}: tests/{file} does not exist")),
            Ok(text) if !calls(&text, needle) => {
                problems.push(format!("{name}: tests/{file} never contains `{needle}`"))
            }
            Ok(_) => {}
        }
    }
    for &(name, why) in NO_FAUST_REFERENCE {
        if !registered(name) && !fugue_compiler::library::FUNCTION_NAMES.contains(&name) {
            problems.push(format!("NO_FAUST_REFERENCE names `{name}`, which is neither a registered stage nor a function that ships as text"));
        }
        assert!(!why.is_empty(), "{name}: give the reason");
    }

    assert!(problems.is_empty(), "Faust oracle coverage:\n  {}", problems.join("\n  "));
    eprintln!(
        "{} of {} stages and {} of {} functions checked against Faust",
        ORACLED.len(), STAGES.len(), AS_TEXT.len(), fugue_compiler::library::FUNCTION_NAMES.len()
    );
}

/// `needle` occurs in `text` not preceded by an identifier character or a dot,
/// so `ar(` is not found inside `tanh_ar(` or `polar(`, nor `smooth(` in Faust's
/// `si.smooth(`.
fn calls(text: &str, needle: &str) -> bool {
    text.match_indices(needle).any(|(i, _)| {
        !text[..i].chars().next_back().is_some_and(|c| c.is_alphanumeric() || c == '_' || c == '.')
    })
}

#[test]
fn the_call_check_ignores_longer_names() {
    assert!(calls("out = ar(5ms, 50ms, in)", "ar("));
    assert!(!calls("out = polar(x) + tanh_ar(y)", "ar("));
    assert!(!calls("si.smooth(0.9)", "smooth("));
}
