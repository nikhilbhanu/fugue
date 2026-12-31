//! `fugue_validate::to_faust` — translate a [`LoweredPatch`] into Faust source.
//!
//! The heart of the Faust reference oracle. For a fugue patch with a Faust
//! analog, the oracle tests:
//!
//! 1. emit Faust source via [`to_faust`],
//! 2. render it offline through `faust2sndfile`,
//! 3. compare the result to fugue's own output for the same input,
//! 4. fail if the SNR is below the tier (100 dB general, 120 dB LTI).
//!
//! ## Scope
//!
//! Emits Faust for constants, params (as `hslider`/`checkbox`), arithmetic,
//! transcendentals, and every stdlib stage with a Faust analog: oscillators
//! (`sine`, `saw_naive`, `noise`), filters (`lpf`, `onepole_lp`,
//! `allpass_1`, `allpass_fc`), delays (`delay`,
//! `delay_fb`, `delay_thiran`, `delay_mod`), the `fdn8` reverb, `tanh` and
//! `comp_gain`. Any op or stage without a mapping returns
//! [`FaustEmitError::Unsupported`]; `tests/oracle_stages.rs` checks the other
//! stages against hand-written Faust instead.
//!
//! ## Discipline
//!
//! When you add a fugue feature, add the matching Faust emission *in the same
//! PR*. If the fugue semantics intentionally diverge from Faust, log the
//! divergence in `docs/DIVERGENCES.md`; do not paper over it here.

mod kterm;

use fugue_compiler::lower::LoweredPatch;
use kterm::{KernelTerm, Op, Prim};

/// Errors raised when a patch cannot be translated to Faust.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FaustEmitError {
    /// The patch had no `process =` declaration; nothing to emit.
    MissingProcess,
    /// An operator or primitive has no Faust mapping. The string is a
    /// human-readable label; treat it as informational, not load-bearing.
    Unsupported { what: String },
}

impl std::fmt::Display for FaustEmitError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            FaustEmitError::MissingProcess => f.write_str("patch has no process declaration"),
            FaustEmitError::Unsupported { what } => {
                write!(f, "no Faust mapping yet for: {what}")
            }
        }
    }
}

impl std::error::Error for FaustEmitError {}

/// Render a [`LoweredPatch`] as Faust source.
///
/// The output is a self-contained `.dsp` source: a `stdfaust.lib` import, one
/// binding per `@param` (translated to `hslider`/`checkbox`), and a
/// `process = …;` line.
///
/// **Generators (0 input) are wrapped to take a dummy input.** Faust's
/// `faust2sndfile` only writes 32-bit float WAV in INPUT_FILE mode (where it
/// inherits the input WAV's format); in OUTPUT_FILE mode it falls back to
/// PCM int and wraps out-of-range samples modulo 2.0. The wrap
/// `_, (expr) : !, _` makes every patch 1-input from Faust's perspective so
/// the harness can always use input mode and get bit-exact float output.
pub fn to_faust(patch: &LoweredPatch) -> Result<String, FaustEmitError> {
    to_faust_from_patch(&patch.ir)
}

/// Does `t` contain an `Op::FbWire` leaf anywhere?
fn contains_fb_wire(t: &KernelTerm) -> bool {
    matches!(t.op, Op::FbWire) || t.args.iter().any(contains_fb_wire)
}

/// Recursively walk `t` and, for every commutative arithmetic operation
/// (`+`, `*`), swap operands so the branch containing an `Op::FbWire`
/// comes first. Faust assigns the leftmost `_` in an `~`'d forward block
/// to the feedback wire, so any `FbWire` deeper in the tree must surface
/// to the left of any sibling `Op::Input(_)` references to land on
/// Faust's first input slot.
///
/// IEEE-754 `+` and `*` are exactly commutative (`a + b == b + a` bit-
/// for-bit), so the swap doesn't perturb numeric output.
fn reorder_fb_wire_left(t: &mut KernelTerm) {
    for a in &mut t.args {
        reorder_fb_wire_left(a);
    }
    let commutative = matches!(
        t.op,
        Op::Prim(Prim::BinAdd) | Op::Prim(Prim::BinMul)
    );
    if commutative && t.args.len() == 2 {
        let left_has = contains_fb_wire(&t.args[0]);
        let right_has = contains_fb_wire(&t.args[1]);
        if !left_has && right_has {
            t.args.swap(0, 1);
        }
    }
}

fn count_input_refs(t: &KernelTerm) -> usize {
    let mut n = match &t.op {
        Op::Input(_) => 1,
        _ => 0,
    };
    for a in &t.args {
        n += count_input_refs(a);
    }
    n
}

fn max_input_index(t: &KernelTerm) -> Option<u32> {
    let mut max = match &t.op {
        Op::Input(i) => Some(*i),
        _ => None,
    };
    for arg in &t.args {
        if let Some(child) = max_input_index(arg) {
            max = Some(max.map_or(child, |m| m.max(child)));
        }
    }
    max
}

/// Does the term tree contain a call to a specific named stage?
fn uses_stage(t: &KernelTerm, name: &str) -> bool {
    if let Op::Stage(n) = &t.op
        && n == name
    {
        return true;
    }
    t.args.iter().any(|a| uses_stage(a, name))
}

