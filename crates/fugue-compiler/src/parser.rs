//! Hand-written recursive descent parser. Pair to `lexer` / `surface`.
//!
//! - Pratt operator parser (`|>`, comparison, `+ - * /`, unary `-`).
//! - Postfix `f(args)` and `v[i]`; `@n(input)` fixed delay.
//! - Process body statements: `Bind`, `ParamDecl` (special-cased
//!   `name = param.<taper>(lo, hi) default`), `Feedback`, `FeedbackBlock`.
//! - Top level: processes, functions, library items, routes, bindings.

use alloc::{boxed::Box, string::{String, ToString}, vec, vec::Vec};
use crate::surface::{
    BinOp, Expr, FeedbackBinding, File, FunctionDef, Ident, ItemUse, KnobValue, OutletType, ProcessDef,
    ProcessStmt, Taper, TopItem, UnOp,
};
use crate::Diagnostic;
use crate::lexer::lex;
use crate::token::{Keyword, PUNCTUATION, Span, Token, TokenKind, UnitSuffix};

/// Top-level entry — parses a full `.fugue` source.
pub fn parse(src: &str) -> Result<File, Diagnostic> {
    parse_tokens(lex(src)?)
}

/// The same from tokens already lexed.
pub(crate) fn parse_tokens(tokens: Vec<Token>) -> Result<File, Diagnostic> {
    Parser::new(tokens).parse_file()
}

/// Parse a single process body for unit-testing the expression / stmt
/// grammar in isolation. Returns the inner `Vec<ProcessStmt>`.
#[cfg(test)]
pub fn parse_process_body(src: &str) -> Result<Vec<ProcessStmt>, Diagnostic> {
    let tokens = lex(src)?;
    let mut p = Parser::new(tokens);
    let def = p.parse_process_def()?;
    p.expect_kind(&TokenKind::Eof, "end of file")?;
    Ok(def.body)
}

/// Parse a single expression for unit-testing.
#[cfg(test)]
pub fn parse_expr(src: &str) -> Result<Expr, Diagnostic> {
    let tokens = lex(src)?;
    let mut p = Parser::new(tokens);
    let e = p.parse_expr()?;
    p.expect_kind(&TokenKind::Eof, "end of file")?;
    Ok(e)
}

// ─────────────────────────────────────────────────────────────────────────────
// Parser core
// ─────────────────────────────────────────────────────────────────────────────

struct Parser {
    tokens: Vec<Token>,
    pos: usize,
    /// How deep the expression being parsed nests: one per recursive entry
    /// and one per operator folded onto a chain, so it bounds the depth of
    /// the tree every later pass recurses over ([`crate::limits::NESTING`]).
    depth: usize,
}

impl Parser {
    fn new(tokens: Vec<Token>) -> Self {
        Self { tokens, pos: 0, depth: 0 }
    }

    fn peek(&self) -> &Token {
        &self.tokens[self.pos]
    }

    fn peek_at(&self, offset: usize) -> Option<&Token> {
        self.tokens.get(self.pos + offset)
    }

    fn bump(&mut self) -> Token {
        let t = self.tokens[self.pos].clone();
        if self.pos + 1 < self.tokens.len() {
            self.pos += 1;
        }
        t
    }

    fn eat(&mut self, kind: &TokenKind) -> bool {
        let there = self.peek().kind == *kind;
        if there {
            self.bump();
        }
        there
    }

    fn expect_kind(&mut self, kind: &TokenKind, what: &str) -> Result<Token, Diagnostic> {
        if self.peek().kind == *kind {
            return Ok(self.bump());
        }
        self.err_here(format!("expected {what}, found {}", self.peek().kind))
    }

    fn expect_kw(&mut self, kw: Keyword, what: &str) -> Result<Token, Diagnostic> {
        self.expect_kind(&TokenKind::Kw(kw), what)
    }

    /// One `item` or more, with commas between.
    fn list<T>(&mut self, item: impl Fn(&mut Self) -> Result<T, Diagnostic>) -> Result<Vec<T>, Diagnostic> {
        let mut items = vec![item(self)?];
        while self.eat(&TokenKind::Comma) {
            items.push(item(self)?);
        }
        Ok(items)
    }

    /// Where the token before this one stands.
    fn last_span(&self) -> &Span {
        &self.tokens[self.pos.saturating_sub(1)].span
    }

    /// Expect a *closing* delimiter (`)`, `]`, `}`) that matches the one
    /// opened at `open`. Same as [`expect_kind`] on success, but on failure
    /// the error points at the **opening** delimiter — the root cause the
    /// author can act on — instead of the unexpected token where parsing
    /// stalled.
    fn expect_close(
        &mut self,
        kind: &TokenKind,
        what: &str,
        open: &Token,
    ) -> Result<Token, Diagnostic> {
        if self.peek().kind == *kind {
            return Ok(self.bump());
        }
        Err(Diagnostic::new(open.span.clone(), format!(
            "unclosed {}: expected {what}, found {}", open.kind, self.peek().kind
        )))
    }

    fn err_here<T>(&self, message: String) -> Result<T, Diagnostic> {
        let tok = self.peek();
        Err(Diagnostic::new(tok.span.clone(), message))
    }

    /// Refuse the statement just read, from token `at` on, if it follows another on that
    /// one's line with no `;`. Asked once it is read, so that text which is no statement
    /// gets the message of its own fault.
    fn expect_parted(&self, at: usize) -> Result<(), Diagnostic> {
        let first = &self.tokens[at];
        let before = at.checked_sub(1).map(|i| &self.tokens[i].kind);
        if first.newline_before || matches!(before, None | Some(TokenKind::Semi | TokenKind::LBrace)) {
            return Ok(());
        }
        Err(Diagnostic::new(join(&first.span, self.last_span()), format!(
            "a statement ends with its line: put {} on a new line or after a `;`", first.kind
        )))
    }

    /// Refuse a number in `bpm` in the top-level statement just read, from token `at` on,
    /// unless that is the tempo: the checker's units have none for it.
    fn refuse_bpm(&self, at: usize) -> Result<(), Diagnostic> {
        let bpm = |t: &&Token| matches!(t.kind, TokenKind::Number { suffix: Some(UnitSuffix::Bpm), .. });
        match self.tokens[at..self.pos].iter().find(bpm) {
            Some(t) if self.tokens[at].kind != TokenKind::Kw(Keyword::Tempo) => Err(Diagnostic::new(
                t.span.clone(),
                "`bpm` is the unit of `tempo` alone (`tempo = 120bpm`); a rate that follows the tempo is `1 / bar`",
            )),
            _ => Ok(()),
        }
    }

    // ── File / top level ─────────────────────────────────────────────────

    fn parse_file(&mut self) -> Result<File, Diagnostic> {
        let mut items = Vec::new();
        while !matches!(self.peek().kind, TokenKind::Eof) {
            let at = self.pos;
            items.push(self.parse_top_item()?);
            self.expect_parted(at)?;
            self.refuse_bpm(at)?;
            self.eat(&TokenKind::Semi);
        }
        Ok(File { items })
    }

    fn parse_top_item(&mut self) -> Result<TopItem, Diagnostic> {
        let eq_at = |n| self.peek_at(n).is_some_and(|t| t.kind == TokenKind::Eq);
        match &self.peek().kind {
            TokenKind::Kw(Keyword::Process) if eq_at(1) || eq_at(2) => Ok(TopItem::Item(self.parse_item_use()?)),
            TokenKind::Kw(Keyword::Process) => Ok(TopItem::Process(self.parse_process_def()?)),
            // `tempo = …` — the config keyword is the single-segment lhs.
            TokenKind::Kw(Keyword::Tempo) => self.parse_top_binding_from_kw(),
            // Neither is a setting; a patch line that sets one would be read
            // and ignored, so it is refused.
            TokenKind::Kw(Keyword::SampleRate) => self.err_here(
                "fugue always runs at 48 kHz: remove this line (a body reads the rate as `sr`)".into(),
            ),
            TokenKind::Kw(Keyword::Channels) => self.err_here(
                "`channels` is set by the host, not by the patch: the output is always stereo, \
                 so remove this line"
                    .into(),
            ),
            // An expression-led statement: either a binding (`name = expr`)
            // or a route (`SOURCE -> TARGET`). The
            // leading expression is parsed once, then dispatched on whether
            // `=` or `->` follows. Covers a `"quote" -> …` (string source),
            // a `kick -> …` (path source), and `800Hz + lfo -> …` (signal).
            TokenKind::Ident(_)
            | TokenKind::Str(_)
            | TokenKind::Number { .. }
            | TokenKind::LParen
            | TokenKind::LBracket
            | TokenKind::Minus
            | TokenKind::At => self.parse_route_or_binding(),
            _ => self.err_here(format!(
                "expected a process, a function, a binding or a route, found {}",
                self.peek().kind
            )),
        }
    }

