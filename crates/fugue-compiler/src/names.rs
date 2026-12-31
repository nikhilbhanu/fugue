//! What a name means, written in where it is read (`docs/SPEC.md` §3).
//!
//! `plan` hands each body and each score line to [`Names`], which gives it back
//! with every name of the file replaced by its definition, each call of a
//! function by the function ([`Expr::Inline`]), `par` and the `sum` of a written
//! list expanded, an index into a written list folded, and a number in each
//! place that takes only a constant. What is left for `check` and `lower` is
//! stages, operators, and the names of the body itself. A pattern has no memory,
//! so there every name and function is its text ([`Names::pattern`]): a quote and
//! the transforms after it are left.

use alloc::{boxed::Box, collections::{BTreeMap, BTreeSet}, string::{String, ToString}, sync::Arc, vec, vec::Vec};
use crate::Diagnostic;
use crate::check::{literal, literal_ty, si};
use crate::ir::Ty;
use crate::limits;
use crate::matrices::{Matrix, MatrixGenerator};
use crate::plan::{RESERVED, matrix_generator, matrix_too_big, refuse_reserved};
use crate::surface::{BinOp, Expr, FunctionDef, Inline, ProcessStmt, Span, TopItem, UnOp};
use crate::token::UnitSuffix;
use crate::units::Monomial;

/// What a name bound nearer than the file's means.
#[derive(Clone)]
enum Known {
    /// This expression, wherever the name is read.
    Is(Expr),
    /// A `par` counter.
    Count(f64),
    /// A line of the body that is constant. It is a signal like the others, and
    /// this value where only a constant may stand.
    Line(Expr),
    /// A port, a knob, or a line that moves.
    Signal,
    /// A knob whose line is further down.
    Below,
}

/// The names in reach of an expression.
#[derive(Clone)]
pub(crate) struct Env {
    near: BTreeMap<String, Known>,
    place: Place,
    /// Written in from somewhere else, so it counts toward [`limits::NODES`].
    copied: bool,
}

#[derive(Clone)]
enum Place {
    /// The body of a process or a function: it reads the file's constants.
    Body { process: String },
    /// The score, or a top-level line: it reads every name of the file.
    Score,
}

impl Env {
    fn new(place: Place) -> Self {
        Env { near: BTreeMap::new(), place, copied: false }
    }

    pub(crate) fn score() -> Self {
        Self::new(Place::Score)
    }

    /// The body of `process`, with its ports.
    pub(crate) fn body<'a>(process: &str, ports: impl Iterator<Item = &'a String>) -> Self {
        let mut env = Self::new(Place::Body { process: process.into() });
        env.near.extend(ports.map(|p| (p.clone(), Known::Signal)));
        env
    }

    pub(crate) fn copied(mut self, copied: bool) -> Self {
        self.copied = copied;
        self
    }

    fn with(&self, name: &str, known: Known) -> Self {
        let mut env = self.clone();
        env.near.insert(name.into(), known);
        env.copied = true;
        env
    }
}

/// A top-level line with its names written in.
struct Resolved {
    value: Expr,
    steady: bool,
    height: usize,
    size: usize,
}

/// The names of one file.
#[derive(Default)]
pub(crate) struct Names<'f> {
    /// Each top-level line but `tempo` and the matrices.
    lines: BTreeMap<&'f str, &'f Expr>,
    /// Those read so far; `None` for one that is being worked out.
    resolved: BTreeMap<&'f str, Option<Resolved>>,
    functions: BTreeMap<&'f str, &'f FunctionDef>,
    /// Those of [`Self::functions`] that are fugue's own.
    shipped: BTreeSet<&'f str>,
    /// The matrices those read, each worked out when one is written in.
    shipped_matrices: BTreeMap<&'f str, &'f Expr>,
    /// The functions with a fault of their own. A call of one is silent, for the
    /// fault is told of where the function stands.
    broken: BTreeSet<&'f str>,
    /// Calls written in so far; each has its number.
    calls: usize,
    /// The file's processes. In the score one of these names is the process.
    pub(crate) processes: BTreeSet<&'f str>,
    /// What stands at the head of each function's `out`.
    leads: BTreeMap<&'f str, Lead>,
    /// The patterns being written in, for one that is itself.
    open: Vec<&'f str>,
    /// Every matrix, by a name that no source can write: `#H` for a line `H = …`
    /// ([`shown`]).
    pub(crate) matrices: BTreeMap<String, Matrix>,
    /// Every table, by a name made of its contents.
    pub(crate) tables: BTreeMap<String, Table>,
    /// Expressions written in so far, against [`limits::NODES`].
    copies: usize,
    /// Those that came to a number in a table, against [`limits::TABLE_WORK`].
    work: usize,
    /// The limit that was passed. What is read after it is 0, so of a file with
    /// this fault no other is told.
    pub(crate) full: Option<Diagnostic>,
    pub(crate) errors: Vec<Diagnostic>,
}

/// A list of constants that is read by a signal: its numbers in SI units.
#[derive(Debug, Clone, PartialEq)]
pub struct Table {
    pub(crate) values: Arc<Vec<f32>>,
    pub(crate) unit: Monomial,
}

/// Whether `e` stands for a table ([`Names::table`]).
fn is_table(e: &Expr) -> bool {
    e.as_single_ident().is_some_and(|name| name.starts_with("#["))
}

/// A matrix's name as the reader wrote it.
pub(crate) fn shown(matrix: &str) -> &str {
    matrix.rsplit('#').next().unwrap_or(matrix)
}

impl<'f> Names<'f> {
    pub(crate) fn define(&mut self, name: &'f str, value: &'f Expr) {
        self.lines.insert(name, value);
    }

    /// Take on what ships as text ([`crate::library::functions`]).
    pub(crate) fn ship(&mut self, items: &'f [TopItem]) {
        for item in items {
            match item {
                TopItem::Function(f) => {
                    self.define_function(f);
                    self.shipped.insert(&f.name);
                }
                TopItem::Binding { lhs, rhs, .. } => {
                    self.shipped_matrices.insert(&lhs[0], rhs);
                }
                _ => {}
            }
        }
    }

    pub(crate) fn define_function(&mut self, f: &'f FunctionDef) {
        self.functions.insert(&f.name, f);
        // One of the file's under a name that ships is refused where it stands.
        self.shipped.remove(f.name.as_str());
    }

    pub(crate) fn function_names(&self) -> Vec<String> {
        self.functions.keys().map(|n| n.to_string()).collect()
    }

