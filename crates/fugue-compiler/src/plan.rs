//! Arrangement planning + desugaring — the shared analysis `check` and
//! `lower` both run over the surface AST.
//!
//! The surface (`surface::File`) lowers straight to `fugue_module::Module`;
//! there is no intermediate lowering AST. `plan` resolves the structural
//! decisions both later passes need:
//!
//! - which `process` defs are arrangement voices (and their names);
//! - the namespaced parameter manifest — body `param.*` declarations plus
//!   one parameter for each event port (`note`, `gate`, `trig`, `vel`) — and
//!   the body-local → flat-name rename map;
//! - each voice's body, with the file's names written in ([`crate::names`]);
//! - the transport BPM and the score's drives (`"…" -> X`).

use alloc::{string::{String, ToString}, vec::Vec};
use crate::Diagnostic;
use crate::matrices::{Matrix, MatrixGenerator};
use crate::names::{Env, Names, Table};
use crate::surface::{
    BinOp, Expr, File, OutletType, PortType, ProcessDef, ProcessStmt, Span, Taper, TopItem, UnOp,
};
use crate::token::UnitSuffix;
use alloc::collections::{BTreeMap, BTreeSet};

/// One process definition, resolved into an arrangement voice.
#[derive(Clone)]
pub struct VoicePlan {
    pub name: String,
    /// The names of its audio ports.
    pub audio_inputs: Vec<String>,
    /// Lane count of each audio input, aligned with `audio_inputs`: 1 for
    /// `audio`, 2 for `(audio, audio)` (docs/DESIGN.md §17).
    pub input_widths: Vec<usize>,
    /// The declared output width (`-> audio` is 1, `-> (audio, audio)` is 2),
    /// checked against the width `out` infers to. `None` when unannotated.
    pub outlet: Option<usize>,
    /// Parameter manifest order: body `param.*` declarations in source
    /// order, then one for each event port.
    pub params: Vec<PlannedParam>,
    /// Body-local name → address (params + event ports).
    pub renames: BTreeMap<String, String>,
    /// The body's lines, with every name of the file written in.
    pub body: Vec<ProcessStmt>,
    /// Polyphony pool size (docs/DESIGN.md §3.4); `1` = monophonic (the default).
    pub voices: u32,
    /// The library item it was written out from (`drums.kick`), whose body the
    /// user cannot see: no message may ask for a change to it.
    pub item: Option<String>,
    /// The processes of the file that it is a copy of, the nearest last.
    pub copies: Vec<String>,
    /// Span of the whole `process` def — for duplicate-name diagnostics.
    pub span: Span,
}

/// A planned parameter: either a body `param.*` declaration or one
/// synthesized for an event port.
#[derive(Clone)]
pub struct PlannedParam {
    pub flat_name: String,
    pub local_name: String,
    pub kind: PlannedKind,
    pub span: Span,
}

#[derive(Clone)]
pub enum PlannedKind {
    /// `name = param.<taper>(lo, hi) default [|> smooth(t)]`.
    Decl {
        taper: Taper,
        lo: Expr,
        hi: Expr,
        default: Expr,
        smooth: Option<Expr>,
    },
    /// Synthesized Bool gate (`<voice>.gate`) for a `gate` event port.
    Gate,
    /// Synthesized Hz value param (`<voice>.note`) for a `note` event port.
    /// The bare-target drive sample-and-holds the pattern's event value here
    /// (docs/DESIGN.md §3.1); the body reads it as the voice's pitch. Unlike a
    /// `Gate`, it is a real-valued (unranged) param, not a Bool.
    Note,
    /// Synthesized Bool *impulse* param (`<voice>.trig`) for a `trig` event
    /// port: one frame of 1.0 at each onset, where `Gate` is held.
    Trig,
    /// Synthesized strength of the strike (`<voice>.vel`), 0 to 1: held by each
    /// voice from its strike to its next, and 1 when nothing feeds it.
    Vel,
}

/// A drive: a `"…" -> X` route. The
/// pattern source is kept as an expression so a `|>`-composed combinator
/// pipeline (`"1 ~" |> every(4, rev)`) survives to lowering.
pub struct DrivePlan {
    pub voice: String,
    pub voice_span: Span,
    /// The pattern source expression — a `"quote"` (`Expr::Str`) or a `|>`
    /// pipeline of host combinators bottoming out in a quote.
    pub pattern: Expr,
}

/// A `SOURCE -> TARGET` send where the source is a process output (docs/DESIGN.md
/// §3.5, §17): the audio of a voice routed to the master (`bass -> out`,
/// `epiano * 0.5 -> out`), to another voice's audio-input port (inter-voice
/// `epiano -> space`, sidechain `kick -> bass.duck`). A voice goes only where it
/// is sent.
pub struct SendPlan {
    /// The source voice name.
    pub source: String,
    pub source_span: Span,
    /// The number on it (`epiano * 0.5`), or 1.
    pub gain: f32,
    /// The pattern on it (`lead * "<0 1 1 0>"`), with the file's names written in.
    pub mask: Option<Expr>,
    /// Where it is placed (`lead |> pan(0.3)`), −1 to 1.
    pub pan: Option<f32>,
    pub target: SendTarget,
    pub target_span: Span,
}

/// Where a [`SendPlan`] lands.
pub enum SendTarget {
    /// `-> out` — the stereo master sink.
    Out,
    /// `-> voice` (primary audio input, `port = None`) or `-> voice.port`.
    Input { voice: String, port: Option<String> },
}