    /// `tempo = …`, the one config line a patch sets.
    fn parse_top_binding_from_kw(&mut self) -> Result<TopItem, Diagnostic> {
        let tok = self.bump();
        let lhs = vec![Keyword::Tempo.as_str().to_string()];
        self.expect_kind(&TokenKind::Eq, "`=`")?;
        let rhs = self.parse_expr()?;
        let span = tok.span.start..rhs.span().end;
        Ok(TopItem::Binding { lhs, rhs, span })
    }

    /// Parse an expression-led top-level statement: a `path = expr` binding or
    /// a `SOURCE -> TARGET [-> …]` route (docs/DESIGN.md §1). The leading
    /// expression is parsed once (it stops at `=`/`->`, neither of which is an
    /// expression operator), then dispatched.
    fn parse_route_or_binding(&mut self) -> Result<TopItem, Diagnostic> {
        let starts_statement = self.peek().starts_statement;
        let first = self.parse_expr()?;
        match &self.peek().kind {
            TokenKind::RArrow => {
                let start = first.span().start;
                let mut stages = vec![first];
                while self.eat(&TokenKind::RArrow) {
                    stages.push(self.parse_expr()?);
                }
                let end = stages.last().expect("≥1 stage").span().end;
                Ok(TopItem::Route { stages, span: start..end })
            }
            TokenKind::Eq | TokenKind::LBrace if matches!(&first, Expr::Call { callee, .. } if callee.as_single_ident().is_some()) => {
                Ok(TopItem::Function(self.parse_function(first)?))
            }
            TokenKind::Eq => {
                self.bump();
                // A binding LHS is a name or dotted path; anything else with a
                // trailing `=` is a user error the route arm never reaches.
                let lhs_span = first.span();
                let Expr::Path { segments, .. } = first else {
                    return Err(Diagnostic::new(lhs_span, "binding LHS must be a name or dotted path (`name = …`)"));
                };
                let rhs = self.parse_expr()?;
                let span = lhs_span.start..rhs.span().end;
                // `bass2 = bass { … }`: only a process has braces.
                if let ([name], Expr::Path { segments: from, .. }, TokenKind::LBrace) = (&segments[..], &rhs, &self.peek().kind) {
                    return Err(Diagnostic::new(span, crate::library::made_from(name, &from.join("."))));
                }
                Ok(TopItem::Binding { lhs: segments, rhs, span })
            }
            // The statement is the expression alone; point at it, not at
            // whatever follows (often the next line, or the end of file).
            next => {
                let cut = if self.peek().starts_statement || starts_statement {
                    "; a line that starts with `-`, `(` or `[` is a statement of its own, so to go on from the \
                     line above, end that line with the operator"
                } else {
                    ""
                };
                Err(Diagnostic::new(first.span(), format!(
                    "a line at the top level is a binding (`name = …`) or a route (`… -> target`); \
                     this expression is followed by {next}{cut}"
                )))
            }
        }
    }

    /// The rest of `warm(x, amount) = …` or `warm(x, amount) { … }`, from the
    /// `=` or the `{` on.
    fn parse_function(&mut self, head: Expr) -> Result<FunctionDef, Diagnostic> {
        let Expr::Call { callee, args: names, span } = head else { return self.err_here("expected a function".into()) };
        let name = callee.as_single_ident().unwrap_or_default().to_string();
        let mut args = Vec::with_capacity(names.len());
        for arg in &names {
            let Some(arg) = arg.as_single_ident() else {
                return Err(Diagnostic::new(arg.span(), format!(
                    "a function's arguments are plain names (`{name}(x, k) = …`)"
                )));
            };
            args.push(arg.to_string());
        }
        let body = if self.eat(&TokenKind::Eq) {
            let value = self.parse_expr()?;
            vec![ProcessStmt::Bind { name: "out".into(), span: value.span(), value }]
        } else {
            self.parse_body()?.0
        };
        Ok(FunctionDef { name, args, body, span })
    }

    /// `{ … }`, a statement a line, and where it ends.
    fn parse_body(&mut self) -> Result<(Vec<ProcessStmt>, Span), Diagnostic> {
        let open_brace = self.expect_kind(&TokenKind::LBrace, "`{`")?;
        let mut body = Vec::new();
        while !matches!(self.peek().kind, TokenKind::RBrace | TokenKind::Eof) {
            let at = self.pos;
            body.push(self.parse_process_stmt()?);
            self.expect_parted(at)?;
            self.eat(&TokenKind::Semi);
        }
        let end = self.expect_close(&TokenKind::RBrace, "`}`", &open_brace)?;
        Ok((body, end.span))
    }

    // ── Process def ──────────────────────────────────────────────────────

    fn parse_process_def(&mut self) -> Result<ProcessDef, Diagnostic> {
        let start = self.expect_kw(Keyword::Process, "`process`")?;

        // Name + optional arg list
        let name = self.parse_ident()?;
        // A bare arg is an event port; `: audio` makes it an audio input
        // (docs/DESIGN.md §1.1).
        let (args, arg_types): (Vec<Ident>, Vec<_>) = match self.peek().kind {
            TokenKind::LParen => {
                let open = self.bump();
                let args = match self.peek().kind {
                    TokenKind::RParen => Vec::new(),
                    _ => self.list(|p| Ok((p.parse_ident()?, p.parse_port_type_annotation()?)))?,
                };
                self.expect_close(&TokenKind::RParen, "`)`", &open)?;
                args.into_iter().unzip()
            }
            _ => Default::default(),
        };

        // Optional outlet type
        let outlet = match self.eat(&TokenKind::RArrow) {
            true => Some(self.parse_outlet_type()?),
            false => None,
        };

        let voices = self.parse_voices()?.unwrap_or(1);

        if !args.is_empty() && matches!(self.peek().kind, TokenKind::Eq) {
            return self.err_here(
                "a process made from another has the ports of that one: leave them out (`process kick = drums.kick`)".into(),
            );
        }
        let (body, end) = self.parse_body()?;

        Ok(ProcessDef {
            name,
            args,
            arg_types,
            outlet,
            voices,
            body,
            item: None,
            uses: Vec::new(),
            span: join(&start.span, &end),
        })
    }

    /// Optional `voices N` polyphony clause (docs/DESIGN.md §3.4). `voices` is
    /// a contextual keyword (a bare ident before the body `{`), so it never
    /// collides with a process name or arg.
    fn parse_voices(&mut self) -> Result<Option<u32>, Diagnostic> {
        if !matches!(&self.peek().kind, TokenKind::Ident(id) if id == "voices") {
            return Ok(None);
        }
        self.bump();
        match self.peek().kind {
            TokenKind::Number { value, suffix: None }
                if value % 1.0 == 0.0 && value >= 1.0 && value <= f64::from(crate::limits::VOICES) =>
            {
                self.bump();
                Ok(Some(value as u32))
            }
            _ => self.err_here(format!(
                "`voices` needs a whole number of voices from 1 to {} (`voices 8`), found {}",
                crate::limits::VOICES,
                self.peek().kind
            )),
        }
    }