    /// The faults a function has whether or not it is called. Every line and
    /// function of the file is defined by now.
    pub(crate) fn check_functions(&mut self) {
        let functions: Vec<&'f FunctionDef> = self.functions.values().copied().collect();
        for f in &functions {
            if self.shipped.contains(f.name.as_str()) {
                continue;
            }
            let seen = self.errors.len();
            self.check_function(f);
            if self.errors.len() > seen {
                self.broken.insert(&f.name);
            }
        }
        let (rounds, order) = loops(&functions);
        for round in rounds {
            let first = self.functions[round[0]];
            let told = match &round[..] {
                [f] => format!("`{f}` calls itself"),
                _ => {
                    let next = round.iter().cycle().skip(1);
                    round.iter().zip(next).map(|(a, b)| format!("`{a}` calls `{b}`")).collect::<Vec<_>>().join(", ")
                }
            };
            self.errors.push(Diagnostic::new(first.span.clone(), format!(
                "{told}, and a call is replaced by the function when the file is compiled, so this has no end: a loop in time is `feedback`, and copies are `par`"
            )));
            self.broken.extend(round);
        }
        // Those a function calls come before it.
        for name in order.into_iter().filter(|name| !self.broken.contains(name)).collect::<Vec<_>>() {
            let lead = self.lead_in(self.functions[name], "out", 0);
            self.leads.insert(name, lead);
        }
    }

    fn check_function(&mut self, f: &FunctionDef) {
        let name = &f.name;
        if refuse_reserved(name, &f.span, &mut self.errors) {
        } else if crate::stdlib_sigs::ships(name) {
            let message = format!(
                "`{name}` ships with fugue, and a name means one thing in every file: give this function a name of its own (`my_{name}`)"
            );
            self.errors.push(Diagnostic::new(f.span.clone(), message));
        }
        let mut near: Vec<&str> = Vec::new();
        for arg in &f.args {
            refuse_reserved(arg, &f.span, &mut self.errors);
            if near.contains(&arg.as_str()) {
                self.errors.push(Diagnostic::new(f.span.clone(), format!("`{name}` has two arguments named `{arg}`")));
            }
            near.push(arg);
        }
        for line in &f.body {
            if let ProcessStmt::ParamDecl { name: knob, span, .. } = line {
                let message = format!(
                    "a function has no knobs of its own: give it an argument (`{}`), and pass it the knob of the process that calls it",
                    f.call_with(knob)
                );
                self.errors.push(Diagnostic::new(span.clone(), message));
            }
            for (bound, span) in line.binds() {
                refuse_reserved(bound, span, &mut self.errors);
                if f.args.contains(bound) {
                    self.errors.push(Diagnostic::new(span.clone(), format!("`{bound}` is an argument of `{name}`; a name is bound once, so give this one its own name")));
                } else if near.contains(&bound.as_str()) {
                    self.errors.push(Diagnostic::new(span.clone(), bound_twice(bound)));
                }
                near.push(bound);
            }
        }
        if !near.contains(&"out") {
            self.errors.push(Diagnostic::new(f.span.clone(), format!("`{name}` has no `out = …` line, which is what a call of it is; end its body with one")));
        }
        for line in &f.body {
            line.each(&mut |e| self.check_reads(e, f, &near));
        }
    }

    /// Refuse a name in `e`, of the body of `f`, that is neither one of `near`
    /// nor a constant of the file. (A name that ships and a call are `check`'s.)
    fn check_reads(&mut self, e: &Expr, f: &FunctionDef, near: &[&str]) {
        match e {
            Expr::Path { segments, span } if let [read] = &segments[..] => {
                let known = near.contains(&read.as_str())
                    || [crate::plan::BAR, "sr"].contains(&read.as_str())
                    || self.functions.contains_key(read.as_str())
                    || self.matrices.contains_key(&format!("#{read}"))
                    || self.matrices.contains_key(read)
                    || crate::stdlib_sigs::ships(read)
                    || self.is_constant(read, span);
                if !known {
                    let message = format!(
                        "`{read}` is not an argument of `{}`, which sees its own arguments and lines and the constants of the file: pass it in (`{}`)",
                        f.name,
                        f.call_with(read)
                    );
                    self.errors.push(Diagnostic::new(span.clone(), message));
                }
            }
            Expr::Call { callee, args, .. } if callee.as_single_ident() == Some("par") && args.len() == 3 => {
                self.check_reads(&args[1], f, near);
                let mut near = near.to_vec();
                near.extend(args[0].as_single_ident());
                self.check_reads(&args[2], f, &near);
            }
            _ => e.each(&mut |x| self.check_reads(x, f, near)),
        }
    }

    /// Is `name`, read at `at`, a top-level line that a body may read?
    fn is_constant(&mut self, name: &str, at: &Span) -> bool {
        let Some((&line, &value)) = self.lines.get_key_value(name) else { return false };
        if self.is_pattern(value, &Env::score()) {
            return false;
        }
        self.resolve(line, value, at);
        // One that is not resolved has a fault of its own.
        self.resolved.get(line).is_some_and(|r| r.as_ref().is_none_or(|r| r.steady))
    }