/// A `<signal expr> -> voice.param` route (docs/DESIGN.md §3.3): a
/// signal expression (`800Hz + motion*500Hz`) modulating a named param, built
/// into a standalone signal graph read at every sample.
pub struct SignalModPlan {
    pub voice: String,
    /// The param's address (`epiano.cut`).
    pub param: String,
    pub target_span: Span,
    /// The signal expression, with the file's names written in.
    pub source: Expr,
    /// Where the source stands, a name for it included.
    pub source_span: Span,
    /// The source's value and suffix when it was written as one number, not a
    /// name for one.
    pub literal: Option<(f64, Option<UnitSuffix>)>,
}

/// A `"…" -> voice.param` route — a value-pattern modulating a named param
/// via sample-and-hold (docs/DESIGN.md §3.2).
pub struct ModulatePlan {
    /// The owning voice / instance (`bass`) — the first dotted segment. Carries
    /// the `(instance, port)` identity so the runtime writes the
    /// held value to this voice's engine alone, never broadcast.
    pub voice: String,
    /// The param's address (`bass.cut`).
    pub param: String,
    /// Span of the dotted target (for the unknown-param diagnostic).
    pub target_span: Span,
    /// The value-pattern source expression.
    pub pattern: Expr,
    /// Span of the base mini-notation quote (for the range diagnostic).
    pub pattern_span: Span,
}

/// The whole-file plan.
pub struct ArrangementPlan {
    /// Transport BPM. Default 120 if no `tempo = 92bpm` line.
    pub bpm: f64,
    pub voices: Vec<VoicePlan>,
    /// Every matrix, by the name that stands for it in a body
    /// ([`crate::names::shown`] is the one its reader wrote).
    pub matrices: BTreeMap<String, Matrix>,
    /// Every list of constants that a signal picks from, or that is too long to be
    /// anything else, by the name that stands for it.
    pub tables: BTreeMap<String, Table>,
    pub drives: Vec<DrivePlan>,
    pub modulations: Vec<ModulatePlan>,
    /// Signal-expression → param modulations (docs/DESIGN.md §3.3).
    pub signal_mods: Vec<SignalModPlan>,
    /// Process-output sends — inter-voice routing, sidechain, and explicit
    /// `-> out` (docs/DESIGN.md §3.5, §17).
    pub sends: Vec<SendPlan>,
    /// The file's functions, for a message that guesses at one.
    pub functions: Vec<String>,
}

impl VoicePlan {
    /// Whether it has the port or param of this local name.
    pub(crate) fn takes(&self, local: &str) -> bool {
        self.params.iter().any(|p| p.flat_name.strip_prefix(&self.name) == Some(format!(".{local}").as_str()))
    }
}

impl ModulatePlan {
    /// The local name of the port or param it goes to.
    pub(crate) fn local(&self) -> Option<&str> {
        self.param.strip_prefix(&self.voice)?.strip_prefix('.')
    }
}

impl ArrangementPlan {
    /// The processes that are heard: sent to `out`, or into a port of one that is. What a
    /// send carries does not count (`* 0` is a send), nor does the mixer.
    pub(crate) fn heard(&self) -> BTreeSet<&str> {
        let mut heard = BTreeSet::new();
        loop {
            let before = heard.len();
            for s in &self.sends {
                if match &s.target {
                    SendTarget::Out => true,
                    SendTarget::Input { voice, .. } => heard.contains(voice.as_str()),
                } {
                    heard.insert(s.source.as_str());
                }
            }
            if heard.len() == before {
                return heard;
            }
        }
    }
}

/// The host's live input (a microphone, a guitar, an input file), as a route's
/// source: `live -> fx.in`.
pub const LIVE: &str = "live";

/// The length of one bar, in a body or a score line's signal: four beats, one
/// cycle, at the patch's `tempo`.
pub const BAR: &str = "bar";

/// The names the language keeps, and what each is: no process, port, knob or
/// binding takes one.
pub(crate) const RESERVED: [(&str, &str); 3] = [
    (LIVE, "the live input (`live -> fx`)"),
    (BAR, "the length of one bar (`delay(bar / 8)`)"),
    ("sr", "the sample rate (`440Hz / sr`)"),
];

/// Refuse `name` if it is one of [`RESERVED`]; whether it was.
pub(crate) fn refuse_reserved(name: &str, span: &Span, errors: &mut Vec<Diagnostic>) -> bool {
    let hit = RESERVED.iter().find(|(kept, _)| *kept == name);
    errors.extend(hit.map(|(_, what)| Diagnostic::new(span.clone(), format!("`{name}` is the language's own name for {what}, so nothing else takes it"))));
    hit.is_some()
}

