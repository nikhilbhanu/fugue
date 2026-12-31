//! The formatter: one canonical layout for `.fugue` source.
//!
//! It works on the lexer's tokens, not on a tree. Names, numbers and quotes are
//! copied from the source and comments are read back out of the gaps between
//! tokens, so only white space (and a redundant `;`) can change. The result
//! is parsed again and compared before it is returned: a mistake here is an
//! error, never a changed patch.
//!
//! The author keeps two choices: where the blank lines are, and whether an
//! expression is on one line or broken. Everything else follows from the
//! tokens. A broken expression breaks at every operator that binds as loosely
//! as the loosest one broken, and each tighter level is one indent deeper.

use alloc::{string::String, vec::Vec};
use alloc::collections::BTreeMap;
use core::ops::Range;

use crate::Diagnostic;
use crate::lexer::lex;
use crate::parser::{parse, parse_tokens};
use crate::surface::File;
use crate::token::{Keyword, TokenKind as K};

/// Code past this column is broken where it can be, and nothing is lined up
/// past it. Comments do not count.
const WIDTH: usize = 100;
const INDENT: usize = 4;

/// A token or a comment (`kind: None`), as it was written.
struct Piece<'a> {
    text: &'a str,
    kind: Option<K>,
    /// Newlines between this piece and the one before.
    newlines: usize,
    /// The innermost open bracket around it, by piece index.
    group: Option<usize>,
    depth: usize,
    /// Binding strength of an infix operator, loosest 0.
    prec: Option<usize>,
    /// First piece of a knob's default, which follows its range with no operator.
    default: bool,
    /// A `-`, `(` or `[` that starts a statement of the score.
    starts: bool,
}

impl Piece<'_> {
    fn is(&self, k: &K) -> bool {
        self.kind.as_ref() == Some(k)
    }
    fn comment(&self) -> bool {
        self.kind.is_none()
    }
    /// Can an operand end here?
    fn operand(&self) -> bool {
        matches!(self.kind, Some(K::Ident(_) | K::Number { .. } | K::Str(_) | K::RParen | K::RBracket | K::Kw(_)))
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Comment,
    Bind,
    Param,
    Feedback,
    Route,
    /// `process … {`, `name(…) {` or `feedback {`; also a whole block kept on one line.
    Head,
    Close,
}

struct Line<'a> {
    code: String,
    note: Option<&'a str>,
    /// Column, counted from the margin or from the start of an earlier line.
    from: Option<usize>,
    col: usize,
    /// Alignment stops in `code`, by column number.
    stops: Vec<(usize, usize)>,
    pieces: Range<usize>,
    kind: Kind,
    first: bool,
    blank: bool,
}

/// The canonical form of `src`, or the error that keeps it from parsing.
pub fn format(src: &str) -> Result<String, Diagnostic> {
    parse(src).map_err(|e| Diagnostic::new(e.span, format!("parse: {}", e.message)))?;
    let pieces = scan(src);
    let mut lines = Vec::new();
    statements(&pieces, &mut lines);
    align(&mut lines);
    let out = emit(&lines);
    let same = |b: &[Piece]| pieces.iter().map(|p| p.text).eq(b.iter().map(|p| p.text));
    if meaning(src) != meaning(&out) || !same(&scan(&out)) {
        return Err(Diagnostic::new(0..0, "the formatter would change this file, so it is left alone"));
    }
    Ok(out)
}

/// What the parser reads in `src`, its positions counted in tokens, so that
/// two layouts of one patch are equal.
fn meaning(src: &str) -> Option<File> {
    let mut tokens = lex(src).ok()?;
    let mut n = 0;
    for t in &mut tokens {
        t.span = n..n + 1;
        n += usize::from(t.kind != K::Semi);
    }
    parse_tokens(tokens).ok()
}