/// Faust definition of `fdn8` — 8-line FDN reverb, bit-paired with
/// `fugue_stdlib::Fdn8`. Emitted as a module-scope preamble before
/// `process = …` when the lowered patch references `fdn8`.
///
/// Topology lines up with the kernel one-for-one:
///   - 8 base delays (mutually-prime sample counts at 48 kHz / 48 kHz).
///   - 8×8 normalized Sylvester-Hadamard matrix (1/√8 ≈ 0.353553).
///   - Per-line `fi.lowpass1(cf)` damper (b = 1 − exp(−2π·cf/SR)).
///   - Output = (Σ damped_i) × 0.125, after `:>` left-fold sum.
///
/// The buffer size, 32768, matches `LINE_CAP` in `fdn8.rs`, so de.fdelay2 sizes the
/// stencil identically. The per-line write `audio + fb · H · mix` is the
/// only term feeding the loop, so the `~ si.bus(8)` semantics align with
/// the kernel's read-damp-mix-write-output ordering.
const FDN8_HELPER: &str = r#"
fdn8(audio, rsz, cf, fb) = ( forward ~ si.bus(8) ) :> _ * 0.125
  with {
    H = 0.353553391;
    b = 1.0 - exp(-2.0 * ma.PI * cf / ma.SR);
    base1 = 1559.0 / 48000.0;
    base2 = 1693.0 / 48000.0;
    base3 = 1847.0 / 48000.0;
    base4 = 2017.0 / 48000.0;
    base5 = 2179.0 / 48000.0;
    base6 = 2333.0 / 48000.0;
    base7 = 2521.0 / 48000.0;
    base8 = 2671.0 / 48000.0;
    // One-pole lowpass damper: y = b*x + (1-b)*y_prev. Inlined as
    // `*(b) : +~*(1-b)` to pin Faust's operand order to match the
    // kernel's `b_s * r_i + omb_s * damper_y[i]` exactly.
    damp(sig) = sig : *(b) : + ~ *(1.0 - b);
    line(base, mix) = (audio + fb * H * mix) : de.fdelay2(32768, base * rsz * ma.SR) : damp;
    forward(f1, f2, f3, f4, f5, f6, f7, f8) = (
      line(base1, (f1 + f2 + f3 + f4 + f5 + f6 + f7 + f8)),
      line(base2, (f1 - f2 + f3 - f4 + f5 - f6 + f7 - f8)),
      line(base3, (f1 + f2 - f3 - f4 + f5 + f6 - f7 - f8)),
      line(base4, (f1 - f2 - f3 + f4 + f5 - f6 - f7 + f8)),
      line(base5, (f1 + f2 + f3 + f4 - f5 - f6 - f7 - f8)),
      line(base6, (f1 - f2 + f3 - f4 - f5 + f6 - f7 + f8)),
      line(base7, (f1 + f2 - f3 - f4 - f5 - f6 + f7 + f8)),
      line(base8, (f1 - f2 - f3 + f4 - f5 + f6 + f7 - f8))
    );
  };
"#;

// ─────────────────────────────────────────────────────────────────────────────
// Term emission. Recursive over KernelTerm; every arm is its own Faust idiom.
// ─────────────────────────────────────────────────────────────────────────────

fn emit_term(term: &KernelTerm, out: &mut String) -> Result<(), FaustEmitError> {
    match &term.op {
        Op::Const(v) => {
            out.push_str(&format_const(*v));
            Ok(())
        }
        Op::Param(name) => {
            out.push_str(name);
            Ok(())
        }
        Op::Input(idx) => {
            // Faust's `_` is the identity function (`\x.x`), which when
            // placed inline acts as a positional wire reference. For a
            // single-input patch (`process(x) = …`) Op::Input(0) emits `_`
            // and the patch's arity is 1→1 by inference. Multi-input patches
            // (stereo) need positional routing via `route(…)` or a
            // similar Faust idiom; rejected here until then.
            if *idx != 0 {
                return Err(FaustEmitError::Unsupported {
                    what: format!(
                        "Input({idx}) — multi-input process not yet routed"
                    ),
                });
            }
            out.push('_');
            Ok(())
        }
        Op::Prim(prim) => emit_prim(prim, &term.args, out),
        Op::Stage(name) => emit_stage(name, &term.args, out),
        Op::SampleClock { offset: _ } => {
            // Always `ba.time` regardless of offset — Faust's compiler
            // handles the `~`-induced `+1` shift implicitly via buffer
            // fusion at outer time t. The offset is a kernel-side
            // mechanism (Op::Mem cuts a step but ba.time doesn't shift).
            out.push_str("ba.time");
            Ok(())
        }
        Op::Delay { samples } => {
            // Faust spells fixed delay as `input : @(N)`. The N must be
            // parenthesised — `@ 4` is a syntax error in Faust.
            require_arity("@N", &term.args, 1)?;
            out.push('(');
            emit_term(&term.args[0], out)?;
            out.push_str(" : @(");
            out.push_str(&samples.to_string());
            out.push_str("))");
            Ok(())
        }
        Op::Rec => {
            // (fwd) ~ (fb). Faust's `~` wires the delayed `fb_output` into
            // the FIRST positional input slot of `fwd`. fugue's IR emits
            // both `Op::Input(N)` (the process's external input via `<:`)
            // and `Op::FbWire` (the feedback wire) as a bare `_`, so
            // Faust would assign whichever `_` appears LEFTMOST to the
            // feedback slot — backwards from what the user expects when
            // they write `(x + fb * _) ~ md(_)`.
            //
            // Two fixes are applied here:
            //
            // 1. **Operand reordering.** Walk `fwd` and swap commutative
            //    operations (`+`, `*`) so any branch containing an
            //    `FbWire` appears LEFT, ensuring `FbWire` is the leftmost
            //    `_` in the emitted Faust. IEEE-754 `+` and `*` are
            //    exactly commutative for finite normal values, so this
            //    doesn't perturb the oracle.
            //
            // 2. **Identity-wire boundary `: _` after the `~`.** Faust's
            //    optimizer applies an unsound (or at least surprising)
            //    algebraic transformation on `(f ~ g) * c`, folding `c`
            //    into the feedback gain. The transform produces a
            //    different recurrence (and thus a different transfer
            //    function) from the algebraically-correct one. Inserting
            //    `: _` (the identity wire) between `(f ~ g)` and any
            //    surrounding multiplication blocks the fusion. Verified
            //    empirically by inspecting the Faust-generated C++:
            //    without `: _`, `fRec0[n] = x + (c*fb) * md(fRec0[n-1])`;
            //    with `: _`, `fRec0[n] = x + fb * md(fRec0[n-1])`.
            require_arity("Rec", &term.args, 2)?;
            let mut fwd = term.args[0].clone();
            reorder_fb_wire_left(&mut fwd);
            out.push_str("((");
            emit_term(&fwd, out)?;
            out.push_str(") ~ (");
            emit_term(&term.args[1], out)?;
            out.push_str(") : _)");
            Ok(())
        }
        Op::FbWire | Op::FwdWire => {
            // Faust represents the implicit feedback wire positionally; we
            // emit `_` (Faust's wire identifier) and let the surrounding
            // `~` placement disambiguate.
            out.push('_');
            Ok(())
        }
        Op::Par => {
            // Surface `,` is Faust `,` verbatim — same precedence, same
            // parallel-composition semantics. We emit each branch and
            // separate with `, `; the surrounding context decides whether
            // parens are needed (the top-level `process = ...;` expects a
            // bare comma list, so no enclosing parens are forced here).
            // Empty Par would be ill-formed; the parser's `at_least(1)`
            // guarantees ≥ 2 items at the surface, but defensively we
            // accept ≥ 1 and emit nothing for empty.
            for (i, branch) in term.args.iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                emit_term(branch, out)?;
            }
            Ok(())
        }
    }
}