/// Resolve a file into its arrangement plan.
pub fn plan(file: &File) -> Result<ArrangementPlan, Vec<Diagnostic>> {
    let mut errors: Vec<Diagnostic> = Vec::new();
    let file = &crate::library::expand(file, &mut errors);
    let process_defs: Vec<&ProcessDef> =
        file.items.iter().filter_map(|i| if let TopItem::Process(def) = i { Some(def) } else { None }).collect();
    let shipped = crate::library::functions();
    let mut names = Names::default();
    names.ship(&shipped.items);
    names.processes = process_defs.iter().map(|d| d.name.as_str()).collect();
    let bpm = plan_top_bindings(&file.items, &mut names, &mut errors);
    names.check_functions();
    refuse_process_calls(&file.items, &process_defs, &names, &mut errors);

    let mut drives: Vec<DrivePlan> = Vec::new();
    let mut modulations: Vec<ModulatePlan> = Vec::new();
    let mut signal_mods: Vec<SignalModPlan> = Vec::new();
    let mut sends: Vec<SendPlan> = Vec::new();

    for item in &file.items {
        match item {
            TopItem::Process(_) | TopItem::Function(_) | TopItem::Binding { .. } => {}
            TopItem::Item(_) => unreachable!("`expand` writes every item out"),
            TopItem::Route { stages, span } => {
                if let Some((item, at)) = stages.iter().find_map(|s| routed_item(s, &file.items)) {
                    errors.push(Diagnostic::new(at, crate::library::use_line(item)));
                    continue;
                }
                plan_route(
                    stages,
                    span,
                    &mut drives,
                    &mut modulations,
                    &mut signal_mods,
                    &mut sends,
                    &mut names,
                    &mut errors,
                );
            }
        }
    }

    for d in &process_defs {
        refuse_reserved(&d.name, &d.span, &mut errors);
    }
    let (mut voices, mut faults) = (Vec::new(), Vec::new());
    for d in &process_defs {
        let (mut own, told) = (Vec::new(), names.errors.len());
        voices.push(plan_voice(d, &mut names, &mut own));
        own.append(&mut names.errors.split_off(told));
        faults.push(own);
    }
    names.errors.extend(told_once(&voices, faults));
    for m in &mut signal_mods {
        m.source = names.expr(&m.source, &Env::score(), 0);
    }
    if let Some(full) = names.full {
        return Err(vec![full]);
    }
    // A fault in a `par` or a function is one fault, however many copies there are.
    let functions = names.function_names();
    for e in names.errors {
        if !errors.contains(&e) {
            errors.push(e);
        }
    }
    let planned = ArrangementPlan {
        bpm: bpm.unwrap_or(120.0),
        voices,
        matrices: names.matrices,
        tables: names.tables,
        drives,
        modulations,
        signal_mods,
        sends,
        functions,
    };
    if errors.is_empty() {
        return Ok(planned);
    }
    // Nothing after this pass reads the quotes of a piece that it refuses.
    let no_port = |(name, kind): (&String, &Option<PortType>)| kind.is_none() && !EVENT_PORTS.contains(&name.as_str());
    let unsure = process_defs.iter().filter(|d| d.args.iter().zip(&d.arg_types).any(no_port)).map(|d| d.name.as_str()).collect();
    for e in crate::lower::misread_quotes(&planned, &unsure) {
        if !errors.contains(&e) {
            errors.push(e);
        }
    }
    Err(errors)
}

/// `faults`, a list for each voice, without those of the copies of a faulty one: what
/// is wrong with a process is told of once, there.
pub(crate) fn told_once<E>(voices: &[VoicePlan], faults: Vec<Vec<E>>) -> impl Iterator<Item = E> {
    let faulty: BTreeSet<&str> =
        voices.iter().zip(&faults).filter(|(_, own)| !own.is_empty()).map(|(v, _)| v.name.as_str()).collect();
    let sound = move |v: &VoicePlan| !v.copies.iter().any(|from| faulty.contains(from.as_str()));
    voices.iter().zip(faults).filter(move |(v, _)| sound(v)).flat_map(|(_, own)| own)
}

/// Plan a route `SOURCE -> TARGET [-> …]` (docs/DESIGN.md §1): each edge is
/// a drive, a param modulation, a send or a signal route; a shape that is
/// none of these is an error here. Whether the names it uses exist is
/// checked in `lower`, once every process is known.
#[allow(clippy::too_many_arguments, reason = "a route adds to one of the four lists, by its shape")]
fn plan_route(
    stages: &[Expr],
    span: &Span,
    drives: &mut Vec<DrivePlan>,
    modulations: &mut Vec<ModulatePlan>,
    signal_mods: &mut Vec<SignalModPlan>,
    sends: &mut Vec<SendPlan>,
    names: &mut Names,
    errors: &mut Vec<Diagnostic>,
) {
    if stages.len() < 2 {
        errors.push(Diagnostic::new(
            span.clone(),
            "a route needs a source and at least one target (`source -> target`)",
        ));
        return;
    }
    // A chain `a -> b -> c` is the pairwise routes `a -> b`, `b -> c`. The first
    // stage is the real source (a pattern, a voice and what its send carries, or a
    // signal); every later stage is both the prior pair's target and the next
    // pair's (bare-voice) source.
    for pair in stages.windows(2) {
        plan_route_pair(&pair[0], &pair[1], drives, modulations, signal_mods, sends, names, errors);
    }
}