    /// `process name = drums.kick [voices N] [{ knob = value; … }]`, or a process
    /// of the file in place of the item. Which there are, and their knobs, is
    /// [`crate::library`]'s to say.
    fn parse_item_use(&mut self) -> Result<ItemUse, Diagnostic> {
        let start = self.expect_kw(Keyword::Process, "`process`")?;
        if matches!(self.peek().kind, TokenKind::Eq) {
            return self.err_here(
                "this process needs a name of yours to route by: `process kick = drums.kick`".into(),
            );
        }
        let name = self.parse_ident()?;
        self.expect_kind(&TokenKind::Eq, "`=`")?;
        let first = self.peek().span.clone();
        if !matches!(self.peek().kind, TokenKind::Ident(_)) {
            return self.err_here(format!(
                "`process {name} =` takes the name of a library item (`process {name} = drums.kick`) or of a process of this file, found {}; \
                 a body of your own has no `=` (`process {name}(trig) {{ … }}`)",
                self.peek().kind
            ));
        }
        let mut path = vec![self.parse_ident()?];
        let mut end = first.clone();
        while self.eat(&TokenKind::Dot) {
            end = self.peek().span.clone();
            path.push(self.parse_ident()?);
        }
        let path_span = join(&first, &end);
        if matches!(self.peek().kind, TokenKind::LParen) && !self.peek().newline_before {
            let item = path.join(".");
            return self.err_here(format!(
                "`{item}` is not called here: its knobs go in braces, by name (`process {name} = {item} {{ knob = value }}`), \
                 and what plays it is routed in below"
            ));
        }
        let voices_at = self.peek().span.clone();
        let voices = self.parse_voices()?;
        if voices.is_some() {
            end = join(&voices_at, self.last_span());
        }
        let mut knobs = Vec::new();
        if matches!(self.peek().kind, TokenKind::LBrace) {
            let open = self.bump();
            while let TokenKind::Ident(knob) = self.peek().kind.clone() {
                let start = self.pos;
                let at = self.bump().span;
                self.expect_kind(&TokenKind::Eq, &format!("`=` and a value (`{knob} = …`)"))?;
                let value = self.parse_expr()?;
                knobs.push(KnobValue { name: knob, span: join(&at, &value.span()), value });
                self.expect_parted(start)?;
                if matches!(self.peek().kind, TokenKind::Comma) {
                    return self.err_here("a `;` or a new line goes between two knobs, not a `,`".into());
                }
                self.eat(&TokenKind::Semi);
            }
            if !matches!(self.peek().kind, TokenKind::RBrace | TokenKind::Eof) {
                return self.err_here(format!(
                    "these braces hold the knobs you change, each `knob = value`; found {}",
                    self.peek().kind
                ));
            }
            end = self.expect_close(&TokenKind::RBrace, "`}`", &open)?.span;
        }
        Ok(ItemUse { name, path, path_span, voices, knobs, span: join(&start.span, &end) })
    }

    /// Parse an optional `: audio | (audio, audio)` port-type
    /// annotation after an arg name (docs/DESIGN.md §1.1, §17). Returns `None`
    /// when no `:` follows.
    fn parse_port_type_annotation(
        &mut self,
    ) -> Result<Option<crate::surface::PortType>, Diagnostic> {
        use crate::surface::PortType;
        if !self.eat(&TokenKind::Colon) {
            return Ok(None);
        }
        let tok = self.peek().clone();
        match &tok.kind {
            TokenKind::Ident(id) if id == "audio" => {
                self.bump();
                Ok(Some(PortType::Audio))
            }
            // The outlet spelling: `(audio, audio)` is two wide.
            TokenKind::LParen => match self.parse_outlet_type()? {
                OutletType::Mono => Ok(Some(PortType::Audio)),
                OutletType::Stereo => Ok(Some(PortType::Stereo)),
                OutletType::Vector(n) => Err(Diagnostic::new(tok.span.clone(), format!(
                    "an audio port is `audio` or `(audio, audio)`; a port {n} wide is not \
                     built (collapse the source with `mix(M)` first)"
                ))),
            },
            _ => self.err_here(format!(
                "expected port type `audio` or `(audio, audio)` after `:`, found {}",
                tok.kind
            )),
        }
    }

    fn parse_outlet_type(&mut self) -> Result<OutletType, Diagnostic> {
        // `audio` (bare ident) → Mono. `(audio, audio)` → Stereo. `(audio, audio, ...)` → Vector(N).
        if let TokenKind::Ident(_) = &self.peek().kind {
            let id = self.parse_ident()?;
            if id != "audio" {
                return Err(Diagnostic::new(self.last_span().clone(), format!(
                    "expected outlet type (`audio` or `(audio, audio[, ...])`), found `{id}`"
                )));
            }
            return Ok(OutletType::Mono);
        }
        if matches!(self.peek().kind, TokenKind::LParen) {
            let open = self.bump();
            let count = self.list(|p| match p.parse_ident()? {
                id if id == "audio" => Ok(()),
                id => Err(Diagnostic::new(p.last_span().clone(), format!("outlet vector elements must be `audio`, found `{id}`"))),
            })?.len();
            self.expect_close(&TokenKind::RParen, "`)`", &open)?;
            return Ok(match count {
                1 => OutletType::Mono,
                2 => OutletType::Stereo,
                n => OutletType::Vector(n),
            });
        }
        self.err_here(format!(
            "expected outlet type after `->`, found {}",
            self.peek().kind
        ))
    }

    // ── Process body statements ──────────────────────────────────────────

    fn parse_process_stmt(&mut self) -> Result<ProcessStmt, Diagnostic> {
        // `feedback name = ...` or `feedback { ... }`
        if matches!(&self.peek().kind, TokenKind::Kw(Keyword::Feedback)) {
            return self.parse_feedback_stmt();
        }

        // `name = expr` or `name = param.<taper>(lo, hi) default`
        // (`out` is just an identifier with kw spelling here.)
        let lhs = self.parse_bind_lhs()?;
        self.expect_kind(&TokenKind::Eq, "`=`")?;
        let rhs = self.parse_expr()?;

        // `param.<taper>(lo, hi) default` is the param-decl form
        // (SPEC.md §6).
        let span = join(&lhs.1, &rhs.span());
        if let Some((taper, [lo, hi, default], smooth)) = param_decl(&rhs) {
            let (lo, hi, default) = (lo.clone(), hi.clone(), default.clone());
            return Ok(ProcessStmt::ParamDecl { name: lhs.0, taper, lo, hi, default, smooth: smooth.cloned(), span });
        }
        refuse_malformed_param(&lhs.0, &rhs)?;
        Ok(ProcessStmt::Bind { name: lhs.0, value: rhs, span })
    }

    fn starts_primary(&self) -> bool {
        matches!(
            self.peek().kind,
            TokenKind::Number { .. }
                | TokenKind::Str(_)
                | TokenKind::Ident(_)
                | TokenKind::LParen
                | TokenKind::Minus
                | TokenKind::At
                | TokenKind::Kw(Keyword::Out)
        )
    }

    fn parse_feedback_stmt(&mut self) -> Result<ProcessStmt, Diagnostic> {
        let start = self.expect_kw(Keyword::Feedback, "`feedback`")?;
        if matches!(self.peek().kind, TokenKind::LBrace) {
            let open_brace = self.bump();
            let mut bindings = Vec::new();
            while !matches!(self.peek().kind, TokenKind::RBrace | TokenKind::Eof) {
                let start = self.pos;
                // `let` is contextual: only `let <ident>` here marks a local,
                // so `let` stays an ordinary name everywhere else.
                let local = matches!(&self.peek().kind, TokenKind::Ident(n) if n == "let")
                    && matches!(self.peek_at(1).map(|t| &t.kind), Some(TokenKind::Ident(_)));
                if local {
                    self.bump();
                }
                let name = self.parse_ident()?;
                let name_span = self.last_span().clone();
                self.expect_kind(&TokenKind::Eq, "`=`")?;
                let value = self.parse_expr()?;
                let span = join(&name_span, &value.span());
                if bindings.iter().any(|b: &FeedbackBinding| b.name == name && (local || b.local)) {
                    return Err(Diagnostic::new(span, format!("`{name}` is bound twice in this `feedback` block")));
                }
                bindings.push(FeedbackBinding { name, value, span, local });
                self.expect_parted(start)?;
                self.eat(&TokenKind::Semi);
            }
            let end = self.expect_close(&TokenKind::RBrace, "`}`", &open_brace)?;
            let span = join(&start.span, &end.span);
            if bindings.iter().all(|b| b.local) {
                return Err(Diagnostic::new(span, match bindings[..] {
                    [] => "`feedback { }` block is empty; use `feedback name = …` for a single wire",
                    _ => "`feedback { }` block has no wire; a `let` alone is an ordinary binding outside the block",
                }));
            }
            // A single-binding block desugars to the single-wire `feedback name
            // = value` form — one semantics, byte-identical lowering
            // (docs/DESIGN.md §14 Feedback banks).
            if let [only] = &bindings[..] {
                return Ok(ProcessStmt::Feedback { name: only.name.clone(), value: only.value.clone(), span });
            }
            return Ok(ProcessStmt::FeedbackBlock { bindings, span });
        }
        // single-wire form
        let name = self.parse_ident()?;
        self.expect_kind(&TokenKind::Eq, "`=`")?;
        let value = self.parse_expr()?;
        let span = join(&start.span, &value.span());
        Ok(ProcessStmt::Feedback { name, value, span })
    }

    /// Parse the LHS of a process-body binding: an identifier or the `out`
    /// keyword (normalised to ident `"out"`).
    fn parse_bind_lhs(&mut self) -> Result<(Ident, Span), Diagnostic> {
        let name = match &self.peek().kind {
            TokenKind::Ident(name) => name.clone(),
            TokenKind::Kw(Keyword::Out) => "out".to_string(),
            other => return self.err_here(format!("expected identifier or `out` at start of binding, found {other}")),
        };
        Ok((name, self.bump().span))
    }