fn emit_prim(prim: &Prim, args: &[KernelTerm], out: &mut String) -> Result<(), FaustEmitError> {
    match prim {
        Prim::BinAdd => emit_binop(args, "+", out),
        Prim::BinSub => emit_binop(args, "-", out),
        Prim::BinMul => emit_binop(args, "*", out),
        Prim::BinDiv => emit_binop(args, "/", out),
        Prim::Gain(c) => {
            require_arity("Gain", args, 1)?;
            out.push('(');
            emit_term(&args[0], out)?;
            out.push_str(" * ");
            out.push_str(&format_const(*c));
            out.push(')');
            Ok(())
        }
        Prim::Sin => emit_unary("sin", args, out),
        Prim::Cos => emit_unary("cos", args, out),
        Prim::Tan => emit_unary("tan", args, out),
        Prim::Ln => emit_unary("log", args, out),
        Prim::Sqrt => emit_unary("sqrt", args, out),
        Prim::Abs => emit_unary("abs", args, out),
        Prim::Floor => emit_unary("floor", args, out),
        Prim::Pow => emit_binop(args, "^", out),
        Prim::Gt => emit_binop(args, ">", out),
        Prim::Min => emit_call2("min", args, out),
        Prim::Max => emit_call2("max", args, out),
    }
}

