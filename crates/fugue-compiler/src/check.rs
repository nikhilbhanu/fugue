//! Type checker.
//!
//! Walks the surface AST (via the shared [`crate::plan`] analysis),
//! validates units / arities / wire kinds, and builds the IR-form parameter
//! manifest. Static errors carry source spans.
//!
//! Invariants enforced here:
//!
//! - A `param.<taper>(lo, hi) default` declaration's `lo` / `hi` / `default`
//!   literals must agree dimensionally.
//! - Stage arguments must match the callee's signature dimensionally —
//!   `lpf(x, attack, q)` errors with `expected Quantity<Hz>, found
//!   Quantity<s>` because `attack` is a Time.
//! - Pipeline `x |> f(args…)` checks as `f(x, args…)`; the target must be a
//!   stage call.
//! - Arithmetic (`+ - * /`) propagates units: `+ -` need equal types, `*`
//!   adds exponents, `/` subtracts.

use fugue_kernel::math;
use alloc::{string::{String, ToString}, vec::Vec};
use crate::Diagnostic;
use crate::ir::{StageSig, Ty};
use crate::matrices::Matrix;
use crate::names::{Table, shown};
use crate::plan::{ArrangementPlan, PlannedKind, PlannedParam, SendTarget, VoicePlan};
use crate::stdlib_sigs;
use crate::surface::{BinOp, Expr, Inline, ProcessStmt, Span, Taper, UnOp};
use crate::units::Monomial;
use fugue_module::{ParamKind as IrParamKind, ParamManifest, ParamSpec, Taper as IrTaper};
use alloc::collections::BTreeMap;
use core::cell::RefCell;

// ─────────────────────────────────────────────────────────────────────────────
// Errors / output
// ─────────────────────────────────────────────────────────────────────────────

#[derive(Debug, Clone)]
pub struct CheckOutput {
    /// Declared parameters, in manifest order (every voice's params, voice
    /// order) — the manifest the lowerer copies into each `Patch`.
    pub params: ParamManifest,
    /// Inferred bank width (lane count, ≥ 1) of every named binding, keyed
    /// voice name → (binding name → width) — the seam the lowerer's bank
    /// scalarization reads (docs/DESIGN.md §14 Checking). Width is a
    /// parallel attribute to `Ty`, not a `Ty` variant: a bank of Hz is a
    /// width-8 `Quantity<Hz>`. Sub-expression widths the lowerer recomputes
    /// via the same pointwise rule; only the named bindings are surfaced here.
    /// The common case (width 1) is stored explicitly. The lines of a function
    /// written in are under [`call_key`].
    pub widths: BTreeMap<String, BTreeMap<String, usize>>,
}

// ─────────────────────────────────────────────────────────────────────────────
// Public entry point
// ─────────────────────────────────────────────────────────────────────────────

pub fn check(plan: &ArrangementPlan) -> Result<CheckOutput, Vec<Diagnostic>> {
    let mut errors: Vec<Diagnostic> = Vec::new();
    let stdlib = stdlib_sigs::registry();

    let mut params_out: Vec<ParamSpec> = Vec::new();
    let mut widths: BTreeMap<String, BTreeMap<String, usize>> = BTreeMap::new();
    let calls = RefCell::default();
    let scope = Scope {
        values: clock_names(),
        levels: BTreeMap::new(),
        stdlib: &stdlib,
        matrices: &plan.matrices,
        tables: &plan.tables,
        functions: &plan.functions,
        calls: &calls,
        settling: false,
    };
    let mut faults: Vec<Vec<Diagnostic>> = Vec::new();
    let mut seen_voices: alloc::collections::BTreeSet<&str> = alloc::collections::BTreeSet::new();

    for voice in &plan.voices {
        let mut own = Vec::new();
        if seen_voices.insert(voice.name.as_str()) {
            check_voice(voice, scope.clone(), &mut params_out, &mut widths, &mut own);
        } else {
            own.push(Diagnostic::new(voice.span.clone(), format!(
                "process `{}` is defined twice; give each process its own name", voice.name
            )));
        }
        faults.push(own);
    }
    errors.extend(crate::plan::told_once(&plan.voices, faults));

    check_ports_fed(plan, &mut errors);

    // A score-line signal (`700Hz + motion*450Hz -> epiano.cut`) is its own
    // little graph: it sees the built-ins, `sr` and `bar`, nothing of any body. Its
    // unit is not held to the target's — the value lands in the param's SI
    // unit as written — but its names, arities and inner units are checked.
    for sm in &plan.signal_mods {
        let t = check_expr(&sm.source, &scope, &mut errors);
        if t.width != 1 {
            errors.push(Diagnostic::new(sm.source.span(), format!(
                "a signal routed to a param is one wide; this one is {} wide", t.width
            )));
        }
        let knob = plan.voices.iter().flat_map(|v| &v.params).find(|p| p.flat_name == sm.param);
        let in_db = knob.is_some_and(|p| {
            matches!(&p.kind, PlannedKind::Decl { default, .. }
                if literal(default).is_some_and(|(_, sx)| sx == Some(crate::token::UnitSuffix::Db)))
        });
        if !in_db {
            refuse_level(&sm.source, &t.ty, &scope, &mut errors);
        }
    }

    widths.append(&mut calls.take().widths);
    // A fault in a function is one fault, however many calls there are.
    let mut told: Vec<Diagnostic> = Vec::new();
    for e in errors {
        if !told.contains(&e) {
            told.push(e);
        }
    }
    let errors = told;
    if errors.is_empty() {
        Ok(CheckOutput {
            params: ParamManifest { params: params_out },
            widths,
        })
    } else {
        Err(errors)
    }
}

/// The clock's names, in a body and in a score line's signal.
fn clock_names() -> BTreeMap<String, Typed> {
    BTreeMap::from([
        ("sr".to_string(), Typed::scalar(Ty::FREQ)),
        (crate::plan::BAR.to_string(), Typed::scalar(Ty::TIME)),
    ])
}

/// Every audio port of a voice that is heard is fed by a route: an unfed port
/// reads silence, and a body that divides by it renders NaN. `live -> v.port`
/// feeds it from the host's input.
fn check_ports_fed(plan: &ArrangementPlan, errors: &mut Vec<Diagnostic>) {
    let heard = plan.heard();
    let originals: alloc::collections::BTreeSet<&String> = plan.voices.iter().flat_map(|v| &v.copies).collect();
    for v in &plan.voices {
        for (k, port) in v.audio_inputs.iter().enumerate().filter(|_| heard.contains(v.name.as_str())) {
            let fed = plan.sends.iter().any(|s| match &s.target {
                SendTarget::Input { voice, port: p } if *voice == v.name => {
                    p.as_deref().map_or(k == 0, |p| p == port)
                }
                _ => false,
            });
            if let (false, Some(item)) = (fed, &v.item) {
                let to = if k == 0 { v.name.clone() } else { format!("{}.{port}", v.name) };
                errors.push(Diagnostic::new(v.span.clone(), format!(
                    "`{0}` is `{item}`, which plays what is routed into it, and nothing is: write \
                     `live -> {to}` for the microphone or guitar, or `process -> {to}`",
                    v.name
                )));
            } else if !fed {
                errors.push(Diagnostic::new(v.span.clone(), format!(
                    "process `{0}` is played, but nothing routes into its audio port \
                     `{port}`, so the port reads silence: route into the port \
                     (`source -> {0}.{port}`, or `live -> {0}.{port}` for the microphone \
                     or guitar), or remove the port",
                    v.name
                )));
            }
        }
        // An item with no part to play is a forgotten line, or what others are made from.
        let Some(item) = v.item.as_ref().filter(|_| !originals.contains(&v.name)) else { continue };
        // A pattern into `vel` says how hard, and strikes nothing.
        let ports = v.params.iter().filter(|p| !matches!(p.kind, PlannedKind::Decl { .. } | PlannedKind::Vel));
        let played = plan.drives.iter().any(|d| d.voice == v.name)
            || ports.clone().any(|p| {
                plan.modulations.iter().any(|m| m.param == p.flat_name)
                    || plan.signal_mods.iter().any(|m| m.param == p.flat_name)
            });
        if ports.clone().next().is_some() && !played {
            let notes = ports.clone().any(|p| matches!(p.kind, PlannedKind::Note));
            let (part, keys) = if notes {
                ("c3 ~ e3 g3", format!(" (or `\"~\" -> {}` to play it from a keyboard alone)", v.name))
            } else {
                ("1 ~ ~ ~", String::new())
            };
            errors.push(Diagnostic::new(v.span.clone(), format!(
                "`{0}` is `{item}`, and no pattern plays it: write `\"{part}\" -> {0}`{keys}",
                v.name
            )));
        }
    }
}