    fn parse_ident(&mut self) -> Result<Ident, Diagnostic> {
        match self.peek().kind.clone() {
            TokenKind::Ident(name) => {
                self.bump();
                Ok(name)
            }
            other => self.err_here(format!("expected identifier, found {other}")),
        }
    }

    // ── Expression parsing (Pratt) ───────────────────────────────────────

    fn parse_expr(&mut self) -> Result<Expr, Diagnostic> {
        self.parse_expr_bp(0)
    }

    /// Pratt binding-power parser. Each infix operator carries (left, right)
    /// binding powers; left ≥ min_bp continues the loop.
    ///
    /// Precedence (low → high):
    ///   1. `|>`                    (left-assoc)
    ///   2. `< > <= >= == !=`       (left-assoc)
    ///   3. `+ -`                   (left-assoc)
    ///   4. `* /`                   (left-assoc)
    ///   5. unary `-`               (prefix)
    ///   6. postfix `(...)` `[...]` (call, index)
    fn parse_expr_bp(&mut self, min_bp: u8) -> Result<Expr, Diagnostic> {
        let entry = self.depth;
        let parsed = self.parse_expr_bp_inner(min_bp);
        self.depth = entry;
        parsed
    }

    /// One level deeper; refused past [`crate::limits::NESTING`].
    fn descend(&mut self) -> Result<(), Diagnostic> {
        self.depth += 1;
        if self.depth > crate::limits::NESTING {
            return self.err_here(format!(
                "this expression nests more than {} deep; split it into named bindings",
                crate::limits::NESTING
            ));
        }
        Ok(())
    }

    fn parse_expr_bp_inner(&mut self, min_bp: u8) -> Result<Expr, Diagnostic> {
        self.descend()?;
        // Prefix unary
        let mut lhs = if matches!(self.peek().kind, TokenKind::Minus) {
            let minus = self.bump();
            negated(&minus, self.parse_expr_bp(PREFIX_BP)?)
        } else {
            self.parse_primary_with_postfix()?
        };

        while let Some((op, lbp, rbp)) = peek_infix(&self.peek().kind) {
            if lbp < min_bp || self.peek().starts_statement {
                break;
            }
            self.descend()?;
            self.bump();
            let rhs = self.parse_expr_bp(rbp)?;
            let span = join(&lhs.span(), &rhs.span());
            let (l, r) = (Box::new(lhs), Box::new(rhs));
            lhs = match op {
                InfixOp::Pipeline => Expr::Pipeline { lhs: l, rhs: r, span },
                InfixOp::Bin(op) => Expr::Binary { op, lhs: l, rhs: r, span },
            };
        }

        Ok(lhs)
    }

    /// Primary followed by zero or more postfix operators (calls / indexing).
    fn parse_primary_with_postfix(&mut self) -> Result<Expr, Diagnostic> {
        let mut e = self.parse_primary()?;
        loop {
            match &self.peek().kind {
                TokenKind::LParen if !self.peek().starts_statement => {
                    e = self.parse_call_tail(e)?;
                    // After a 2-arg `param.<taper>(lo, hi)` call, the default
                    // sits juxtaposed (no operator). Absorb it as the 3rd
                    // arg here — before pratt operators bind, so `|> smooth`
                    // still composes correctly downstream.
                    e = self.maybe_absorb_param_default(e)?;
                }
                TokenKind::LBracket if !self.peek().starts_statement => {
                    e = self.parse_index_tail(e)?;
                }
                _ => break,
            }
            // After the tail, so that `f(f(x))` counts each call once.
            self.descend()?;
        }
        Ok(e)
    }

    /// If `e` is a 2-arg `param.<taper>(lo, hi)` call and the next token
    /// starts a primary, consume the primary as a curried 3rd arg.
    fn maybe_absorb_param_default(&mut self, e: Expr) -> Result<Expr, Diagnostic> {
        if !matches!(param_call(&e), Some((_, [_, _]))) || !self.starts_primary() {
            return Ok(e);
        }
        // Don't absorb across a line break: an implicit default is juxtaposed
        // on the *same* line (`param.log(40Hz, 200Hz) 55Hz`). A token that
        // starts the next line is the following statement's — swallowing it
        // (an `out`/ident binding head) as a curried 3rd arg both mis-parses
        // and mis-locates the diagnostic at that statement's `=`.
        if self.peek().newline_before {
            return Ok(e);
        }
        // The default stays a single primary so a trailing `|> …` still
        // composes — but a leading `-` (negative default, e.g. an az/el
        // knob over -1..1) must be absorbed as a unary negation here, since
        // `parse_primary` itself doesn't handle the prefix `-`.
        let default = if matches!(self.peek().kind, TokenKind::Minus) {
            let minus = self.bump();
            negated(&minus, self.parse_primary()?)
        } else {
            self.parse_primary()?
        };
        let Expr::Call { callee, mut args, span } = e else { return Ok(e) };
        let span = join(&span, &default.span());
        args.push(default);
        Ok(Expr::Call { callee, args, span })
    }

    fn parse_primary(&mut self) -> Result<Expr, Diagnostic> {
        let tok = self.peek().clone();
        match tok.kind {
            TokenKind::Number { value, suffix } => {
                self.bump();
                Ok(Expr::Number { value, suffix, span: tok.span })
            }
            TokenKind::Str(value) => {
                self.bump();
                Ok(Expr::Str { value, span: tok.span })
            }
            TokenKind::Ident(_) | TokenKind::Kw(Keyword::Param) | TokenKind::Kw(Keyword::Out) => {
                self.parse_path_primary()
            }
            TokenKind::LParen => self.parse_parens_or_vector(),
            TokenKind::LBracket => self.parse_list_literal(),
            TokenKind::At => self.parse_at_delay(),
            _ => self.err_here(format!("expected expression, found {}", tok.kind)),
        }
    }

    /// `@n(input)`: the count is a number, a name, or an expression in brackets.
    fn parse_at_delay(&mut self) -> Result<Expr, Diagnostic> {
        let at = self.expect_kind(&TokenKind::At, "`@`")?;
        let tok = self.peek().clone();
        let count = match tok.kind {
            TokenKind::Number { value, suffix } => {
                self.bump();
                Expr::Number { value, suffix, span: tok.span }
            }
            TokenKind::Ident(name) => {
                self.bump();
                Expr::Path { segments: vec![name], span: tok.span }
            }
            TokenKind::LParen => {
                self.bump();
                let count = self.parse_expr()?;
                self.expect_close(&TokenKind::RParen, "`)`", &tok)?;
                count
            }
            _ => {
                return self.err_here(format!(
                    "`@` is followed by how many samples, then what is delayed (`@480(x)`, `@(48 * i)(x)`); found {}",
                    tok.kind
                ));
            }
        };
        let open = self.expect_kind(&TokenKind::LParen, "`(` after `@n`")?;
        let input = self.parse_expr()?;
        let rparen = self.expect_close(&TokenKind::RParen, "`)`", &open)?;
        Ok(Expr::AtDelay {
            count: Box::new(count),
            input: Box::new(input),
            span: join(&at.span, &rparen.span),
        })
    }

    /// `a` or `a.b.c`. `param` and `out` are accepted as the first segment
    /// (so `param.log(…)` works and `out` is reachable as an expression
    /// where useful, even though its main use is on the LHS of `=`).
    fn parse_path_primary(&mut self) -> Result<Expr, Diagnostic> {
        let start = self.peek().span.clone();
        let mut segments = Vec::new();
        loop {
            segments.push(match &self.peek().kind {
                TokenKind::Ident(name) => name.clone(),
                TokenKind::Kw(Keyword::Param) => "param".to_string(),
                TokenKind::Kw(Keyword::Out) if segments.is_empty() => "out".to_string(),
                other => return self.err_here(format!("expected identifier in path, found {other}")),
            });
            self.bump();
            let more = self.peek().kind == TokenKind::Dot
                && matches!(self.peek_at(1).map(|t| &t.kind), Some(TokenKind::Ident(_)));
            if !more {
                return Ok(Expr::Path { segments, span: join(&start, self.last_span()) });
            }
            self.bump();
        }
    }

    fn parse_parens_or_vector(&mut self) -> Result<Expr, Diagnostic> {
        let lparen = self.expect_kind(&TokenKind::LParen, "`(`")?;
        // Empty parens `()` are no expression.
        if matches!(self.peek().kind, TokenKind::RParen) {
            return self.err_here("`()` is not a valid expression".to_string());
        }
        let mut items = self.list(Self::parse_expr)?;
        let rparen = self.expect_close(&TokenKind::RParen, "`)` or `,`", &lparen)?;
        if items.len() == 1 {
            // Grouping: unwrap to the inner expression.
            return Ok(items.remove(0));
        }
        Ok(Expr::Vector { items, span: join(&lparen.span, &rparen.span) })
    }