    /// The function that `callee` names.
    fn function(&self, callee: &Expr) -> Option<&'f FunctionDef> {
        self.functions.get(callee.as_single_ident()?).copied()
    }

    /// The call `f(args)`, its first argument `piped` in or not, as what `f` is.
    fn write_in(&mut self, f: &'f FunctionDef, args: &[&Expr], piped: bool, span: &Span, env: &Env, depth: usize) -> Expr {
        if self.broken.contains(f.name.as_str())
            || !self.takes(f, args.len(), piped, span)
            || self.too_deep(depth + CALL_LEVELS, span)
        {
            return zero(span);
        }
        let mut inner = Env::new(Place::Body { process: f.name.clone() });
        inner.copied = true;
        let mut moving = Vec::new();
        for (name, arg) in f.args.iter().zip(args) {
            let arg = self.expr(arg, env, depth + 1);
            let known = match closed(&arg, env) {
                Some(constant) => Known::Is(constant),
                None => {
                    moving.push((name.clone(), arg));
                    Known::Signal
                }
            };
            inner.near.insert(name.clone(), known);
        }
        let shipped = self.shipped.contains(f.name.as_str());
        let body = if shipped {
            // As if it were written here: no one is looking at the file it is in.
            let body: Vec<ProcessStmt> = f.body.iter().map(|line| line.at(span)).collect();
            self.body(&body, &mut inner, depth + CALL_LEVELS)
        } else {
            self.body(&f.body, &mut inner, depth + CALL_LEVELS)
        };
        // A function of constants whose `out` is one is that constant.
        let out = body.iter().find_map(|line| line.bound_to("out")).and_then(|out| closed(out, &inner));
        if let Some(constant) = out {
            return if shipped { fold(constant, &inner) } else { constant };
        }
        self.calls += 1;
        Expr::Inline(Box::new(Inline { id: self.calls, name: f.name.clone(), args: moving, body, shipped, span: span.clone() }))
    }

    pub(crate) fn is_line(&self, name: &str) -> bool {
        self.lines.contains_key(name)
    }

    /// Is `name` a top-level line that is a signal, moving or not?
    pub(crate) fn is_signal(&self, name: &str) -> bool {
        self.lines.get(name).is_some_and(|e| !self.is_pattern(e, &Env::score()))
    }

    /// Is `e`, in reach of the names of `env`, a pattern: a quote, a name for one, one
    /// with transforms after it, or a function that gives one back?
    pub(crate) fn is_pattern(&self, e: &Expr, env: &Env) -> bool {
        let read = |name: &str, depth: usize| match (env.near.get(name), &env.place) {
            (Some(Known::Is(p)), _) if is_quote(p) => Lead::Quote,
            (None, Place::Score) => self.lead_of_line(name, depth),
            _ => Lead::Other,
        };
        matches!(self.lead(e, &read, 0), Lead::Quote)
    }

    /// What stands at the head of `e`, where `read` says it of a name.
    fn lead(&self, e: &Expr, read: &dyn Fn(&str, usize) -> Lead, depth: usize) -> Lead {
        let (applied, piped) = match e {
            _ if depth > limits::NESTING => return Lead::Other,
            Expr::Str { .. } => return Lead::Quote,
            Expr::Path { segments, .. } if let [name] = &segments[..] => return read(name, depth),
            Expr::Pipeline { lhs, rhs, .. } => (self.applied(rhs), Some(lhs.as_ref())),
            Expr::Call { .. } => (self.applied(e), None),
            _ => return Lead::Other,
        };
        let Some((f, args)) = applied else {
            return piped.map_or(Lead::Other, |lhs| self.lead(lhs, read, depth + 1));
        };
        match self.leads.get(f.name.as_str()) {
            Some(Lead::Quote) => Lead::Quote,
            Some(Lead::Arg(i)) => piped.into_iter().chain(args).nth(*i).map_or(Lead::Other, |a| self.lead(a, read, depth + 1)),
            _ => Lead::Other,
        }
    }

    fn lead_of_line(&self, name: &str, depth: usize) -> Lead {
        match self.lines.get(name) {
            Some(value) if !self.processes.contains(name) => self.lead(value, &|n, d| self.lead_of_line(n, d), depth + 1),
            _ => Lead::Other,
        }
    }

    /// [`Self::lead`] of what `name` is in the body of `f`.
    fn lead_in(&self, f: &FunctionDef, name: &str, depth: usize) -> Lead {
        if let Some(i) = f.args.iter().position(|a| a == name) {
            return Lead::Arg(i);
        }
        let line = f.body.iter().find_map(|line| line.bound_to(name));
        line.map_or(Lead::Other, |value| self.lead(value, &|n, d| self.lead_in(f, n, d), depth + 1))
    }

    /// The function that `warm(0.3)`, or `warm` alone, after a `|>`, calls, and the
    /// arguments in its brackets.
    fn applied<'e>(&self, e: &'e Expr) -> Option<(&'f FunctionDef, &'e [Expr])> {
        let (callee, args) = match e {
            Expr::Call { callee, args, .. } => (callee.as_ref(), &args[..]),
            _ => (e, &[][..]),
        };
        Some((self.functions.get(callee.as_single_ident()?).copied()?, args))
    }

    /// The pattern `e` with its names and functions written in.
    pub(crate) fn pattern(&mut self, e: &Expr, env: &Env, depth: usize) -> Expr {
        let span = e.span();
        if env.copied && !self.spend(1, &span) || self.too_deep(depth, &span) {
            return rest(&span);
        }
        match e {
            Expr::Path { segments, .. } if let [name] = &segments[..] => {
                if let Some(Known::Is(p)) = env.near.get(name) {
                    return if self.spend(size(p), &span) { p.clone() } else { rest(&span) };
                }
                let Some((&line, &value)) = self.lines.get_key_value(name.as_str()) else { return e.clone() };
                if self.open.contains(&line) {
                    self.errors.push(Diagnostic::new(span.clone(), format!("`{line}` refers to itself")));
                    return rest(&span);
                }
                self.open.push(line);
                let mut env = Env::score();
                env.copied = true;
                let value = self.pattern(value, &env, depth + 1);
                self.open.pop();
                value
            }
            Expr::Pipeline { lhs, rhs, .. } => {
                let base = self.pattern(lhs, env, depth + 1);
                match self.applied(rhs) {
                    Some((f, args)) => self.pattern_of(f, Some(base), args, &rhs.span(), env, depth),
                    None => Expr::Pipeline { lhs: Box::new(base), rhs: Box::new(self.transform(rhs, env, depth)), span },
                }
            }
            Expr::Call { .. } if let Some((f, args)) = self.applied(e) => self.pattern_of(f, None, args, &span, env, depth),
            _ => e.clone(),
        }
    }

    /// What the function `f` gives for the pattern `piped` into it, and `args`.
    fn pattern_of(&mut self, f: &'f FunctionDef, piped: Option<Expr>, args: &[Expr], span: &Span, env: &Env, depth: usize) -> Expr {
        if self.broken.contains(f.name.as_str())
            || !self.takes(f, args.len() + usize::from(piped.is_some()), piped.is_some(), span)
            || self.too_deep(depth + CALL_LEVELS, span)
        {
            return rest(span);
        }
        let mut inner = Env::new(Place::Body { process: f.name.clone() });
        inner.copied = true;
        let first = usize::from(piped.is_some());
        inner.near.extend(f.args.iter().zip(piped).map(|(name, p)| (name.clone(), Known::Is(p))));
        for (name, arg) in f.args[first..].iter().zip(args) {
            let known = self.part(f, arg, env, depth + 1);
            inner.near.insert(name.clone(), known);
        }
        for line in &f.body {
            match line {
                ProcessStmt::Bind { name, value, .. } if name != "out" => {
                    let known = self.part(f, value, &inner, depth + CALL_LEVELS);
                    inner.near.insert(name.clone(), known);
                }
                ProcessStmt::Feedback { span, .. } | ProcessStmt::FeedbackBlock { span, .. } => {
                    self.errors.push(Diagnostic::new(span.clone(), "a pattern has no last sample to feed back"));
                }
                _ => {}
            }
        }
        match f.body.iter().find_map(|line| line.bound_to("out")) {
            Some(out) if self.is_pattern(out, &inner) => self.pattern(out, &inner, depth + CALL_LEVELS),
            _ => {
                self.errors.push(Diagnostic::new(span.clone(), format!("`{}` makes a signal, and here a pattern is wanted", f.name)));
                rest(span)
            }
        }
    }

    /// What `e` is to `f`, a function that is given a pattern: a pattern or a constant.
    fn part(&mut self, f: &FunctionDef, e: &Expr, env: &Env, depth: usize) -> Known {
        if self.is_pattern(e, env) {
            return Known::Is(self.pattern(e, env, depth));
        }
        let value = self.expr(e, env, depth);
        Known::Is(closed(&value, env).unwrap_or_else(|| {
            let message = format!("`{}` is given a pattern, so what else it reads is a pattern or a constant", f.name);
            self.errors.push(Diagnostic::new(e.span(), message));
            zero(&e.span())
        }))
    }

    /// The transform `t`, one that ships, with its settings as numbers.
    fn transform(&mut self, t: &Expr, env: &Env, depth: usize) -> Expr {
        let Expr::Call { callee, args, span } = t else { return t.clone() };
        let layers = matches!(callee.as_single_ident(), Some("every" | "off" | "chunk"));
        let mut given = Vec::with_capacity(args.len());
        for (i, a) in args.iter().enumerate() {
            given.push(if layers && i == 1 {
                self.given_transform(a, env, depth + 1)
            } else if self.is_pattern(a, env) {
                self.pattern(a, env, depth + 1)
            } else {
                match self.expr(a, env, depth + 1) {
                    // A fraction of a cycle stays one.
                    e @ Expr::Binary { op: BinOp::Div, .. } => e.map(&mut |side| fold(side.clone(), env)),
                    e => fold(e, env),
                }
            });
        }
        Expr::Call { callee: callee.clone(), args: given, span: span.clone() }
    }

    /// A transform given to a transform: a stage without its input. One of the
    /// file's own is `#4(…)`, the pattern it makes of a name that no source can
    /// write, `#4`, which stands for the input.
    fn given_transform(&mut self, t: &Expr, env: &Env, depth: usize) -> Expr {
        let Some((f, args)) = self.applied(t) else { return self.transform(t, env, depth) };
        self.calls += 1;
        let input = name_at(&format!("#{}", self.calls), &t.span());
        let made = self.pattern_of(f, Some(input.clone()), args, &t.span(), env, depth);
        Expr::Call { callee: Box::new(input), args: vec![made], span: t.span() }
    }

    /// Whether `f` takes `n` arguments, the first `piped` in or not; if not, say so.
    fn takes(&mut self, f: &FunctionDef, n: usize, piped: bool, span: &Span) -> bool {
        let fault = if n < f.args.len() {
            let missing: Vec<String> = f.args[n..].iter().map(|a| format!("`{a}`")).collect();
            format!("is missing {}", missing.join(", "))
        } else if piped && f.args.is_empty() {
            "takes no input".into()
        } else {
            let takes = f.args.len() - usize::from(piped);
            let (s, here) = (if takes == 1 { "" } else { "s" }, if piped { " here" } else { "" });
            format!("takes {takes} argument{s}{here}, got {}", n - usize::from(piped))
        };
        if n != f.args.len() {
            self.errors.push(Diagnostic::new(span.clone(), format!("`{}` {fault}: write `{}`", f.name, f.call(piped))));
        }
        n == f.args.len()
    }

    fn too_deep(&mut self, depth: usize, span: &Span) -> bool {
        if depth > limits::NESTING {
            let message = format!("this nests more than {} deep once its names and calls are written in", limits::NESTING);
            self.errors.push(Diagnostic::new(span.clone(), message));
        }
        depth > limits::NESTING
    }

    /// Work out the matrix of the top-level line `name`, `written` as it stands.
    pub(crate) fn define_matrix(&mut self, name: &str, written: &Expr) {
        if let Some(e) = matrix_too_big(written) {
            self.errors.push(e);
            return;
        }
        // An item's matrices have a name nobody can write already.
        let key = if name.contains('.') { name.to_string() } else { format!("#{name}") };
        let value = written.map(&mut |x| self.expr(x, &Env::score(), 0));
        let value = value.map(&mut |x| fold(x.clone(), &Env::score()));
        if let Some(m) = self.realize(&value, |e| format!("matrix `{name}`: {e}")) {
            self.matrices.insert(key, m);
        }
    }

    fn realize(&mut self, written: &Expr, fault: impl Fn(String) -> String) -> Option<Matrix> {
        let made = matrix_generator(written)?
            .and_then(|g: MatrixGenerator| g.realize().map_err(|e| Diagnostic::new(written.span(), fault(e.to_string()))));
        made.map_err(|e| self.errors.push(e)).ok()
    }

    /// A matrix written where it is used: the name it goes by from here on.
    fn matrix_in_place(&mut self, written: Expr) -> Expr {
        let span = written.span();
        let text = match &written {
            Expr::Call { callee, args, .. } => {
                let n = args.first().and_then(literal).map_or(0.0, |(v, _)| v);
                format!("{}({n})", callee.as_single_ident().unwrap_or_default())
            }
            _ => "[[…]]".into(),
        };
        let Some(m) = self.realize(&written, |e| e) else { return zero(&span) };
        let known = self.matrices.iter().find(|(k, v)| shown(k) == text && **v == m).map(|(k, _)| k.clone());
        let name = known.unwrap_or_else(|| format!("#{}#{text}", self.matrices.len()));
        self.matrices.insert(name.clone(), m);
        Expr::Path { segments: vec![name], span }
    }

    /// `n` more expressions written in at `at`. Past [`limits::NODES`] nothing
    /// more is, and the file is refused.
    fn spend(&mut self, n: usize, at: &Span) -> bool {
        self.copies = self.copies.saturating_add(n);
        let nodes = self.copies > limits::NODES;
        let over = nodes || self.copies.saturating_add(self.work) > limits::TABLE_WORK;
        if over && self.full.is_none() {
            let message = match nodes {
                true => format!("with this the file makes more than {} nodes: fewer lanes or fewer lines", limits::NODES),
                false => format!("the tables of this file take more than {} steps to work out: shorter ones, or fewer", limits::TABLE_WORK),
            };
            self.full = Some(Diagnostic::new(at.clone(), message));
        }
        !over
    }

    /// The list of these `items`. One of more than [`limits::LANES`] is a table.
    fn list(&mut self, items: Vec<Expr>, span: &Span, env: &Env) -> Expr {
        let n = items.len();
        let list = Expr::Vector { items, span: span.clone() };
        if n <= limits::LANES {
            return list;
        }
        if n <= limits::TABLE
            && let Some(table) = self.table(&list, env)
        {
            return table;
        }
        let message = format!(
            "a list of {n}: one of signals has at most {}, and one of constants, all in one unit, at most {}",
            limits::LANES,
            limits::TABLE
        );
        self.errors.push(Diagnostic::new(span.clone(), message));
        zero(span)
    }

    /// The table that `list` is, if every item is a constant: from here on it goes by
    /// a name that no source can write.
    fn table(&mut self, list: &Expr, env: &Env) -> Option<Expr> {
        let (span, list) = (list.span(), closed(list, env)?);
        if is_table(&list) {
            return Some(list);
        }
        let (Expr::Vector { items, .. } | Expr::ListLit { items, .. }) = list else { return None };
        let (mut values, mut unit) = (Vec::with_capacity(items.len()), None);
        for item in &items {
            let (value, of) = value_of(item)?;
            values.push(value as f32);
            if !(value as f32).is_finite() || *unit.get_or_insert(of) != of {
                return None;
            }
        }
        let table = Table { values: Arc::new(values), unit: unit? };
        let bytes: Vec<u8> = table.values.iter().flat_map(|v| v.to_le_bytes()).chain(format!("{:?}", table.unit).into_bytes()).collect();
        let name = format!("#[{}]", fugue_module::ContentHash::of(&bytes).to_hex());
        self.tables.entry(name.clone()).or_insert(table);
        Some(name_at(&name, &span))
    }

    /// `e` with the names in reach of it written in. `depth` counts the levels
    /// of the whole tree, which every later pass recurses over.
    pub(crate) fn expr(&mut self, e: &Expr, env: &Env, depth: usize) -> Expr {
        if env.copied && !self.spend(1, &e.span()) {
            return zero(&e.span());
        }
        match e {
            Expr::Path { segments, span } if segments.len() == 1 => self.name(&segments[0], span, env, depth),
            Expr::Call { callee, args, span } => self.call(callee, args, span, 0, env, depth),
            Expr::Pipeline { lhs, rhs, .. } if let Some((f, args)) = self.applied(rhs) => {
                let args: Vec<&Expr> = core::iter::once(lhs.as_ref()).chain(args).collect();
                self.write_in(f, &args, true, &rhs.span(), env, depth)
            }
            // `x |> abs` is `x |> abs()`.
            Expr::Pipeline { lhs, rhs, span } if rhs.as_single_ident().is_some_and(crate::stdlib_sigs::is_stage) => {
                let call = Expr::Call { callee: rhs.clone(), args: Vec::new(), span: rhs.span() };
                self.expr(&Expr::Pipeline { lhs: lhs.clone(), rhs: Box::new(call), span: span.clone() }, env, depth)
            }
            Expr::Pipeline { lhs, rhs, span } if let Expr::Call { callee, args, span: at } = rhs.as_ref() => {
                Expr::Pipeline {
                    lhs: Box::new(self.expr(lhs, env, depth + 1)),
                    rhs: Box::new(self.call(callee, args, at, 1, env, depth + 1)),
                    span: span.clone(),
                }
            }
            Expr::ListLit { span, .. } => {
                if let Some(e) = matrix_too_big(e) {
                    self.errors.push(e);
                    return zero(span);
                }
                let list = e.map(&mut |x| fold(self.expr(x, env, depth + 1), env));
                match list {
                    _ if matrix_generator(&list).is_some() => self.matrix_in_place(list),
                    Expr::ListLit { items, .. } if items.len() > limits::LANES => self.list(items, span, env),
                    _ => list,
                }
            }
            Expr::Vector { items, span } => {
                let items = items.iter().map(|x| self.expr(x, env, depth + 1)).collect();
                self.list(items, span, env)
            }
            Expr::Index { base, index, span } => {
                let base = self.expr(base, env, depth + 1);
                let index = fold(self.expr(index, env, depth + 1), env);
                // An item of a written list is that item. A row `M[k]` and a
                // lane `bank[k]` are `check`'s to look at.
                if let Some(k) = whole(&index) {
                    let entry = self.tables.get(base.as_single_ident().unwrap_or_default());
                    let entry = entry.and_then(|t| number(f64::from(*t.values.get(k)?), t.unit, span));
                    if let Some(item) = entry.or_else(|| item(&base, k)) {
                        return item;
                    }
                }
                let picked = if literal(&index).is_none() { self.table(&base, env) } else { None };
                let base = picked.unwrap_or(base);
                Expr::Index { base: Box::new(base), index: Box::new(index), span: span.clone() }
            }
            Expr::AtDelay { count, input, span } => Expr::AtDelay {
                count: Box::new(fold(self.expr(count, env, depth + 1), env)),
                input: Box::new(self.expr(input, env, depth + 1)),
                span: span.clone(),
            },
            _ => e.map(&mut |x| self.expr(x, env, depth + 1)),
        }
    }

    fn name(&mut self, name: &str, span: &Span, env: &Env, depth: usize) -> Expr {
        let as_written = Expr::Path { segments: vec![name.into()], span: span.clone() };
        match env.near.get(name) {
            Some(Known::Is(e)) => return if self.spend(size(e), span) { e.clone() } else { zero(span) },
            Some(Known::Count(value)) => return Expr::Number { value: *value, suffix: None, span: span.clone() },
            Some(Known::Line(_) | Known::Signal) => return as_written,
            Some(Known::Below) => {
                let message = format!(
                    "`{name}` stands below this line, and a line of a body reads only the lines above it: move the knob up"
                );
                self.errors.push(Diagnostic::new(span.clone(), message));
                return as_written;
            }
            None => {}
        }
        // A line or a process of the file may have the name of a function that ships.
        let taken = self.lines.contains_key(name) || self.processes.contains(name);
        if let Some(f) = self.functions.get(name).filter(|_| !taken) {
            let message = format!("`{name}` is a function: call it with its arguments (`{}`)", f.call(false));
            self.errors.push(Diagnostic::new(span.clone(), message));
            return zero(span);
        }
        let matrix = format!("#{name}");
        if self.matrices.contains_key(&matrix) {
            return Expr::Path { segments: vec![matrix], span: span.clone() };
        }
        if let Some(written) = self.shipped_matrices.remove(name) {
            self.define_matrix(name, written);
        }
        let Some((&line, &value)) = self.lines.get_key_value(name) else { return as_written };
        if self.is_pattern(value, &Env::score()) {
            let instead = match &env.place {
                Place::Body { process } => format!(
                    "which the score plays: give the body a knob and send it there \
                     (`level = param.lin(0, 1) 0.5`, then `{name} -> {process}.level`)"
                ),
                _ => format!("and no part of a signal: it goes to a knob on a line of its own (`{name} -> process.knob`)"),
            };
            self.errors.push(Diagnostic::new(span.clone(), format!("`{name}` is a pattern, {instead}")));
            return zero(span);
        }
        self.resolve(line, value, span);
        let Some(Some(r)) = self.resolved.get(line) else { return zero(span) };
        let (steady, size, height) = (r.steady, r.size, r.height);
        let in_body = matches!(env.place, Place::Body { .. });
        if let (Place::Body { process }, false) = (&env.place, steady) {
            let message = format!(
                "`{name}` moves, so a body cannot read it: give the body a knob and send it there \
                 (`depth = param.lin(-1, 1) 0`, then `{name} -> {process}.depth`)"
            );
            self.errors.push(Diagnostic::new(span.clone(), message));
            return zero(span);
        }
        if self.too_deep(depth + height, span) {
            return zero(span);
        }
        if !self.spend(size, span) {
            return zero(span);
        }
        let Some(Some(r)) = self.resolved.get(line) else { return zero(span) };
        // A constant is read as if it were written here; a signal of the score
        // is told of at its own line.
        if in_body { r.value.moved(span) } else { r.value.clone() }
    }

    /// Work out the top-level line `name = value`, read at `at`.
    fn resolve(&mut self, name: &'f str, value: &'f Expr, at: &Span) {
        match self.resolved.get(name) {
            Some(Some(_)) => return,
            Some(None) => {
                self.errors.push(Diagnostic::new(at.clone(), format!("signal binding `{name}` refers to itself")));
                return;
            }
            None => {}
        }
        self.resolved.insert(name, None);
        let value = self.expr(value, &Env::score(), 0);
        let r = Resolved { steady: steady(&value), height: height(&value), size: size(&value), value };
        self.resolved.insert(name, Some(r));
    }

    /// A call, with `piped` arguments before the ones in its brackets.
    fn call(&mut self, callee: &Expr, args: &[Expr], span: &Span, piped: usize, env: &Env, depth: usize) -> Expr {
        if let Some(f) = self.function(callee) {
            return self.write_in(f, &args.iter().collect::<Vec<_>>(), false, span, env, depth);
        }
        let name = callee.as_single_ident().unwrap_or_default();
        if name == "par"
            && let Some(items) = self.par(args, env, depth)
        {
            return self.list(items, span, env);
        }
        let args: Vec<Expr> = args
            .iter()
            .enumerate()
            .map(|(i, a)| {
                let a_in = self.expr(a, env, depth + 1);
                if takes_constant(name, i + piped) { fold(a_in, env) } else { a_in }
            })
            .collect();
        if name == "sum"
            && let [Expr::Vector { items, .. } | Expr::ListLit { items, .. }] = &args[..]
            && let Some(sum) = sum_of(items, span)
        {
            return sum;
        }
        let call = Expr::Call { callee: Box::new(callee.clone()), args, span: span.clone() };
        if matrix_generator(&call).is_some() {
            return self.matrix_in_place(call);
        }
        call
    }

    /// The copies of `par(i, N, body)`. Any other shape (N not a whole number
    /// from 1 to [`limits::TABLE`], or `i` a name the language keeps) stays a
    /// call, which `check` refuses with the expected form. Past [`limits::LANES`]
    /// each is a number, which is all that the file then has of it.
    fn par(&mut self, args: &[Expr], env: &Env, depth: usize) -> Option<Vec<Expr>> {
        let [i, n, body] = args else { return None };
        let i = i.as_single_ident().filter(|i| RESERVED.iter().all(|(kept, _)| kept != i))?;
        let n = fold(self.expr(n, env, depth + 1), env);
        let (n, None) = literal(&n)? else { return None };
        if n % 1.0 != 0.0 || n < 1.0 || n > limits::TABLE as f64 {
            return None;
        }
        let mut items = Vec::with_capacity(n as usize);
        for k in 0..n as usize {
            let before = self.copies;
            let inner = env.with(i, Known::Count(k as f64));
            let item = self.expr(body, &inner, depth + 1);
            if n as usize <= limits::LANES {
                items.push(item);
                continue;
            }
            let item = fold(item, &inner);
            if closed(&item, &inner).as_ref().and_then(value_of).is_none() {
                let message = format!(
                    "`par` makes at most {} signals. More, up to {}, is a table, and this is no constant",
                    limits::LANES,
                    limits::TABLE
                );
                self.errors.push(Diagnostic::new(body.span(), message));
                return Some(vec![zero(&body.span())]);
            }
            items.push(item);
            if self.copies <= limits::NODES {
                self.work = self.work.saturating_add(self.copies - before);
                self.copies = before;
            }
        }
        Some(items)
    }

    /// The lines of a body with their names written in, `env` taking each on. A
    /// list of numbers is no signal: its line goes, and it stands where it is read.
    pub(crate) fn body(&mut self, lines: &[ProcessStmt], env: &mut Env, depth: usize) -> Vec<ProcessStmt> {
        // A name bound anywhere in the body is the body's everywhere in it.
        for (name, _) in lines.iter().flat_map(ProcessStmt::binds) {
            env.near.insert(name.clone(), Known::Signal);
        }
        for line in lines {
            if let ProcessStmt::ParamDecl { name, .. } = line {
                env.near.insert(name.clone(), Known::Below);
            }
        }
        let mut out: Vec<ProcessStmt> = Vec::with_capacity(lines.len());
        for line in lines {
            out.push(match line {
                ProcessStmt::ParamDecl { name, .. } => {
                    let line = line.map(&mut |e| fold(self.expr(e, env, depth), env));
                    env.near.insert(name.clone(), Known::Signal);
                    line
                }
                ProcessStmt::Bind { name, value, span } => {
                    let value = self.expr(value, env, depth);
                    let twice = matches!(env.near.get(name), Some(Known::Is(_) | Known::Line(_)))
                        || out.iter().any(|s| matches!(s, ProcessStmt::Bind { name: n, .. } if n == name));
                    let is_list = (matches!(value, Expr::ListLit { .. }) || is_table(&value)) && name != "out";
                    // `check` sees the lines that are left, and says so of those.
                    if twice && (is_list || matches!(env.near.get(name), Some(Known::Is(_)))) {
                        self.errors.push(Diagnostic::new(span.clone(), bound_twice(name)));
                        continue;
                    }
                    if is_list {
                        env.near.insert(name.clone(), Known::Is(value));
                        continue;
                    }
                    if let Some(constant) = closed(&value, env) {
                        env.near.insert(name.clone(), Known::Line(constant));
                    }
                    ProcessStmt::Bind { name: name.clone(), value, span: span.clone() }
                }
                _ => line.map(&mut |e| self.expr(e, env, depth)),
            });
        }
        out
    }

    /// `e`, of the score, as one number, if it is constant.
    pub(crate) fn number_in_score(&mut self, e: &Expr) -> Option<Expr> {
        let constant = match e.as_single_ident() {
            // A name that is no line of the file may be a process.
            Some(name) if !self.is_signal(name) => return None,
            _ => fold(self.expr(e, &Env::score(), 0), &Env::score()),
        };
        literal(&constant).is_some().then_some(constant)
    }
}