fn check_voice(
    voice: &VoicePlan,
    mut scope: Scope,
    params_out: &mut Vec<ParamSpec>,
    widths_out: &mut BTreeMap<String, BTreeMap<String, usize>>,
    errors: &mut Vec<Diagnostic>,
) {
    // Param manifest + the body-local types they contribute to scope. Params
    // are one wide; an audio input is as wide as its port.
    for (input, &width) in voice.audio_inputs.iter().zip(&voice.input_widths) {
        scope.values.insert(input.clone(), Typed::bank(Ty::REAL, width));
    }
    for p in &voice.params {
        let ty = check_param(p, params_out, errors);
        scope.values.insert(p.local_name.clone(), Typed::scalar(ty));
        scope.levels.insert(p.local_name.clone(), named_level(&p.local_name, None));
    }
    refuse_rebinding(voice, errors);
    check_body(&voice.body, &mut scope, errors);
    match scope.values.get("out") {
        Some(out) => {
            if let Some((value, span)) = out_line(voice) {
                // Hardware `out` is stereo: a wider bank must be collapsed
                // (docs/DESIGN.md §14).
                if out.rows > 0 {
                    errors.push(nested(value.span()));
                } else if out.width > 2 {
                    errors.push(Diagnostic::new(span.clone(), "collapse with mix(M) — hardware out is stereo"));
                }
                refuse_level(value, &out.ty, &scope, errors);
            }
            check_outlet(voice, out, errors)
        }
        None => errors.push(Diagnostic::new(voice.span.clone(), format!(
            "process `{}` has no `out = …` line, so it makes no sound; end its body with one",
            voice.name
        ))),
    }
    // Surface every named binding's width for the lowerer.
    let per_voice: BTreeMap<String, usize> =
        scope.values.iter().map(|(n, t)| (n.clone(), t.width)).collect();
    widths_out.insert(voice.name.clone(), per_voice);
}

/// The value of a process's `out = …`, and where the line stands.
fn out_line(voice: &VoicePlan) -> Option<(&Expr, &Span)> {
    voice.body.iter().find_map(|s| match s {
        ProcessStmt::Bind { name, value, span } if name == "out" => Some((value, span)),
        _ => None,
    })
}

/// The declared output width against the inferred one (docs/DESIGN.md §17).
/// An unannotated process is never checked.
fn check_outlet(plan: &VoicePlan, out: &Typed, errors: &mut Vec<Diagnostic>) {
    let spell = |w: usize| match w {
        1 => "audio".to_string(),
        w => format!("({})", vec!["audio"; w].join(", ")),
    };
    let width = out.width;
    let Some(declared) = plan.outlet.filter(|&d| d != width) else { return };
    let span = out_line(plan).map_or(&plan.span, |(_, span)| span).clone();
    errors.push(Diagnostic::new(span, format!(
        "process `{}` is declared `-> {}` but its `out` is {width} wide (`{}`)",
        plan.name,
        spell(declared),
        spell(width)
    )));
}

/// Body statements, in order. Each `Bind` extends the scope.
fn check_body(body: &[ProcessStmt], scope: &mut Scope, errors: &mut Vec<Diagnostic>) {
    for stmt in body {
        match stmt {
            ProcessStmt::Bind { name, value, .. } => {
                let t = check_any(value, scope, errors);
                scope.bind(name, value, t);
            }
            ProcessStmt::Feedback { name, value, .. } => {
                // Single-wire feedback: same width fixpoint, one binding
                // (docs/DESIGN.md §14 Feedback banks).
                let ts = resolve_feedback(&[(name.as_str(), value, false)], scope, errors);
                scope.bind(name, value, ts[0]);
            }
            ProcessStmt::FeedbackBlock { bindings, .. } => {
                let bs: Vec<(&str, &Expr, bool)> =
                    bindings.iter().map(|b| (b.name.as_str(), &b.value, b.local)).collect();
                let ts = resolve_feedback(&bs, scope, errors);
                for (b, t) in bindings.iter().zip(ts) {
                    scope.bind(&b.name, &b.value, t);
                }
            }
            // ParamDecls never reach the desugared body — `plan` lifts them.
            ProcessStmt::ParamDecl { .. } => {}
        }
    }
}

/// A name is bound once per process: its ports, its params and its body
/// bindings share one namespace. `lower` lowers `out` after every other
/// binding while this pass reads the body in order, so a rebinding would
/// let the two disagree about what `out` reads; a binding that reuses a
/// param's name would leave the knob moving nothing; a second param of one
/// name would leave one of the two knobs dead.
fn refuse_rebinding(voice: &VoicePlan, errors: &mut Vec<Diagnostic>) {
    #[derive(PartialEq)]
    enum Kind {
        Port,
        Param,
        Binding,
    }
    let params = voice.params.iter().map(|p| match p.kind {
        PlannedKind::Decl { .. } => (&p.local_name, &p.span, Kind::Param),
        _ => (&p.local_name, &voice.span, Kind::Port),
    });
    let mut names: Vec<(&String, &Span, Kind)> = params
        .chain(voice.audio_inputs.iter().map(|n| (n, &voice.span, Kind::Port)))
        .chain(voice.body.iter().flat_map(ProcessStmt::binds).map(|(name, span)| (name, span, Kind::Binding)))
        .collect();
    // Source order: ports first (they sit in the header), then the body.
    names.sort_by_key(|(_, span, kind)| (*kind != Kind::Port, span.start));
    let mut seen: BTreeMap<&String, Kind> = BTreeMap::new();
    for (name, span, kind) in names {
        let first = match seen.get(name) {
            None => {
                seen.insert(name, kind);
                continue;
            }
            Some(first) => first,
        };
        let message = match first {
            // Two ports of one name are a header fault; point at the header.
            Kind::Port if kind == Kind::Port => format!("process `{}` has two ports named `{name}`", voice.name),
            Kind::Port => format!("`{name}` is a port of this process; a name is bound once, so give this one its own name"),
            Kind::Param if kind == Kind::Param => format!("param `{name}` is declared twice in this process; keep one"),
            Kind::Param => format!("`{name}` is a param of this process; a name is bound once, so give this one its own name"),
            Kind::Binding => crate::names::bound_twice(name),
        };
        errors.push(Diagnostic::new(span.clone(), message));
    }
}