    /// `[c1, …, cN]` — a const vector / matrix literal (docs/DESIGN.md §14 Const
    /// data). Only fires in *primary* (prefix) position; a `[` following a
    /// primary is postfix indexing (`x[k]`), handled by
    /// [`parse_index_tail`]. Elements are ordinary expressions, comma-
    /// separated; const-ness / unit-homogeneity is the checker's job. Empty
    /// `[]` is a parse error.
    fn parse_list_literal(&mut self) -> Result<Expr, Diagnostic> {
        let open = self.expect_kind(&TokenKind::LBracket, "`[`")?;
        if matches!(self.peek().kind, TokenKind::RBracket) {
            let close = self.bump();
            return Err(Diagnostic::new(join(&open.span, &close.span), "empty vector literal `[]`"));
        }
        let items = self.list(Self::parse_expr)?;
        let rbrack = self.expect_close(&TokenKind::RBracket, "`]` or `,`", &open)?;
        Ok(Expr::ListLit { items, span: join(&open.span, &rbrack.span) })
    }

    fn parse_call_tail(&mut self, callee: Expr) -> Result<Expr, Diagnostic> {
        let open = self.expect_kind(&TokenKind::LParen, "`(`")?;
        let args = match self.peek().kind {
            TokenKind::RParen => Vec::new(),
            _ => self.list(Self::parse_expr)?,
        };
        let rparen = self.expect_close(&TokenKind::RParen, "`)`", &open)?;
        let span = join(&callee.span(), &rparen.span);
        Ok(Expr::Call { callee: Box::new(callee), args, span })
    }