/// The levels of nesting that a call counts as, for what later passes put on the
/// stack to walk into one.
const CALL_LEVELS: usize = 4;

pub(crate) fn bound_twice(name: &str) -> String {
    format!("`{name}` is bound twice in this body; a name is bound once, so give the second its own name")
}

/// The loops among functions that call each other, each once, by name; and all
/// the functions, each after those it calls.
fn loops<'f>(functions: &[&'f FunctionDef]) -> (Vec<Vec<&'f str>>, Vec<&'f str>) {
    fn reads<'f>(e: &Expr, within: &FunctionDef, functions: &[&'f FunctionDef], out: &mut Vec<&'f str>) {
        let own = |n: &&str| within.args.iter().chain(within.body.iter().flat_map(ProcessStmt::binds).map(|(b, _)| b)).any(|b| b == n);
        let name = match e {
            Expr::Call { callee, .. } => callee.as_single_ident(),
            Expr::Pipeline { rhs, .. } => rhs.as_single_ident(),
            // One of the body's own is a value.
            _ => e.as_single_ident().filter(|n| !own(n)),
        };
        // They come by name, in order.
        out.extend(name.and_then(|n| functions.binary_search_by(|f| f.name.as_str().cmp(n)).ok()).map(|k| functions[k].name.as_str()));
        e.each(&mut |x| reads(x, within, functions, out));
    }
    let mut calls: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for f in functions {
        let to = calls.entry(&f.name).or_default();
        f.body.iter().for_each(|line| line.each(&mut |e| reads(e, f, functions, to)));
    }
    let mut found = Vec::new();
    let mut done: BTreeSet<&str> = BTreeSet::new();
    let mut order = Vec::new();
    for f in functions {
        // The calls that lead here, and how many of its own each has been down.
        let mut open: Vec<(&str, usize)> = vec![(&f.name, 0)];
        while let Some((at, next)) = open.last_mut() {
            let Some(&to) = calls[at].get(*next).filter(|_| !done.contains(at)) else {
                if done.insert(at) {
                    order.push(*at);
                }
                open.pop();
                continue;
            };
            *next += 1;
            match open.iter().position(|(name, _)| *name == to) {
                Some(from) => {
                    let round: Vec<&str> = open[from..].iter().map(|(name, _)| *name).collect();
                    if !found.contains(&round) {
                        found.push(round);
                    }
                }
                None => open.push((to, 0)),
            }
        }
    }
    (found, order)
}