/// Type-check one planned parameter and append its IR-form `ParamSpec`.
/// Returns the body-local type the param contributes to scope.
fn check_param(
    p: &PlannedParam,
    params_out: &mut Vec<ParamSpec>,
    errors: &mut Vec<Diagnostic>,
) -> Ty {
    let mut spec = ParamSpec {
        name: p.flat_name.clone(),
        kind: IrParamKind::Bool,
        default: 0.0,
        range: None,
        smooth_seconds: None,
        taper: IrTaper::default(),
    };
    let ty = match &p.kind {
        // The two Bool event ports. To the engine they differ only in how the
        // scheduler drives them — `gate` a held level over the note's extent,
        // `trig` a one-frame impulse at each onset; the body sees two types,
        // so a stage that reads one refuses the other.
        PlannedKind::Gate => Ty::Gate,
        PlannedKind::Trig => Ty::Trig,
        PlannedKind::Note => {
            // A `note` event port: an unranged Hz value the bare-target drive
            // sample-and-holds from the pattern's event value (docs/DESIGN.md
            // §3.1). Dimensioned `Hz` so the body can feed it to an oscillator's
            // frequency port (`saw(note)`) without a unit error. `range: None`
            // so any pitch passes the setter's validation; `smooth_seconds:
            // None` so the held value lands immediately (de-zipper with a body
            // `|> smooth(t)` if a glide is wanted).
            spec.kind = IrParamKind::Quantity { unit: Monomial::HZ.to_string() };
            spec.default = 220.0;
            Ty::FREQ
        }
        PlannedKind::Vel => {
            spec.kind = IrParamKind::Real;
            spec.default = 1.0;
            spec.range = Some((0.0, 1.0));
            Ty::REAL
        }
        PlannedKind::Decl { taper, lo, hi, default, smooth } => {
            let lo_lit = expect_literal(lo, "param lo", errors);
            let hi_lit = expect_literal(hi, "param hi", errors);
            let default = expect_literal(default, "param default", errors);
            let ty = default.map_or(Ty::REAL, |(_, sx)| literal_ty(sx));

            // `lo` / `hi` must agree dimensionally with `default`.
            for (lit, label, e) in [(lo_lit, "lo", lo), (hi_lit, "hi", hi)] {
                if let Some((_, sx)) = lit {
                    let lit_ty = literal_ty(sx);
                    if lit_ty != ty {
                        errors.push(Diagnostic::new(e.span(), format!(
                            "param `{}`: {label} is {lit_ty}, default is {ty}",
                            p.flat_name
                        )));
                    }
                }
            }
            let value = |(v, sx)| si(v, sx);
            spec.range = lo_lit.map(value).zip(hi_lit.map(value));
            if let (Some((lo, hi)), Some(default)) = (spec.range, default.map(value)) {
                check_param_range(p, *taper, lo, hi, default, errors);
            }
            spec.default = default.map_or(0.0, value);
            spec.kind = match ty {
                Ty::Quantity(m) if m.is_dimless() => IrParamKind::Real,
                Ty::Quantity(m) => IrParamKind::Quantity { unit: format!("{m}") },
                Ty::Gate | Ty::Trig => IrParamKind::Bool,
            };
            spec.smooth_seconds = smooth.as_ref().and_then(|s| {
                let (v, sx) = expect_literal(s, "smooth(time)", errors)?;
                if v < 0.0 {
                    errors.push(Diagnostic::new(
                        s.span(),
                        "smooth(time) — the time cannot be negative; `smooth(0s)` follows the knob at once",
                    ));
                }
                match sx {
                    Some(crate::token::UnitSuffix::S) => Some(v),
                    Some(crate::token::UnitSuffix::Ms) => Some(v * 0.001),
                    Some(crate::token::UnitSuffix::Us) => Some(v * 0.000_001),
                    _ => {
                        errors.push(Diagnostic::new(s.span(), "smooth(time) — time must have unit s, ms, or us"));
                        Some(v)
                    }
                }
            });
            spec.taper = match taper {
                Taper::Lin => IrTaper::Linear,
                Taper::Step => IrTaper::Step,
                Taper::Log => IrTaper::Log,
            };
            ty
        }
    };
    params_out.push(spec);
    ty
}

pub(crate) fn stands_on_whole(knob: &str) -> String {
    format!("`{knob}` is a `param.step` knob, which stands on whole numbers")
}

/// A param's range and default, in SI units: `lo < hi`, the default inside
/// the range (a host clamps a knob to its range, so a default outside it is
/// not the value the patch starts at), and a `log` taper above zero
/// (its curve is a ratio of the ends, undefined at or below zero). A `step`
/// knob's three are whole.
fn check_param_range(p: &PlannedParam, taper: Taper, lo: f64, hi: f64, default: f64, errors: &mut Vec<Diagnostic>) {
    let name = &p.local_name;
    let message = if lo >= hi {
        format!("param `{name}`: the range must run from low to high (lo < hi)")
    } else if taper == Taper::Log && lo <= 0.0 {
        format!("param `{name}`: a `param.log` range must stay above zero (use `param.lin` to reach 0)")
    } else if !(lo..=hi).contains(&default) {
        format!("param `{name}`: the default lies outside its range")
    } else if taper == Taper::Step && [lo, hi, default].iter().any(|v| v % 1.0 != 0.0) {
        format!("{}: write its range and default so (`param.step(0, 3) 1`)", stands_on_whole(name))
    } else {
        return;
    };
    errors.push(Diagnostic::new(p.span.clone(), message));
}

// ─────────────────────────────────────────────────────────────────────────────
// Expression checking
// ─────────────────────────────────────────────────────────────────────────────

/// A checked expression's element [`Ty`] paired with its bank **width** — the
/// lane count (≥ 1). Width is a parallel attribute to `Ty`, NOT a `Ty` variant
/// (docs/DESIGN.md §14): a bank of Hz is a width-8 `Quantity<Hz>`, mono is
/// width 1, stereo is width 2.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Typed {
    ty: Ty,
    width: usize,
    /// How many lists it holds, each `width` lanes wide; 0 for a list of signals.
    rows: usize,
}

impl Typed {
    /// A width-1 value of the given type (the common, non-bank case).
    fn scalar(ty: Ty) -> Self {
        Self::bank(ty, 1)
    }
    fn bank(ty: Ty, width: usize) -> Self {
        Self { ty, width, rows: 0 }
    }
    /// Its place in a [`call_key`].
    fn shape(&self) -> usize {
        shape(self.rows, self.width)
    }
    /// A width-1 `Real` — the recovery value on an error path.
    fn real() -> Self {
        Self::scalar(Ty::REAL)
    }
}

#[derive(Clone)]
struct Scope<'a> {
    /// Body-local names → (type, width). Seeded with params + audio inputs.
    values: BTreeMap<String, Typed>,
    /// What stands behind each name bound to a value in dB ([`level_in`]).
    levels: BTreeMap<String, Level>,
    stdlib: &'a BTreeMap<String, StageSig>,
    matrices: &'a BTreeMap<String, Matrix>,
    tables: &'a BTreeMap<String, Table>,
    functions: &'a [String],
    calls: &'a RefCell<Calls>,
    /// In a round of [`resolve_feedback`], where a plain number may be a wire
    /// whose unit is not known yet: what is read with one has the unit.
    settling: bool,
}

/// The calls of functions checked so far.
#[derive(Default)]
struct Calls {
    /// By number: the arguments, and what came of them. A call in a loop is
    /// checked again for each width the loop tries, and a loop in it tries its
    /// own each time, so without this the work doubles with each level.
    checked: BTreeMap<usize, Vec<Checked>>,
    /// The widths of the lines in each, by [`call_key`].
    widths: BTreeMap<String, BTreeMap<String, usize>>,
}