/// `src` as pieces, without its `;`s: a new line ends a statement as well.
/// `src` parses.
fn scan(src: &str) -> Vec<Piece<'_>> {
    let mut out: Vec<Piece> = Vec::new();
    let mut end = src.len() - src.trim_start_matches('\u{feff}').len();
    let mut newlines = 0;
    let tokens = lex(src).unwrap_or_default();
    for tok in &tokens {
        let mut gap = &src[end..tok.span.start];
        loop {
            let rest = gap.trim_ascii_start();
            newlines += gap[..gap.len() - rest.len()].matches('\n').count();
            if rest.is_empty() {
                break;
            }
            let len = if rest.starts_with("//") {
                rest.find('\n').unwrap_or(rest.len())
            } else {
                rest[2..].find("*/").map_or(rest.len(), |i| i + 4)
            };
            out.push(piece(rest[..len].trim_ascii_end(), None, newlines));
            newlines = 0;
            gap = &rest[len..];
        }
        end = tok.span.end;
        if tok.kind != K::Semi {
            let mut p = piece(&src[tok.span.clone()], Some(tok.kind.clone()), newlines);
            p.starts = tok.starts_statement;
            out.push(p);
            newlines = 0;
        }
    }
    let mut open: Vec<usize> = Vec::new();
    let mut prev = None;
    let mut range_end = false;
    for i in 0..out.len() {
        if out[i].comment() {
            out[i].group = open.last().copied();
            out[i].depth = open.len();
            continue;
        }
        let closed = if matches!(out[i].kind, Some(K::RParen | K::RBracket)) { open.pop() } else { None };
        out[i].default = range_end && !out[i].is(&K::PipeGt);
        out[i].group = open.last().copied();
        out[i].depth = open.len();
        out[i].prec = match out[i].kind {
            Some(K::RArrow) => Some(0),
            Some(K::PipeGt) => Some(1),
            Some(K::Lt | K::Gt | K::LtEq | K::GtEq | K::EqEq | K::NotEq) => Some(2),
            Some(K::Plus) => Some(3),
            Some(K::Minus) if !range_end && !out[i].starts && prev.is_some_and(|p: usize| out[p].operand()) => Some(3),
            Some(K::Star | K::Slash) => Some(4),
            _ => None,
        };
        range_end = closed.is_some_and(|o| o >= 4 && out[o - 3].is(&K::Kw(Keyword::Param)) && out[o - 4].is(&K::Eq));
        if matches!(out[i].kind, Some(K::LParen | K::LBracket)) {
            open.push(i);
        }
        prev = Some(i);
    }
    out
}

fn piece(text: &str, kind: Option<K>, newlines: usize) -> Piece<'_> {
    Piece { text, kind, newlines, group: None, depth: 0, prec: None, default: false, starts: false }
}

/// Does a statement start at `i`? At the top level two operands side by side
/// are two statements; in a body, a name before `=` (or `feedback`, `let`).
fn starts(p: &[Piece], i: usize, level: usize) -> bool {
    let next = |n: usize| p[i + 1..].iter().filter(|q| !q.comment()).nth(n);
    let prev = p[..i].iter().rev().find(|q| !q.comment());
    if p[i].depth > 0 || p[i].comment() {
        return false;
    }
    let binds = |q: Option<&Piece>| q.is_some_and(|q| q.is(&K::Eq));
    match &p[i].kind {
        Some(K::Eof | K::RBrace | K::Kw(Keyword::Process | Keyword::Feedback)) => true,
        Some(K::Ident(w)) if w == "let" && level > 0 && !binds(next(0)) => binds(next(1)),
        Some(K::Ident(_) | K::Kw(Keyword::Out)) if level > 0 => {
            binds(next(0)) && prev.is_none_or(|q| q.text != "let" && !q.is(&K::Kw(Keyword::Feedback)))
        }
        Some(K::Ident(_) | K::Number { .. } | K::Str(_) | K::Kw(_)) if level == 0 => prev.is_none_or(Piece::operand),
        _ if p[i].starts => prev.is_none_or(Piece::operand),
        _ => false,
    }
}

/// Cut the pieces into statements and lay each one out.
fn statements<'a>(p: &[Piece<'a>], lines: &mut Vec<Line<'a>>) {
    let (mut i, mut level) = (0, 0);
    let mut opened = true;
    while !p[i].is(&K::Eof) {
        let start = i;
        let blank = p[i].newlines > 1 && !opened;
        opened = false;
        let kind = if p[i].comment() {
            Kind::Comment
        } else if p[i].is(&K::RBrace) {
            level -= 1;
            Kind::Close
        } else if let Some(last) = head(p, i) {
            i = last;
            if p[last].is(&K::LBrace) {
                match one_line(p, start, last) {
                    Some(close) => i = close,
                    None => opened = true,
                }
            }
            Kind::Head
        } else {
            while !starts(p, i + 1, level) {
                i += 1;
            }
            // Comments on lines of their own belong to what follows.
            while p[i].comment() && p[i].newlines > 0 {
                i -= 1;
            }
            let s = &p[start..=i];
            if s[0].is(&K::Kw(Keyword::Feedback)) {
                Kind::Feedback
            } else if s.iter().any(|q| q.prec == Some(0)) {
                Kind::Route
            } else if s.iter().any(|q| q.default) {
                Kind::Param
            } else {
                Kind::Bind
            }
        };
        i += 1;
        while kind != Kind::Comment && p[i].comment() && p[i].newlines == 0 {
            i += 1;
        }
        let at = lines.len();
        layout(p, start..i, kind, level * INDENT, lines);
        lines[at].blank = blank && kind != Kind::Close;
        level += usize::from(opened);
    }
}

