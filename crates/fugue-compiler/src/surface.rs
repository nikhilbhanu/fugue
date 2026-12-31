//! Surface AST — the tree the `parser` builds and the `lower` pass walks
//! straight into `fugue_module::Module`.
//!
//! Per SPEC.md: top-level categories (config / process defs / library items /
//! functions / bindings / routes); `process name { … }` for DSP bodies. The stdlib is the
//! universe — there is no `import`; a file references only stdlib names and
//! its own local definitions. Every AST node carries a `Span`.

use alloc::{boxed::Box, format, string::String, vec, vec::Vec};
pub use crate::token::Span;
use crate::token::UnitSuffix;

pub type Ident = String;

// ─────────────────────────────────────────────────────────────────────────────
// Top level
// ─────────────────────────────────────────────────────────────────────────────

/// A `.fugue` file.
#[derive(Debug, Clone, PartialEq)]
pub struct File {
    pub items: Vec<TopItem>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum TopItem {
    /// `process name[(ports)] [-> width] [voices N] { body }`
    Process(ProcessDef),
    /// `process name = drums.kick [voices N] [{ knob = value; … }]`: an item of
    /// the built-in library, or a process of the file, under a name of its own.
    /// [`crate::library`] writes it out as a `Process` before anything reads it.
    Item(ItemUse),
    /// `warm(x, amount) = …`, or with a body in braces.
    Function(FunctionDef),
    /// `path = rhs` at top level: `tempo`, or a reusable binding (an LFO
    /// source, a named pattern, a matrix). `plan` classifies it.
    Binding {
        lhs: Vec<Ident>,
        rhs: Expr,
        span: Span,
    },
    /// `SOURCE -> TARGET [-> TARGET …]` — the score (docs/DESIGN.md §1).
    /// `stages[0]` is the source (a `"quote"` pattern or a signal expr);
    /// `stages[1..]` are targets (a bare voice name, `name.port`, or `out`).
    /// A chain `a -> b -> c` routes `a` into `b` and `b` into `c`.
    Route {
        stages: Vec<Expr>,
        span: Span,
    },
}

// ─────────────────────────────────────────────────────────────────────────────
// Process definitions
// ─────────────────────────────────────────────────────────────────────────────

/// A function of the file. One written on a line has the one statement `out = …`.
#[derive(Debug, Clone, PartialEq)]
pub struct FunctionDef {
    pub name: Ident,
    pub args: Vec<Ident>,
    pub body: Vec<ProcessStmt>,
    /// `warm(x, amount)`, in front of the `=` or the `{`.
    pub span: Span,
}

impl FunctionDef {
    /// The call as it is written, its first argument piped in or not.
    pub fn call(&self, piped: bool) -> String {
        let args = self.args[usize::from(piped).min(self.args.len())..].join(", ");
        match (piped, self.args.first()) {
            (true, Some(x)) if args.is_empty() => format!("{x} |> {}", self.name),
            (true, Some(x)) => format!("{x} |> {}({args})", self.name),
            _ => format!("{}({args})", self.name),
        }
    }