#[derive(Clone)]
struct Checked {
    args: Vec<Typed>,
    out: Typed,
    errors: Vec<Diagnostic>,
}

/// `rows` lists of `width` lanes each, or with none a list of `width`, as one number.
pub(crate) fn shape(rows: usize, width: usize) -> usize {
    rows * (crate::limits::LANES * crate::limits::LANES) + width
}

/// The key in [`CheckOutput::widths`] of call number `id` with arguments of these [`shape`]s.
pub(crate) fn call_key(id: usize, shapes: impl Iterator<Item = usize>) -> String {
    shapes.fold(format!("#{id}"), |key, w| format!("{key},{w}"))
}

impl Scope<'_> {
    /// Bind `name` to `value`, of the type `t`.
    fn bind(&mut self, name: &str, value: &Expr, t: Typed) {
        if t.ty.in_db() {
            let level = level_in(value, self).unwrap_or_else(|| named_level(name, Some(value.span())));
            self.levels.insert(name.into(), level);
        }
        self.values.insert(name.into(), t);
    }

    fn lookup_fn(&self, name: &str) -> Option<StageSig> {
        self.stdlib.get(name).cloned()
    }
}

/// `expr` where signals are wanted.
fn check_expr(expr: &Expr, scope: &Scope, errors: &mut Vec<Diagnostic>) -> Typed {
    let t = check_any(expr, scope, errors);
    if t.rows > 0 {
        errors.push(nested(expr.span()));
    }
    Typed { rows: 0, ..t }
}

fn nested(span: Span) -> Diagnostic {
    Diagnostic::new(span, "a list of lists can only be picked from (`xs[i]`) or added up (`sum(xs)`)")
}

/// `expr` where a list of lists may stand too.
fn check_any(
    expr: &Expr,
    scope: &Scope,
    errors: &mut Vec<Diagnostic>,
) -> Typed {
    match expr {
        Expr::Number { suffix, .. } => {
            Typed::scalar(suffix.map(|s| literal_ty(Some(s))).unwrap_or(Ty::REAL))
        }

        Expr::Str { span, .. } => {
            errors.push(Diagnostic::new(
                span.clone(),
                "string literals are not signal expressions — quoted strings belong in the score (patterns, and the arguments of `scale` and `n`)",
            ));
            Typed::real()
        }

        Expr::Path { segments, span } => {
            let name = segments.join(".");
            match scope.values.get(&name) {
                Some(t) => *t,
                None => {
                    let message = if scope.matrices.contains_key(&name) {
                        format!("`{}` is a matrix: it stands in `mix(…)`, or gives a row as a list, `M[k]`", shown(&name))
                    } else if let Some(table) = scope.tables.get(&name) {
                        format!("a list of {} numbers is a table, which can only be picked from: `xs[i]`", table.values.len())
                    } else if scope.lookup_fn(&name).is_some() {
                        format!("`{name}` is a stage: call it with its arguments (`{name}(…)`)")
                    } else if name == crate::plan::LIVE {
                        "`live` goes into a process's audio port (`live -> fx`), so an expression reads it \
                         through the port (`process fx(in: audio) { out = in }`)"
                            .into()
                    } else {
                        match did_you_mean(&name, scope.values.keys().map(String::as_str)) {
                            Some(hint) => format!("unknown identifier `{name}`; did you mean {hint}?"),
                            None => format!("unknown identifier `{name}`"),
                        }
                    };
                    errors.push(Diagnostic::new(span.clone(), message));
                    Typed::real()
                }
            }
        }

        Expr::Call { callee, args, span } => {
            let name = callee_name(callee, errors);
            let all: Vec<&Expr> = args.iter().collect();
            check_call(&name, callee.span(), &all, span.clone(), false, scope, errors)
        }

        Expr::Pipeline { lhs, rhs, .. } => {
            let Expr::Call { callee, args, span } = rhs.as_ref() else {
                let message = match leading_call(rhs) {
                    Some((stage, op)) => format!(
                        "pipeline target must be a stage call; `|>` binds loosest, so `{op}` takes \
                         `{stage}(…)` first: write `(x |> {stage}(…)) {op} …`"
                    ),
                    None => "pipeline target must be a stage call (e.g. `x |> f(...)`)".into(),
                };
                errors.push(Diagnostic::new(rhs.span(), message));
                return Typed::real();
            };
            let name = callee_name(callee, errors);
            // `x |> f(a, b)` threads the LHS in as the first argument.
            let mut all: Vec<&Expr> = Vec::with_capacity(args.len() + 1);
            all.push(lhs.as_ref());
            all.extend(args.iter());
            check_call(&name, callee.span(), &all, span.clone(), true, scope, errors)
        }

        Expr::Binary { op, lhs, rhs, span } => {
            let lt = check_expr(lhs, scope, errors);
            let rt = check_expr(rhs, scope, errors);
            let (l, r) = (lt.ty.number(), rt.ty.number());
            let pointwise = !matches!(op, BinOp::Mul | BinOp::Div);
            let ty = if pointwise && refuse_mixed_level((lhs, &l), (rhs, &r), scope, errors) {
                match l {
                    _ if op.compares() || !scope.settling => Ty::REAL,
                    Ty::REAL => r,
                    _ => l,
                }
            } else {
                check_binary(*op, &l, &r, span.clone(), errors)
            };
            // Pointwise lift with 1-broadcast (docs/DESIGN.md §14).
            let width = lift_width(&[lt.width, rt.width], span.clone(), errors);
            Typed::bank(ty, width)
        }

        Expr::Unary { op: UnOp::Neg, expr, .. } => {
            let t = check_expr(expr, scope, errors);
            Typed { ty: t.ty.number(), ..t }
        }

        Expr::Vector { items, .. } => {
            // Bank construction (docs/DESIGN.md §14 Widths): N ≥ 2 lanes travelling
            // together under one name. Items unify to a common element `Ty`. Mono
            // ones are its lanes (`out = (l, r)` falls out as width 2); wider ones,
            // all of one width, make a list of lists. One alone is the first of a
            // `sum`, which adds banks as well.
            if let [one] = &items[..] {
                return check_any(one, scope, errors);
            }
            let mut common: Option<(&Expr, Ty)> = None;
            let mut width = None;
            for item in items {
                let mut t = check_expr(item, scope, errors);
                let first = *width.get_or_insert(t.width);
                if first != t.width && !scope.settling {
                    let message = format!(
                        "the items of a list are all of one width: the first is {first} wide and this one {} (`fan(x, {})` widens a mono one)",
                        t.width,
                        first.max(t.width)
                    );
                    errors.push(Diagnostic::new(item.span(), message));
                }
                width = Some(first.max(t.width));
                // Two of one wire are still that wire; with anything else, numbers.
                if let Some((_, c)) = common.as_mut().filter(|(_, c)| *c != t.ty) {
                    (*c, t.ty) = (c.number(), t.ty.number());
                }
                match common {
                    None => common = Some((item, t.ty)),
                    Some((_, Ty::REAL)) if scope.settling => common = Some((item, t.ty)),
                    Some((first, c)) if refuse_mixed_level((first, &c), (item, &t.ty), scope, errors) => {}
                    Some((_, c)) => unify(&t.ty, &c, item, scope, errors),
                }
            }
            let ty = common.map_or(Ty::REAL, |(_, ty)| ty);
            match width {
                Some(width @ 2..) => Typed { ty, width, rows: items.len() },
                _ => Typed::bank(ty, items.len().max(1)),
            }
        }

        Expr::ListLit { items, span } => check_list_lit(items, span, errors),

        Expr::Index { base, index, span } => {
            // Item `k` of a list, a constant or a signal (docs/DESIGN.md §14): a
            // lane, a number of a table, a row of a matrix or a list in a list.
            let name = base.as_single_ident().filter(|name| !scope.values.contains_key(*name)).unwrap_or_default();
            let list = if let Some(table) = scope.tables.get(name) {
                Typed::bank(Ty::Quantity(table.unit), table.values.len())
            } else if let Some(mat) = scope.matrices.get(name) {
                Typed { ty: Ty::REAL, width: mat.cols() as usize, rows: mat.rows() as usize }
            } else {
                check_any(base, scope, errors)
            };
            let (items, width) = if list.rows > 0 { (list.rows, list.width) } else { (list.width, 1) };
            if let Some((k, suffix)) = literal(index) {
                if suffix.is_some() || k % 1.0 != 0.0 || k < 0.0 || k >= items as f64 {
                    let message = match items {
                        1 => "a constant index into one signal is 0".into(),
                        _ => format!("a constant index into a list of {items} is a whole number from 0 to {}; a signal wraps", items - 1),
                    };
                    errors.push(Diagnostic::new(index.span(), message));
                }
                return Typed::bank(list.ty, width);
            }
            let at = check_expr(index, scope, errors);
            if at.ty.number() != Ty::REAL {
                let message = format!("an index counts items, so it is a plain number, and this is {}", at.ty);
                errors.push(Diagnostic::new(index.span(), message));
            }
            Typed::bank(list.ty.number(), lift_width(&[width, at.width], span.clone(), errors))
        }

        Expr::AtDelay { count, input, .. } => {
            let most = crate::limits::AT_DELAY_SAMPLES;
            if !matches!(literal(count), Some((n, None)) if n % 1.0 == 0.0 && (0.0..=most as f64).contains(&n)) {
                errors.push(Diagnostic::new(count.span(), format!(
                    "`@n(x)` is `x`, `n` samples ago: `n` is a whole constant from 0 to {most} with no unit \
                     (for a delay in time use `delay(x, 10ms)`)"
                )));
            }
            check_expr(input, scope, errors)
        }

        Expr::Inline(call) => {
            let types: Vec<Typed> = call.args.iter().map(|(_, a)| check_any(a, scope, errors)).collect();
            let known = scope.calls.borrow().checked.get(&call.id).and_then(|c| c.iter().find(|c| c.args == types).cloned());
            let known = known.unwrap_or_else(|| check_inline(call, types, scope));
            errors.extend(known.errors);
            known.out
        }
    }
}