/// What stands at the head of an expression: what is piped, or called with.
enum Lead {
    Quote,
    /// This argument of the function it stands in.
    Arg(usize),
    Other,
}

/// What a chain of transforms starts with.
fn head(e: &Expr) -> &Expr {
    if let Expr::Pipeline { lhs, .. } = e { head(lhs) } else { e }
}

/// Is `e`, its names written in, a pattern?
fn is_quote(e: &Expr) -> bool {
    matches!(head(e), Expr::Str { .. }) || head(e).as_single_ident().is_some_and(|n| n.starts_with('#'))
}

fn name_at(name: &str, span: &Span) -> Expr {
    Expr::Path { segments: vec![name.into()], span: span.clone() }
}

/// A pattern with nothing in it.
fn rest(span: &Span) -> Expr {
    Expr::Str { value: "~".into(), span: span.clone() }
}

fn zero(span: &Span) -> Expr {
    Expr::Number { value: 0.0, suffix: None, span: span.clone() }
}

/// How many expressions `e` is.
fn size(e: &Expr) -> usize {
    let mut n = 1;
    e.each(&mut |x| n += size(x));
    n
}

/// How many levels deep `e` is.
fn height(e: &Expr) -> usize {
    let mut most = 0;
    e.each(&mut |x| most = most.max(height(x)));
    most + if matches!(e, Expr::Inline(_)) { CALL_LEVELS } else { 1 }
}