fn emit_stage(name: &str, args: &[KernelTerm], out: &mut String) -> Result<(), FaustEmitError> {
    match name {
        // saw_naive(freq) — fugue's naive Saw (`2·phase − 1`, no
        // anti-aliasing). Faust's modern `os.sawtooth` uses PolyBLEP, so
        // we translate to `os.lf_sawpos(freq) * 2 − 1` instead, which is
        // bit-exact-equivalent to fugue's algorithm. (PolyBLEP saw ships
        // as the separate `saw` stage.)
        "saw_naive" => {
            require_arity("saw_naive", args, 1)?;
            out.push_str("(os.lf_sawpos(");
            emit_term(&args[0], out)?;
            out.push_str(") * 2.0 - 1.0)");
            Ok(())
        }
        // lpf(audio, fc, q) — fugue uses TPT-SVF lowpass
        "lpf" => {
            require_arity("lpf", args, 3)?;
            out.push('(');
            emit_term(&args[0], out)?;
            out.push_str(" : fi.svf.lp(");
            emit_term(&args[1], out)?;
            out.push_str(", ");
            emit_term(&args[2], out)?;
            out.push_str("))");
            Ok(())
        }
        // tanh(audio, drive) — drive then tanh
        "tanh" => {
            require_arity("tanh", args, 2)?;
            out.push_str("ma.tanh(");
            emit_term(&args[0], out)?;
            out.push_str(" * ");
            emit_term(&args[1], out)?;
            out.push(')');
            Ok(())
        }
        // comp_gain(key, thresh, ratio, attack, release) →
        //   key : an.amp_follower_ar(max(0, attack), max(0, release)) : ba.linear2db
        //       : (dB over thresh, at least 0) · −(1 − 1/max(1, ratio)) : ba.db2linear
        // Faust's envelope follower, then the textbook hard-knee curve written out; the
        // stage's clamps on `ratio` and the times are here so the reference matches.
        "comp_gain" => {
            require_arity(name, args, 5)?;
            out.push_str("((");
            emit_term(&args[0], out)?;
            out.push_str(") : an.amp_follower_ar(max(0.0, ");
            emit_term(&args[3], out)?;
            out.push_str("), max(0.0, ");
            emit_term(&args[4], out)?;
            out.push_str(")) : ba.linear2db : \\(l).(max(0.0, l - (");
            emit_term(&args[1], out)?;
            out.push_str(")) * (0.0 - (1.0 - 1.0 / max(1.0, ");
            emit_term(&args[2], out)?;
            out.push_str(")))) : ba.db2linear)");
            Ok(())
        }
        // noise(seed) → Faust's `no.noise_env(seed).noise`. fugue's
        // `NoiseWhite` implements the same LCG `noise_env` defines in
        // `noises.lib` (multiplier
        // 1103515245, `RANDMAX = 2^31 - 1`, initial-state = 0 from
        // Faust's `~` feedback). With the seed passed through, the two
        // PRNGs produce sample-identical streams — the Faust oracle
        // matches at full SNR for any noise-driven patch
        // (`tests/oracle_karplus_strong.rs`).
        //
        // The seed must be a compile-time `Op::Const` (registry declares
        // it as `PortKind::ConstSeedU32`); a non-const seed argument is
        // an internal-lowering bug and refused here.
        "noise" => {
            require_arity("noise", args, 1)?;
            match &args[0].op {
                Op::Const(v) => {
                    out.push_str("no.noise_env(");
                    // The stage takes a `u32` and wraps it; `f64 as i32` would stop at `i32::MAX`.
                    out.push_str(&(*v as u32 as i32).to_string());
                    out.push_str(").noise");
                    Ok(())
                }
                _ => Err(FaustEmitError::Unsupported {
                    what: "noise seed must be a compile-time constant (registry guarantees this; non-const here is an internal bug)".to_string(),
                }),
            }
        }
        // onepole_lp(audio, coef) → `audio : *(1 - coef) : + ~ *(coef)`
        // is the literal one-pole; cleaner is `audio : fi.pole(coef)`-shaped.
        // We emit the coefficient form directly so a streamed coef survives
        // the translation (Faust accepts a signal as the coef argument).
        "onepole_lp" => {
            require_arity("onepole_lp", args, 2)?;
            // y[n] = (1 − c) · x[n] + c · y[n−1]
            // Faust: ((1-c) * x) : (+ ~ *(c))
            out.push_str("(((1.0 - ");
            emit_term(&args[1], out)?;
            out.push_str(") * ");
            emit_term(&args[0], out)?;
            out.push_str(") : (+ ~ *(");
            emit_term(&args[1], out)?;
            out.push_str(")))");
            Ok(())
        }
        // delay_fb(audio, time, coef) → (coef · _ + audio) ~ de.fdelay2(N, time·SR)
        //
        // In Faust, `_` is positional: each occurrence is a fresh input wire.
        // With `~ B` where B has 1 output, the FIRST `_` of the forward block
        // is bound to the feedback wire (B's output, delayed by 1 sample);
        // remaining `_`s are external inputs. So the operand order matters:
        //   `c * _ + audio` = c·feedback + audio = c·y[n−1−D] + x[n]   ✓
        //   `audio + c * _` = audio + c·feedback   ← bug: gives 0·y term first.
        // Faust's `~` adds 1 sample of latency; de.fdelay2 adds D more, so the
        // total feedback delay is D + 1, matching the kernel `DelayFb`.
        "delay_fb" => {
            require_arity("delay_fb", args, 3)?;
            out.push_str("(((");
            emit_term(&args[2], out)?;
            out.push_str(") * _ + (");
            emit_term(&args[0], out)?;
            out.push_str(")) ~ de.fdelay2(65536, (");
            emit_term(&args[1], out)?;
            out.push_str(") * ma.SR))");
            Ok(())
        }
        // delay_thiran(audio, time) → audio : de.fdelay1a(N, time·SR).
        //
        // `fdelay1a` is Faust's 1st-order Thiran-allpass fractional delay
        // (`delays.lib`): integer delay line then
        // a 1st-order allpass with eta = (1-fd)/(1+fd), fd ∈ [0.5, 1.5],
        // o = 0.49999. The kernel impl follows it step for step — same
        // constants, same difference equation — so the
        // oracle matches at >100 dB SNR.
        "delay_thiran" => {
            require_arity("delay_thiran", args, 2)?;
            out.push('(');
            emit_term(&args[0], out)?;
            out.push_str(" : de.fdelay1a(65536, (");
            emit_term(&args[1], out)?;
            out.push_str(") * ma.SR))");
            Ok(())
        }
        // delay_mod(audio, base, depth, rate, time) →
        //   audio : de.fdelay2(N, SR * (base + depth*sin(2π*rate*time/SR)))
        //
        // `time` is the SampleClock leaf the lowerer attaches (emitted as
        // `ba.time`, the per-sample integer counter 0, 1, 2, …). Closed-form
        // `sin(…)` because `os.osc`'s table lookup quantises the phase index.
        // It is the stage's while `rate` holds, as it does in every oracle that
        // is emitted; the stage sums a rate that moves (`oracle_stages.rs`).
        //
        // Outer delay expression: `SR * (base + depth · sin)`. Faust's IR
        // optimizer applies distributivity (factoring SR through the
        // addition), so even if we emit the pre-scaled form
        // `base*SR + depth*SR*sin`, Faust's generated C++ comes out as
        // `fConst0 * (fSlow0 + fSlow1 * std::sin(...))`. The kernel
        // computes `sr * (base + depth*sin)` in this exact order
        // (`ModulatedDelay`'s Sf body lifts `self.sr` to `S` and
        // multiplies the `(base + depth*sin)` sum). Matching operand
        // orders keeps the impulse oracle (`oracle_delay_mod.rs`) above
        // 140 dB.
        "delay_mod" => {
            require_arity(name, args, 5)?;
            out.push('(');
            emit_term(&args[0], out)?;
            out.push_str(" : de.fdelay2(65536, ma.SR * ((");
            emit_term(&args[1], out)?;
            out.push_str(") + (");
            emit_term(&args[2], out)?;
            out.push_str(") * sin(2.0 * ma.PI * ((");
            emit_term(&args[3], out)?;
            out.push_str(") / ma.SR) * (");
            emit_term(&args[4], out)?;
            out.push_str(")))))");
            Ok(())
        }
        // allpass_fc(audio, fc) → 1st-order bilinear-transform allpass.
        //
        //   k = (tan(π · fc / SR) − 1) / (tan(π · fc / SR) + 1)
        //   y[n] = k·x[n] + x[n−1] − k·y[n−1]
        //
        // Faust shape mirrors `allpass_1`: forward block
        // `(k * x_a + (x_b : mem) − k * fb_wire) ~ _`. The `<:` splits
        // audio into the two `x` references; `~ _` adds the 1-sample feedback
        // delay so `fb_wire = y[n−1]`. `tan(...)` is inlined twice in the
        // numerator and denominator; both copies give the same `k`. It can
        // differ from the stage's in the last bit of `tan`: the stage calls
        // `fugue_kernel::math::tan`, Faust the platform's.
        "allpass_fc" => {
            require_arity("allpass_fc", args, 2)?;
            // Target shape: ((x) <: (((0.0 − K * _) + K * _ + (_ : mem)) ~ _))
            //
            // Operand order matters: Faust's `~ _` wires the feedback into
            // the LEFT block's FIRST input. So the forward block reads
            // `(fb, x_a, x_b)` in order, i.e. the first `_` IS the feedback
            // wire. Result: `−K·y[n−1] + K·x[n] + x[n−1]` — the kernel's
            // `y[n] = k·x + x' − k·y'`. Same convention `allpass_1` uses.
            //
            // K = ((tan(π·fc/SR) − 1) / (tan(π·fc/SR) + 1)). Inlined twice;
            // `tan` is deterministic for identical inputs so both copies
            // produce bit-identical k.
            out.push_str("((");
            emit_term(&args[0], out)?;
            out.push_str(") <: (((0.0 - ");
            // First K (multiplied against fb_wire).
            out.push_str("((tan(ma.PI * (");
            emit_term(&args[1], out)?;
            out.push_str(") / ma.SR) - 1.0) / (tan(ma.PI * (");
            emit_term(&args[1], out)?;
            out.push_str(") / ma.SR) + 1.0))");
            out.push_str(" * _) + ");
            // Second K (multiplied against x_a).
            out.push_str("((tan(ma.PI * (");
            emit_term(&args[1], out)?;
            out.push_str(") / ma.SR) - 1.0) / (tan(ma.PI * (");
            emit_term(&args[1], out)?;
            out.push_str(") / ma.SR) + 1.0))");
            out.push_str(" * _ + (_ : mem)) ~ _))");
            Ok(())
        }
        // allpass_1(audio, time, coef) → Schroeder allpass realising
        //   H(z) = (−c + z^{−D−1}) / (1 − c · z^{−D−1})
        //
        // The forward block references `audio` twice (once for −c·x, once for
        // the pre-delayed x term) and the feedback wire once. Order in the `~`
        // form: feedback-bound `_` MUST come first in the forward block, then
        // the two external `_`s — and the audio signal is split via `<:` so
        // both external `_`s see the same input.
        //
        //   forward(fb, x_a, x_b) = c·fb − c·x_a + (x_b : mem : de.fdelay2(N, t·SR))
        //   process = audio <: forward(_, _, _) ~ de.fdelay2(N, t·SR)
        //
        // Substituting the resulting linear difference equation into Y(z)/X(z)
        // gives the allpass H(z) above. Both delays inside H(z) are D + 1
        // samples — `mem` adds the +1 to the x path; `~` adds the +1 to the
        // y path; both blocks then add D via de.fdelay2. Matches the kernel
        // `Allpass1` lattice form sample-for-sample.
        "allpass_1" => {
            require_arity("allpass_1", args, 3)?;
            let (time, coef) = (&args[1], &args[2]);
            out.push_str("((");
            emit_term(&args[0], out)?;
            out.push_str(") <: (((");
            emit_term(coef, out)?;
            out.push_str(") * _ + (0.0 - (");
            emit_term(coef, out)?;
            out.push_str(") * _) + (_ : mem : de.fdelay2(65536, (");
            emit_term(time, out)?;
            out.push_str(") * ma.SR))) ~ de.fdelay2(65536, (");
            emit_term(time, out)?;
            out.push_str(") * ma.SR)))");
            Ok(())
        }
        // fdn8(audio, room_size, damp_cf, fb) → fdn8(<args>) where the
        // `fdn8` function is defined in the FDN8_HELPER preamble. Each
        // call site emits a 4-arg invocation; the helper's internal `~ si.bus(8)`
        // loop expresses the cross-coupled Hadamard mix that single-line
        // surface `~` cannot.
        "fdn8" => {
            require_arity("fdn8", args, 4)?;
            out.push_str("fdn8(");
            emit_term(&args[0], out)?;
            out.push_str(", ");
            emit_term(&args[1], out)?;
            out.push_str(", ");
            emit_term(&args[2], out)?;
            out.push_str(", ");
            emit_term(&args[3], out)?;
            out.push(')');
            Ok(())
        }
        // delay(audio, time) → audio : de.fdelay2(MAX_N, time*ma.SR).
        //
        // Pipe form, NOT `de.fdelay2(N, d, audio)`. The latter silently
        // miswires the Lagrange-2 stencil: when the audio arg is supplied
        // positionally, Faust binds the inner `delay(n,id+i,x)` reads to
        // distinct fresh implicit inputs instead of the shared `audio`
        // signal — only the first stencil tap (id) sees real audio, the
        // other two read silence. Verified via `de.fdelay2(65536, 100.5,_)`
        // emitting one nonzero output where it should emit three.
        // The pipe form forces a single sequential `audio → fdelay2` wiring
        // that matches Faust's `_ : de.fdelay2(N, d)` idiom from the docs.
        // Same MAX_N (65536) as the kernel; `* ma.SR` matches the stage's
        // per-step `time * sr` conversion.
        "delay" => {
            require_arity("delay", args, 2)?;
            out.push('(');
            emit_term(&args[0], out)?;
            out.push_str(" : de.fdelay2(65536, (");
            emit_term(&args[1], out)?;
            out.push_str(") * ma.SR))");
            Ok(())
        }
        // sine(freq) — fugue's Sine integrates a phase counter
        // `phase += freq / SR mod 1` and emits `sin(2π · phase)`. Faust's
        // equivalent shape is a phase accumulator via `(+ : ma.decimal) ~ _`
        // — feedback through a per-sample increment, wrapped to [0, 1).
        // Operand order matches the kernel's `phase += cps` (cps = freq/SR)
        // so the oracle hits IEEE-float precision.
        "sine" => {
            require_arity("sine", args, 1)?;
            out.push_str("sin(2.0 * ma.PI * ((");
            emit_term(&args[0], out)?;
            out.push_str(") / ma.SR : (+ : ma.decimal) ~ _))");
            Ok(())
        }
        other => Err(FaustEmitError::Unsupported {
            what: format!("Stage(\"{other}\")"),
        }),
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// Tiny helpers.
// ─────────────────────────────────────────────────────────────────────────────

fn emit_binop(args: &[KernelTerm], sym: &str, out: &mut String) -> Result<(), FaustEmitError> {
    require_arity(sym, args, 2)?;
    out.push('(');
    emit_term(&args[0], out)?;
    out.push(' ');
    out.push_str(sym);
    out.push(' ');
    emit_term(&args[1], out)?;
    out.push(')');
    Ok(())
}

fn emit_call2(fname: &str, args: &[KernelTerm], out: &mut String) -> Result<(), FaustEmitError> {
    require_arity(fname, args, 2)?;
    out.push_str(fname);
    out.push('(');
    emit_term(&args[0], out)?;
    out.push_str(", ");
    emit_term(&args[1], out)?;
    out.push(')');
    Ok(())
}

fn emit_unary(fname: &str, args: &[KernelTerm], out: &mut String) -> Result<(), FaustEmitError> {
    require_arity(fname, args, 1)?;
    out.push_str(fname);
    out.push('(');
    emit_term(&args[0], out)?;
    out.push(')');
    Ok(())
}

fn require_arity(label: &str, args: &[KernelTerm], expected: usize) -> Result<(), FaustEmitError> {
    if args.len() != expected {
        Err(FaustEmitError::Unsupported {
            what: format!("{label} with {} args (expected {expected})", args.len()),
        })
    } else {
        Ok(())
    }
}

fn format_const(v: f64) -> String {
    if v.is_finite() && v.fract() == 0.0 {
        format!("{v:.1}")
    } else {
        format!("{v}")
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// Graph-IR (fugue_module::Patch) → Faust source.
//
// Faust source is a tree; the IR is a graph. The emitter rebuilds a
// `KernelTerm` tree by walking back from the graph's outputs, then emits it.
//
// The one non-trivial step is feedback. Every cycle in the graph passes
// through exactly one `Op::Mem`, written by the root of its `feedback` body.
// Reaching that root wraps it as `Rec { fwd: body, fb: FwdWire }` (Faust's
// `body ~ _`), and inside the body the `Mem` read becomes `FbWire`, the `_`
// that `~` feeds.
// ─────────────────────────────────────────────────────────────────────────────

use fugue_module::{
    Graph, NodeId, Op as IrOp, Patch, ParamManifest,
    ParamKind as IrParamKind,
};

/// Render a [`fugue_module::Patch`] (the canonical IR) as Faust source.
///
/// [`to_faust`] is this on a compiled patch's IR.
fn to_faust_from_patch(patch: &Patch) -> Result<String, FaustEmitError> {
    if patch.graph.outputs.is_empty() {
        return Err(FaustEmitError::MissingProcess);
    }

    // Reconstruct the KernelTerm tree from the graph.
    let process_tree = graph_to_kernel_term(&patch.graph)?;

    let needs_dummy_input = max_input_index(&process_tree).is_none();
    let input_refs = count_input_refs(&process_tree);

    let mut out = String::new();
    out.push_str("import(\"stdfaust.lib\");\n");
    emit_params_from_manifest(&patch.params, &mut out);
    if uses_stage(&process_tree, "fdn8") {
        out.push_str(FDN8_HELPER);
    }
    out.push_str("\nprocess = ");
    if needs_dummy_input {
        out.push_str("_, (");
        emit_term(&process_tree, &mut out)?;
        out.push_str(") : !, _");
    } else if input_refs > 1 {
        out.push_str("(_ <: (");
        emit_term(&process_tree, &mut out)?;
        out.push_str("))");
    } else {
        emit_term(&process_tree, &mut out)?;
    }
    out.push_str(";\n");
    Ok(out)
}

/// Emit Faust param bindings from a `fugue_module::ParamManifest`.
fn emit_params_from_manifest(manifest: &ParamManifest, out: &mut String) {
    for p in &manifest.params {
        out.push_str(&format!("{} = {};\n", faust_name(&p.name), faust_param_widget_ir(p)));
    }
}

/// A param's address as a Faust identifier (`main.freq` is `main_freq`).
fn faust_name(address: &str) -> String {
    address.replace('.', "_")
}

fn faust_param_widget_ir(p: &fugue_module::ParamSpec) -> String {
    match &p.kind {
        IrParamKind::Bool => format!("checkbox(\"{}\")", p.name),
        IrParamKind::Real | IrParamKind::Quantity { .. } => {
            let (lo, hi) = match p.range {
                Some((l, h)) => (l, h),
                None => {
                    let margin = p.default.abs().max(1.0);
                    (p.default - margin, p.default + margin)
                }
            };
            format!(
                "hslider(\"{}\", {}, {}, {}, 0.0001)",
                p.name, p.default, lo, hi
            )
        }
    }
}

/// Reconstruct a `KernelTerm` tree from the graph IR.
///
/// For single-output patches, returns the root term. For multi-output
/// (`graph.outputs.len() > 1`, surface `,`), wraps in `KernelTerm::par`.
///
/// Feedback (`Op::Mem`) is inverted to `Op::Rec`. The lowerer wires a `feedback`
/// binding with `add_edge(body_root, mem, 0)`, so the unique writer of every
/// `Mem` is the body root of its `feedback`. When reconstruction reaches that body
/// root we wrap it as `Rec { fwd: body[mem→FbWire], fb: FwdWire }`.
fn graph_to_kernel_term(graph: &Graph) -> Result<KernelTerm, FaustEmitError> {
    let mem_writers = collect_mem_writers(graph);
    if graph.outputs.len() == 1 {
        reconstruct_node(graph.outputs[0], graph, &mem_writers, None)
    } else {
        let branches = graph
            .outputs
            .iter()
            .map(|&id| reconstruct_node(id, graph, &mem_writers, None))
            .collect::<Result<Vec<_>, _>>()?;
        Ok(KernelTerm::par(branches))
    }
}

/// Map each `feedback` body root node to the `Op::Mem` cell it writes into.
///
/// Lowering `feedback` emits exactly one edge `body_root → mem` at port 0,
/// so the writer of a `Mem` uniquely identifies the `feedback` body root.
fn collect_mem_writers(graph: &Graph) -> std::collections::HashMap<NodeId, NodeId> {
    let mut writers = std::collections::HashMap::new();
    for node in &graph.nodes {
        if matches!(node.op, IrOp::Mem { .. })
            && let Ok(body_root) = get_input(node.id, graph, 0, "Mem")
        {
            writers.insert(body_root, node.id);
        }
    }
    writers
}

/// Recursively reconstruct a `KernelTerm` for node `id` in `graph`.
///
/// `fb_wire` carries the `Op::Mem` of the innermost active `feedback`; when
/// reconstruction reaches that node it emits `FbWire` (the `_` Faust threads
/// through `~`). A node that *writes* a not-yet-entered `Mem` is a `feedback`
/// body root and is wrapped as `Rec { fwd: body[mem→FbWire], fb: FwdWire }`.
fn reconstruct_node(
    id: NodeId,
    graph: &Graph,
    mem_writers: &std::collections::HashMap<NodeId, NodeId>,
    fb_wire: Option<NodeId>,
) -> Result<KernelTerm, FaustEmitError> {
    if fb_wire == Some(id) {
        return Ok(KernelTerm::fb_wire());
    }

    // `id` is the body root of a `feedback` we have not yet entered: wrap it in a
    // single-wire `Rec`. The recursive call sees `fb_wire == Some(mem)`, so
    // the `Mem` read inside the body resolves to `FbWire` above.
    if let Some(&mem_id) = mem_writers.get(&id)
        && fb_wire != Some(mem_id)
    {
        let fwd = reconstruct_node(id, graph, mem_writers, Some(mem_id))?;
        return Ok(KernelTerm::rec(fwd, KernelTerm::fwd_wire()));
    }

    let node = graph
        .node(id)
        .ok_or_else(|| FaustEmitError::Unsupported {
            what: format!("NodeId({}) out of range", id.0),
        })?;

    let rec = |child: NodeId| reconstruct_node(child, graph, mem_writers, fb_wire);

    match &node.op {
        IrOp::Const { value } => Ok(KernelTerm::const_(*value)),

        IrOp::Param { name } => Ok(KernelTerm::param(faust_name(name))),

        IrOp::Input { idx } => Ok(KernelTerm {
            op: Op::Input(*idx),
            args: vec![],
        }),

        IrOp::SampleClock { offset } => Ok(KernelTerm::sample_clock(*offset)),

        // A render never edits its tempo, so the bar never moves.
        IrOp::Bar { seconds } => Ok(KernelTerm::const_(*seconds)),

        IrOp::Mem { .. } => {
            // Single-wire `feedback` Mems are caught by the `mem_writers` wrap
            // above and never reach this arm. Landing here means a `Mem`
            // outside any `feedback` body — multi-binding `feedback { … }` has
            // no Faust mapping.
            Err(FaustEmitError::Unsupported {
                what: format!(
                    "Op::Mem(n{}) reached outside a `feedback` body; multi-binding \
                     `feedback {{…}}` has no Faust mapping",
                    id.0
                ),
            })
        }

        IrOp::Delay { samples } => {
            let in0 = get_input(id, graph, 0, "Delay")?;
            Ok(KernelTerm::delay(*samples, rec(in0)?))
        }

        IrOp::Stage { name } => {
            let mut incoming: Vec<_> = graph.edges.iter().filter(|e| e.to == id).collect();
            incoming.sort_by_key(|e| e.port);
            let args = incoming
                .iter()
                .map(|e| rec(e.from))
                .collect::<Result<Vec<_>, _>>()?;
            Ok(KernelTerm::stage(name.clone(), args))
        }

        IrOp::Add => reconstruct_binop(id, Prim::BinAdd, graph, mem_writers, fb_wire),
        IrOp::Sub => reconstruct_binop(id, Prim::BinSub, graph, mem_writers, fb_wire),
        IrOp::Mul => reconstruct_binop(id, Prim::BinMul, graph, mem_writers, fb_wire),
        IrOp::Div => reconstruct_binop(id, Prim::BinDiv, graph, mem_writers, fb_wire),
        IrOp::Gt => reconstruct_binop(id, Prim::Gt, graph, mem_writers, fb_wire),
        IrOp::Min => reconstruct_binop(id, Prim::Min, graph, mem_writers, fb_wire),
        IrOp::Max => reconstruct_binop(id, Prim::Max, graph, mem_writers, fb_wire),

        IrOp::Gain { factor } => {
            let in0 = get_input(id, graph, 0, "Gain")?;
            Ok(KernelTerm::prim(Prim::Gain(*factor), vec![rec(in0)?]))
        }

        IrOp::Sin => reconstruct_unary(id, Prim::Sin, graph, mem_writers, fb_wire),
        IrOp::Cos => reconstruct_unary(id, Prim::Cos, graph, mem_writers, fb_wire),
        IrOp::Tan => reconstruct_unary(id, Prim::Tan, graph, mem_writers, fb_wire),
        IrOp::Ln => reconstruct_unary(id, Prim::Ln, graph, mem_writers, fb_wire),
        IrOp::Sqrt => reconstruct_unary(id, Prim::Sqrt, graph, mem_writers, fb_wire),
        IrOp::Abs => reconstruct_unary(id, Prim::Abs, graph, mem_writers, fb_wire),
        IrOp::Floor => reconstruct_unary(id, Prim::Floor, graph, mem_writers, fb_wire),

        IrOp::Pick { .. } => Err(FaustEmitError::Unsupported { what: "Op::Pick, a list read by a signal".into() }),

        IrOp::Pow => {
            let base = get_input(id, graph, 0, "Pow.base")?;
            let exp = get_input(id, graph, 1, "Pow.exp")?;
            Ok(KernelTerm::prim(Prim::Pow, vec![rec(base)?, rec(exp)?]))
        }
    }
}

/// Reconstruct a binary primitive (`+ - * /`), each operand in port order.
fn reconstruct_binop(
    id: NodeId,
    prim: Prim,
    graph: &Graph,
    mem_writers: &std::collections::HashMap<NodeId, NodeId>,
    fb_wire: Option<NodeId>,
) -> Result<KernelTerm, FaustEmitError> {
    let in0 = get_input(id, graph, 0, "binop.lhs")?;
    let in1 = get_input(id, graph, 1, "binop.rhs")?;
    let lhs = reconstruct_node(in0, graph, mem_writers, fb_wire)?;
    let rhs = reconstruct_node(in1, graph, mem_writers, fb_wire)?;
    Ok(KernelTerm::prim(prim, vec![lhs, rhs]))
}

/// Get the NodeId wired to `to_id` at `port`, or error.
fn get_input(to_id: NodeId, graph: &Graph, port: u32, label: &str) -> Result<NodeId, FaustEmitError> {
    graph
        .edges
        .iter()
        .find(|e| e.to == to_id && e.port == port)
        .map(|e| e.from)
        .ok_or_else(|| FaustEmitError::Unsupported {
            what: format!("{label}: missing input at port {port} for node n{}", to_id.0),
        })
}

/// Reconstruct a unary primitive (transcendentals).
fn reconstruct_unary(
    id: NodeId,
    prim: Prim,
    graph: &Graph,
    mem_writers: &std::collections::HashMap<NodeId, NodeId>,
    fb_wire: Option<NodeId>,
) -> Result<KernelTerm, FaustEmitError> {
    let in0 = get_input(id, graph, 0, "unary")?;
    let inner = reconstruct_node(in0, graph, mem_writers, fb_wire)?;
    Ok(KernelTerm::prim(prim, vec![inner]))
}

// ─────────────────────────────────────────────────────────────────────────────
// Tests. One arm per supported Op variant, plus an Unsupported case.
// ─────────────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use fugue_compiler::compile;

    /// Compile fugue source and translate to Faust. `to_faust` runs entirely
    /// through the graph-IR reconstruction (`to_faust_from_patch`).
    fn faust_for(src: &str) -> String {
        let patch = compile(src).unwrap_or_else(|errs| {
            panic!("compile failed: {errs:?}");
        });
        to_faust(&patch).expect("to_faust should succeed")
    }

    #[test]
    fn const_only_process() {
        // 0-input patch — wrapped to take a dummy input that gets dropped,
        // so Faust can use INPUT_FILE mode and preserve float WAV format.
        let dsp = faust_for("process main { out = 0.5 }\nmain -> out");
        assert!(dsp.contains("0.5"), "got: {dsp}");
        assert!(dsp.contains("_, ("), "expected dummy-input wrap: {dsp}");
        assert!(dsp.contains(") : !, _"), "expected drop-input tail: {dsp}");
    }

    #[test]
    fn binary_arithmetic() {
        let dsp = faust_for("process main { out = 0.25 + 0.75 }\nmain -> out");
        assert!(dsp.contains("(0.25 + 0.75)"), "got: {dsp}");
        // Still wrapped (0-input patch).
        assert!(dsp.contains("_, ("), "got: {dsp}");
    }

    #[test]
    fn param_emits_hslider_and_reference() {
        let dsp = faust_for(
            "process main { hz = param.lin(50Hz, 2000Hz) 220Hz\n out = saw_naive(hz) }\nmain -> out",
        );
        assert!(dsp.contains("main_hz = hslider(\"main.hz\""), "got: {dsp}");
        // fugue's naive Saw maps to Faust's naive `os.lf_sawpos * 2 - 1`,
        // not `os.sawtooth` (which is PolyBLEP in modern Faust).
        assert!(dsp.contains("os.lf_sawpos(main_hz)"), "got: {dsp}");
    }

    #[test]
    fn saw_lpf_tanh_synth_translates() {
        let dsp = faust_for(
            "process main {\n\
             freq = param.lin(20Hz, 5000Hz) 440Hz\n\
             fc   = param.lin(20Hz, 20000Hz) 2000Hz\n\
             q    = param.lin(0.1, 10.0) 0.7\n\
             out  = saw_naive(freq) |> lpf(fc, q) |> tanh(2.0)\n}\n\
             main -> out",
        );
        assert!(dsp.contains("os.lf_sawpos(main_freq)"), "got: {dsp}");
        assert!(dsp.contains("fi.svf.lp(main_fc, main_q)"), "got: {dsp}");
        assert!(dsp.contains("ma.tanh"), "got: {dsp}");
    }

    #[test]
    fn a_noise_seed_above_i32_max_wraps_as_the_stage_does() {
        let dsp = faust_for("process main { out = noise(3000000000) }\nmain -> out");
        assert!(dsp.contains("no.noise_env(-1294967296).noise"), "got: {dsp}");
    }

    #[test]
    fn at_delay_translates_to_faust_postfix_at() {
        // @128(in) → input piped into Faust's `: @(128)`. The N must be
        // parenthesised; `@ 128` (with whitespace) is a Faust syntax error.
        let dsp = faust_for("process main(in: audio) { out = @128(in) }\nlive -> main -> out");
        assert!(
            dsp.contains(": @(128)"),
            "expected `: @(128)` in Faust output, got: {dsp}"
        );
    }

    #[test]
    fn noise_white_translates_to_faust_no_noise_env_with_seed() {
        let dsp = faust_for("process main { out = noise(42) }\nmain -> out");
        assert!(
            dsp.contains("no.noise_env(42).noise"),
            "expected no.noise_env(42).noise, got: {dsp}",
        );
    }

    #[test]
    fn onepole_lp_translates_to_faust_one_pole_form() {
        let dsp = faust_for(
            "process main(in: audio) { c = param.lin(0.0, 0.999) 0.5\n out = onepole_lp(in, c) }\nlive -> main -> out",
        );
        // Expect both the (1 - c) coefficient and the `~ *(c)` feedback shape.
        assert!(dsp.contains("1.0 - "), "missing (1-c) coefficient: {dsp}");
        assert!(dsp.contains("~ *("), "missing one-pole feedback: {dsp}");
    }

    #[test]
    fn delay_fb_translates_to_recursive_fdelay2() {
        let dsp = faust_for(
            "process main(in: audio) {\n\
             t = param.lin(0ms, 100ms) 5ms\n\
             c = param.lin(0.0, 0.95) 0.5\n\
             out = delay_fb(in, t, c)\n}\n\
             live -> main -> out",
        );
        // Feedback wire must come first in the forward block (Faust `~`
        // semantics): `(c · _ + audio) ~ de.fdelay2(N, t·SR)`.
        assert!(dsp.contains("~ de.fdelay2(65536"), "missing fdelay2 in feedback path: {dsp}");
        assert!(dsp.contains(") * _ + ("), "missing `c * _ + audio` ordering: {dsp}");
    }

    #[test]
    fn allpass_1_translates_to_lattice_with_mem_predelay() {
        let dsp = faust_for(
            "process main(in: audio) {\n\
             t = param.lin(0ms, 100ms) 1ms\n\
             c = param.lin(0.0, 0.9) 0.5\n\
             out = allpass_1(in, t, c)\n}\n\
             live -> main -> out",
        );
        // Should contain: `<:` to split audio, `(0.0 - c * _)` for the
        // negated audio term, `mem :` for the +1 structural delay on x, two
        // fdelay2 instances, and `~` for the feedback path.
        assert!(dsp.contains("<:"), "missing audio split: {dsp}");
        assert!(dsp.contains("0.0 - "), "missing -c·x term: {dsp}");
        assert!(dsp.contains(": mem :"), "missing mem pre-delay on x: {dsp}");
        assert!(dsp.contains("~ de.fdelay2(65536"), "missing feedback fdelay2: {dsp}");
        // mem : de.fdelay2 is the x path; ~ de.fdelay2 is the y path. Two total.
        let n_fdelay2 = dsp.matches("de.fdelay2(65536").count();
        assert_eq!(n_fdelay2, 2, "expected exactly 2 fdelay2 calls, got {n_fdelay2}: {dsp}");
    }

    #[test]
    fn delay_fractional_translates_to_fdelay2() {
        let dsp = faust_for("process main(in: audio) { out = delay(in, 5.3ms) }\nlive -> main -> out");
        assert!(dsp.contains("de.fdelay2(65536"), "missing fdelay2: {dsp}");
        assert!(dsp.contains("ma.SR"), "missing SR scaling: {dsp}");
    }

    #[test]
    fn unknown_stage_is_reported() {
        // A stage name that hasn't landed yet — exactly the shape any
        // future stage hits before its `emit_stage` arm is added here.
        let mut out = String::new();
        let err = emit_stage(
            "not_a_real_stage",
            &[KernelTerm::const_(0.5)],
            &mut out,
        )
        .unwrap_err();
        match err {
            FaustEmitError::Unsupported { what } => {
                assert!(what.contains("not_a_real_stage"), "got: {what}");
            }
            other => panic!("expected Unsupported, got {other:?}"),
        }
    }

    #[test]
    fn par_body_translates_to_faust_comma() {
        // Surface `,` ↦ Faust `,` verbatim. Two-output split of a single
        // input via different gain branches.
        let dsp = faust_for("process main(in: audio) -> (audio, audio) { out = (in * 2.0, in * 3.0) }\nlive -> main -> out");
        assert!(
            dsp.contains(", "),
            "expected `,` separator in Faust output, got: {dsp}"
        );
        assert!(dsp.contains("2.0"), "left branch missing: {dsp}");
        assert!(dsp.contains("3.0"), "right branch missing: {dsp}");
    }

    #[test]
    fn missing_process_is_reported() {
        // A patch with no outputs should return MissingProcess.
        use fugue_compiler::ir_graph::{Graph, ParamManifest, Patch};
        let ir = Patch::new(
            "test",
            Graph::default(),
            ParamManifest::default(),
        );
        assert_eq!(
            to_faust_from_patch(&ir).unwrap_err(),
            FaustEmitError::MissingProcess
        );
    }
}