/// One `SOURCE -> TARGET` edge of a route chain.
#[allow(clippy::too_many_arguments, reason = "a route adds to one of the four lists, by its shape")]
fn plan_route_pair(
    source: &Expr,
    target: &Expr,
    drives: &mut Vec<DrivePlan>,
    modulations: &mut Vec<ModulatePlan>,
    signal_mods: &mut Vec<SignalModPlan>,
    sends: &mut Vec<SendPlan>,
    names: &mut Names,
    errors: &mut Vec<Diagnostic>,
) {
    // Pattern source (a quote or a name for one, with transforms after it) →
    // a gate drive (bare voice) or a sample-and-hold param modulation
    // (`voice.param`, §3.2).
    if names.is_pattern(source, &Env::score()) {
        let pattern = names.pattern(source, &Env::score(), 0);
        let str_span = base_str_span(&pattern).unwrap_or_else(|| source.span());
        match target {
            Expr::Path { segments, .. } if segments.len() == 1 => {
                drives.push(DrivePlan {
                    voice: segments[0].clone(),
                    voice_span: target.span(),
                    pattern,
                });
            }
            Expr::Path { segments, .. } if segments.len() == 2 => {
                modulations.push(ModulatePlan {
                    voice: segments[0].clone(),
                    param: namespaced(&segments[0], &segments[1]),
                    target_span: target.span(),
                    pattern,
                    pattern_span: str_span,
                });
            }
            _ => errors.push(Diagnostic::new(
                target.span(),
                "a pattern route target must be a process name or `process.param`",
            )),
        }
        return;
    }

    // A process, or a name that is nothing's, which `lower` refuses: a send.
    let head = head(source);
    if let Some(name) = head
        && (names.processes.contains(name) || name != BAR && !names.is_signal(name))
    {
        if names.is_line(name) && !names.processes.contains(name) {
            errors.push(Diagnostic::new(source.span(), format!(
                "`{name}` is a pattern, not a process: `{name} -> process` plays it, and `process * {name} -> out` gates a send with it"
            )));
        } else if let Some(target) = send_target(target, errors)
            && let Some((gain, mask, pan)) = read_carry(name, source, names, errors)
        {
            sends.push(SendPlan { source: name.into(), source_span: source.span(), gain, mask, pan, target: target.0, target_span: target.1 });
        }
        return;
    }

    // Otherwise the source is a signal expression
    // (`800Hz + motion*500Hz`, docs/DESIGN.md §3.3) — it must modulate a
    // `voice.param`.
    match target {
        Expr::Path { segments, .. } if segments.len() == 2 => {
            signal_mods.push(SignalModPlan {
                voice: segments[0].clone(),
                param: namespaced(&segments[0], &segments[1]),
                target_span: target.span(),
                source: source.clone(),
                source_span: source.span(),
                literal: crate::check::literal(source),
            });
        }
        _ => errors.push(match head {
            Some(name) => Diagnostic::new(source.span(), format!(
                "`{name}` is a signal, not a process: a signal routes only to a param (`{name} -> process.param`)"
            )),
            None => Diagnostic::new(target.span(), "a signal-expression source must route to a `process.param`"),
        }),
    }
}

/// The name at the head of a source: `v` in `v * 0.5 * "1 0" |> pan(0.2)`.
fn head(source: &Expr) -> Option<&str> {
    match source {
        Expr::Pipeline { lhs, .. } | Expr::Binary { op: BinOp::Mul, lhs, .. } => head(lhs),
        _ => source.as_single_ident(),
    }
}

/// What the send `source` of the process `name` carries: a gain, a mask and a pan,
/// each at most once. `None` if it is more than that, which is told.
fn read_carry(name: &str, source: &Expr, names: &mut Names, errors: &mut Vec<Diagnostic>) -> Option<(f32, Option<Expr>, Option<f32>)> {
    // `lower` says that there is no such process; what it carries is no matter.
    if !names.processes.contains(name) && name != LIVE {
        return Some((1.0, None, None));
    }
    let more = || {
        let pan = if name == LIVE { "" } else { " |> pan(0.3)" };
        format!(
            "a send carries at most a gain, a mask and then a pan (`{name} * 0.5 * \"1 0\"{pan}`). A stage or a function \
             is called in a body: `process fx(in: audio) {{ out = in |> … }}`, and `{name} -> fx`. A mask's transform stands \
             in brackets: `{name} * (\"1 0\" |> slow(2))`"
        )
    };
    let (mut scaled, mut pan) = (source, None);
    if let Expr::Pipeline { lhs, rhs, .. } = source {
        let args = match rhs.as_ref() {
            Expr::Call { callee, args, .. } if callee.as_single_ident() == Some("pan") => args,
            _ => {
                errors.push(Diagnostic::new(source.span(), more()));
                return None;
            }
        };
        if name == LIVE {
            errors.push(Diagnostic::new(source.span(), "`live` takes a gain and a mask, and no pan: put the pan inside the process it goes into"));
            return None;
        }
        let at = if let [at] = &args[..] { names.number_in_score(at) } else { None };
        pan = at.as_ref().and_then(signed_unitless).filter(|p| (-1.0..=1.0).contains(p)).map(|p| p as f32);
        if pan.is_none() {
            errors.push(Diagnostic::new(rhs.span(), "pan takes one position in [-1, 1] (`pan(0.3)`, `pan(-1)`)"));
            return None;
        }
        scaled = lhs;
    }
    let mut factors = Vec::new();
    while let Expr::Binary { op: BinOp::Mul, lhs, rhs, .. } = scaled {
        factors.push(rhs.as_ref());
        scaled = lhs;
    }
    if scaled.as_single_ident().is_none() {
        errors.push(Diagnostic::new(source.span(), more()));
        return None;
    }
    let (mut gain, mut mask) = (None, None);
    for factor in factors.into_iter().rev() {
        let twice = if names.is_pattern(factor, &Env::score()) {
            mask.replace(names.pattern(factor, &Env::score(), 0)).map(|_| "mask, which is one pattern")
        } else if let Some(number) = names.number_in_score(factor).as_ref().and_then(signed_unitless) {
            gain.replace(number as f32).map(|_| "gain, which is one number")
        } else {
            let message = format!(
                "`{name}` is sent at a gain, a plain number (`{name} * 0.5`), or through a mask, a pattern (`{name} * \"1 0\"`), \
                 and this is neither: a level that moves all the time is a knob"
            );
            errors.push(Diagnostic::new(factor.span(), message));
            return None;
        };
        if let Some(what) = twice {
            errors.push(Diagnostic::new(factor.span(), format!("this send of `{name}` already has a {what}")));
            return None;
        }
    }
    Some((gain.unwrap_or(1.0), mask, pan))
}