/// The body of a function where it is called with arguments of these `types`: it
/// sees them, and nothing else of the caller's.
fn check_inline(call: &Inline, types: Vec<Typed>, scope: &Scope) -> Checked {
    let mut inner = Scope { values: clock_names(), levels: BTreeMap::new(), ..*scope };
    for ((name, arg), t) in call.args.iter().zip(&types) {
        if t.ty.in_db() {
            let level = level_in(arg, scope).unwrap_or_else(|| named_level(name, Some(arg.span())));
            inner.levels.insert(name.clone(), level);
        }
        inner.values.insert(name.clone(), *t);
    }
    let mut errors = Vec::new();
    check_body(&call.body, &mut inner, &mut errors);
    if call.shipped {
        // What follows from the first is of lines that nobody is looking at.
        errors.truncate(1);
        errors.iter_mut().for_each(|e| e.message.insert_str(0, &format!("in `{}`: ", call.name)));
    }
    let out = inner.values.get("out").copied().unwrap_or_else(Typed::real);
    let checked = Checked { args: types, out, errors };
    let mut calls = scope.calls.borrow_mut();
    let widths = inner.values.into_iter().map(|(n, t)| (n, t.width)).collect();
    calls.widths.insert(call_key(call.id, checked.args.iter().map(Typed::shape)), widths);
    calls.checked.entry(call.id).or_default().push(checked.clone());
    checked
}

/// A `[c1, …, cN]` const vector literal used as a signal operand (docs/DESIGN.md
/// §14): elements must be plain number literals (optional unary minus),
/// with unit suffixes homogeneous within one literal. `Ty` is the element
/// quantity; width is the element count.
fn check_list_lit(items: &[Expr], span: &Span, errors: &mut Vec<Diagnostic>) -> Typed {
    let mut suffixes: Vec<Option<crate::token::UnitSuffix>> = Vec::with_capacity(items.len());
    for e in items {
        match literal(e) {
            Some((_, suffix)) => suffixes.push(suffix),
            None => errors.push(Diagnostic::new(e.span(), "vector literal `[…]` elements must be plain number literals")),
        }
    }
    let width = items.len().max(1);
    let Some(&first) = suffixes.first().filter(|_| suffixes.len() == items.len()) else {
        return Typed::bank(Ty::REAL, width);
    };
    if suffixes.iter().any(|&s| s != first) {
        errors.push(Diagnostic::new(
            span.clone(),
            "vector literal `[…]` mixes units — all elements must share one unit (all ms, all Hz, or all plain)",
        ));
    }
    Typed::bank(literal_ty(first), width)
}

/// Common-width fold with 1-broadcast (docs/DESIGN.md §14). W = max
/// of the operand widths; width-1 operands broadcast; two different widths > 1
/// are a span-carrying error (the widest is used for recovery).
fn lift_width(widths: &[usize], span: Span, errors: &mut Vec<Diagnostic>) -> usize {
    let mut w = 1usize;
    for &x in widths {
        if x > 1 {
            if w > 1 && w != x {
                errors.push(Diagnostic::new(span.clone(), format!(
                    "width mismatch: {w}-wide × {x}-wide (widths must match, or one side must be width 1)"
                )));
            }
            w = w.max(x);
        }
    }
    w
}

/// Dispatch a call / pipeline target: the cross-lane special forms (`fan`,
/// `mix(M)`, `sum`) first, then an ordinary stage lifted pointwise. `all_args`
/// is the full argument list with any piped LHS already prepended.
fn check_call(
    name: &str,
    callee_span: Span,
    all_args: &[&Expr],
    call_span: Span,
    pipeline: bool,
    scope: &Scope,
    errors: &mut Vec<Diagnostic>,
) -> Typed {
    match name {
        "fan" => check_fan(all_args, call_span, scope, errors),
        "sum" => check_sum(all_args, call_span, scope, errors),
        "mix" => check_mix_matrix(all_args, call_span, scope, errors),
        _ => check_stage_app(name, callee_span, all_args, call_span, pipeline, scope, errors),
    }
}