/// The `{` of the block that starts at `i`, if one does; of a library item
/// with no braces, its last piece.
fn head(p: &[Piece], i: usize) -> Option<usize> {
    let next = || p[i + 1..].iter().find(|q| !q.comment());
    if let Some(eq) = item(p, i) {
        let code: Vec<usize> = (eq..p.len()).filter(|&j| !p[j].comment()).collect();
        let mut n = 1;
        while p[code[n + 1]].is(&K::Dot) {
            n += 2;
        }
        n += if p[code[n + 1]].text == "voices" { 2 } else { 0 };
        return Some(code[n + usize::from(p[code[n + 1]].is(&K::LBrace))]);
    }
    if let Some(brace) = function(p, i) {
        return Some(brace);
    }
    (p[i].is(&K::Kw(Keyword::Process)) || p[i].is(&K::Kw(Keyword::Feedback)) && next()?.is(&K::LBrace))
        .then(|| i + p[i..].iter().position(|q| q.is(&K::LBrace)).unwrap_or(0))
}

/// The `{` of `name(x, k) { … }`, a function in a block, if one starts at `i`.
fn function(p: &[Piece], i: usize) -> Option<usize> {
    let mut code = (i + 1..p.len()).filter(|&j| !p[j].comment());
    let open = code.next().filter(|&j| matches!(p[i].kind, Some(K::Ident(_))) && p[j].is(&K::LParen))?;
    code.find(|&j| p[j].is(&K::RParen) && p[j].group == p[open].group)?;
    code.next().filter(|&j| p[j].is(&K::LBrace))
}

/// The `=` of `process name = …`, a library item, if one starts at `i`.
fn item(p: &[Piece], i: usize) -> Option<usize> {
    let mut code = (i..p.len()).filter(|&j| !p[j].comment()).skip(1);
    let eq = p[i].is(&K::Kw(Keyword::Process)).then(|| code.nth(1)).flatten()?;
    p[eq].is(&K::Eq).then_some(eq)
}

/// The `}` of a block written on one line that holds one statement, or an
/// item's knobs, and fits.
fn one_line(p: &[Piece], start: usize, brace: usize) -> Option<usize> {
    let close = brace + p[brace..].iter().position(|q| q.is(&K::RBrace))?;
    let inside = &p[brace + 1..=close];
    let flat = inside.iter().all(|q| q.newlines == 0 && !q.comment() && !q.is(&K::LBrace));
    if !flat || item(p, start).is_none() && inside.iter().filter(|q| q.is(&K::Eq)).count() > 1 {
        return None;
    }
    let mut lines = Vec::new();
    layout(p, start..close + 1, Kind::Head, 0, &mut lines);
    (lines.len() == 1 && width(&lines, 0) <= WIDTH).then_some(close)
}

/// Lay one statement out as lines.
fn layout<'a>(p: &[Piece<'a>], r: Range<usize>, kind: Kind, indent: usize, lines: &mut Vec<Line<'a>>) {
    let flat = matches!(kind, Kind::Param | Kind::Head);
    // A `-` first on a line of the score would start a statement.
    let leads = |i: usize| p[i].prec.is_some() && !(indent == 0 && p[i].depth == 0 && p[i].is(&K::Minus));
    let mut broken = vec![false; p.len()];
    for i in r.clone().skip(1) {
        if p[i].newlines == 0 || p[i].comment() || flat {
            continue;
        }
        if leads(i) || p[i - 1].is(&K::Comma) {
            broken[i] = true;
        } else if leads(i - 1) {
            broken[i - 1] = true; // an operator leads its line
        }
    }
    let at = lines.len();
    loop {
        // What binds as loosely as a broken operator breaks with it, and a
        // route's `|>` with its `->`.
        let cut = strengths(p, r.clone(), &broken);
        for i in r.clone().skip(1) {
            let Some(q) = p[i].prec.filter(|_| leads(i)) else { continue };
            let with = if q == 1 && kind == Kind::Route && p[i].depth == 0 { 0 } else { q };
            broken[i] |= cut.get(&p[i].group).is_some_and(|s| *s >= 1 << with);
        }
        lines.truncate(at);
        build(p, r.clone(), kind, indent, &broken, lines);
        if flat {
            return;
        }
        // The outermost, loosest place an overlong line can still break.
        let pick = (at..lines.len()).filter(|&l| width(lines, l) > WIDTH).find_map(|l| {
            let open = |i: &usize| {
                let comma = p[*i - 1].is(&K::Comma) && p[*i].group.is_some_and(|g| p[g].is(&K::LParen));
                !broken[*i] && (comma || leads(*i))
            };
            lines[l].pieces.clone().skip(1).filter(open).min_by_key(|&i| (p[i].depth, p[i].prec.map_or(0, |q| q + 1)))
        });
        let Some(i) = pick else { return };
        broken[i] = true;
        if p[i].prec.is_none() {
            for j in i..r.end {
                broken[j] |= p[j - 1].is(&K::Comma) && p[j].group == p[i].group;
            }
        }
    }
}