/// Where a send lands (`out`, a process's first audio port, or `voice.port`).
fn send_target(target: &Expr, errors: &mut Vec<Diagnostic>) -> Option<(SendTarget, Span)> {
    let to = match target {
        Expr::Path { segments, .. } => match &segments[..] {
            [out] if out == "out" => Some(SendTarget::Out),
            [voice] => Some(SendTarget::Input { voice: voice.clone(), port: None }),
            [voice, port] => Some(SendTarget::Input { voice: voice.clone(), port: Some(port.clone()) }),
            _ => None,
        },
        _ => None,
    };
    if to.is_none() {
        errors.push(Diagnostic::new(target.span(), "a send target must be `out`, a process, or `process.port`"));
    }
    to.map(|to| (to, target.span()))
}

/// A unitless number literal, with an optional unary minus (`0.3`, `-1`).
/// `None` for anything else (a unit-suffixed number, an expression). Used for
/// the `pan(p)` position.
fn signed_unitless(e: &Expr) -> Option<f64> {
    match e {
        Expr::Number { value, suffix: None, .. } => Some(*value),
        Expr::Unary { op: UnOp::Neg, expr, .. } => signed_unitless(expr).map(|v| -v),
        _ => None,
    }
}

/// The span of the base `"quote"` of a pattern source — the leftmost string
/// literal reached by walking `|>` pipelines left. `None` if the source does
/// not bottom out in a quote (it is then a signal expression, not a pattern).
fn base_str_span(expr: &Expr) -> Option<Span> {
    match expr {
        Expr::Str { span, .. } => Some(span.clone()),
        Expr::Pipeline { lhs, .. } => base_str_span(lhs),
        _ => None,
    }
}

/// A library item routed to or from by its own name (`"1" -> drums.kick`),
/// where no process of the file has the first word's name.
fn routed_item(stage: &Expr, items: &[TopItem]) -> Option<(&'static str, Span)> {
    let (name, span) = match stage {
        Expr::Path { segments, span } if segments.len() == 2 => (&segments[..], span),
        Expr::Binary { lhs, .. } | Expr::Pipeline { lhs, .. } => return routed_item(lhs, items),
        _ => return None,
    };
    let own = |i: &TopItem| matches!(i, TopItem::Process(d) if d.name == name[0]);
    let item = crate::library::named(&name.join("."))?;
    (!items.iter().any(own)).then(|| (item, span.clone()))
}

/// The process of the file, or the library item, that `value` is no more than a name for.
/// A line, a function or a stage goes before an item that ends in its name (`keys`).
fn names_a_process<'f>(value: &'f Expr, items: &[TopItem]) -> Option<&'f str> {
    let Expr::Path { segments, .. } = value else { return None };
    if let [name] = &segments[..] {
        if items.iter().any(|i| matches!(i, TopItem::Process(d) if d.name == *name)) {
            return Some(name);
        }
        let line = |i: &TopItem| match i {
            TopItem::Binding { lhs, .. } => lhs[..] == segments[..],
            TopItem::Function(f) => f.name == *name,
            _ => false,
        };
        if crate::stdlib_sigs::ships(name) || items.iter().any(line) {
            return None;
        }
    }
    crate::library::named(&segments.join("."))
}

/// Read every top-level `name = …` and `name(…) = …`: the tempo, and the rest into
/// `names`.
fn plan_top_bindings<'f>(
    items: &'f [TopItem],
    names: &mut Names<'f>,
    errors: &mut Vec<Diagnostic>,
) -> Option<f64> {
    let mut bpm = None;
    let mut matrices: Vec<(&str, &Expr)> = Vec::new();
    let mut seen: Vec<&str> = Vec::new();
    for item in items {
        let (lhs, rhs, span) = match item {
            TopItem::Binding { lhs, rhs, span } => (lhs, rhs, span),
            TopItem::Function(f) => {
                if seen.contains(&f.name.as_str()) {
                    errors.push(Diagnostic::new(f.span.clone(), format!("`{}` is bound twice at the top level; bind it once", f.name)));
                } else if items.iter().any(|i| matches!(i, TopItem::Process(d) if d.name == f.name)) {
                    errors.push(Diagnostic::new(f.span.clone(), format!("`{}` is a process and a function; give one of them another name", f.name)));
                }
                seen.push(&f.name);
                names.define_function(f);
                continue;
            }
            _ => continue,
        };
        if lhs.len() > 1 {
            let message = match &lhs[..] {
                [voice, param] => format!(
                    "`{voice}.{param} = …` does not set a param: route a constant into it instead \
                     (`<value> -> {voice}.{param}`), or change the param's default"
                ),
                _ => "a top-level binding name cannot be dotted".to_string(),
            };
            errors.push(Diagnostic::new(span.clone(), message));
            continue;
        }
        let name = lhs.first().map(String::as_str).unwrap_or_default();
        if refuse_reserved(name, span, errors) {
            continue;
        }
        if seen.contains(&name) {
            errors.push(Diagnostic::new(span.clone(), format!("`{name}` is bound twice at the top level; bind it once")));
            continue;
        }
        seen.push(name);
        match rhs {
            Expr::Number { value, suffix: Some(UnitSuffix::Bpm), .. }
                if name == "tempo" && *value > 0.0 && *value <= crate::limits::TEMPO_BPM =>
            {
                bpm = Some(*value)
            }
            _ if name == "tempo" => errors.push(Diagnostic::new(rhs.span(), format!(
                "tempo is a number in bpm, above 0 and at most {} (`tempo = 120bpm`)",
                crate::limits::TEMPO_BPM
            ))),
            _ if let Some(from) = names_a_process(rhs, items) => {
                errors.push(Diagnostic::new(span.clone(), crate::library::made_from(name, from)))
            }
            _ if is_matrix(rhs) => matrices.push((name, rhs)),
            _ => names.define(name, rhs),
        }
    }
    // Lines stand in any order, so a matrix may read a number below it.
    for (name, rhs) in matrices {
        names.define_matrix(name, rhs);
    }
    bpm
}