/// An ordinary stdlib stage applied pointwise over lanes (docs/DESIGN.md
/// §14). All args unify to a common width W; the result carries W
/// (or width 2 for the `pan` / `binaural` stereo stages).
fn check_stage_app(
    name: &str,
    callee_span: Span,
    all_args: &[&Expr],
    call_span: Span,
    pipeline: bool,
    scope: &Scope,
    errors: &mut Vec<Diagnostic>,
) -> Typed {
    let sig = match scope.lookup_fn(name) {
        Some(s) => s,
        None => {
            let message = match name {
                // A whole param line is lifted out by `plan`; one left here
                // sits inside an expression.
                _ if name.starts_with("param.") => {
                    "a param is declared on a line of its own: `name = param.lin(lo, hi) default`".into()
                }
                // `plan` expands every well-formed `par`; one left is malformed.
                "par" => format!(
                    "`par(i, N, body)` takes a plain name for `i` and a whole number from 1 to {} \
                     for `N`, or to {} if the copies are constants",
                    crate::limits::LANES,
                    crate::limits::TABLE
                ),
                _ => unknown_function(name, scope),
            };
            errors.push(Diagnostic::new(callee_span, message));
            // Still walk the args so nested errors surface.
            for a in all_args {
                check_expr(a, scope, errors);
            }
            return Typed::real();
        }
    };
    if pipeline && sig.args.is_empty() {
        errors.push(Diagnostic::new(call_span, format!("cannot pipeline into `{name}`: it takes no arguments")));
        return Typed::scalar(sig.result);
    }
    // A seed (`noise(7)`) is read once, when the engine is built, from a constant.
    for (_, arg) in all_args.iter().enumerate().filter(|(i, _)| stdlib_sigs::is_seed(name, *i)) {
        if !matches!(literal(arg), Some((v, None)) if v % 1.0 == 0.0 && (0.0..=f64::from(u32::MAX)).contains(&v)) {
            errors.push(Diagnostic::new(arg.span(), format!(
                "the seed of `{name}` is a whole constant from 0 (`{name}(7)`), fixed when the patch is built"
            )));
        }
    }
    // Check each arg once; unify its element `Ty`, collect its width.
    let mut widths: Vec<usize> = Vec::with_capacity(all_args.len());
    let args: Vec<Typed> = all_args.iter().map(|arg| check_expr(arg, scope, errors)).collect();
    let types: Vec<Ty> = args.iter().map(|t| t.ty).collect();
    let event = |ty: Option<&Ty>| matches!(ty, Some(Ty::Gate | Ty::Trig));
    let mut misfits = Vec::new();
    let mut in_order = true;
    // The first of the arguments that carry the result's unit sets it.
    let carry = crate::stdlib_sigs::unit_args(name);
    let mut unit = None;
    for (i, (arg, t)) in all_args.iter().zip(&args).enumerate() {
        if let Some((arg_name, expected)) = sig.args.get(i).filter(|_| in_order) {
            let carried = (i < carry).then(|| *unit.get_or_insert(t.ty.number()));
            let expected = carried.as_ref().unwrap_or(expected);
            // An event wire ahead of its slot shifts every argument after it:
            // one message for them all. As a number it may stand where one does,
            // if the slot has a wire of its own.
            if let (Ty::Quantity(_), Ty::Gate | Ty::Trig, Some((wire, Ty::Gate | Ty::Trig))) =
                (expected, t.ty, sig.args.last())
                && !(*expected == Ty::REAL && event(types.last()))
            {
                let message = format!("`{wire}` goes last: write `{}`", sig.call(name, pipeline));
                misfits.push(Diagnostic::new(arg.span(), message));
                in_order = false;
                continue;
            }
            let wrong_wire = match (expected, t.ty) {
                (Ty::Gate, Ty::Trig) => Some("reads a held level: pass `gate`, not `trig`"),
                (Ty::Trig, Ty::Gate) => Some("fires on an impulse: pass `trig`, not `gate`"),
                _ => None,
            };
            let seen = misfits.len();
            match wrong_wire {
                Some(why) => misfits.push(Diagnostic::new(arg.span(), format!("`{name}` {why}"))),
                None => unify(&t.ty, expected, arg, scope, &mut misfits),
            }
            if wrong_wire.is_none() {
                for e in &mut misfits[seen..] {
                    e.message.insert_str(0, &format!("`{name}`'s `{arg_name}`: "));
                }
            }
        }
        widths.push(t.width);
    }
    if all_args.len() != sig.args.len() {
        // One short, and the rest fit round a gap: the gap is what was left out,
        // and the arguments after it are not wrong.
        let gap = (0..sig.args.len()).rev().filter(|_| types.len() + 1 == sig.args.len()).find(|&gap| {
            let left = sig.args.iter().enumerate().filter(|(i, _)| *i != gap);
            left.zip(&types).all(|((_, (_, want)), ty)| ty == want)
        });
        if gap.is_some() {
            misfits.clear();
        }
        let fault = if let Some(missing @ [_, ..]) = sig.args.get(gap.unwrap_or(types.len())..) {
            let count = if gap.is_some() { 1 } else { missing.len() };
            let names: Vec<String> = missing[..count].iter().map(|(arg, _)| format!("`{arg}`")).collect();
            format!("is missing {}", names.join(", "))
        } else {
            let piped = usize::from(pipeline);
            let takes = sig.args.len() - piped;
            let s = if takes == 1 { "" } else { "s" };
            format!("takes {takes} argument{s} here, got {}", all_args.len() - piped)
        };
        let lhs = if pipeline { "x " } else { "" };
        errors.push(Diagnostic::new(call_span.clone(), format!(
            "`{name}` {fault}: write `{lhs}{}`", sig.call(name, pipeline)
        )));
    }
    errors.append(&mut misfits);
    if scope.settling {
        unit = types.iter().take(carry).map(|t| t.number()).find(|t| *t != Ty::REAL).or(unit);
    }
    let w = lift_width(&widths, call_span.clone(), errors);
    if !stdlib_sigs::makes_stereo(name) {
        return Typed::bank(unit.unwrap_or(sig.result), w);
    }
    if w != 1 {
        errors.push(Diagnostic::new(call_span, format!(
            "`{name}` places one mono sound, and this is {w} wide: place each item by itself, `sum(par(i, {w}, x[i] |> {name}(…)))`"
        )));
    }
    Typed::bank(sig.result, 2)
}

/// `x |> fan(N)` — the explicit 1→N widener (docs/DESIGN.md §14).
/// Input must be width 1; N a whole constant from 1 to `limits::LANES`; result width N.
fn check_fan(
    all_args: &[&Expr],
    call_span: Span,
    scope: &Scope,
    errors: &mut Vec<Diagnostic>,
) -> Typed {
    if all_args.len() != 2 {
        for a in all_args {
            check_expr(a, scope, errors);
        }
        errors.push(Diagnostic::new(call_span, "`fan(x, N)` takes a signal and a lane count (`x |> fan(8)`)"));
        return Typed::real();
    }
    let x = check_expr(all_args[0], scope, errors);
    let n = match all_args[1] {
        Expr::Number { value, suffix: None, .. }
            if *value >= 1.0 && value % 1.0 == 0.0 && *value <= crate::limits::LANES as f64 =>
        {
            *value as usize
        }
        _ => {
            errors.push(Diagnostic::new(all_args[1].span(), format!(
                "`fan(N)` — N must be a whole constant from 1 to {}",
                crate::limits::LANES
            )));
            return Typed::scalar(x.ty);
        }
    };
    if x.width != 1 {
        errors.push(Diagnostic::new(call_span, format!("`fan` widens a mono input; got a {}-wide bank", x.width)));
    }
    Typed::bank(x.ty, n)
}

/// `sum(x)` over a bank — fold every lane to one (docs/DESIGN.md
/// §14). Width 1, `Ty` preserved. (`sum` of a vector / `par` literal is
/// already folded in `names`; a `sum` of anything else reaches here.)
fn check_sum(
    all_args: &[&Expr],
    call_span: Span,
    scope: &Scope,
    errors: &mut Vec<Diagnostic>,
) -> Typed {
    if all_args.len() != 1 {
        for a in all_args {
            check_expr(a, scope, errors);
        }
        errors.push(Diagnostic::new(call_span, "`sum(x)` takes one argument"));
        return Typed::real();
    }
    let x = check_any(all_args[0], scope, errors);
    Typed::bank(x.ty.number(), if x.rows > 0 { x.width } else { 1 })
}