    fn parse_index_tail(&mut self, base: Expr) -> Result<Expr, Diagnostic> {
        let open = self.expect_kind(&TokenKind::LBracket, "`[`")?;
        let index = self.parse_expr()?;
        let rbrack = self.expect_close(&TokenKind::RBracket, "`]`", &open)?;
        let span = join(&base.span(), &rbrack.span);
        Ok(Expr::Index { base: Box::new(base), index: Box::new(index), span })
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// Pratt precedence table
// ─────────────────────────────────────────────────────────────────────────────

enum InfixOp {
    Pipeline,
    Bin(BinOp),
}

fn peek_infix(k: &TokenKind) -> Option<(InfixOp, u8, u8)> {
    Some(match k {
        // 1: pipeline (left-assoc)
        TokenKind::PipeGt => (InfixOp::Pipeline, 1, 2),
        // 2: comparisons (left-assoc; not chainable but parser doesn't enforce)
        TokenKind::Lt => (InfixOp::Bin(BinOp::Lt), 3, 4),
        TokenKind::Gt => (InfixOp::Bin(BinOp::Gt), 3, 4),
        TokenKind::LtEq => (InfixOp::Bin(BinOp::LtEq), 3, 4),
        TokenKind::GtEq => (InfixOp::Bin(BinOp::GtEq), 3, 4),
        TokenKind::EqEq => (InfixOp::Bin(BinOp::EqEq), 3, 4),
        TokenKind::NotEq => (InfixOp::Bin(BinOp::NotEq), 3, 4),
        // 3: additive (left)
        TokenKind::Plus => (InfixOp::Bin(BinOp::Add), 5, 6),
        TokenKind::Minus => (InfixOp::Bin(BinOp::Sub), 5, 6),
        // 4: multiplicative (left)
        TokenKind::Star => (InfixOp::Bin(BinOp::Mul), 7, 8),
        TokenKind::Slash => (InfixOp::Bin(BinOp::Div), 7, 8),
        _ => return None,
    })
}

/// Prefix unary `-` binds tighter than every binary but looser than postfix
/// call/index (those are handled at primary level).
const PREFIX_BP: u8 = 9;

/// `e` under the prefix `minus`.
fn negated(minus: &Token, e: Expr) -> Expr {
    let span = join(&minus.span, &e.span());
    Expr::Unary { op: UnOp::Neg, expr: Box::new(e), span }
}

/// One infix operator's Pratt binding powers, for docs/tooling. Built from
/// `peek_infix`, so the published precedence table can never drift from the
/// parser's own.
pub struct OpPrec {
    pub symbol: &'static str,
    pub lbp: u8,
    pub rbp: u8,
}

impl OpPrec {
    /// `"right"` when the left binding power exceeds the right — the Pratt
    /// encoding of right-associativity; `"left"` otherwise. Every binary
    /// operator fugue has is left-associative.
    pub fn assoc(&self) -> &'static str {
        if self.lbp > self.rbp { "right" } else { "left" }
    }
}

/// Every infix operator with its binding powers, loosest-binding first, read
/// straight from `peek_infix`. `fugue-docgen` renders this into the language
/// reference; precedence is never hand-listed in docs.
pub fn precedence_table() -> Vec<OpPrec> {
    let mut rows: Vec<OpPrec> = PUNCTUATION
        .iter()
        .filter_map(|(symbol, k)| peek_infix(k).map(|(_, lbp, rbp)| OpPrec { symbol, lbp, rbp }))
        .collect();
    rows.sort_by_key(|o| o.lbp.min(o.rbp));
    rows
}

// ─────────────────────────────────────────────────────────────────────────────
// Param-decl recognition
// ─────────────────────────────────────────────────────────────────────────────

/// A binding whose right side calls `param.…` but is not a whole param
/// declaration: a taper fugue has not got, a range without its default, or a
/// trailing pipe other than `smooth(t)`. Each would otherwise reach the
/// checker as a call to an unknown function named `param.log`.
fn refuse_malformed_param(name: &str, rhs: &Expr) -> Result<(), Diagnostic> {
    let call = match rhs {
        Expr::Pipeline { lhs, .. } => lhs.as_ref(),
        e => e,
    };
    let Expr::Call { callee, args, span } = call else { return Ok(()) };
    let Expr::Path { segments, span: callee_span } = callee.as_ref() else { return Ok(()) };
    if segments.first().map(String::as_str) != Some("param") {
        return Ok(());
    }
    let refuse = |message: String, span: &Span| Err(Diagnostic::new(span.clone(), message));
    let taper = segments.get(1).map(String::as_str).unwrap_or("");
    if segments.len() != 2 || Taper::lookup(taper).is_none() {
        return refuse(
            format!("`{}` is not a param taper: write `param.lin`, `param.log` or `param.step`", segments.join(".")),
            callee_span,
        );
    }
    match args.len() {
        2 => refuse(
            format!(
                "param `{name}` needs a default after its range, on the same line: \
                 `{name} = param.{taper}(lo, hi) default`"
            ),
            span,
        ),
        3 => refuse(
            "the only pipe after a param declaration is `|> smooth(time)`".into(),
            &rhs.span(),
        ),
        n => refuse(format!("`param.{taper}(lo, hi)` takes a range of two values, got {n}"), span),
    }
}

/// The taper and the arguments of `param.<taper>(…)`: three once the default that
/// stands after the call is absorbed.
fn param_call(e: &Expr) -> Option<(Taper, &[Expr])> {
    let Expr::Call { callee, args, .. } = e else { return None };
    let Expr::Path { segments, .. } = callee.as_ref() else { return None };
    match &segments[..] {
        [param, taper] if param == "param" => Some((Taper::lookup(taper)?, args)),
        _ => None,
    }
}

/// Recognise the full param-decl RHS shape, including an optional trailing
/// `|> smooth(time)` pipeline. Returns the taper, `[lo, hi, default]` and the time.
fn param_decl(e: &Expr) -> Option<(Taper, &[Expr; 3], Option<&Expr>)> {
    let (call, smooth) = match e {
        Expr::Pipeline { lhs, rhs, .. } => match rhs.as_ref() {
            Expr::Call { callee, args, .. } if callee.as_single_ident() == Some("smooth") && args.len() == 1 => {
                (lhs.as_ref(), args.first())
            }
            _ => return None,
        },
        call => (call, None),
    };
    let (taper, args) = param_call(call)?;
    Some((taper, args.try_into().ok()?, smooth))
}

// ─────────────────────────────────────────────────────────────────────────────
// Span helpers
// ─────────────────────────────────────────────────────────────────────────────

fn join(a: &Span, b: &Span) -> Span {
    a.start..b.end
}

// ─────────────────────────────────────────────────────────────────────────────
// Tests
// ─────────────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    fn body(src: &str) -> Vec<ProcessStmt> {
        parse_process_body(src).expect("parse")
    }

    fn expr(src: &str) -> Expr {
        parse_expr(src).expect("parse")
    }

    // ── primaries ────────────────────────────────────────────────────────

    #[test]
    fn primary_number() {
        match expr("440Hz") {
            Expr::Number { value, suffix, .. } => {
                assert_eq!(value, 440.0);
                assert_eq!(suffix, Some(UnitSuffix::Hz));
            }
            other => panic!("expected Number, got {other:?}"),
        }
    }

    #[test]
    fn primary_string() {
        match expr(r#""1 ~ ~ 1""#) {
            Expr::Str { value, .. } => assert_eq!(value, "1 ~ ~ 1"),
            other => panic!("expected Str, got {other:?}"),
        }
    }

    #[test]
    fn primary_ident_single() {
        match expr("freq") {
            Expr::Path { segments, .. } => assert_eq!(segments, vec!["freq".to_string()]),
            other => panic!("expected Path, got {other:?}"),
        }
    }

    #[test]
    fn primary_path_dotted() {
        match expr("param.log") {
            Expr::Path { segments, .. } => {
                assert_eq!(segments, vec!["param".to_string(), "log".to_string()]);
            }
            other => panic!("expected Path, got {other:?}"),
        }
    }

    #[test]
    fn parens_group_strip() {
        // `(x)` is just `x` (single-element grouping unwraps).
        match expr("(freq)") {
            Expr::Path { segments, .. } => assert_eq!(segments, vec!["freq".to_string()]),
            other => panic!("expected Path, got {other:?}"),
        }
    }

    #[test]
    fn parens_vector_multi() {
        match expr("(a, b, c)") {
            Expr::Vector { items, .. } => assert_eq!(items.len(), 3),
            other => panic!("expected Vector, got {other:?}"),
        }
    }

    #[test]
    fn empty_parens_error() {
        assert!(parse_expr("()").is_err());
    }

    // ── calls / index ────────────────────────────────────────────────────

    #[test]
    fn call_simple() {
        match expr("sine(440)") {
            Expr::Call { callee, args, .. } => {
                assert!(matches!(callee.as_ref(), Expr::Path { segments, .. } if segments == &["sine".to_string()]));
                assert_eq!(args.len(), 1);
            }
            other => panic!("expected Call, got {other:?}"),
        }
    }

    #[test]
    fn call_dotted_callee() {
        match expr("param.log(40Hz, 200Hz)") {
            Expr::Call { callee, args, .. } => {
                assert!(matches!(callee.as_ref(), Expr::Path { segments, .. } if segments == &["param".to_string(), "log".to_string()]));
                assert_eq!(args.len(), 2);
            }
            other => panic!("expected Call, got {other:?}"),
        }
    }

    #[test]
    fn index_simple() {
        match expr("v[0]") {
            Expr::Index { base, index, .. } => {
                assert!(matches!(base.as_ref(), Expr::Path { .. }));
                assert!(matches!(index.as_ref(), Expr::Number { .. }));
            }
            other => panic!("expected Index, got {other:?}"),
        }
    }

    #[test]
    fn index_chain() {
        // `M[i][j]` — nested vectors.
        match expr("M[i][j]") {
            Expr::Index { base, .. } => assert!(matches!(base.as_ref(), Expr::Index { .. })),
            other => panic!("expected Index, got {other:?}"),
        }
    }

    // ── bracket const vector / matrix literals ───────────────────────────

    #[test]
    fn list_literal_parses() {
        match expr("[1, 2, 3]") {
            Expr::ListLit { items, .. } => assert_eq!(items.len(), 3),
            other => panic!("expected ListLit, got {other:?}"),
        }
    }

    #[test]
    fn nested_list_literal_parses() {
        // `[[1,0],[0,1]]` — a matrix literal: a ListLit whose items are ListLits.
        match expr("[[1, 0], [0, 1]]") {
            Expr::ListLit { items, .. } => {
                assert_eq!(items.len(), 2);
                assert!(items.iter().all(|i| matches!(i, Expr::ListLit { .. })));
            }
            other => panic!("expected ListLit, got {other:?}"),
        }
    }

    #[test]
    fn leading_bracket_is_list_trailing_bracket_is_index() {
        // `[k]` (prefix) is a list literal; `x[k]` (postfix) is indexing —
        // disambiguated purely by whether a primary precedes the `[`.
        assert!(matches!(expr("[0]"), Expr::ListLit { .. }));
        assert!(matches!(expr("x[0]"), Expr::Index { .. }));
    }

    #[test]
    fn list_literal_then_index_composes() {
        // `[1, 2, 3][0]` — a list literal (prefix `[`) then postfix index.
        match expr("[1, 2, 3][0]") {
            Expr::Index { base, .. } => assert!(matches!(base.as_ref(), Expr::ListLit { .. })),
            other => panic!("expected Index of ListLit, got {other:?}"),
        }
    }

    #[test]
    fn empty_list_literal_errors() {
        let err = parse_expr("[]").unwrap_err();
        assert!(
            err.message.contains("empty vector literal"),
            "msg: {}",
            err.message
        );
    }

    #[test]
    fn list_literal_with_unit_suffixes_parses() {
        // The parser accepts unit-suffixed elements (`[7ms, 3ms]`);
        // homogeneity / const-ness is the checker's job.
        match expr("[7ms, 3ms, 12ms]") {
            Expr::ListLit { items, .. } => {
                assert_eq!(items.len(), 3);
                assert!(matches!(&items[0], Expr::Number { suffix: Some(_), .. }));
            }
            other => panic!("expected ListLit, got {other:?}"),
        }
    }

    #[test]
    fn list_literal_in_call_arg_parses() {
        // `delay([7ms, 3ms])` — a list literal in argument position.
        match expr("delay([7ms, 3ms])") {
            Expr::Call { args, .. } => {
                assert_eq!(args.len(), 1);
                assert!(matches!(&args[0], Expr::ListLit { items, .. } if items.len() == 2));
            }
            other => panic!("expected Call, got {other:?}"),
        }
    }

    // ── operators / precedence ───────────────────────────────────────────

    #[test]
    fn precedence_mul_before_add() {
        // `1 + 2 * 3` ⇒ `1 + (2 * 3)`
        match expr("1 + 2 * 3") {
            Expr::Binary { op: BinOp::Add, lhs, rhs, .. } => {
                assert!(matches!(lhs.as_ref(), Expr::Number { value, .. } if *value == 1.0));
                assert!(matches!(
                    rhs.as_ref(),
                    Expr::Binary {
                        op: BinOp::Mul,
                        ..
                    }
                ));
            }
            other => panic!("expected Binary Add, got {other:?}"),
        }
    }

    #[test]
    fn precedence_add_left_assoc() {
        // `1 - 2 - 3` ⇒ `(1 - 2) - 3`
        match expr("1 - 2 - 3") {
            Expr::Binary { op: BinOp::Sub, lhs, rhs, .. } => {
                assert!(matches!(lhs.as_ref(), Expr::Binary { op: BinOp::Sub, .. }));
                assert!(matches!(rhs.as_ref(), Expr::Number { value, .. } if *value == 3.0));
            }
            other => panic!("expected Binary Sub, got {other:?}"),
        }
    }

    #[test]
    fn unary_neg_binds_tighter_than_mul() {
        // `-2 * 3` ⇒ `(-2) * 3`
        match expr("-2 * 3") {
            Expr::Binary { op: BinOp::Mul, lhs, rhs, .. } => {
                assert!(matches!(lhs.as_ref(), Expr::Unary { op: UnOp::Neg, .. }));
                assert!(matches!(rhs.as_ref(), Expr::Number { value, .. } if *value == 3.0));
            }
            other => panic!("expected Binary Mul, got {other:?}"),
        }
    }

    #[test]
    fn pipeline_lowest_precedence() {
        // `x + 1 |> f(2)` ⇒ `(x + 1) |> f(2)`
        match expr("x + 1 |> f(2)") {
            Expr::Pipeline { lhs, rhs, .. } => {
                assert!(matches!(lhs.as_ref(), Expr::Binary { op: BinOp::Add, .. }));
                assert!(matches!(rhs.as_ref(), Expr::Call { .. }));
            }
            other => panic!("expected Pipeline, got {other:?}"),
        }
    }

    #[test]
    fn pipeline_left_assoc() {
        // `a |> b |> c` ⇒ `(a |> b) |> c`
        match expr("a |> b(1) |> c(2)") {
            Expr::Pipeline { lhs, rhs, .. } => {
                assert!(matches!(lhs.as_ref(), Expr::Pipeline { .. }));
                assert!(matches!(rhs.as_ref(), Expr::Call { .. }));
            }
            other => panic!("expected Pipeline, got {other:?}"),
        }
    }

    #[test]
    fn comparison_op() {
        match expr("level > 0.5") {
            Expr::Binary { op: BinOp::Gt, .. } => {}
            other => panic!("expected Binary Gt, got {other:?}"),
        }
    }

    // ── statements ───────────────────────────────────────────────────────

    #[test]
    fn stmt_bind_number() {
        let b = body("process main { out = 0.5 }");
        assert_eq!(b.len(), 1);
        assert!(matches!(&b[0], ProcessStmt::Bind { name, .. } if name == "out"));
    }

    #[test]
    fn stmt_bind_pipeline() {
        let b = body("process main { out = sine(440Hz) |> lpf(2kHz) }");
        assert!(matches!(&b[0], ProcessStmt::Bind { value: Expr::Pipeline { .. }, .. }));
    }

    #[test]
    fn stmt_param_decl_log() {
        let b = body("process main { freq = param.log(40Hz, 200Hz) 55Hz }");
        match &b[0] {
            ProcessStmt::ParamDecl { name, taper, lo, hi, default, .. } => {
                assert_eq!(name, "freq");
                assert_eq!(*taper, Taper::Log);
                assert!(matches!(lo, Expr::Number { value, .. } if *value == 40.0));
                assert!(matches!(hi, Expr::Number { value, .. } if *value == 200.0));
                assert!(matches!(default, Expr::Number { value, .. } if *value == 55.0));
            }
            other => panic!("expected ParamDecl, got {other:?}"),
        }
    }

    #[test]
    fn stmt_param_decl_lin() {
        let b = body("process main { gain = param.lin(0, 1) 0.57 }");
        assert!(matches!(&b[0], ProcessStmt::ParamDecl { taper: Taper::Lin, .. }));
    }

    #[test]
    fn stmt_param_decl_step() {
        let b = body("process main { trig = param.step(0, 1) 0 }");
        assert!(matches!(&b[0], ProcessStmt::ParamDecl { taper: Taper::Step, .. }));
    }

    #[test]
    fn stmt_param_decl_negative_default() {
        // A negative juxtaposed default (e.g. an az/el knob over -1..1) must
        // parse — `starts_primary` admits a leading `-`, so the absorb path
        // has to handle the unary negation itself.
        let b = body("process main { az = param.lin(-1.0, 1.0) -0.9 }");
        match &b[0] {
            ProcessStmt::ParamDecl { taper: Taper::Lin, default, .. } => assert!(
                matches!(default, Expr::Unary { op: UnOp::Neg, .. }),
                "default should be a unary negation, got {default:?}"
            ),
            other => panic!("expected ParamDecl, got {other:?}"),
        }
    }

    #[test]
    fn stmt_param_decl_negative_default_then_smooth() {
        // The negated default stays a single primary, so a trailing `|> smooth`
        // still composes into the param-decl rather than the default.
        let b = body("process main { az = param.lin(-1.0, 1.0) -0.9 |> smooth(10ms) }");
        assert!(matches!(
            &b[0],
            ProcessStmt::ParamDecl { taper: Taper::Lin, smooth: Some(_), .. }
        ));
    }

    #[test]
    fn param_without_default_is_refused_at_the_call() {
        // A range with no default is not a param. The default is juxtaposed
        // on the same line, so a defaultless line must not absorb the next
        // line's head (`out`) as its default either.
        let src = "process main {\n  cutoff = param.log(300Hz, 2kHz)\n  out = saw(220Hz)\n}";
        let err = parse_process_body(src).unwrap_err();
        assert!(err.message.contains("needs a default after its range"), "{}", err.message);
        assert_eq!(&src[err.span.clone()], "param.log(300Hz, 2kHz)");
    }

    #[test]
    fn malformed_param_declarations_are_refused() {
        for (src, needle) in [
            ("process main { f = param.loud(1, 2) 1 }", "not a param taper"),
            ("process main { f = param.lin(1, 2) 1 |> lpf(1kHz, 0.7) }", "only pipe after a param"),
            ("process main { f = param.lin(1) 1 }", "range of two values"),
        ] {
            let err = parse_process_body(src).unwrap_err();
            assert!(err.message.contains(needle), "{src}: {}", err.message);
        }
    }

    #[test]
    fn stmt_feedback_single() {
        let b = body("process main { feedback string = string * 0.99 }");
        match &b[0] {
            ProcessStmt::Feedback { name, .. } => assert_eq!(name, "string"),
            other => panic!("expected Feedback, got {other:?}"),
        }
    }

    #[test]
    fn stmt_feedback_block() {
        let src = "process main { feedback { a = a + b; b = a * 0.5 } }";
        let b = body(src);
        match &b[0] {
            ProcessStmt::FeedbackBlock { bindings, .. } => assert_eq!(bindings.len(), 2),
            other => panic!("expected FeedbackBlock, got {other:?}"),
        }
    }

    #[test]
    fn stmt_feedback_block_let_locals() {
        // `let` marks a local; elsewhere `let` is an ordinary name. A block
        // with a local keeps the block form even with one wire.
        let b = body("process main { feedback { let t = s * 0.5; s = t + 1.0 } }");
        match &b[0] {
            ProcessStmt::FeedbackBlock { bindings, .. } => {
                assert_eq!(bindings.iter().map(|b| b.local).collect::<Vec<_>>(), [true, false]);
            }
            other => panic!("expected FeedbackBlock, got {other:?}"),
        }
        let b = body("process main { feedback { let = let * 0.5; b = let } }");
        match &b[0] {
            ProcessStmt::FeedbackBlock { bindings, .. } => assert!(!bindings[0].local),
            other => panic!("expected FeedbackBlock, got {other:?}"),
        }
        assert!(parse_process_body("process main { feedback { let t = 1.0 } }").is_err(), "no wire");
        assert!(parse_process_body("process main { feedback { let s = 1.0; s = s } }").is_err(), "twice");
    }

    #[test]
    fn stmt_feedback_block_single_binding_desugars_to_single_wire() {
        // A 1-binding `feedback { }` block is the single-wire form
        // (docs/DESIGN.md §14 Feedback banks): the parser rewrites it to
        // `ProcessStmt::Feedback`, byte-identical to `feedback a = a`.
        let b = body("process main { feedback { a = a } }");
        match &b[0] {
            ProcessStmt::Feedback { name, .. } => assert_eq!(name, "a"),
            other => panic!("expected Feedback, got {other:?}"),
        }
    }

    #[test]
    fn stmt_multiple_bindings() {
        let src = "process main {
            freq = param.log(40Hz, 200Hz) 55Hz
            env  = ar(2ms, 100ms, gate)
            out  = sine(freq) * env
        }";
        let b = body(src);
        assert_eq!(b.len(), 3);
        assert!(matches!(&b[0], ProcessStmt::ParamDecl { .. }));
        assert!(matches!(&b[1], ProcessStmt::Bind { name, .. } if name == "env"));
        assert!(matches!(&b[2], ProcessStmt::Bind { name, .. } if name == "out"));
    }

    // ── process defs ─────────────────────────────────────────────────────

    #[test]
    fn proc_named_with_args() {
        let f = parse("process kick(trig) { out = sine(440Hz) }").unwrap();
        match &f.items[0] {
            TopItem::Process(def) => {
                assert_eq!(def.name, "kick");
                assert_eq!(def.args, vec!["trig".to_string()]);
            }
            _ => panic!(),
        }
    }

    #[test]
    fn proc_with_stereo_outlet() {
        let f = parse("process pad() -> (audio, audio) { out = (0.0, 0.0) }").unwrap();
        match &f.items[0] {
            TopItem::Process(def) => assert!(matches!(def.outlet, Some(OutletType::Stereo))),
            _ => panic!(),
        }
    }

    #[test]
    fn proc_with_mono_outlet_explicit() {
        let f = parse("process drone() -> audio { out = 0.5 }").unwrap();
        match &f.items[0] {
            TopItem::Process(def) => assert!(matches!(def.outlet, Some(OutletType::Mono))),
            _ => panic!(),
        }
    }

    #[test]
    fn proc_with_outlet_vector_4() {
        let f = parse("process quad() -> (audio, audio, audio, audio) { out = (a, b, c, d) }")
            .unwrap();
        match &f.items[0] {
            TopItem::Process(def) => {
                assert!(matches!(def.outlet, Some(OutletType::Vector(4))));
            }
            _ => panic!(),
        }
    }

    #[test]
    fn proc_voices_clause_sets_pool_size() {
        // `voices N` after the (optional) outlet sets the polyphony pool.
        let f = parse("process pad(note) voices 8 { out = saw_naive(note) }").unwrap();
        match &f.items[0] {
            TopItem::Process(def) => assert_eq!(def.voices, 8),
            _ => panic!(),
        }
        // Absent → mono (1). `voices` is contextual: a process *named* "voices"
        // still parses as a name.
        let g = parse("process pad(note) { out = saw_naive(note) }").unwrap();
        match &g.items[0] {
            TopItem::Process(def) => assert_eq!(def.voices, 1),
            _ => panic!(),
        }
        // `voices` alongside a stereo outlet.
        let h = parse("process w(note) -> (audio, audio) voices 4 { out = (note, note) }").unwrap();
        match &h.items[0] {
            TopItem::Process(def) => {
                assert_eq!(def.voices, 4);
                assert!(matches!(def.outlet, Some(OutletType::Stereo)));
            }
            _ => panic!(),
        }
    }

    #[test]
    fn proc_voices_rejects_nonpositive_or_unit() {
        assert!(parse("process p(note) voices 0 { out = note }").is_err());
        assert!(parse("process p(note) voices 8Hz { out = note }").is_err());
    }

    #[test]
    fn proc_port_type_annotations_parse() {
        // `name: audio` declares an audio-input port (docs/DESIGN.md §1.1);
        // bare args stay `None`.
        use crate::surface::PortType;
        let f = parse("process bass(note, trig, duck: audio) { out = note }").unwrap();
        match &f.items[0] {
            TopItem::Process(def) => {
                assert_eq!(def.args, vec!["note", "trig", "duck"]);
                assert_eq!(def.arg_types, vec![None, None, Some(PortType::Audio)]);
            }
            _ => panic!(),
        }
    }

    #[test]
    fn proc_port_type_rejects_unknown() {
        assert!(parse("process p(x: real) { out = x }").is_err());
        assert!(parse("process p(x:) { out = x }").is_err());
    }

    // ── error span spot-checks ───────────────────────────────────────────

    #[test]
    fn missing_eq_errors() {
        let err = parse_process_body("process main { out 0.5 }").unwrap_err();
        assert!(err.message.contains("`=`"), "msg: {}", err.message);
    }

    #[test]
    fn missing_rbrace_errors() {
        let err = parse_process_body("process main { out = 0.5").unwrap_err();
        assert!(err.message.contains("`}`"), "msg: {}", err.message);
    }

    // ── delimiter recovery: caret on the *opener*, not where we stalled ────

    #[test]
    fn unclosed_call_paren_points_at_the_open_paren() {
        // The classic case: `sine(440` and then the block closes. The error
        // must blame the unclosed `(`, not the `}` two lines down where the
        // parser actually stalled.
        let src = "process k(trig) {\n  out = sine(440\n}\n";
        let err = parse(src).unwrap_err();
        assert!(err.message.contains("unclosed `("), "msg: {}", err.message);
        assert_eq!(&src[err.span.clone()], "(", "span must cover the open paren");
        // …and specifically the *call* paren after `sine`, not the arg-list `(`.
        assert_eq!(err.span.start, src.find("sine(").unwrap() + 4);
    }

    #[test]
    fn unclosed_brace_points_at_the_open_brace() {
        let src = "process k(trig) {\n  out = 0.5\n";
        let err = parse(src).unwrap_err();
        assert!(err.message.contains("unclosed `{"), "msg: {}", err.message);
        assert_eq!(&src[err.span.clone()], "{");
    }

    #[test]
    fn unclosed_arg_list_paren_points_at_the_open_paren() {
        // `process k(trig {` — the arg-list `(` is never closed.
        let src = "process k(trig {\n  out = 0.5\n}\n";
        let err = parse(src).unwrap_err();
        assert!(err.message.contains("unclosed `("), "msg: {}", err.message);
        assert_eq!(err.span.start, src.find('(').unwrap());
    }

    #[test]
    fn unclosed_index_bracket_points_at_the_open_bracket() {
        let err = parse_process_body("process main { out = v[0 }").unwrap_err();
        assert!(err.message.contains("unclosed `["), "msg: {}", err.message);
    }

    #[test]
    fn unclosed_nested_call_blames_the_inner_paren() {
        // `sine(lpf(440` — the inner `(` after `lpf` fails first. Iterative,
        // but each fix surfaces the next opener.
        let src = "process k(trig) {\n  out = sine(lpf(440\n}\n";
        let err = parse(src).unwrap_err();
        assert!(err.message.contains("unclosed `("), "msg: {}", err.message);
        assert_eq!(err.span.start, src.find("lpf(").unwrap() + 3);
    }

    #[test]
    fn at_without_a_count_errors() {
        for src in ["@-3(x)", "@", "@\"1\"(x)"] {
            let err = parse_process_body(&format!("process main {{ out = {src} }}")).unwrap_err();
            assert!(err.message.contains("how many samples"), "{src}: {}", err.message);
        }
        assert!(parse_process_body("process main { out = @foo }").unwrap_err().message.contains("`(` after `@n`"));
    }

    #[test]
    fn at_delay_parses() {
        for (src, want) in [("@218(x)", "218.0"), ("@gap(x)", "gap"), ("@(48 * i)(x)", "Mul")] {
            let body = parse_process_body(&format!("process main(x) {{ out = {src} }}")).unwrap();
            let ProcessStmt::Bind { value: Expr::AtDelay { count, .. }, .. } = &body[0] else {
                panic!("expected AtDelay, got {:?}", body[0]);
            };
            assert!(format!("{count:?}").contains(want), "{src}: {count:?}");
        }
    }

    // ── top level ────────────────────────────────────────────────────────

    #[test]
    fn top_config_tempo() {
        let f = parse("tempo = 92bpm").unwrap();
        assert_eq!(f.items.len(), 1);
        match &f.items[0] {
            TopItem::Binding { lhs, rhs, .. } => {
                assert_eq!(lhs, &["tempo".to_string()]);
                assert!(matches!(
                    rhs,
                    Expr::Number {
                        value,
                        suffix: Some(crate::token::UnitSuffix::Bpm),
                        ..
                    } if *value == 92.0
                ));
            }
            _ => panic!(),
        }
    }

    #[test]
    fn host_owned_config_is_refused_at_its_name() {
        for (src, name, hint) in [
            ("sample_rate = 8000Hz", "sample_rate", "always runs at 48 kHz"),
            ("tempo = 90bpm\nchannels = 1", "channels", "always stereo"),
        ] {
            let err = parse(src).unwrap_err();
            assert_eq!(&src[err.span.clone()], name);
            assert!(err.message.contains(hint), "{}", err.message);
        }
    }

    #[test]
    fn top_binding_lfo_source() {
        let f = parse("slow_lfo = sine(0.07Hz)").unwrap();
        assert!(matches!(&f.items[0], TopItem::Binding { lhs, rhs, .. }
            if lhs == &["slow_lfo".to_string()] && matches!(rhs, Expr::Call { .. })));
    }

    #[test]
    fn import_is_an_ordinary_name() {
        // There is no `import`: two names in a row are no statement.
        assert!(parse("import lake").is_err());
        assert!(parse("from instruments.lake import drone").is_err());
    }

    #[test]
    fn multiple_process_defs() {
        let src = "process kick(trig) { out = sine(40Hz) }\nprocess bass(trig) { out = saw(80Hz) }";
        let f = parse(src).unwrap();
        assert_eq!(f.items.len(), 2);
        assert!(matches!(&f.items[0], TopItem::Process(d) if d.name == "kick"));
        assert!(matches!(&f.items[1], TopItem::Process(d) if d.name == "bass"));
    }

    #[test]
    fn first_taste_parses() {
        // A tempo, two processes and a route. `pad` runs free.
        let src = r#"tempo = 92bpm

process pad() {
    cutoff = param.log(300Hz, 2kHz) 720Hz
    gain   = param.lin(0, 0.8) 0.2
    out    = saw(220Hz) * gain |> lpf(cutoff)
}

process kick(gate) {
    freq = param.log(40Hz, 200Hz) 55Hz
    out  = sine(freq) * ar(2ms, 200ms, gate)
}

"1 ~ ~ ~ 1 ~ ~ 1" -> kick"#;
        let f = parse(src).unwrap();
        assert_eq!(f.items.len(), 4); // tempo, pad, kick, route
        assert!(matches!(&f.items[0], TopItem::Binding { lhs, .. } if lhs == &["tempo".to_string()]));
        assert!(matches!(&f.items[1], TopItem::Process(d) if d.name == "pad"));
        assert!(matches!(&f.items[2], TopItem::Process(d) if d.name == "kick"));
        match &f.items[3] {
            TopItem::Route { stages, .. } => assert_eq!(stages.len(), 2),
            other => panic!("expected Route, got {other:?}"),
        }
    }
}