/// The four reserved event-port names. A non-audio
/// arg must be one of these — the wire it names *is* its meaning, so an
/// arbitrary name has nowhere to be driven from.
const EVENT_PORTS: [&str; 4] = ["note", "gate", "trig", "vel"];

fn plan_voice(def: &ProcessDef, names: &mut Names, errors: &mut Vec<Diagnostic>) -> VoicePlan {
    let name = def.name.clone();

    let mut renames: BTreeMap<String, String> = BTreeMap::new();
    let mut audio_inputs: Vec<String> = Vec::new();
    let mut input_widths: Vec<usize> = Vec::new();
    let mut params: Vec<PlannedParam> = Vec::new();
    let mut event_args: Vec<(&str, Span)> = Vec::new();

    // Args: an audio input (`in: audio`, `duck: audio`) feeds an `Op::Input` for inter-voice routing /
    // sidechain (docs/DESIGN.md §3.5, §17). Every other arg is one of the four
    // reserved event ports — `note` (Hz value), `gate` (held level), `trig`
    // (one-frame impulse), `vel` (how hard) — each synthesizing `<voice>.<port>`.
    for (i, arg) in def.args.iter().enumerate() {
        if refuse_reserved(arg, &def.span, errors) {
            continue;
        }
        if let Some(port) = def.arg_types[i] {
            audio_inputs.push(arg.clone());
            input_widths.push(if port == PortType::Stereo { 2 } else { 1 });
            continue;
        }
        if !EVENT_PORTS.contains(&arg.as_str()) {
            errors.push(Diagnostic::new(def.span.clone(), format!(
                "`{arg}` is not an event port: a non-audio process arg must be \
                 `note`, `gate`, `trig`, or `vel` (annotate `{arg}: audio` for an audio input)"
            )));
            continue;
        }
        let flat = namespaced(&name, arg);
        renames.insert(arg.clone(), flat);
        event_args.push((arg, def.span.clone()));
    }
    if matches!(event_args[..], [("vel", _)]) {
        let message = "`vel` is how hard a strike is, and nothing strikes this process: add `gate` or `trig` to its ports";
        errors.push(Diagnostic::new(def.span.clone(), message));
    }

    for stmt in &def.body {
        for (name, span) in stmt.binds() {
            refuse_reserved(name, span, errors);
        }
    }

    // Body `param.*` declarations — namespaced, manifest order is source order.
    // A copy of a process of the file counts toward what one file may hold.
    let mut env = Env::body(&name, def.args.iter()).copied(def.item.is_none() && !def.uses.is_empty());
    let mut body: Vec<ProcessStmt> = Vec::new();
    for stmt in names.body(&def.body, &mut env, 0) {
        let ProcessStmt::ParamDecl { name: pname, taper, lo, hi, default, smooth, span } = stmt else {
            body.push(stmt);
            continue;
        };
        if EVENT_PORTS.contains(&pname.as_str()) {
            errors.push(Diagnostic::new(span.clone(), format!(
                "`{pname}` is an event port, driven by a pattern (`process {name}({pname})`): \
                 give the knob another name (`{pname}_knob`)"
            )));
        }
        let flat = namespaced(&name, &pname);
        renames.insert(pname.clone(), flat.clone());
        params.push(PlannedParam {
            flat_name: flat,
            local_name: pname,
            kind: PlannedKind::Decl { taper, lo, hi, default, smooth },
            span,
        });
    }

    // What the braces set, those of the original first. A knob is spanned at its entry
    // in this process's own.
    for (i, u) in def.uses.iter().enumerate() {
        for (j, k) in u.knobs.iter().enumerate() {
            if u.knobs[..j].iter().any(|p| p.name == k.name) {
                errors.push(Diagnostic::new(k.span.clone(), format!("`{}` is set twice in these braces; keep one", k.name)));
                continue;
            }
            let value = names.number_in_score(&k.value);
            if let Err(e) = crate::library::set_knob(&mut params, u, k, value) {
                errors.push(e);
            } else if i + 1 == def.uses.len() {
                params.iter_mut().filter(|p| p.local_name == k.name).for_each(|p| p.span = k.span.clone());
            }
        }
    }

    // Event ports come after the body declarations so the manifest's slot
    // order matches user-written declaration order (host UIs read this).
    for (arg, span) in event_args {
        let flat = renames[arg].clone();
        let kind = match arg {
            "note" => PlannedKind::Note,
            "trig" => PlannedKind::Trig,
            "vel" => PlannedKind::Vel,
            _ => PlannedKind::Gate,
        };
        params.push(PlannedParam {
            flat_name: flat,
            local_name: arg.to_string(),
            kind,
            span,
        });
    }

    VoicePlan {
        name,
        audio_inputs,
        input_widths,
        outlet: def.outlet.as_ref().map(|o| match o {
            OutletType::Mono => 1,
            OutletType::Stereo => 2,
            OutletType::Vector(n) => *n,
        }),
        params,
        renames,
        body,
        voices: def.voices,
        item: def.item.clone(),
        // An item is two words, and no process of the file.
        copies: def.uses.iter().filter_map(|u| if let [from] = &u.path[..] { Some(from.clone()) } else { None }).collect(),
        span: def.span.clone(),
    }
}

/// A knob's or port's address, the one name every host, preset and route uses:
/// `bass.cut`. A process name holds no dot, so no two share one.
fn namespaced(voice: &str, name: &str) -> String {
    format!("{voice}.{name}")
}

// ─────────────────────────────────────────────────────────────────────────────
// A process body never calls another process
// ─────────────────────────────────────────────────────────────────────────────

