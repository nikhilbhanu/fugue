//! Mini-notation parser — a Tidal-style textual surface for pattern values.
//!
//! Grammar:
//!
//! ```text
//! mini_pattern := mini_step (' ' (mini_step | tie))*
//! mini_step    := (group | alt | atom) (repeat)? (degrade)?
//! atom         := value | '~'
//! group        := '[' mini_pattern (',' mini_pattern)* ']'
//! alt          := '<' mini_pattern '>'
//! repeat       := '*' int            (1 ..= MAX_REPEAT)
//! degrade      := '?' float?
//! tie          := '_'   (elongates the previous step)
//! ```
//!
//! A quote holds a *first-order* pattern only: combinators (`rev`, `every`,
//! `degrade_by`, …) apply outside the quote via `|>`, never as in-string
//! `name(...)` calls. Not supported, and an error rather than a silent
//! misreading: `{}` polymeter, `,` outside `[…]`, `/N` slowdown, `!`
//! repeat-previous, `@N` weight, and `|` random choice. `a(k,n,s)` never gets
//! here: the compiler writes it out as plain steps.
//!
//! # Output shape
//!
//! [`parse`] returns an `Arc<dyn Pattern<T>>` built from the combinators
//! defined in [`crate::combinators`], matching Tidal's own reading of the same
//! string (pinned against Tidal's parser by `tests/oracle_tidal.rs`,
//! `oracle_mini`):
//!
//! - Whitespace-separated steps become a [`timecat`] of equal weights.
//!   A *single* step is returned bare.
//! - `~` becomes [`silence()`](crate::combinators::silence).
//! - `[...]` becomes a nested `timecat` (recursive subpattern), and
//!   `[a b, c]` a [`stack`] of its sides, each filling the group.
//! - `<...>` becomes a [`cat`] (Tidal `slowcat`) of its
//!   steps — one step per cycle, each step advancing one of its own cycles
//!   per appearance. With ties inside (`<a _ b>`) it is the weighted sequence
//!   slowed to one weight unit per cycle, Tidal's `{…}%1`.
//! - `step*N` is Tidal's `fast N step`: the step plays N times inside its
//!   slot, and a cycle-varying step advances on every repeat — `<a b>*2` is
//!   `a b` in every cycle, `[a <b c>]*2` is `a b a c`.
//! - `step _` (tie) elongates the previous step into ONE event via a weighted
//!   [`timecat`] — `"1 _"` is a single event over
//!   the whole cycle, `"1 _ 2"` weights the steps 2:1. One onset, so it reads
//!   as legato, not a re-strike.
//! - `step?` / `step?p` drops events of the step with probability 0.5 / `p`
//!   ([`degrade_by`]). The draw is
//!   cycle-stable but not Tidal's random function (`docs/DIVERGENCES.md`). On a
//!   group with a `,` it is one draw an instant, so a chord is kept or dropped
//!   whole, as in Tidal. Each `?` over a step draws for itself: `[1? 2]?` plays
//!   its `1` a quarter of the time.
//!
//! # Atom interpretation
//!
//! The parser is generic over the value type `T`. A caller-supplied
//! closure interprets each text atom (`"1"`, `"3"`, `"7"`, etc.) into
//! `Some(T)`, or `None` to make the atom a rest (like `~`). Typical usage:
//!
//! ```ignore
//! let pat = parse("1 ~ ~ 1", |s| s.parse::<i32>().map(Some).map_err(|e| e.to_string()))?;
//! ```

use alloc::{string::String, vec::Vec};
use alloc::sync::Arc;

use crate::combinators::{cat, degrade_by, degrade_chord, fast, pure_located, silence, slow, stack, timecat};
use crate::{Cycle, Pattern};

/// The largest `N` accepted in `step*N`. Each repeat is a real event per cycle
/// on the audio thread, and nested repeats multiply, so the count is capped
/// with an error rather than left to exhaust the engine's per-block event
/// budget. 256 events per cycle is far past any rhythmic use.
pub const MAX_REPEAT: i64 = 256;

/// The deepest `[` / `<` nesting accepted. The parser recurses once per level,
/// so an unbounded depth would overflow the stack on hostile input.
pub const MAX_DEPTH: usize = 64;

/// The most steps that may sound at one instant (`[a,b,c]` is three): as many
/// as a process has voices at most. They all land in one block of the audio
/// thread, whose buffer is no longer than the engine's `MAX_EVENTS`.
pub const MAX_CHORD: usize = 64;

/// The pattern transforms, as they are called outside a quote (the compiler's
/// `apply_pattern_combinator` builds them). Written inside one, each is told
/// to move out.
pub const TRANSFORMS: &[&str] = &[
    "rev", "degrade", "degrade_by(p)", "palindrome", "fast(n)", "slow(n)", "late(t)", "early(t)",
    "off(t, f)", "iter(n)", "every(n, f)", "chunk(n, f)", "swing_by(x, n)", "swing(n)", "legato(x)",
    "octave(k)", "scale(\"tonic:mode\")", "voicing", "n(i)",
];

/// A parsed run of mini-notation steps, each with its weight for
/// [`timecat`]: 1, plus 1 for each `_` that follows it.
type WeightedSteps<T> = Vec<(i64, Arc<dyn Pattern<T>>)>;

/// Parser error — includes the byte offset into the input where the
/// problem was detected, plus a human-readable message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParseError {
    pub pos: usize,
    pub msg: String,
}

impl ParseError {
    fn at(pos: usize, msg: impl Into<String>) -> Self {
        ParseError { pos, msg: msg.into() }
    }
}

impl core::fmt::Display for ParseError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "mini-notation parse error at byte {}: {}", self.pos, self.msg)
    }
}

impl core::error::Error for ParseError {}

/// One token of a quote, as [`tokenize`] reads it.
#[derive(Debug, Clone, Copy)]
pub enum Token<'a> {
    /// A value, and which of the quote's atoms it is, rests counted.
    Atom(&'a str, u32),
    Tilde,
    Star(i64),
    /// `?` degrade-by suffix carrying its drop probability (default 0.5).
    Question(f32),
    LBracket,
    RBracket,
    LAngle,
    RAngle,
    RParen,
    Comma,
    /// `_` tie — elongates the previous step (resolved in `Parser::steps`).
    Underscore,
}