    /// The call with one argument more.
    pub(crate) fn call_with(&self, more: &str) -> String {
        let args: Vec<&str> = self.args.iter().map(String::as_str).chain([more]).collect();
        format!("{}({})", self.name, args.join(", "))
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ItemUse {
    pub name: Ident,
    /// `drums.kick` as its two words (as written: any number). A process of the
    /// file is one word.
    pub path: Vec<Ident>,
    pub path_span: Span,
    /// The item's own pool size unless the line has the clause.
    pub voices: Option<u32>,
    pub knobs: Vec<KnobValue>,
    pub span: Span,
}

/// `drive = 0.35` in an item's braces.
#[derive(Debug, Clone, PartialEq)]
pub struct KnobValue {
    pub name: Ident,
    pub value: Expr,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ProcessDef {
    pub name: Ident,
    /// Positional input names: `note`, `gate`, `trig`, `vel`, or an audio port's.
    pub args: Vec<Ident>,
    /// The type after each arg's name, index-aligned with `args`. `Some` is an
    /// audio input (`duck: audio`), fed by a route (docs/DESIGN.md §3);
    /// `None` is one of the four event ports.
    pub arg_types: Vec<Option<PortType>>,
    /// `-> audio` (mono — default if absent), `-> (audio, audio)` (stereo),
    /// or `-> (audio, audio, …)` (general N).
    pub outlet: Option<OutletType>,
    /// Polyphony: pool size for `process p(note) voices N { … }` (docs/DESIGN.md
    /// §3.4). `1` (the default, no `voices` clause) is the monophonic single-
    /// engine path. `N > 1` pre-allocates a pool of N voice clones with
    /// deterministic steal-oldest allocation.
    pub voices: u32,
    pub body: Vec<ProcessStmt>,
    /// The library item this was written out from (`drums.kick`).
    pub item: Option<Ident>,
    /// The lines that wrote it out, from the one that names what it is made of to
    /// its own. None for a body that stands in the file.
    pub uses: Vec<ItemUse>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub enum OutletType {
    Mono,
    Stereo,
    Vector(usize),
}

/// A process input-port type, from an explicit `name: TYPE` annotation
/// (docs/DESIGN.md §1.1). `audio` is an audio-rate input fed by an
/// inter-voice route or sidechain (`-> voice.port`); `(audio, audio)` is the
/// same port two wide, spelled as the outlet type spells stereo.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PortType {
    Audio,
    /// `name: (audio, audio)` — an audio input that arrives two wide
    /// (docs/DESIGN.md §17).
    Stereo,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ProcessStmt {
    /// `name = expr` — bare sequential binding (covers `out = expr` too;
    /// the lowerer recognises the literal name `"out"`).
    Bind {
        name: Ident,
        value: Expr,
        span: Span,
    },
    /// `name = param.<taper>(lo, hi) default [|> smooth(time)]` — special-
    /// cased at parse time when the RHS is a `param.<taper>(_, _)` call
    /// followed by a primary expression with no operator between them
    /// (the default), optionally followed by a `|> smooth(time)` pipeline.
    ParamDecl {
        name: Ident,
        taper: Taper,
        lo: Expr,
        hi: Expr,
        default: Expr,
        /// Optional `smooth(time)` from a `|> smooth(time)` pipeline tail.
        /// Stored as the smoothing time expression (the inner arg of
        /// `smooth(_)`). It becomes the param's `smooth_seconds`.
        smooth: Option<Expr>,
        span: Span,
    },
    /// `feedback name = expr` — single-wire recursive binding.
    Feedback {
        name: Ident,
        value: Expr,
        span: Span,
    },
    /// `feedback { let t = e0; a = e1; b = e2 }` — mutual letrec, with
    /// optional `let` locals (this sample's value, no memory).
    FeedbackBlock {
        bindings: Vec<FeedbackBinding>,
        span: Span,
    },
}

impl ProcessStmt {
    /// `f` on each expression of the statement.
    pub fn each(&self, f: &mut dyn FnMut(&Expr)) {
        match self {
            ProcessStmt::Bind { value, .. } | ProcessStmt::Feedback { value, .. } => f(value),
            ProcessStmt::FeedbackBlock { bindings, .. } => bindings.iter().for_each(|b| f(&b.value)),
            ProcessStmt::ParamDecl { lo, hi, default, smooth, .. } => {
                [lo, hi, default].into_iter().chain(smooth).for_each(f)
            }
        }
    }

    /// The same statement with `f` applied to each of its expressions.
    pub fn map(&self, f: &mut dyn FnMut(&Expr) -> Expr) -> ProcessStmt {
        let mut out = self.clone();
        match &mut out {
            ProcessStmt::Bind { value, .. } | ProcessStmt::Feedback { value, .. } => *value = f(value),
            ProcessStmt::FeedbackBlock { bindings, .. } => bindings.iter_mut().for_each(|b| b.value = f(&b.value)),
            ProcessStmt::ParamDecl { lo, hi, default, smooth, .. } => {
                [lo, hi, default].into_iter().chain(smooth).for_each(|e| *e = f(e))
            }
        }
        out
    }

    /// What the statement binds `name` to, if it is a line `name = …`.
    pub fn bound_to(&self, name: &str) -> Option<&Expr> {
        match self {
            ProcessStmt::Bind { name: n, value, .. } if n == name => Some(value),
            _ => None,
        }
    }

    /// The same statement, said to be written at `place`, its expressions too.
    pub fn at(&self, place: &Span) -> ProcessStmt {
        let mut out = self.map(&mut |e| e.moved(place));
        match &mut out {
            ProcessStmt::Bind { span, .. } | ProcessStmt::ParamDecl { span, .. } | ProcessStmt::Feedback { span, .. } => *span = place.clone(),
            ProcessStmt::FeedbackBlock { bindings, span } => {
                bindings.iter_mut().for_each(|b| b.span = place.clone());
                *span = place.clone();
            }
        }
        out
    }

    /// Each name the statement binds, and where.
    pub fn binds(&self) -> Vec<(&Ident, &Span)> {
        match self {
            ProcessStmt::Bind { name, span, .. }
            | ProcessStmt::ParamDecl { name, span, .. }
            | ProcessStmt::Feedback { name, span, .. } => vec![(name, span)],
            ProcessStmt::FeedbackBlock { bindings, .. } => bindings.iter().map(|b| (&b.name, &b.span)).collect(),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct FeedbackBinding {
    pub name: Ident,
    pub value: Expr,
    pub span: Span,
    /// `let name = …`: a plain binding inside the block. It reads the wires'
    /// last-sample values and is visible to every later line of the block
    /// and to the body after it.
    pub local: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Taper {
    Lin,
    Log,
    Step,
}

impl Taper {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Lin => "lin",
            Self::Log => "log",
            Self::Step => "step",
        }
    }

    pub fn lookup(s: &str) -> Option<Self> {
        [Self::Lin, Self::Log, Self::Step].into_iter().find(|t| t.as_str() == s)
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// Expressions
// ─────────────────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, PartialEq)]
pub enum Expr {
    Number {
        value: f64,
        suffix: Option<UnitSuffix>,
        span: Span,
    },
    /// `"…"` — mini-notation source, stored unescaped. Its structure is parsed
    /// when lowered (an error there is a compile error); its atoms are read
    /// when the engine builds the pattern.
    Str {
        value: String,
        span: Span,
    },
    /// Dotted path. Single-segment is just an identifier; multi-segment is
    /// `a.b` (a `param.log` callee, a `kick.gain` route target).
    Path {
        segments: Vec<Ident>,
        span: Span,
    },
    Call {
        callee: Box<Expr>,
        args: Vec<Expr>,
        span: Span,
    },
    Binary {
        op: BinOp,
        lhs: Box<Expr>,
        rhs: Box<Expr>,
        span: Span,
    },
    Unary {
        op: UnOp,
        expr: Box<Expr>,
        span: Span,
    },
    /// `lhs |> rhs` — pipeline. Kept distinct from `Binary` because lower
    /// performs first-arg threading (`x |> f(a)` ⇒ `f(x, a)`).
    Pipeline {
        lhs: Box<Expr>,
        rhs: Box<Expr>,
        span: Span,
    },
    /// `(a, b, c)` — parenthesised comma list. Single-element `(e)` is a
    /// grouping (the parser unwraps to the inner expression); multi-element
    /// is a vector / stereo tuple / parallel composition (semantic
    /// classification happens in check).
    Vector {
        items: Vec<Expr>,
        span: Span,
    },
    /// `[c1, …, cN]` — bracketed comma list: a const vector / matrix literal
    /// (docs/DESIGN.md §14 Const data). The strata rule is **brackets = data,
    /// parens = signals**, so this is kept distinct from the parenthesised
    /// signal tuple `Vector`. Nested `ListLit` items are matrix rows
    /// (`[[…],[…]]`). Const-ness / unit-homogeneity is enforced later (the
    /// checker); the parser only records the shape. Empty `[]` is a parse
    /// error.
    ListLit {
        items: Vec<Expr>,
        span: Span,
    },
    /// `base[index]` — vector / matrix indexing.
    Index {
        base: Box<Expr>,
        index: Box<Expr>,
        span: Span,
    },
    /// `@n(input)` — fixed integer-sample feedforward delay. `count` is a whole
    /// constant with no unit. Fractional / variable delay is the `delay` stage
    /// family.
    AtDelay {
        count: Box<Expr>,
        input: Box<Expr>,
        span: Span,
    },
    /// A call of a function of the file with the function written in
    /// ([`crate::names`]; the parser makes none). `args` are worked out where
    /// the call stands. `body` reads them, and nothing else that is the caller's.
    Inline(Box<Inline>),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Inline {
    /// One for each call.
    pub id: usize,
    pub name: Ident,
    /// The arguments that move. A constant one is in `body` where it is read.
    pub args: Vec<(Ident, Expr)>,
    pub body: Vec<ProcessStmt>,
    /// It ships with fugue, so a fault in the body is one in how it is called.
    pub shipped: bool,
    pub span: Span,
}

impl Expr {
    pub fn span(&self) -> Span {
        match self {
            Expr::Number { span, .. }
            | Expr::Str { span, .. }
            | Expr::Path { span, .. }
            | Expr::Call { span, .. }
            | Expr::Binary { span, .. }
            | Expr::Unary { span, .. }
            | Expr::Pipeline { span, .. }
            | Expr::Vector { span, .. }
            | Expr::ListLit { span, .. }
            | Expr::Index { span, .. }
            | Expr::AtDelay { span, .. } => span.clone(),
            Expr::Inline(call) => call.span.clone(),
        }
    }

    /// The same expression with `f` applied to each expression directly inside
    /// it. The name before a call's `(` is a function's, not a value, so it is
    /// kept as it stands.
    pub fn map(&self, f: &mut dyn FnMut(&Expr) -> Expr) -> Expr {
        let span = self.span();
        match self {
            Expr::Number { .. } | Expr::Str { .. } | Expr::Path { .. } => self.clone(),
            Expr::Call { callee, args, .. } => {
                Expr::Call { callee: callee.clone(), args: args.iter().map(f).collect(), span }
            }
            Expr::Binary { op, lhs, rhs, .. } => {
                Expr::Binary { op: *op, lhs: Box::new(f(lhs)), rhs: Box::new(f(rhs)), span }
            }
            Expr::Unary { op, expr, .. } => Expr::Unary { op: *op, expr: Box::new(f(expr)), span },
            Expr::Pipeline { lhs, rhs, .. } => {
                Expr::Pipeline { lhs: Box::new(f(lhs)), rhs: Box::new(f(rhs)), span }
            }
            Expr::Vector { items, .. } => Expr::Vector { items: items.iter().map(f).collect(), span },
            Expr::ListLit { items, .. } => Expr::ListLit { items: items.iter().map(f).collect(), span },
            Expr::Index { base, index, .. } => {
                Expr::Index { base: Box::new(f(base)), index: Box::new(f(index)), span }
            }
            Expr::AtDelay { count, input, .. } => {
                Expr::AtDelay { count: Box::new(f(count)), input: Box::new(f(input)), span }
            }
            Expr::Inline(call) => {
                let mut call = call.clone();
                call.args.iter_mut().for_each(|(_, a)| *a = f(a));
                call.body.iter_mut().for_each(|s| *s = s.map(f));
                Expr::Inline(call)
            }
        }
    }

    /// `f` on each expression directly inside this one. A call's callee is not
    /// one of them ([`Expr::map`]).
    pub fn each(&self, f: &mut dyn FnMut(&Expr)) {
        match self {
            Expr::Number { .. } | Expr::Str { .. } | Expr::Path { .. } => {}
            Expr::Call { args: items, .. } | Expr::Vector { items, .. } | Expr::ListLit { items, .. } => {
                items.iter().for_each(f)
            }
            Expr::Binary { lhs: a, rhs: b, .. }
            | Expr::Pipeline { lhs: a, rhs: b, .. }
            | Expr::Index { base: a, index: b, .. }
            | Expr::AtDelay { count: a, input: b, .. } => {
                f(a);
                f(b);
            }
            Expr::Unary { expr: e, .. } => f(e),
            Expr::Inline(call) => {
                call.args.iter().for_each(|(_, a)| f(a));
                call.body.iter().for_each(|s| s.each(f));
            }
        }
    }

    /// The same expression, said to be written at `place`.
    pub fn at(mut self, place: Span) -> Expr {
        match &mut self {
            Expr::Number { span, .. }
            | Expr::Str { span, .. }
            | Expr::Path { span, .. }
            | Expr::Call { span, .. }
            | Expr::Binary { span, .. }
            | Expr::Unary { span, .. }
            | Expr::Pipeline { span, .. }
            | Expr::Vector { span, .. }
            | Expr::ListLit { span, .. }
            | Expr::Index { span, .. }
            | Expr::AtDelay { span, .. } => *span = place,
            Expr::Inline(call) => call.span = place,
        }
        self
    }

    /// The same expression as if all of it were written at `place`.
    pub fn moved(&self, place: &Span) -> Expr {
        self.map(&mut |x| x.moved(place)).at(place.clone())
    }

    /// The name, if this expression is a single identifier.
    pub fn as_single_ident(&self) -> Option<&str> {
        match self {
            Expr::Path { segments, .. } if segments.len() == 1 => Some(&segments[0]),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BinOp {
    Add,
    Sub,
    Mul,
    Div,
    Lt,
    Gt,
    LtEq,
    GtEq,
    EqEq,
    NotEq,
}

impl BinOp {
    /// Whether it gives 1 or 0 for how two values compare.
    pub(crate) fn compares(self) -> bool {
        !matches!(self, BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div)
    }

    /// The operator as written in source, for diagnostics.
    pub fn symbol(self) -> &'static str {
        match self {
            BinOp::Add => "+",
            BinOp::Sub => "-",
            BinOp::Mul => "*",
            BinOp::Div => "/",
            BinOp::Lt => "<",
            BinOp::Gt => ">",
            BinOp::LtEq => "<=",
            BinOp::GtEq => ">=",
            BinOp::EqEq => "==",
            BinOp::NotEq => "!=",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnOp {
    Neg,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn span(start: usize, end: usize) -> Span {
        start..end
    }

    #[test]
    fn taper_lookup() {
        assert_eq!(Taper::lookup("log"), Some(Taper::Log));
        assert_eq!(Taper::lookup("lin"), Some(Taper::Lin));
        assert_eq!(Taper::lookup("step"), Some(Taper::Step));
        assert_eq!(Taper::lookup("nope"), None);
    }

    #[test]
    fn expr_span_returns_correct_range() {
        let e = Expr::Number {
            value: 1.0,
            suffix: None,
            span: span(3, 7),
        };
        assert_eq!(e.span(), span(3, 7));
    }

    #[test]
    fn expr_as_single_ident() {
        let single = Expr::Path {
            segments: vec!["freq".into()],
            span: span(0, 4),
        };
        assert_eq!(single.as_single_ident(), Some("freq"));

        let dotted = Expr::Path {
            segments: vec!["param".into(), "log".into()],
            span: span(0, 9),
        };
        assert_eq!(dotted.as_single_ident(), None);
    }
}