/// `sum` of a list that is written out, as its items added from the left.
fn sum_of(items: &[Expr], span: &Span) -> Option<Expr> {
    // The first goes in a bank of one, so that it is a chain of its own as the
    // others are: what an edit adds to it counts for nothing outside it.
    let (first, rest) = items.split_first()?;
    let first = Expr::Vector { items: vec![first.clone()], span: first.span() };
    Some(rest.iter().fold(first, |acc, next| Expr::Binary {
        op: BinOp::Add,
        span: if next.span().end > acc.span().start { acc.span().start..next.span().end } else { span.clone() },
        lhs: Box::new(acc),
        rhs: Box::new(next.clone()),
    }))
}

/// Whether argument `i` of `callee` is read when the file is compiled.
fn takes_constant(callee: &str, i: usize) -> bool {
    match callee {
        "fan" => i == 1,
        "hadamard" | "householder" => i == 0,
        _ => crate::stdlib_sigs::is_seed(callee, i) || crate::stdlib_sigs::is_fixed_time(callee, i),
    }
}

/// Whether `e`, its names written in, is the same at every sample, or moves
/// with the bar alone. Copies of it then cannot fall out of step. (A name or a
/// call that is not known is `check`'s to refuse.)
fn steady(e: &Expr) -> bool {
    let own = match e {
        Expr::Call { callee, .. } => !callee.as_single_ident().is_some_and(crate::stdlib_sigs::has_memory),
        Expr::AtDelay { .. } => false,
        Expr::Inline(call) => call.body.iter().all(|line| matches!(line, ProcessStmt::Bind { .. })),
        _ => true,
    };
    let mut all = own;
    e.each(&mut |x| all &= steady(x));
    all
}