/// The strengths of the operators broken in each bracket, a bit for each.
fn strengths(p: &[Piece], r: Range<usize>, broken: &[bool]) -> BTreeMap<Option<usize>, u8> {
    let mut cut = BTreeMap::new();
    for i in r.filter(|&i| broken[i]) {
        if let Some(q) = p[i].prec {
            *cut.entry(p[i].group).or_default() |= 1 << q;
        }
    }
    cut
}

fn build<'a>(p: &[Piece<'a>], r: Range<usize>, kind: Kind, indent: usize, broken: &[bool], lines: &mut Vec<Line<'a>>) {
    let line = |from, col, i, first| Line {
        code: String::new(), note: None, from, col, stops: Vec::new(), pieces: i..i, kind, first, blank: false,
    };
    // Where each open bracket landed: its line, and the column after it.
    let mut inside: BTreeMap<usize, (usize, usize)> = BTreeMap::new();
    let cut = strengths(p, r.clone(), broken);
    let mut arrows = 0;
    lines.push(line(None, indent, r.start, true));
    for i in r.clone() {
        let q = &p[i];
        let forced = p[i.saturating_sub(1)].text.starts_with("//") && p[i.saturating_sub(1)].comment();
        if i > r.start && (broken[i] || forced || q.comment() && q.newlines > 0) {
            // One indent for each looser operator broken around it.
            let looser = cut.get(&q.group).map_or(0, |s| s & ((1 << q.prec.unwrap_or(0)) - 1));
            let deeper = looser.count_ones() as usize * INDENT;
            let (from, col) = match q.group.and_then(|g| inside.get(&g)) {
                Some(&(l, c)) => (Some(l), c + deeper),
                None => (None, indent + deeper + if kind == Kind::Route && q.prec.is_some() { 0 } else { INDENT }),
            };
            lines.push(line(from, col, i, false));
        }
        let here = lines.len() - 1;
        let l = &mut lines[here];
        l.pieces.end = i + 1;
        if q.comment() && q.text.starts_with("//") && !l.code.is_empty() {
            l.note = Some(q.text);
            continue;
        }
        // The next knob of an item on one line.
        let named = !q.comment() && p.get(i + 1).is_some_and(|n| n.is(&K::Eq)) && p[i.saturating_sub(1)].operand();
        if kind == Kind::Head && named && !p[i - 1].is(&K::Kw(Keyword::Process)) {
            l.code.push(';');
        }
        if !l.code.is_empty() && spaced(p, i) {
            l.code.push(' ');
        }
        let col = l.code.chars().count();
        let stop = match kind {
            // A function is no row of a table of values.
            Kind::Bind | Kind::Param if q.is(&K::Eq) && !p[i - 1].is(&K::RParen) => Some(0),
            Kind::Param if q.default => Some(1),
            Kind::Param if q.is(&K::PipeGt) => Some(2),
            Kind::Route if i == r.start + 1 && q.prec > Some(0) && matches!(p[r.start].kind, Some(K::Ident(_))) => Some(3),
            Kind::Route if q.prec == Some(0) => {
                arrows += 1;
                Some(3 + arrows)
            }
            _ => None,
        };
        l.stops.extend(stop.map(|s| (s, col)));
        l.code.push_str(q.text);
        if matches!(q.kind, Some(K::LParen | K::LBracket)) {
            inside.insert(i, (here, tail(&l.code)));
        }
    }
}

/// Is there a space between pieces `i - 1` and `i` on one line?
fn spaced(p: &[Piece], i: usize) -> bool {
    let (a, b) = (&p[i - 1], &p[i]);
    let (Some(ka), Some(kb)) = (&a.kind, &b.kind) else { return true };
    if matches!(ka, K::LParen | K::LBracket | K::Dot | K::At) || matches!(kb, K::RParen | K::RBracket | K::Comma | K::Dot | K::Colon) {
        return false;
    }
    match (ka, kb) {
        (K::Minus, _) if a.prec.is_none() => false,
        // `3/2`: a ratio of whole numbers reads as one number.
        (K::Slash, _) if whole(p.get(i.wrapping_sub(2))) && whole(Some(b)) => false,
        (_, K::Slash) if whole(Some(a)) && whole(p.get(i + 1)) => false,
        (_, K::LParen | K::LBracket) => !a.operand() || b.default,
        _ => true,
    }
}