/// The tokens of a quote, each with its byte. `places` is as in [`parse_located`].
/// `emit` is not generic, so that the tokenizer is in a board's program once.
pub fn each_token<'a>(input: &'a str, places: &[(u32, u32)], emit: &mut dyn FnMut(Token<'a>, usize)) -> Result<(), ParseError> {
    let bytes = input.as_bytes();
    let mut places = places.iter();
    let mut atoms = 0;
    let mut i = 0;
    let text = |from: usize, to: usize| input.get(from..to).unwrap_or_default();
    while let Some(&c) = bytes.get(i) {
        let mut at = i;
        i += 1;
        let token = match c {
            b' ' | b'\t' | b'\n' | b'\r' => continue,
            b'~' => {
                atoms += 1;
                Token::Tilde
            }
            b'[' => Token::LBracket,
            b']' => Token::RBracket,
            b'<' => Token::LAngle,
            b'>' => Token::RAngle,
            b')' => Token::RParen,
            b',' => Token::Comma,
            // Tidal mini-notation this parser does not implement. Each is an
            // error, never folded into an atom or dropped, so a Tidal-style
            // string never plays something other than what Tidal would.
            b'|' | b'/' | b'!' | b'@' | b'{' | b'}' | b'%' | b'(' => {
                let what = match c {
                    b'|' => "`|` (random choice)",
                    b'/' => "`/N` (slow down a step)",
                    b'!' => "`!` (repeat a step)",
                    b'@' => "`@N` (weight a step; use `_` to hold it)",
                    b'(' => "`(`",
                    _ => "`{…}` / `%` (polymeter)",
                };
                return Err(ParseError::at(at, format!("{what} is not supported in mini-notation")));
            }
            b'_' => Token::Underscore,
            b'*' => {
                // Read integer after the star.
                let start = i;
                while bytes.get(i).is_some_and(u8::is_ascii_digit) {
                    i += 1;
                }
                if start == i {
                    return Err(ParseError::at(at, "`*` must be followed by a positive integer"));
                }
                let end = atom_end(bytes, i);
                if end > i {
                    let count = text(start, end);
                    return Err(ParseError::at(start, format!(
                        "`*N` repeats a step a whole number of times, and `{count}` is not one; \
                         to play a whole pattern half as fast again, write `\"…\" |> fast(3/2)`"
                    )));
                }
                // A count too long for i64 is over the cap too.
                let n = text(start, i).parse::<i64>().unwrap_or(i64::MAX);
                if !(1..=MAX_REPEAT).contains(&n) {
                    return Err(ParseError::at(start, format!("`*N` takes N from 1 to {MAX_REPEAT}, got `{}`", text(start, i))));
                }
                Token::Star(n)
            }
            b'?' => {
                // Optional probability after `?` (default 0.5): `a?` or `a?0.3`.
                let start = i;
                while bytes.get(i).is_some_and(|b| b.is_ascii_digit() || *b == b'.') {
                    i += 1;
                }
                let prob = if start == i {
                    0.5
                } else {
                    let given = text(start, i);
                    given.parse().map_err(|_| ParseError::at(start, format!("`?` probability not parseable: `{given}`")))?
                };
                Token::Question(prob)
            }
            _ => {
                let start = at;
                i = atom_end(bytes, start);
                let atom;
                (atom, at) = places.next().map_or((atoms, start), |&(atom, at)| (atom, at as usize));
                atoms += 1;
                Token::Atom(text(start, i), atom)
            }
        };
        emit(token, at);
    }
    Ok(())
}

/// The tokens of `input`, in a list.
pub fn tokenize<'a>(input: &'a str, places: &[(u32, u32)]) -> Result<Vec<(Token<'a>, usize)>, ParseError> {
    let mut out = Vec::new();
    each_token(input, places, &mut |token, at| out.push((token, at)))?;
    Ok(out)
}

/// Where the atom running from `i` ends: at a space or a character that means
/// something of its own.
fn atom_end(bytes: &[u8], i: usize) -> usize {
    let special = |b: &u8| b" \t\n\r~[]<>(),|*?_/!@{}%".contains(b);
    bytes.iter().skip(i).position(special).map_or(bytes.len(), |n| i + n)
}

/// The enclosing context for a [`Parser::steps`] run — drives which token
/// terminates the step list. `TopLevel` runs to end-of-input; the others
/// stop at their closing delimiter (which the caller then consumes and
/// validates), and a bracket at each `,` too.
#[derive(Clone, Copy, PartialEq, Eq)]
enum SeqCtx {
    /// Top-level pattern: runs to end-of-input.
    TopLevel,
    /// Inside `[...]`: stops at `]`, and at `,` between two sides.
    Bracket,
    /// Inside `<...>`: stops at `>`.
    Angle,
}

#[inline]
fn ctx_terminates(ctx: SeqCtx, tok: &Token<'_>) -> bool {
    match ctx {
        SeqCtx::TopLevel => false,
        SeqCtx::Bracket => matches!(tok, Token::RBracket | Token::Comma),
        SeqCtx::Angle => matches!(tok, Token::RAngle),
    }
}

/// Wrap a collected step list into one pattern: empty → silence, a single
/// step is returned bare, more than one → `timecat`, where a tied step has a
/// weight above 1 (from `_`).
fn wrap_steps<T: Clone + Send + Sync + 'static>(
    mut steps: WeightedSteps<T>,
) -> Arc<dyn Pattern<T>> {
    match steps.len() {
        0 => Arc::new(silence::<T>()),
        // A single step fills the cycle regardless of weight (`"1 _"` ≡ `"1"`).
        1 => steps.remove(0).1,
        _ => Arc::new(timecat(steps)),
    }
}

/// Parse a mini-notation string into an `Arc<dyn Pattern<T>>`.
///
/// `parse_atom` is called for every text atom in the input. `Ok(None)` marks
/// the atom a **rest** — no event, structurally identical to `~` (the caller's
/// build-site policy, e.g. the `0` rest token in a span-creating position). It
/// may fail with a string error message (which the parser wraps in a
/// [`ParseError`] at the atom's position).
pub fn parse<T, F>(input: &str, parse_atom: F) -> Result<Arc<dyn Pattern<T>>, ParseError>
where
    T: Clone + Send + Sync + 'static,
    F: FnMut(&str) -> Result<Option<T>, String>,
{
    parse_located(input, Some(0), &[], parse_atom)
}