/// `k`, if `index` is a whole constant from 0.
fn whole(index: &Expr) -> Option<usize> {
    literal(index).filter(|(k, unit)| unit.is_none() && k % 1.0 == 0.0 && *k >= 0.0).map(|(k, _)| k as usize)
}

/// Item `k` of a list that is written out.
fn item(list: &Expr, k: usize) -> Option<Expr> {
    let (Expr::Vector { items, .. } | Expr::ListLit { items, .. }) = list else { return None };
    items.get(k).cloned()
}

/// Lane `k` of `e`, arithmetic on constant lists; the length of each list goes in `widths`.
fn lane(e: &Expr, k: usize, widths: &mut Vec<usize>) -> Expr {
    match e {
        Expr::Vector { items, .. } | Expr::ListLit { items, .. } if items.len() > 1 => {
            widths.push(items.len());
            items.get(k).unwrap_or(e).clone()
        }
        _ => e.map(&mut |x| lane(x, k, widths)),
    }
}

/// `e` with the constant lines it reads written in, if it is made of numbers,
/// `sr`, lists, matrices, arithmetic and functions with no memory alone.
fn closed(e: &Expr, env: &Env) -> Option<Expr> {
    match e {
        Expr::Path { segments, .. } => {
            let [name] = &segments[..] else { return None };
            match env.near.get(name) {
                Some(Known::Line(constant)) => Some(constant.clone()),
                None if name == "sr" || name.starts_with('#') => Some(e.clone()),
                _ => None,
            }
        }
        Expr::Index { base, index, .. } => item(&closed(base, env)?, whole(index)?),
        // One of a list is written out already ([`Names::call`]).
        Expr::Call { callee, args, span } if callee.as_single_ident() == Some("sum") => {
            let [bank] = &args[..] else { return None };
            let (bank, mut widths) = (closed(bank, env)?, Vec::new());
            lane(&bank, 0, &mut widths);
            let n = *widths.first().filter(|n| widths.iter().all(|w| w == *n))?;
            sum_of(&(0..n).map(|k| lane(&bank, k, &mut widths)).collect::<Vec<_>>(), span)
        }
        Expr::Call { callee, .. } if !callee.as_single_ident().is_some_and(crate::stdlib_sigs::is_plain) => None,
        Expr::Pipeline { lhs, rhs, span } => {
            let Expr::Call { callee, args, .. } = rhs.as_ref() else { return None };
            let args = core::iter::once(lhs.as_ref()).chain(args).cloned().collect();
            closed(&Expr::Call { callee: callee.clone(), args, span: span.clone() }, env)
        }
        Expr::Number { .. } | Expr::Binary { .. } | Expr::Unary { .. } | Expr::ListLit { .. } | Expr::Vector { .. } | Expr::Call { .. } => {
            let mut all = true;
            let out = e.map(&mut |x| {
                closed(x, env).unwrap_or_else(|| {
                    all = false;
                    x.clone()
                })
            });
            all.then_some(out)
        }
        _ => None,
    }
}