fn whole(q: Option<&Piece>) -> bool {
    q.is_some_and(|q| !q.text.is_empty() && q.text.bytes().all(|b| b.is_ascii_digit()))
}

/// Characters since the last newline (a quote may hold one).
fn tail(s: &str) -> usize {
    s.rsplit('\n').next().unwrap_or("").chars().count()
}

fn column(lines: &[Line], l: usize) -> usize {
    lines[l].col + lines[l].from.map_or(0, |f| column(lines, f))
}

fn width(lines: &[Line], l: usize) -> usize {
    column(lines, l) + lines[l].code.split('\n').map(|s| s.chars().count()).max().unwrap_or(0)
}

/// Line up the columns of each group: lines with no blank line and no block
/// edge between them.
fn align(lines: &mut [Line]) {
    let edge = |l: &Line| matches!(l.kind, Kind::Head | Kind::Close);
    let mut start = 0;
    while start < lines.len() {
        let cut = |&i: &usize| lines[i].blank || edge(&lines[i]) || edge(&lines[i - 1]);
        let end = (start + 1..lines.len()).find(cut).unwrap_or(lines.len());
        let rows: Vec<usize> = (start..end).filter(|&i| lines[i].first).collect();
        // One statement a row; a broken route is no row of a table.
        let seen = &*lines;
        let of = |k: Kind| -> Vec<Vec<usize>> {
            let tall = |i: usize| k == Kind::Route && seen.get(i + 1).is_some_and(|l| !l.first);
            rows.split(|&i| seen[i].kind != k || tall(i)).map(<[usize]>::to_vec).collect()
        };
        let (params, routes) = (of(Kind::Param), of(Kind::Route));
        to_column(lines, &rows, 0);
        for (runs, stops) in [(params, 1..3), (routes, 3..12)] {
            for run in &runs {
                stops.clone().for_each(|s| to_column(lines, run, s));
            }
        }
        let noted: Vec<usize> = (start..end).filter(|&i| lines[i].note.is_some()).collect();
        let wide = noted.iter().map(|&i| column(lines, i) + tail(&lines[i].code)).max().unwrap_or(0);
        for i in noted {
            let n = wide - column(lines, i) - tail(&lines[i].code);
            lines[i].code.push_str(&" ".repeat(n));
        }
        start = end;
    }
}

/// Pad each of `rows` that has `stop` so that they all have it in one column.
/// A row the padding would push past the width is left as it is.
fn to_column(lines: &mut [Line], rows: &[usize], stop: usize) {
    let at = |l: &Line| l.stops.iter().find(|s| s.0 == stop).map(|s| s.1);
    let Some(wide) = rows.iter().filter_map(|&i| at(&lines[i])).max() else { return };
    for &i in rows {
        let Some(col) = at(&lines[i]) else { continue };
        // What hangs from a bracket further along moves with it.
        let end = (i + 1..lines.len()).find(|&l| lines[l].first).unwrap_or(lines.len());
        let mut moved = vec![i];
        for (l, line) in lines[..end].iter().enumerate().skip(i + 1) {
            if line.from.is_some_and(|f| if f == i { line.col > col } else { moved.contains(&f) }) {
                moved.push(l);
            }
        }
        if moved.iter().any(|&l| width(lines, l) + wide - col > WIDTH) {
            continue;
        }
        let byte = lines[i].code.char_indices().nth(col).map_or(0, |c| c.0);
        lines[i].code.insert_str(byte, &" ".repeat(wide - col));
        lines[i].stops.iter_mut().filter(|s| s.1 >= col).for_each(|s| s.1 += wide - col);
        lines[i + 1..end].iter_mut().filter(|l| l.from == Some(i) && l.col > col).for_each(|l| l.col += wide - col);
    }
}

fn emit(lines: &[Line]) -> String {
    let mut out = String::new();
    for (i, l) in lines.iter().enumerate() {
        if l.blank {
            out.push('\n');
        }
        out.push_str(&" ".repeat(column(lines, i)));
        out.push_str(&l.code);
        if let Some(note) = l.note {
            out.push_str("  ");
            out.push_str(note);
        }
        out.push('\n');
    }
    out
}