/// Like [`parse`] but stamps **absolute** `.fugue` byte ranges on located
/// atoms. `src_base` is `Some(absolute byte offset of `input`'s first
/// character)` — i.e. the byte just after the opening quote — in which case
/// each atom's `src` becomes `Some((src_base + start, src_base + end))`. It is
/// `None` when the quote's content doesn't map 1:1 onto its source bytes (the
/// source contained escapes, so content offsets can't be mapped back); then
/// `src` is left `None` and highlighting is disabled for the quote. Either
/// way each atom's `seed_site` (the `?`/randomness key) is its place among the
/// quote's atoms, rests counted. `parse(input, …)` is
/// `parse_located(input, Some(0), &[], …)`.
///
/// `places` is for an `input` that is not the quote as it was written: for each
/// atom but `~`, in order, which atom of the written quote it is and its byte
/// there. An atom past the end of it is where it stands in `input`.
pub fn parse_located<T, F>(
    input: &str,
    src_base: Option<u32>,
    places: &[(u32, u32)],
    parse_atom: F,
) -> Result<Arc<dyn Pattern<T>>, ParseError>
where
    T: Clone + Send + Sync + 'static,
    F: FnMut(&str) -> Result<Option<T>, String>,
{
    let tokens = tokenize(input, places)?;
    refuse_wide_chords(&tokens)?;
    let mut parser = Parser { tokens: &tokens, cursor: 0, parse_atom, src_base };
    let result = parser.seq(SeqCtx::TopLevel, 0)?;
    if let Some(&(_, pos)) = tokens.get(parser.cursor) {
        return Err(ParseError::at(pos, "unexpected token after pattern"));
    }
    Ok(result)
}

/// How many `,` and how many `?` there are in a quote.
pub fn chords_and_drops(input: &str) -> (u32, u32) {
    let (mut chords, mut drops) = (0, 0);
    // A quote that does not parse is refused where it is built.
    let _ = each_token(input, &[], &mut |token, _| match token {
        Token::Comma => chords += 1,
        Token::Question(_) => drops += 1,
        _ => {}
    });
    (chords, drops)
}

/// Refuse a group with more than [`MAX_CHORD`] steps at one instant: the sides
/// of a `,` add up, and of steps in a row the widest counts.
fn refuse_wide_chords(tokens: &[(Token<'_>, usize)]) -> Result<(), ParseError> {
    // Per open group, its sides so far and the widest step of the one being read.
    let mut open = vec![(0_usize, 0_usize)];
    for (tok, pos) in tokens {
        let step = match tok {
            Token::LBracket | Token::LAngle => {
                open.push((0, 0));
                continue;
            }
            Token::RBracket | Token::RAngle if open.len() > 1 => open.pop().map_or(0, |(sides, widest)| sides + widest),
            Token::Comma => {
                if let Some((sides, widest)) = open.last_mut() {
                    *sides += core::mem::take(widest);
                }
                continue;
            }
            _ => 1,
        };
        if step > MAX_CHORD {
            return Err(ParseError::at(*pos, format!("this group plays {step} steps at once, and {MAX_CHORD} is the most")));
        }
        if let Some((_, widest)) = open.last_mut() {
            *widest = step.max(*widest);
        }
    }
    Ok(())
}

/// Where [`parse_located`] is in a quote's tokens, and what it reads atoms with.
struct Parser<'a, F> {
    tokens: &'a [(Token<'a>, usize)],
    cursor: usize,
    parse_atom: F,
    src_base: Option<u32>,
}