/// `e` as one number, if it is constant and a number can carry its unit;
/// otherwise as it stands.
fn fold(e: Expr, env: &Env) -> Expr {
    let span = e.span();
    let Some(constant) = closed(&e, env).filter(|_| literal(&e).is_none()) else { return e };
    if literal(&constant).is_some() {
        return constant.at(span);
    }
    value_of(&constant).and_then(|(value, unit)| number(value, unit, &span)).unwrap_or(e)
}

/// `value` as it would be written, if a suffix can carry its unit.
fn number(value: f64, unit: Monomial, span: &Span) -> Option<Expr> {
    let suffix = match unit {
        Monomial::DIMLESS => None,
        Monomial::HZ => Some(UnitSuffix::Hz),
        Monomial::S => Some(UnitSuffix::S),
        Monomial::DB => Some(UnitSuffix::Db),
        _ => return None,
    };
    let number = Expr::Number { value: value.abs(), suffix, span: span.clone() };
    Some(if value < 0.0 { Expr::Unary { op: UnOp::Neg, expr: Box::new(number), span: span.clone() } } else { number })
}

/// The value of a [`closed`] expression in SI units, and its unit. `None` for
/// one that `check` refuses.
fn value_of(e: &Expr) -> Option<(f64, Monomial)> {
    if let Some((v, sx)) = literal(e) {
        let Ty::Quantity(unit) = literal_ty(sx) else { return None };
        return Some((si(v, sx), unit));
    }
    match e {
        Expr::Path { segments, .. } if segments[..] == ["sr"] => Some((f64::from(fugue_module::SAMPLE_RATE), Monomial::HZ)),
        Expr::Unary { op: UnOp::Neg, expr, .. } => value_of(expr).map(|(v, unit)| (-v, unit)),
        // The first of a `sum`.
        Expr::Vector { items, .. } if let [one] = &items[..] => value_of(one),
        Expr::Call { callee, args, .. } => {
            let name = callee.as_single_ident()?;
            let (mut given, mut unit) = (Vec::with_capacity(args.len()), Monomial::DIMLESS);
            for (i, arg) in args.iter().enumerate() {
                let (v, of) = value_of(arg)?;
                let carries = i < crate::stdlib_sigs::unit_args(name);
                if i == 0 && carries {
                    unit = of;
                }
                if of != (if carries { unit } else { Monomial::DIMLESS }) {
                    return None;
                }
                given.push(v as f32);
            }
            Some((f64::from(crate::stdlib_sigs::plain(name, &given)?), unit))
        }
        Expr::Binary { op, lhs, rhs, .. } => {
            let ((a, ua), (b, ub)) = (value_of(lhs)?, value_of(rhs)?);
            let holds = |test: bool| Some((f64::from(u8::from(test)), Monomial::DIMLESS));
            match op {
                BinOp::Mul => Some((a * b, ua.mul(ub))),
                BinOp::Div => Some((a / b, ua.div(ub))),
                _ if ua != ub => None,
                BinOp::Add => Some((a + b, ua)),
                BinOp::Sub => Some((a - b, ua)),
                BinOp::Lt => holds(a < b),
                BinOp::Gt => holds(a > b),
                BinOp::LtEq => holds(a <= b),
                BinOp::GtEq => holds(a >= b),
                BinOp::EqEq => holds(a == b),
                BinOp::NotEq => holds(a != b),
            }
        }
        _ => None,
    }
    .filter(|(v, _)| v.is_finite())
}