/// Refuse a call to another process of this file, in a process body or in a
/// score-line signal expression. Processes connect by routing in the score.
/// In a body, a process's own name used as a call is the built-in of that
/// name (`process karplus(note, trig) { out = karplus(…) }`); any other process's name
/// is refused, built-in or not, so the call never silently means one or the
/// other.
fn refuse_process_calls(items: &[TopItem], processes: &[&ProcessDef], names: &Names, errors: &mut Vec<Diagnostic>) {
    let is_process = |n: &str| processes.iter().any(|d| d.name == n);
    let refusal = |callee: &str, inside: Option<&str>| {
        let route = match inside {
            Some(v) => format!("`{v} -> {callee}.in`, then `{callee} -> out`"),
            None => format!("`{callee} -> out`"),
        };
        format!(
            "`{callee}` is a process in this file, and a process cannot be called like a \
             function; route audio between processes in the score instead ({route}, \
             with `in: audio` declared on `{callee}`)"
        )
    };
    // An item's body means the built-ins, whatever the file's processes are called, and
    // a copy's is looked at where it stands.
    for d in processes.iter().filter(|d| d.uses.is_empty()) {
        let mut refuse = |callee: &str, span: &Span| {
            if callee != d.name && is_process(callee) {
                errors.push(Diagnostic::new(span.clone(), refusal(callee, Some(&d.name))));
            }
        };
        d.body.iter().for_each(|line| line.each(&mut |e| each_call(e, &mut refuse)));
    }
    // Neither a score line nor a function is a process, so a name there that is
    // both a process and a built-in means the built-in.
    let mut refuse = |callee: &str, span: &Span| {
        if is_process(callee) && !crate::stdlib_sigs::ships(callee) {
            errors.push(Diagnostic::new(span.clone(), refusal(callee, None)));
        }
    };
    for item in items {
        match item {
            // The calls after a quote are transforms.
            TopItem::Route { stages, .. } => {
                stages.iter().take(1).filter(|s| !names.is_pattern(s, &Env::score())).for_each(|s| each_call(s, &mut refuse))
            }
            TopItem::Binding { rhs, .. } => each_call(rhs, &mut refuse),
            TopItem::Function(f) => f.body.iter().for_each(|line| line.each(&mut |e| each_call(e, &mut refuse))),
            TopItem::Process(_) | TopItem::Item(_) => {}
        }
    }
}

/// Visit every call in `e` whose callee is a bare name, with the callee's span.
fn each_call(e: &Expr, f: &mut dyn FnMut(&str, &Span)) {
    if let Expr::Call { callee, .. } = e
        && let Some(name) = callee.as_single_ident()
    {
        f(name, &callee.span());
    }
    e.each(&mut |x| each_call(x, f));
}

/// Is `rhs` compile-time data, a generator's call or a list of lists?
pub(crate) fn is_matrix(rhs: &Expr) -> bool {
    is_matrix_literal(rhs) || extract_matrix_generator(rhs).is_some()
}

/// The matrix that `e` writes out, a generator's call or a list of lists, or
/// what is wrong with it. `None` for anything else.
pub(crate) fn matrix_generator(e: &Expr) -> Option<Result<MatrixGenerator, Diagnostic>> {
    extract_matrix_generator(e).or_else(|| is_matrix_literal(e).then(|| matrix_literal_generator(e)))
}

/// `true` if `rhs` is a bracketed list whose first element is itself one
/// (`[[…], …]`). A flat `[…]` is a list of numbers, not a matrix.
fn is_matrix_literal(rhs: &Expr) -> bool {
    matches!(rhs, Expr::ListLit { items, .. }
        if matches!(items.first(), Some(Expr::ListLit { .. })))
}

/// What is wrong with the size of the matrix that `e` writes out as a list of lists,
/// if anything: more than [`crate::limits::LANES`] rows, or numbers in a row. For `e` as
/// it stands in the file, since a longer row is a table once its names are written in.
pub(crate) fn matrix_too_big(e: &Expr) -> Option<Diagnostic> {
    let Expr::ListLit { items: rows, .. } = e else { return None };
    if !is_matrix_literal(e) {
        return None;
    }
    let too_long = |list: &Expr, of: &str| match list {
        Expr::ListLit { items, .. } if items.len() > crate::limits::LANES => Some(Diagnostic::new(
            list.span(),
            format!("a matrix has at most {} {of}, and this has {}", crate::limits::LANES, items.len()),
        )),
        _ => None,
    };
    too_long(e, "rows").or_else(|| rows.iter().find_map(|row| too_long(row, "columns")))
}

/// Build a [`MatrixGenerator::Literal`] from a list-of-lists RHS. Every row
/// must be a bracketed list of plain unsuffixed numbers (an optional unary
/// minus is allowed); a unit suffix, a non-number, or a non-list row is a
/// span-carrying plan error. Ragged rows are caught later, at realization.
fn matrix_literal_generator(rhs: &Expr) -> Result<MatrixGenerator, Diagnostic> {
    let Expr::ListLit { items: rows, .. } = rhs else {
        unreachable!("guarded by is_matrix_literal");
    };
    let mut out: Vec<Vec<f64>> = Vec::with_capacity(rows.len());
    for row in rows {
        let Expr::ListLit { items: entries, .. } = row else {
            return Err(Diagnostic::new(
                row.span(),
                "matrix literal rows must be bracketed lists of numbers (`[[1,0],[0,1]]`)",
            ));
        };
        let mut vals: Vec<f64> = Vec::with_capacity(entries.len());
        for e in entries {
            vals.push(matrix_literal_number(e)?);
        }
        out.push(vals);
    }
    Ok(MatrixGenerator::Literal(out))
}