impl<T, F> Parser<'_, F>
where
    T: Clone + Send + Sync + 'static,
    F: FnMut(&str) -> Result<Option<T>, String>,
{
    /// Collect a list of mini_steps until end-of-input or the cursor lands on
    /// a token that terminates the current [`SeqCtx`]. `depth` counts the
    /// enclosing `[` / `<` groups (capped at [`MAX_DEPTH`]).
    fn steps(&mut self, ctx: SeqCtx, depth: usize) -> Result<WeightedSteps<T>, ParseError> {
        let mut steps: WeightedSteps<T> = Vec::new();
        while let Some((tok, pos)) = self.tokens.get(self.cursor) {
            if ctx_terminates(ctx, tok) {
                break;
            }
            // `_` (tie) elongates the previous step: bump its weight, emit nothing.
            // `"1 _"` ⇒ one event over the whole span (legato), distinct from the two
            // touching onsets of `"1 1"` (re-strike).
            if let Token::Underscore = tok {
                self.cursor += 1;
                match steps.last_mut() {
                    Some((w, _)) => *w += 1,
                    None => return Err(ParseError::at(*pos, "`_` must follow a step")),
                }
                continue;
            }
            steps.push((1, self.step(depth)?));
        }
        Ok(steps)
    }

    /// Parse a sequence of mini_steps as a [`timecat`] (whitespace-separated
    /// steps within one cycle), or inside `[…]` as a [`stack`] of the sequences
    /// between its commas. A sequence with exactly one step returns that step
    /// directly, with no wrapping.
    fn seq(&mut self, ctx: SeqCtx, depth: usize) -> Result<Arc<dyn Pattern<T>>, ParseError> {
        let first = wrap_steps(self.steps(ctx, depth)?);
        let mut sides = vec![first];
        while ctx == SeqCtx::Bracket && matches!(self.tokens.get(self.cursor), Some((Token::Comma, _))) {
            self.cursor += 1;
            sides.push(wrap_steps(self.steps(ctx, depth)?));
        }
        Ok(if sides.len() == 1 { sides.remove(0) } else { Arc::new(stack(sides)) })
    }

    /// Consume the closing delimiter of a group opened at `open_pos`, or error.
    fn expect_close(&mut self, ctx: SeqCtx, open_pos: usize) -> Result<(), ParseError> {
        match self.tokens.get(self.cursor) {
            Some((tok, _)) if ctx_terminates(ctx, tok) => {
                self.cursor += 1;
                Ok(())
            }
            _ if ctx == SeqCtx::Angle => Err(ParseError::at(open_pos, "unclosed `<` alternation")),
            _ => Err(ParseError::at(open_pos, "unclosed `[` subpattern")),
        }
    }

    /// Parse one mini_step: a base (atom, rest, `[…]` or `<…>`) and its optional
    /// `*N` and `?` suffixes.
    fn step(&mut self, depth: usize) -> Result<Arc<dyn Pattern<T>>, ParseError> {
        let from = self.cursor;
        let Some(&(tok, pos)) = self.tokens.get(from) else {
            return Ok(Arc::new(silence::<T>()));
        };
        if matches!(tok, Token::LBracket | Token::LAngle) && depth >= MAX_DEPTH {
            return Err(ParseError::at(pos, format!("groups nest more than {MAX_DEPTH} deep")));
        }
        let base: Arc<dyn Pattern<T>> = match tok {
            Token::Atom(s, atom) => {
                let v = (self.parse_atom)(s).map_err(|msg| ParseError { pos, msg })?;
                self.cursor += 1;
                match v {
                    // `src` is absolute (src_base + content offset) for the
                    // highlight, or None when the quote had escapes (no 1:1 byte
                    // mapping).
                    Some(v) => Arc::new(pure_located(
                        self.src_base.map(|b| (b.wrapping_add(pos as u32), b.wrapping_add(pos.wrapping_add(s.len()) as u32))),
                        atom,
                        v,
                    )),
                    // `Ok(None)` = the atom is a rest (a build-site policy — e.g. the
                    // `0` token in a span-creating position), structurally identical
                    // to `~`. A trailing `*N` / `?` still applies (to silence).
                    None => Arc::new(silence::<T>()),
                }
            }
            Token::Tilde => {
                self.cursor += 1;
                Arc::new(silence::<T>())
            }
            Token::LBracket => {
                self.cursor += 1;
                let inner = self.seq(SeqCtx::Bracket, depth + 1)?;
                self.expect_close(SeqCtx::Bracket, pos)?;
                inner
            }
            Token::LAngle => {
                self.cursor += 1;
                let children = self.steps(SeqCtx::Angle, depth + 1)?;
                self.expect_close(SeqCtx::Angle, pos)?;
                // Tidal reads `<…>` as `{…}%1`: the weighted sequence slowed to one
                // weight unit per cycle. Unweighted, that is exactly `slowcat`
                // (`slow n (fastcat xs) == slowcat xs`); with ties (`<a _ b>`) a held
                // step spans several cycles.
                if children.iter().all(|(w, _)| *w == 1) {
                    Arc::new(cat(children.into_iter().map(|(_, p)| p).collect()))
                } else {
                    let total: i64 = children.iter().map(|(w, _)| *w).sum();
                    Arc::new(slow(Cycle::from_int(total), Arc::new(timecat(children))))
                }
            }
            Token::RBracket => return Err(ParseError::at(pos, "unexpected `]` (no matching `[`)")),
            Token::RAngle => return Err(ParseError::at(pos, "unexpected `>` (no matching `<`)")),
            Token::RParen => return Err(ParseError::at(pos, "unexpected `)` (no matching `(`)")),
            Token::Comma => return Err(ParseError::at(pos, "`,` plays steps at once inside `[…]`: write `[c4,e4]`")),
            Token::Star(_) => return Err(ParseError::at(pos, "`*N` must follow a step, not start one")),
            Token::Question(_) => return Err(ParseError::at(pos, "`?` must follow a step, not start one")),
            // `steps` intercepts `_` before `step`, so this is reached only when `_`
            // starts a sequence — an error either way.
            Token::Underscore => return Err(ParseError::at(pos, "`_` must follow a step")),
        };

        // Optional `*N` suffix: Tidal's `fast N`. The step plays N times in its
        // slot and a cycle-varying step advances on every repeat (`<a b>*2` is
        // `a b`), which N copies of the step would not do (they would all read
        // the same cycle and play `a a`, then `b b`).
        let step = if let Some(&(Token::Star(n), _)) = self.tokens.get(self.cursor) {
            self.cursor += 1;
            Arc::new(fast(Cycle::from_int(n), base))
        } else {
            base
        };

        // Optional `?` degrade suffix: `a?` drops each event of the step with
        // probability 0.5, `a?0.3` with the given probability. The draw is keyed by
        // the event's onset, which atom of the quote it is and the drops under this one
        // (docs/DESIGN.md §4), so it never depends on query order.
        let step = if let Some(&(Token::Question(prob), _)) = self.tokens.get(self.cursor) {
            // A step with a chord in it draws once an instant, by its first atom.
            let step_tokens = self.tokens.get(from..self.cursor).unwrap_or_default();
            let chord = step_tokens.iter().any(|(t, _)| matches!(t, Token::Comma));
            let first = step_tokens.iter().find_map(|(t, _)| if let Token::Atom(_, atom) = t { Some(*atom) } else { None });
            let drops = step_tokens.iter().filter(|(t, _)| matches!(t, Token::Question(_))).count() as u32;
            self.cursor += 1;
            match first {
                Some(site) if chord => Arc::new(degrade_chord(prob, site, drops, step)) as Arc<dyn Pattern<T>>,
                _ => Arc::new(degrade_by(prob, step)),
            }
        } else {
            step
        };
        Ok(step)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Cycle, Pattern, Span, State};

    fn int_atom(s: &str) -> Result<Option<i32>, String> {
        s.parse::<i32>().map(Some).map_err(|e| e.to_string())
    }

    fn one_cycle() -> Span {
        Span::new(Cycle::ZERO, Cycle::ONE)
    }

    #[test]
    fn parse_single_atom() {
        let p = parse("1", int_atom).unwrap();
        let evs = p.query(State::new(one_cycle()));
        // A single atom is returned bare: one event filling the cycle.
        assert_eq!(evs.len(), 1);
        assert_eq!(evs[0].value, 1);
    }

    #[test]
    fn parse_four_step_pattern() {
        let p = parse("1 2 3 4", int_atom).unwrap();
        let evs = p.query(State::new(one_cycle()));
        assert_eq!(evs.len(), 4);
        let values: Vec<i32> = evs.iter().map(|e| e.value).collect();
        assert_eq!(values, vec![1, 2, 3, 4]);
    }

    #[test]
    fn tilde_is_silence() {
        let p = parse("1 ~ ~ 1", int_atom).unwrap();
        let evs = p.query(State::new(one_cycle()));
        // Four steps but two are silence → two events.
        assert_eq!(evs.len(), 2);
        let values: Vec<i32> = evs.iter().map(|e| e.value).collect();
        assert_eq!(values, vec![1, 1]);
    }

    #[test]
    fn star_repeats_step() {
        let p = parse("1*3", int_atom).unwrap();
        let evs = p.query(State::new(one_cycle()));
        // `1*3` is `fast 3`: three events in one cycle.
        assert_eq!(evs.len(), 3);
        for ev in &evs {
            assert_eq!(ev.value, 1);
        }
    }

    // ── `_` tie / elongate ───────────────────────────────────────────────

    #[test]
    fn tie_extends_previous_into_one_event() {
        // "1 _" elongates `1` to fill the cycle: ONE event over [0, 1), not
        // two. This single onset is what separates legato from the re-strike
        // of "1 1" (two touching onsets).
        let p = parse("1 _", int_atom).unwrap();
        let evs = p.query(State::new(one_cycle()));
        assert_eq!(evs.len(), 1);
        assert_eq!(evs[0].value, 1);
        let w = evs[0].whole.expect("tie keeps an onset");
        assert_eq!(w.start, Cycle::ZERO);
        assert_eq!(w.end, Cycle::ONE);
    }

    #[test]
    fn tie_weights_steps_two_to_one() {
        // "1 _ 2" — `1` holds two of three steps, `2` the last → weights 2:1,
        // so `1` spans [0, ⅔) and `2` spans [⅔, 1).
        let p = parse("1 _ 2", int_atom).unwrap();
        let mut evs: Vec<_> = p.query(State::new(one_cycle())).into_iter().collect();
        evs.sort_by_key(|e| e.part.start);
        assert_eq!(evs.len(), 2);
        assert_eq!(evs[0].value, 1);
        assert_eq!(evs[1].value, 2);
        let w0 = evs[0].whole.expect("onset");
        let w1 = evs[1].whole.expect("onset");
        assert_eq!(w0.start, Cycle::ZERO);
        assert_eq!(w0.end, Cycle::new(2, 3));
        assert_eq!(w1.start, Cycle::new(2, 3));
        assert_eq!(w1.end, Cycle::ONE);
    }

    #[test]
    fn tie_nested_in_brackets() {
        // "[1 _] 2" — inside the bracket `1` ties to fill the sub-cycle, so the
        // bracket is one event over [0, ½); `2` fills [½, 1). Two events total.
        let p = parse("[1 _] 2", int_atom).unwrap();
        let mut evs: Vec<_> = p.query(State::new(one_cycle())).into_iter().collect();
        evs.sort_by_key(|e| e.part.start);
        let vals: Vec<i32> = evs.iter().map(|e| e.value).collect();
        assert_eq!(vals, vec![1, 2]);
    }

    #[test]
    fn tie_at_start_errors() {
        let err = expect_err(parse::<i32, _>("_ 1", int_atom));
        assert!(err.msg.contains("`_` must follow a step"));
    }

    #[test]
    fn brackets_nest_a_subpattern() {
        // "~ [3 5 7] ~ 2" — 4 top-level steps, second slot contains a
        // 3-step sub-pattern. Total events: 0 + 3 + 0 + 1 = 4.
        let p = parse("~ [3 5 7] ~ 2", int_atom).unwrap();
        let evs = p.query(State::new(one_cycle()));
        assert_eq!(evs.len(), 4);
        let values: Vec<i32> = evs.iter().map(|e| e.value).collect();
        assert_eq!(values, vec![3, 5, 7, 2]);
    }

    #[test]
    fn unsupported_tidal_syntax_errors() {
        // Tidal mini-notation this parser does not implement is an error, not
        // a silent misreading.
        for (src, what) in [
            ("1 | 2", "`|`"),
            ("<1 2>/2", "`/N`"),
            ("1!2", "`!`"),
            ("1@3 2", "`@N`"),
            ("{1 2, 3 4 5}", "`{…}`"),
            ("{1 2}%4", "`{…}`"),
        ] {
            let err = expect_err(parse::<i32, _>(src, int_atom));
            assert!(err.msg.contains(what), "`{src}`: got {}", err.msg);
        }
    }

    #[test]
    fn hostile_inputs_error_or_parse_without_panicking() {
        // Every string the playground can send must come back as Ok or Err —
        // never a panic, a hang, a stack overflow or a giant allocation. Each
        // Ok pattern is queried over two cycles too.
        let deep_bracket = "[".repeat(100_000);
        let deep_ok = format!("{}1{}", "[".repeat(MAX_DEPTH), "]".repeat(MAX_DEPTH));
        let too_deep = format!("{}1{}", "<".repeat(MAX_DEPTH + 1), ">".repeat(MAX_DEPTH + 1));
        let long_seq = "1 ".repeat(10_000);
        let wide_ok = format!("[{}1] [1,2]", "1,".repeat(MAX_CHORD - 1));
        let too_wide = format!("[{}1]", "1,".repeat(MAX_CHORD));
        // 33 at once, twice at once, and no more than nine sides in one pair of brackets.
        let too_wide_nested = format!("[{0},{0}]", format!("[{}1 1]", "[1,2,3,4],".repeat(8)));
        let cases: Vec<(&str, bool)> = vec![
            ("", true),
            ("   \t\n ", true),
            ("<", false),
            (">", false),
            ("[[[[", false),
            ("]]]]", false),
            ("<>", true),
            ("[]", true),
            ("~", true),
            ("_", false),
            ("1 _ _ _", true),
            ("a*0", false),
            ("1*0", false),
            ("1*-1", false),
            ("1*", false),
            ("1*1.5", false),
            ("1*256", true),
            ("1*257", false),
            ("1*1000000", false),
            ("1*99999999999999999999999", false),
            ("1!1000000", false),
            ("1/0", false),
            ("1@0", false),
            ("1?", true),
            ("1?2", true),
            ("1?.", false),
            ("1?0.5.5", false),
            ("?", false),
            ("*3", false),
            ("1 , 2", false),
            ("<1 , 2>", false),
            ("[1,2,,]", true),
            ("[,]", true),
            ("[1,_]", false),
            ("[1,2", false),
            (&wide_ok, true),
            (&too_wide, false),
            (&too_wide_nested, false),
            ("(", false),
            ("1(3,8)", false),
            (")", false),
            (&deep_bracket, false),
            (&deep_ok, true),
            (&too_deep, false),
            (&long_seq, true),
            ("é ü 日本", false),
        ];
        let two = State::new(Span::new(Cycle::ZERO, Cycle::from_int(2)));
        for (src, ok) in cases {
            match parse::<i32, _>(src, int_atom) {
                Ok(p) => {
                    assert!(ok, "`{}` parsed but should error", &src[..src.len().min(40)]);
                    let _ = p.query(two);
                }
                Err(e) => assert!(!ok, "`{}` errored: {e}", &src[..src.len().min(40)]),
            }
        }
    }

    #[test]
    fn a_repeat_count_runs_on_into_nothing() {
        // `a2*1.5` must not read as `a2*1 .5`, a second note of half a hertz. Tidal
        // reads it as `fast 1.5`; here it is an error that says so.
        let any = |a: &str| Ok::<_, String>(Some(a.len() as i32));
        for (src, count) in [("a2*1.5", "1.5"), ("[a2 c3]*1.5 e3", "1.5"), ("a2*2b", "2b"), ("a2*2.", "2."), ("<a b>*2.5?", "2.5")] {
            let e = expect_err(parse(src, any));
            let want = format!("`*N` repeats a step a whole number of times, and `{count}` is not one");
            assert!(e.msg.contains(&want), "`{src}`: {}", e.msg);
            assert_eq!(&src[e.pos..e.pos + count.len()], count);
        }
        assert!(expect_err(parse("a2*1.5", any)).msg.contains("`\"…\" |> fast(3/2)`"));
        for src in ["a2*2 .5", "a2*2? b", "[a*2]", "<a*2>", "a*2 _ b"] {
            assert!(parse(src, any).is_ok(), "`{src}`");
        }
    }

    #[test]
    fn spacing_and_spelling_do_not_change_what_a_degrade_drops() {
        // The draw is keyed by which atom of the quote it is, counting rests.
        let kept = |src: &str| -> Vec<Cycle> {
            let p = parse(src, |a| Ok((a != "0").then_some(1))).unwrap();
            p.query(State::new(Span::new(Cycle::ZERO, Cycle::from_int(16)))).iter().map(|e| e.part.start).collect()
        };
        let plain = kept("a? b? [c d]? ~ <e f>?");
        assert!((25..55).contains(&plain.len()), "{}", plain.len());
        for same in ["  a?   b?  [ c d ]?\n~\t<e   f>?", "a4? bs3? [cs5 d]? ~ <e f>?", "a? b? [c d]? 0 <e f>?"] {
            assert_eq!(kept(same), plain, "`{same}`");
        }
        // Another atom of the quote on the same onset draws apart.
        assert_ne!(kept("[~ a]?"), kept("[[~ ~] a]?"));
    }

    #[test]
    fn star_is_fast_not_copies() {
        // `<1 2>*2` is Tidal's `fast 2 <1 2>`: `1 2` in every cycle. N copies of
        // the alternation in a fastcat would read one cycle per copy and play
        // `1 1` then `2 2`. Tidal-pinned by `oracle_mini`.
        let p = parse("<1 2>*2", int_atom).unwrap();
        let mut evs: Vec<_> =
            p.query(State::new(Span::new(Cycle::ZERO, Cycle::from_int(2)))).into_iter().collect();
        evs.sort_by_key(|e| e.part.start);
        let vals: Vec<i32> = evs.iter().map(|e| e.value).collect();
        assert_eq!(vals, vec![1, 2, 1, 2]);
    }

    #[test]
    fn a_line_with_rests_parses() {
        let p = parse("1 ~ ~ 1 ~ ~ 1 ~", int_atom).unwrap();
        let evs = p.query(State::new(one_cycle()));
        // Eight steps, three are `1`, five are `~` → three events.
        assert_eq!(evs.len(), 3);
        for ev in &evs {
            assert_eq!(ev.value, 1);
        }
    }

    #[test]
    fn a_line_with_groups_and_rests_parses() {
        let p = parse("~ [3 5 7] ~ 2 ~ [5 7 ~] ~ 2", int_atom).unwrap();
        let evs = p.query(State::new(one_cycle()));
        // 0 + 3 + 0 + 1 + 0 + 2 + 0 + 1 = 7 events (the second sub-pattern
        // has one ~ rest).
        assert_eq!(evs.len(), 7);
    }

    // ── `[a,b]` ──────────────────────────────────────────────────────────

    /// The events of two cycles, each `(start, end, value)` of its whole, sorted.
    fn two_cycles(src: &str) -> Vec<(Cycle, Cycle, i32)> {
        let p = parse(src, int_atom).unwrap_or_else(|e| panic!("`{src}`: {e}"));
        let evs = p.query(State::new(Span::new(Cycle::ZERO, Cycle::from_int(2))));
        let mut evs: Vec<_> = evs.iter().map(|e| e.whole.map(|w| (w.start, w.end, e.value)).expect("a whole")).collect();
        evs.sort();
        evs
    }

    #[test]
    fn the_sides_of_a_comma_play_at_once_and_each_fills_the_group() {
        // By definition: a stack is its sides laid over each other.
        for (chord, sides) in [
            ("[1,2]", &["1", "2"][..]),
            ("[1 2, 3 4 5]", &["1 2", "3 4 5"]),
            ("0 [1 _ 2, <3 4>, 5*2]", &["0 [1 _ 2]", "~ <3 4>", "~ 5*2"]),
            ("[1,2]*2 3", &["1*2 3", "2*2 ~"]),
            ("<[1,2] 3>", &["<1 3>", "<2 ~>"]),
            ("[1 [2,3],4]", &["1 2", "~ 3", "4"]),
            ("[1,]", &["1"]),
        ] {
            let mut want: Vec<_> = sides.iter().flat_map(|s| two_cycles(s)).collect();
            want.sort();
            assert_eq!(two_cycles(chord), want, "`{chord}`");
        }
    }

    #[test]
    fn a_dropped_chord_is_dropped_whole() {
        // Tidal draws `?` by time alone, so what starts together goes together.
        let starts = |src: &str| {
            let evs = parse(src, int_atom).unwrap().query(State::new(Span::new(Cycle::ZERO, Cycle::from_int(64))));
            let of = |v: i32| evs.iter().filter(|e| e.value == v).map(|e| e.part.start).collect::<Vec<_>>();
            (of(1), of(2))
        };
        for src in ["[1,2]?", "[1 1 1, ~ 2 ~]?", "[[1,2] 3]?"] {
            let (one, two) = starts(src);
            let of_two = |t: &&Cycle| src != "[1 1 1, ~ 2 ~]?" || (**t - Cycle::from_int(t.floor_i64())) == Cycle::new(1, 3);
            assert_eq!(one.iter().filter(of_two).copied().collect::<Vec<_>>(), two, "`{src}`");
            assert!((16..48).contains(&two.len()), "`{src}` kept {}", two.len());
        }
        // Each `?` still draws for itself.
        let (one, two) = starts("[1?,2?]");
        assert_ne!(one, two);
    }

    // ── stacked drops ────────────────────────────────────────────────────

    /// The share of 4,000 cycles whose events hold `value`, once a cycle at most.
    fn kept(p: &dyn Pattern<i32>, value: i32) -> f64 {
        let evs = p.query(State::new(Span::new(Cycle::ZERO, Cycle::from_int(4000))));
        evs.iter().filter(|e| e.value == value).count() as f64 / 4000.0
    }

    /// `src` with a `degrade_by` for each of `probs` after it.
    fn degraded(src: &str, probs: &[f32]) -> Arc<dyn Pattern<i32>> {
        probs.iter().fold(parse(src, int_atom).unwrap(), |p, &prob| Arc::new(degrade_by(prob, p)))
    }

    #[test]
    fn stacked_drops_multiply_wherever_the_step_sits() {
        // Over 4,000 draws the rate's standard deviation is at most 0.008; 0.03 is over three of them.
        let mut wrong = Vec::new();
        for (src, probs, value, want) in [
            ("1?", &[][..], 1, 0.5),
            ("[1? 2]?", &[], 1, 0.25),
            ("[1? 2]?", &[], 2, 0.5),
            ("[1 2?]?", &[], 2, 0.25),
            ("[[1?]? 2]?", &[], 1, 0.125),
            ("1?", &[0.5], 1, 0.25),
            ("1", &[0.5, 0.5], 1, 0.25),
            ("3 1?", &[0.5], 1, 0.25),
            ("1?0.3", &[0.5], 1, 0.35),
            // One `?` over a chord is one draw, apart from those inside it.
            ("[1?,2]?", &[], 1, 0.25),
            ("[1?,2]?", &[], 2, 0.5),
            ("[1,2?]?", &[], 2, 0.25),
            ("[[1,2]?,3]?", &[], 1, 0.25),
            ("[[1?,2]?,3]?", &[], 1, 0.125),
        ] {
            let got = kept(&*degraded(src, probs), value);
            println!("{src} {probs:?}: {value} kept {got:.3}, want {want}");
            if (got - want).abs() > 0.03 {
                wrong.push(format!("`{src}` {probs:?}: {value} kept {got:.3}, not {want}"));
            }
        }
        assert!(wrong.is_empty(), "{wrong:#?}");
    }

    #[test]
    fn a_chord_under_two_drops_is_still_dropped_whole() {
        // `3` is the note with a `?` of its own.
        for src in ["[3?,1,2]?", "[1,3?,2]?"] {
            let p = parse(src, int_atom).unwrap();
            let evs = p.query(State::new(Span::new(Cycle::ZERO, Cycle::from_int(256))));
            let of = |v: i32| evs.iter().filter(|e| e.value == v).map(|e| e.part.start).collect::<Vec<_>>();
            assert_eq!(of(1), of(2), "`{src}`");
            assert!(!of(3).is_empty() && of(3).iter().all(|t| of(1).contains(t)), "`{src}`: a `3` without its chord");
        }
    }

    #[test]
    fn a_first_drop_draws_as_it_always_has() {
        // Each number is a hash of the start, end and value of every event in 64 cycles.
        let of = |p: Arc<dyn Pattern<i32>>| {
            let evs = p.query(State::new(Span::new(Cycle::ZERO, Cycle::from_int(64))));
            evs.iter().flat_map(|e| {
                let w = e.whole_or_part();
                [w.start.num(), w.start.den(), w.end.num(), w.end.den(), e.value as i64]
            }).fold(0xcbf2_9ce4_8422_2325_u64, |h, n| (h ^ n as u64).wrapping_mul(0x0100_0000_01b3))
        };
        let mut moved = Vec::new();
        for (src, probs, want) in [
            ("1? 2? 3? 4?", &[][..], 0x84e1_6eb3_8b63_15cb),
            ("[1 2 3 4]?", &[], 0x72a6_2c69_fa1e_f5d3),
            ("1*8?", &[], 0xf33a_2cdf_aebb_eabf),
            ("1? 2?0.3 [3 <4 5>]?0.7", &[], 0x364f_8374_22da_96bb),
            ("[1 ~ ~ 1 ~ ~ 1 ~]?", &[], 0x12b9_cfd3_fbf3_5aef),
            ("[1,2,3]? [4? 5,6]", &[], 0xcb56_d598_2790_2066),
            ("1 2 3 4", &[0.5], 0x72a6_2c69_fa1e_f5d3),
            ("1 [2 3]*2 <4 5>", &[0.3], 0x7471_e676_e452_ae2a),
        ] {
            let got = of(degraded(src, probs));
            if got != want {
                moved.push(format!("`{src}` {probs:?}: {got:#018x}"));
            }
        }
        assert!(moved.is_empty(), "{moved:#?}");
    }

    // ── error cases ──────────────────────────────────────────────────────

    /// `Arc<dyn Pattern<T>>` doesn't impl `Debug`, so `unwrap_err()`
    /// doesn't compile against it. Helper that pulls the `Err` out
    /// without leaning on `Debug` on the `Ok` branch.
    fn expect_err<T>(r: Result<Arc<dyn Pattern<T>>, ParseError>) -> ParseError {
        match r {
            Ok(_) => panic!("expected ParseError"),
            Err(e) => e,
        }
    }

    #[test]
    fn star_without_number_errors() {
        let err = expect_err(parse::<i32, _>("1 *", int_atom));
        assert!(err.msg.contains("`*` must be followed"));
    }

    #[test]
    fn star_at_start_errors() {
        let err = expect_err(parse::<i32, _>("*3", int_atom));
        assert!(err.msg.contains("`*N` must follow a step"));
    }

    #[test]
    fn unclosed_bracket_errors() {
        let err = expect_err(parse::<i32, _>("[1 2 3", int_atom));
        assert!(err.msg.contains("unclosed `[`"));
    }

    #[test]
    fn stray_closing_bracket_errors() {
        let err = expect_err(parse::<i32, _>("1 ]", int_atom));
        assert!(err.msg.contains("unexpected `]`"));
    }

    #[test]
    fn non_integer_atom_propagates_error() {
        let err = expect_err(parse::<i32, _>("1 abc 3", int_atom));
        // The closure's error message bubbles up under the parser's
        // position wrapping.
        assert!(err.pos > 0);
    }

    #[test]
    fn empty_input_yields_silence() {
        let p = parse::<i32, _>("", int_atom).unwrap();
        let evs = p.query(State::new(one_cycle()));
        assert!(evs.is_empty());
    }

    // ── alternation `<...>` ──────────────────────────────────────────────

    #[test]
    fn alternation_rotates_through_children_across_cycles() {
        // `<1 2 3>` plays 1, 2, 3, 1, ... one per cycle.
        let p = parse("<1 2 3>", int_atom).unwrap();
        let evs = p.query(State::new(Span::new(Cycle::ZERO, Cycle::from_int(4))));
        assert_eq!(evs.len(), 4);
        let vals: Vec<i32> = evs.iter().map(|e| e.value).collect();
        assert_eq!(vals, vec![1, 2, 3, 1]);
    }

    #[test]
    fn alternation_nested_in_cat_rotates_per_outer_cycle() {
        // `fastcat = fast(n, slowcat(children))`: each slot's child advances
        // one of its own cycles per outer cycle, so an inner `<2 3>` rotates
        // — cycle 0 plays `1 2`, cycle 1 plays `1 3` (Tidal-correct). A
        // naive fastcat freezes the child on its first value; the
        // outer-cycle threading is what fixes it.
        let p = parse("1 <2 3>", int_atom).unwrap();
        let evs = p.query(State::new(Span::new(Cycle::ZERO, Cycle::from_int(2))));
        assert_eq!(evs.len(), 4);
        let mut sorted: Vec<_> = evs.iter().collect();
        sorted.sort_by_key(|e| e.part.start);
        let vals: Vec<i32> = sorted.iter().map(|e| e.value).collect();
        assert_eq!(vals, vec![1, 2, 1, 3]);
    }

    #[test]
    fn degrade_question_suffix_drops_cycle_stably() {
        // `a?0.0` keeps everything; `a?1.0` drops everything; bare `a?` (50%)
        // is deterministic per cycle.
        let span = Span::new(Cycle::ZERO, Cycle::from_int(1));

        let all = parse("1?0.0 2?0.0", int_atom).unwrap();
        assert_eq!(all.query(State::new(span)).len(), 2, "?0.0 keeps all");

        let none = parse("1?1.0 2?1.0", int_atom).unwrap();
        assert_eq!(none.query(State::new(span)).len(), 0, "?1.0 drops all");

        // Bare `?` (50%) is query-stable: a cycle asked for alone keeps the
        // events it keeps as part of a longer query.
        for src in ["1? 2? 3? 4?", "[1? 2]? [[3?]? 4?]?", "[[1?,2]? 3]?"] {
            let p = parse(src, int_atom).unwrap();
            let kept = |from: i64, to: i64| -> Vec<(Cycle, i32)> {
                let span = Span::new(Cycle::from_int(from), Cycle::from_int(to));
                p.query(State::new(span)).iter().map(|e| (e.part.start, e.value)).collect()
            };
            let together = kept(0, 16);
            let alone: Vec<_> = (0..16).flat_map(|c| kept(c, c + 1)).collect();
            assert_eq!(together, alone, "`{src}` is query-stable");
            assert!(!together.is_empty() && together.len() < 64, "`{src}` keeps some and drops some");
        }
    }

    #[test]
    fn alternation_with_nested_brackets() {
        // `<[1 2] 3>` → cycle 0 plays sub-cat [1, 2], cycle 1 plays 3.
        // Top-level single step (no `cat` wrap) so rotation works.
        let p = parse("<[1 2] 3>", int_atom).unwrap();
        let evs = p.query(State::new(Span::new(Cycle::ZERO, Cycle::from_int(2))));
        // Cycle 0: two events from [1 2]; cycle 1: one event.
        assert_eq!(evs.len(), 3);
    }

    #[test]
    fn unclosed_angle_errors() {
        let err = expect_err(parse::<i32, _>("<1 2", int_atom));
        assert!(err.msg.contains("unclosed `<`"));
    }

    #[test]
    fn stray_closing_angle_errors() {
        let err = expect_err(parse::<i32, _>("1 >", int_atom));
        assert!(err.msg.contains("unexpected `>`"));
    }

    #[test]
    fn stray_closing_paren_errors() {
        let err = expect_err(parse::<i32, _>("1 )", int_atom));
        assert!(err.msg.contains("unexpected `)`"));
    }

    // ── Event.src — atoms carry source byte spans ────────────────────────

    #[test]
    fn atom_events_carry_src_byte_spans() {
        // "1 2 3": atoms at byte offsets 0, 2, 4 (each 1 byte wide).
        let p = parse("1 2 3", int_atom).unwrap();
        let evs = p.query(State::new(one_cycle()));
        assert_eq!(evs.len(), 3);
        let mut srcs: Vec<(u32, u32)> = evs.iter().map(|e| e.src.unwrap()).collect();
        srcs.sort();
        assert_eq!(srcs, vec![(0, 1), (2, 3), (4, 5)]);
    }
}