/// `bank |> mix(M)` — cross-lane matrix mixdown (docs/DESIGN.md
/// §14). Input width must EQUAL cols(M) exactly (no broadcast); result width
/// = rows(M).
fn check_mix_matrix(
    all_args: &[&Expr],
    call_span: Span,
    scope: &Scope,
    errors: &mut Vec<Diagnostic>,
) -> Typed {
    if let [bank, m] = all_args
        && let Some(mname) = m.as_single_ident()
        && let Some(mat) = scope.matrices.get(mname)
    {
        let (rows, cols) = mat.shape();
        let x = check_expr(bank, scope, errors);
        refuse_level(bank, &x.ty, scope, errors);
        if x.width != cols as usize {
            errors.push(Diagnostic::new(call_span, format!(
                "mix({}) expects an {cols}-wide input, got {}-wide (mix does not broadcast; use fan({cols}))",
                shown(mname),
                x.width
            )));
        }
        return Typed::bank(Ty::REAL, rows as usize);
    }
    // Any real error in the first argument comes before this one.
    if let Some(first) = all_args.first() {
        check_expr(first, scope, errors);
    }
    errors.push(Diagnostic::new(
        call_span,
        "`mix(M)` takes a list and a matrix: `(a, b) |> mix([[1, 0.5], [0.5, 1]])`, or a name for one at the top level",
    ));
    Typed::real()
}

/// Resolve the widths and units of feedback wires by fixpoint (docs/DESIGN.md §14
/// Feedback banks), then check once more for the errors that are real. Returns
/// each binding's type, index-aligned with `bindings`.
///
/// Every wire starts as one plain number, which fits any width, and in a sum
/// gives way to the unit of the other side ([`Scope::settling`]); its line says
/// what it is in the next round. One that has not settled in the end is a plain
/// number again, and refused.
/// A `let` (third field true) is an ordinary binding checked in line order:
/// it keeps its own type and enters scope only for the lines after it.
fn resolve_feedback(
    bindings: &[(&str, &Expr, bool)],
    scope: &Scope,
    errors: &mut Vec<Diagnostic>,
) -> Vec<Typed> {
    let mut types = vec![Typed::real(); bindings.len()];
    let round = |types: &[Typed], settling: bool, errors: &mut Vec<Diagnostic>| -> Vec<Typed> {
        let mut inner = Scope { settling, ..scope.clone() };
        let wires = bindings.iter().zip(types).filter(|((_, _, local), _)| !local);
        inner.values.extend(wires.map(|((name, ..), t)| ((*name).to_string(), *t)));
        let mut found = Vec::with_capacity(types.len());
        for ((name, value, local), was) in bindings.iter().zip(types) {
            let before = errors.len();
            let mut t = check_expr(value, &inner, errors);
            if !local {
                t.ty = t.ty.number();
                if !settling && t.ty != was.ty && errors.len() == before && !refuse_level(value, &t.ty, scope, errors) {
                    let message = format!(
                        "`{name}` is its own last sample, so it has the unit of its line, and here it has none that fits: \
                         with `{name}` as {}, the line is {}",
                        was.ty, t.ty
                    );
                    errors.push(Diagnostic::new(value.span(), message));
                }
            }
            // The lines after it see what this one is.
            if settling || *local {
                inner.values.insert((*name).to_string(), t);
            }
            found.push(t);
        }
        found
    };
    for rounds_left in (0..bindings.len() + 4).rev() {
        let found = round(&types, true, &mut Vec::new());
        let settled = found == types;
        for (t, new) in types.iter_mut().zip(found) {
            let lost = matches!(new.ty, Ty::Quantity(m) if m.ran_away()) || (rounds_left == 0 && new.ty != t.ty);
            let ty = if lost { Ty::REAL } else { new.ty };
            *t = Typed::bank(ty, new.width);
        }
        if settled {
            break;
        }
    }
    let found = round(&types, false, errors);
    // A wire is what it settled on, a `let` what its line is.
    bindings.iter().zip(types.iter().zip(found)).map(|((_, _, local), (t, new))| if *local { new } else { *t }).collect()
}

/// Names people guess for a stage fugue does not have, each with what to write
/// instead. `fugue-docgen` renders this table into `docs/CHEATSHEET.md`.
#[rustfmt::skip]
pub const WRONG_NAMES: &[(&[&str], &str)] = &[
    (&["lfo"],              "an LFO is a slow `sine(freq)`, bipolar ±1; drive a param as `center + sine(freq) * depth`"),
    (&["follow"],           "write `env_follow(sig, time)`, the signal first"),
    (&["compress", "comp"], "gain reduction is `x * comp_gain(x, thresh, ratio, attack, release)`; `comp_gain` returns a gain, not audio"),
    (&["limit"],            "a limiter is `x * comp_gain(x, thresh, ratio, attack, release)` with a high ratio and a short attack"),
    (&["clip"],             "clip hard with `clamp(x, lo, hi)` or softly with `tanh(x, drive)`"),
    (&["fold"],             "there is no wavefolder; shape with `abs(x)`, `min(a, b)`, `max(a, b)` or `clamp(x, lo, hi)`"),
    (&["comb"],             "write `comb_ff(x, time, gain)` for a feed-forward comb, `delay_fb(x, time, fb)` for one with feedback"),
    (&["svf", "biquad"],    "write the response you want: `lpf(x, fc, q)`, `hpf(x, fc, q)`, `bpf(x, fc, q)`, or `peak(x, fc, gain, q)` for a bell"),
    (&["perlin"],           "the random source is `noise(seed)`, its seed a whole number (`noise(42)`)"),
    (&["perc"],             "a percussive envelope is `ar(attack, release, gate)`, or `adsr(attack, decay, sustain, release, gate, trig)` to re-strike"),
];

/// The message for a call to a name that is no stage: what to write instead
/// when the name is a known wrong guess, else the nearest stage names when one
/// is close (`sine` for `sin3`).
fn unknown_function(name: &str, scope: &Scope) -> String {
    if let Some((_, advice)) = WRONG_NAMES.iter().find(|(names, _)| names.contains(&name)) {
        return format!("no `{name}`: {advice}");
    }
    if let Some(item) = crate::library::named(name) {
        return crate::library::use_line(item);
    }
    let names = scope.stdlib.keys().chain(scope.functions).map(String::as_str);
    match did_you_mean(name, names.chain(["fan", "sum", "par", "mix"])) {
        Some(hint) => format!("unknown function `{name}`; did you mean {hint}?"),
        None => format!("unknown function `{name}` (the stages are listed in docs/CHEATSHEET.md)"),
    }
}

/// The candidates closest to `name` by edit distance, spelled for a message
/// (`` `sine` `` or `` `saw` or `sine` ``), or `None` when nothing is close:
/// at most one edit for a name of up to four letters, two for longer names.
pub(crate) fn did_you_mean<'a>(name: &str, candidates: impl IntoIterator<Item = &'a str>) -> Option<String> {
    let reach = if name.chars().count() <= 4 { 1 } else { 2 };
    let mut near: Vec<(usize, &str)> = candidates
        .into_iter()
        .map(|c| (edit_distance(name, c), c))
        .filter(|&(d, c)| d <= reach && c != name)
        .collect();
    near.sort();
    near.dedup();
    let best = near.first()?.0;
    let names: Vec<String> =
        near.iter().filter(|(d, _)| *d == best).take(3).map(|(_, c)| format!("`{c}`")).collect();
    Some(names.join(" or "))
}