/// Read one matrix-literal element: a plain unsuffixed number, optionally
/// negated. Reject unit suffixes and non-numbers with a clear plan error.
fn matrix_literal_number(e: &Expr) -> Result<f64, Diagnostic> {
    match e {
        Expr::Number { value, suffix: None, .. } => Ok(*value),
        Expr::Number { span, .. } => Err(Diagnostic::new(
            span.clone(),
            "matrix literal elements must be plain numbers with no unit suffix",
        )),
        Expr::Unary { op: UnOp::Neg, expr, .. } => matrix_literal_number(expr).map(|v| -v),
        _ => Err(Diagnostic::new(e.span(), "matrix literal elements must be numbers (`[[1, 0], [0, -1]]`)")),
    }
}

/// Read an RHS as a built-in matrix generator (`hadamard(8)`), or `None`
/// when it is not a call to one. The size is a whole number from 1 to
/// [`crate::limits::LANES`]; anything else is an error at the argument.
fn extract_matrix_generator(e: &Expr) -> Option<Result<MatrixGenerator, Diagnostic>> {
    let Expr::Call { callee, args, span } = e else {
        return None;
    };
    let name = callee.as_single_ident()?;
    if !matches!(name, "hadamard" | "householder") {
        return None;
    }
    let n = match args.as_slice() {
        [Expr::Number { value, suffix: None, .. }]
            if value % 1.0 == 0.0 && *value >= 1.0 && *value <= crate::limits::LANES as f64 =>
        {
            *value as u32
        }
        _ => {
            return Some(Err(Diagnostic::new(args.first().map_or(span.clone(), Expr::span), format!(
                "`{name}(N)` takes one whole number N from 1 to {}",
                crate::limits::LANES
            ))));
        }
    };
    Some(Ok(if name == "hadamard" { MatrixGenerator::Hadamard { n } } else { MatrixGenerator::Householder { n } }))
}

// ─────────────────────────────────────────────────────────────────────────────
// Tests
// ─────────────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parser::parse;

    fn plan_src(src: &str) -> ArrangementPlan {
        plan(&parse(src).expect("parse")).expect("plan")
    }

    #[test]
    fn list_binding_index_folds() {
        // `coefs = [10, 20, 30]` then `coefs[1]` folds to `20` at plan time;
        // the binding itself is stashed (never emitted to the body).
        let p = plan_src("process p(gate) { coefs = [10, 20, 30]\n out = coefs[1] * gate }");
        let v = &p.voices[0];
        // Only `out` survives in the body — `coefs` was stashed for folding.
        assert_eq!(v.body.len(), 1, "coefs binding should not reach the body");
        let ProcessStmt::Bind { name, value, .. } = &v.body[0] else {
            panic!("expected Bind, got {:?}", v.body[0]);
        };
        assert_eq!(name, "out");
        let Expr::Binary { lhs, .. } = value else {
            panic!("expected Binary, got {value:?}");
        };
        assert!(
            matches!(lhs.as_ref(), Expr::Number { value, .. } if *value == 20.0),
            "coefs[1] should fold to 20, got {lhs:?}"
        );
    }

    #[test]
    fn paren_tuple_binding_flows_to_body() {
        // A parenthesised-tuple binding is a bank, not compile-time data: it
        // flows through to the body untouched.
        let p = plan_src("process p(gate) { pair = (gate, gate)\n out = gate }");
        let v = &p.voices[0];
        assert_eq!(v.body.len(), 2, "both `pair` and `out` reach the body");
        assert!(matches!(
            &v.body[0],
            ProcessStmt::Bind { name, value: Expr::Vector { .. }, .. } if name == "pair"
        ));
    }

    #[test]
    fn matrix_literal_binding_becomes_generator() {
        let p = plan_src("W = [[1, 0], [0, 1]]\nprocess p(gate) { out = gate }");
        let m = p.matrices.get("#W").expect("W is a matrix binding");
        assert_eq!((m.row(0), m.row(1)), (&[1.0, 0.0][..], &[0.0, 1.0][..]));
    }

    #[test]
    fn matrix_literal_binding_rejects_unit_suffix() {
        let Err(err) =
            plan(&parse("W = [[1ms, 0], [0, 1]]\nprocess p(gate) { out = gate }").unwrap())
        else {
            panic!("expected a plan error");
        };
        assert!(
            err.iter().any(|e| e.message.contains("no unit suffix")),
            "expected a unit-suffix error, got {err:?}"
        );
    }

    #[test]
    fn matrix_literal_binding_rejects_non_list_row() {
        let Err(err) = plan(&parse("W = [[1, 0], 3]\nprocess p(gate) { out = gate }").unwrap())
        else {
            panic!("expected a plan error");
        };
        assert!(
            err.iter().any(|e| e.message.contains("bracketed lists")),
            "expected a non-list-row error, got {err:?}"
        );
    }

    #[test]
    fn flat_list_top_binding_is_not_a_matrix() {
        // A flat `[…]` top-level binding is a const vector, not a matrix — it
        // must not land in the matrices map.
        let p = plan_src("coefs = [1, 2, 3]\nprocess p(gate) { out = gate }");
        assert!(p.matrices.is_empty());
    }

    #[test]
    fn sum_of_list_literal_folds() {
        // `sum([a, b, c])` folds to a left-nested `+` chain at plan time.
        let p = plan_src("process p(gate) { out = sum([gate, gate, gate]) }");
        let v = &p.voices[0];
        let ProcessStmt::Bind { value, .. } = &v.body[0] else {
            panic!("expected Bind, got {:?}", v.body[0]);
        };
        assert!(matches!(value, Expr::Binary { op: BinOp::Add, .. }));
    }
}

