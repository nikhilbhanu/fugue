//! When a named `feedback` value is referenced inside an
//! arithmetic expression that mixes `+` and `*`, the emitted Faust must
//! preserve standard operator precedence (`*` > `+`):
//! `(x*(1-y) + (z*y))`, not `((x*(1-y) + z) * y)`.

use fugue_compiler::compile;
use fugue_validate::to_faust::to_faust;

#[test]
fn fb_let_emits_correct_paren_grouping() {
    let src = "process main(in: audio) {\n\
               fbk = param.lin(0.0, 1.0) 0.5\n\
               y = param.lin(0.0, 1.0) 0.3\n\
               t = param.lin(0ms, 100ms) 5ms\n\
               feedback w = in + fbk * delay(w, t)\n\
               z = w\n\
               out = in * (1.0 - y) + z * y\n\
               }\n\
               live -> main -> out\n";
    let lowered = compile(src).expect("compile");
    let faust = to_faust(&lowered).expect("emit");
    // `+` is the outermost operator: the dry term plus the feedback term
    // times `y`, not their sum times `y`.
    let process = faust.lines().find(|l| l.starts_with("process =")).expect("process line");
    assert_eq!(
        process,
        "process = (_ <: (((_ * (1.0 - main_y)) + ((((((_ : de.fdelay2(65536, (main_t) * ma.SR)) * main_fbk) + _)) ~ (_) : _) * main_y))));",
        "\n{faust}"
    );
}