/// Edit distance over chars, counting a swap of two neighbours as one edit
/// (`gian` → `gain`) — optimal string alignment.
fn edit_distance(a: &str, b: &str) -> usize {
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    // The first row and column stand; the rest is written before it is read.
    let mut d: Vec<Vec<usize>> = (0..=a.len()).map(|i| (i..=i + b.len()).collect()).collect();
    for i in 1..=a.len() {
        for j in 1..=b.len() {
            let cost = usize::from(a[i - 1] != b[j - 1]);
            d[i][j] = (d[i - 1][j] + 1).min(d[i][j - 1] + 1).min(d[i - 1][j - 1] + cost);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                d[i][j] = d[i][j].min(d[i - 2][j - 2] + 1);
            }
        }
    }
    d[a.len()][b.len()]
}

/// The stage call an operator expression starts with, and the operator that
/// takes it: `lpf` and `*` in `lpf(c, q) * env + dry`.
fn leading_call(e: &Expr) -> Option<(&str, &'static str)> {
    let Expr::Binary { op, lhs, .. } = e else { return None };
    match lhs.as_ref() {
        Expr::Call { callee, .. } => Some((callee.as_single_ident()?, op.symbol())),
        inner => leading_call(inner),
    }
}

/// Flatten a call's callee path into a dotted name (`param.lin`).
fn callee_name(callee: &Expr, errors: &mut Vec<Diagnostic>) -> String {
    match callee {
        Expr::Path { segments, .. } => segments.join("."),
        _ => {
            errors.push(Diagnostic::new(callee.span(), "call callee must be an identifier or dotted path"));
            "<error>".to_string()
        }
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// Type rules
// ─────────────────────────────────────────────────────────────────────────────

/// A value in dB: where it is written, and what to say when it stands where a
/// gain is read.
type Level = (Option<Span>, String);

fn named_level(name: &str, span: Option<Span>) -> Level {
    (span, format!("`{name}` is a level, not a gain: the gain is `pow(10, {name} / 20dB)`"))
}

/// The level that makes `e` a value in dB, when one number or name does.
fn level_in(e: &Expr, scope: &Scope) -> Option<Level> {
    if let Some((db, Some(crate::token::UnitSuffix::Db))) = literal(e) {
        let gain = fugue_kernel::math::pow64(10.0, db / 20.0);
        // Three figures.
        let places = (2.0 - math::floor64(math::log10_64(gain))).clamp(0.0, 12.0) as usize;
        return Some((Some(e.span()), format!("`{db}dB` is a level, not a gain: the gain is `{gain:.places$}`")));
    }
    match e {
        Expr::Path { segments, span } => {
            let name = segments.join(".");
            scope.values.get(&name).filter(|t| t.ty.in_db())?;
            let (at, note) = scope.levels.get(&name)?.clone();
            Some((at.or(Some(span.clone())), note))
        }
        Expr::Binary { op: BinOp::Mul | BinOp::Div, lhs, rhs, .. } => {
            level_in(lhs, scope).or_else(|| level_in(rhs, scope))
        }
        // `fan` and `smooth` hand their input's unit on.
        Expr::Unary { expr: e, .. } | Expr::Pipeline { lhs: e, .. } => level_in(e, scope),
        Expr::Vector { items, .. } => items.iter().find_map(|i| level_in(i, scope)),
        _ => None,
    }
}

/// Refuse a value in dB where a gain or a plain signal is read: the number
/// behind `-6dB` is −6, so as a factor it flips the wave and makes it six
/// times louder. Whether `ty` was one.
fn refuse_level(e: &Expr, ty: &Ty, scope: &Scope, errors: &mut Vec<Diagnostic>) -> bool {
    if ty.in_db() {
        let (span, message) = level_in(e, scope).unwrap_or_else(|| {
            (None, "a level in dB is not a gain: the gain is `pow(10, level / 20dB)`".into())
        });
        errors.push(Diagnostic::new(span.unwrap_or_else(|| e.span()), message));
    }
    ty.in_db()
}

/// [`refuse_level`] on the one side of `a` and `b` that is in dB, if the other
/// is a plain number.
fn refuse_mixed_level(a: (&Expr, &Ty), b: (&Expr, &Ty), scope: &Scope, errors: &mut Vec<Diagnostic>) -> bool {
    (*a.1 == Ty::REAL && refuse_level(b.0, b.1, scope, errors))
        || (*b.1 == Ty::REAL && refuse_level(a.0, a.1, scope, errors))
}

fn unify(actual: &Ty, expected: &Ty, e: &Expr, scope: &Scope, errors: &mut Vec<Diagnostic>) {
    if *expected == Ty::REAL && refuse_level(e, actual, scope, errors) {
        return;
    }
    // A gate or trig slot is read as `> 0.5` on the wire, so an ordinary
    // body-computed Real (e.g. the comparison `a < @1(a)`) fits either, and a
    // gate or a strike is a number where one is read.
    let number_as_event = !matches!(expected, Ty::Quantity(_)) && *actual == Ty::REAL;
    if actual != expected && actual.number() != *expected && !number_as_event {
        // The most common case is a bare number where a unit belongs.
        let example = match expected {
            Ty::Quantity(m) if *m == Monomial::HZ => Some("440Hz"),
            Ty::Quantity(m) if *m == Monomial::S => Some("10ms"),
            Ty::Quantity(m) if *m == Monomial::DB => Some("-6dB"),
            _ => None,
        };
        let hint = match example {
            Some(e) if *actual == Ty::REAL => format!(" (a number takes its unit as a suffix: `{e}`)"),
            _ => String::new(),
        };
        errors.push(Diagnostic::new(e.span(), format!("expected {expected}, found {actual}{hint}")));
    }
}

fn check_binary(op: BinOp, lt: &Ty, rt: &Ty, span: Span, errors: &mut Vec<Diagnostic>) -> Ty {
    // The caller hands over numbers.
    let (Ty::Quantity(a), Ty::Quantity(b)) = (lt, rt) else { return Ty::REAL };
    match op {
        BinOp::Mul => return Ty::Quantity(a.mul(*b)),
        BinOp::Div => return Ty::Quantity(a.div(*b)),
        _ if a == b => {}
        _ if op.compares() => errors.push(Diagnostic::new(span, format!("cannot compare {lt} with {rt}"))),
        _ => errors.push(Diagnostic::new(span, format!(
            "cannot `{0}` quantities of different units: {lt} {0} {rt}", op.symbol()
        ))),
    }
    // Comparisons yield a bare 1.0 / 0.0.
    match op.compares() {
        true => Ty::REAL,
        false if a.is_dimless() => *rt,
        false => *lt,
    }
}

/// The type of a numeric literal from its unit suffix.
pub(crate) fn literal_ty(suffix: Option<crate::token::UnitSuffix>) -> Ty {
    suffix.and_then(Monomial::from_suffix).map_or(Ty::REAL, Ty::Quantity)
}

/// SI value of a literal: the raw value scaled by its suffix.
pub(crate) fn si(value: f64, suffix: Option<crate::token::UnitSuffix>) -> f64 {
    suffix.map_or(value, |s| value * s.scale())
}

/// The value and suffix of a literal expression (`Number`, or `-Number`);
/// `None` for any other shape.
pub(crate) fn literal(e: &Expr) -> Option<(f64, Option<crate::token::UnitSuffix>)> {
    match e {
        Expr::Number { value, suffix, .. } => Some((*value, *suffix)),
        Expr::Unary { op: UnOp::Neg, expr, .. } => literal(expr).map(|(v, sx)| (-v, sx)),
        _ => None,
    }
}

/// [`literal`], reporting an error for any other shape.
fn expect_literal(
    e: &Expr,
    what: &str,
    errors: &mut Vec<Diagnostic>,
) -> Option<(f64, Option<crate::token::UnitSuffix>)> {
    let lit = literal(e);
    if lit.is_none() {
        errors.push(Diagnostic::new(e.span(), format!("{what} must be a numeric literal")));
    }
    lit
}
