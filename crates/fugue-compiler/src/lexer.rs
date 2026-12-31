//! Hand-written lexer. Pair to `token`.
//!
//! Produces a flat `Vec<Token>` from source. Errors carry spans.
//!
//! Grammar:
//!
//! ```text
//! token       := ident | number | string | punct | multichar
//! ident       := [a-zA-Z_][a-zA-Z0-9_]*  -- a keyword when it spells one
//! number      := (digits ('.' digits)? | '.' digits) exp? unit?
//! exp         := ('e'|'E') ('+'|'-')? digits
//! unit        := alpha+                  -- must match UnitSuffix::lookup
//! string      := '"' (escape | non-quote)* '"'
//! ```
//!
//! Line comments `// ...\n` and block comments `/* ... */` are trivia. A
//! block comment left open is an error, not a silent end of file.

use alloc::{string::{String, ToString}, vec::Vec};
use crate::Diagnostic;
use crate::token::{Keyword, PUNCTUATION, Token, TokenKind, UnitSuffix};

pub fn lex(src: &str) -> Result<Vec<Token>, Diagnostic> {
    let mut lx = Lexer::new(src);
    // A byte-order mark is not source.
    if src.starts_with('\u{feff}') {
        lx.pos = '\u{feff}'.len_utf8();
    }
    let mut out = Vec::new();
    let mut prev_end = 0usize;
    let mut open = 0i64;
    loop {
        let mut tok = lx.next_token()?;
        // A token begins a new line iff the trivia skipped since the previous
        // token contained a '\n'. The first token is never newline-before.
        tok.newline_before = !out.is_empty() && src[prev_end..tok.span.start].contains('\n');
        prev_end = tok.span.end;
        let after_semi = out.last().is_some_and(|t: &Token| t.kind == TokenKind::Semi);
        tok.starts_statement = open == 0
            && (tok.newline_before || after_semi)
            && matches!(tok.kind, TokenKind::Minus | TokenKind::LParen | TokenKind::LBracket);
        open += match tok.kind {
            TokenKind::LParen | TokenKind::LBracket | TokenKind::LBrace => 1,
            TokenKind::RParen | TokenKind::RBracket | TokenKind::RBrace => -1,
            _ => 0,
        };
        let done = matches!(tok.kind, TokenKind::Eof);
        out.push(tok);
        if done {
            break;
        }
    }
    Ok(out)
}

struct Lexer<'a> {
    src: &'a str,
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Lexer<'a> {
    fn new(src: &'a str) -> Self {
        Self {
            src,
            bytes: src.as_bytes(),
            pos: 0,
        }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn peek_at(&self, offset: usize) -> Option<u8> {
        self.bytes.get(self.pos + offset).copied()
    }

    fn skip_while(&mut self, more: impl Fn(u8) -> bool) {
        while self.peek().is_some_and(&more) {
            self.pos += 1;
        }
    }

    fn skip_trivia(&mut self) -> Result<(), Diagnostic> {
        loop {
            match self.peek() {
                Some(b) if b.is_ascii_whitespace() => self.pos += 1,
                Some(b'/') if self.peek_at(1) == Some(b'/') => self.skip_while(|b| b != b'\n'),
                Some(b'/') if self.peek_at(1) == Some(b'*') => {
                    let open = self.pos;
                    self.pos += 2;
                    loop {
                        match (self.peek(), self.peek_at(1)) {
                            (Some(b'*'), Some(b'/')) => {
                                self.pos += 2;
                                break;
                            }
                            (Some(_), _) => self.pos += 1,
                            (None, _) => {
                                return Err(Diagnostic::new(open..open + 2, "unclosed block comment: expected `*/`"));
                            }
                        }
                    }
                }
                _ => return Ok(()),
            }
        }
    }

    fn next_token(&mut self) -> Result<Token, Diagnostic> {
        self.skip_trivia()?;
        let start = self.pos;

        let b = match self.peek() {
            Some(b) => b,
            None => {
                return Ok(Token::new(TokenKind::Eof, start..start));
            }
        };

        let number = b.is_ascii_digit() || (b == b'.' && self.peek_at(1).is_some_and(|c| c.is_ascii_digit()));
        let rest = &self.bytes[start..];
        let marks = PUNCTUATION.iter().filter(|(s, _)| !number && rest.starts_with(s.as_bytes()));
        if let Some((s, kind)) = marks.max_by_key(|(s, _)| s.len()) {
            self.pos += s.len();
            return Ok(Token::new(kind.clone(), start..self.pos));
        }
        if b == b'^' {
            return Err(Diagnostic::new(
                start..start + 1,
                "`^` is not an operator in fugue: write a power as `pow(a, b)`",
            ));
        }

        if is_ident_start(b) {
            return self.lex_ident_or_keyword(start);
        }

        if number {
            return self.lex_number(start);
        }

        if b == b'"' {
            return self.lex_string(start);
        }

        // `start` is a char boundary: every token and trivia run ends on one.
        let ch = self.src[start..].chars().next().unwrap_or('\u{fffd}');
        let message = if ch.is_alphabetic() {
            format!("unexpected character `{ch}`: names are written in ASCII letters, digits and `_`")
        } else {
            format!("unexpected character `{ch}`")
        };
        Err(Diagnostic::new(start..start + ch.len_utf8(), message))
    }

    fn lex_ident_or_keyword(&mut self, start: usize) -> Result<Token, Diagnostic> {
        self.skip_while(is_ident_cont);
        let s = &self.src[start..self.pos];
        let kind = match Keyword::lookup(s) {
            Some(kw) => TokenKind::Kw(kw),
            None => TokenKind::Ident(s.to_string()),
        };
        Ok(Token::new(kind, start..self.pos))
    }

    fn lex_number(&mut self, start: usize) -> Result<Token, Diagnostic> {
        self.skip_while(|b| b.is_ascii_digit());
        if self.peek() == Some(b'.') && self.peek_at(1).is_some_and(|c| c.is_ascii_digit()) {
            self.pos += 1;
            self.skip_while(|b| b.is_ascii_digit());
        }
        // Optional exponent: e±digits
        if let Some(b'e' | b'E') = self.peek() {
            // Disambiguate from "100eX_unit" — exponent only if followed by sign+digit or digit.
            let after = self.peek_at(1);
            let after2 = self.peek_at(2);
            let looks_like_exp = matches!(after, Some(c) if c.is_ascii_digit())
                || (matches!(after, Some(b'+' | b'-')) && matches!(after2, Some(c) if c.is_ascii_digit()));
            if looks_like_exp {
                self.pos += 1;
                if matches!(self.peek(), Some(b'+' | b'-')) {
                    self.pos += 1;
                }
                self.skip_while(|b| b.is_ascii_digit());
            }
        }
        let num_end = self.pos;
        let num_str = &self.src[start..num_end];
        let value: f64 = num_str
            .parse()
            .ok()
            .filter(|v: &f64| v.is_finite())
            .ok_or_else(|| Diagnostic::new(start..num_end, format!("number `{num_str}` is too large")))?;

        // Optional unit suffix — must be a complete alpha word.
        let suffix_start = self.pos;
        self.skip_while(|b| b.is_ascii_alphabetic());
        let suffix = match &self.src[suffix_start..self.pos] {
            "" => None,
            s => Some(UnitSuffix::lookup(s).ok_or_else(|| {
                Diagnostic::new(suffix_start..self.pos, format!("unknown unit suffix `{s}`"))
            })?),
        };

        Ok(Token::new(TokenKind::Number { value, suffix }, start..self.pos))
    }

    fn lex_string(&mut self, start: usize) -> Result<Token, Diagnostic> {
        self.pos += 1; // consume opening quote
        let mut content = String::new();
        // One whole char at a time: the literal may hold any UTF-8.
        while let Some(ch) = self.src[self.pos..].chars().next() {
            self.pos += ch.len_utf8();
            content.push(match ch {
                '"' => return Ok(Token::new(TokenKind::Str(content), start..self.pos)),
                '\\' => match self.src[self.pos..].chars().next() {
                    None => break,
                    Some(escaped) => {
                        let slash = self.pos - 1;
                        self.pos += escaped.len_utf8();
                        match escaped {
                            '"' | '\\' => escaped,
                            'n' => '\n',
                            't' => '\t',
                            _ => return Err(Diagnostic::new(slash..self.pos, format!(
                                "invalid escape `\\{escaped}`: write `\\\"`, `\\\\`, `\\n` or `\\t`"
                            ))),
                        }
                    }
                },
                _ => ch,
            });
        }
        Err(Diagnostic::new(start..self.pos, "unterminated string literal"))
    }
}

fn is_ident_start(b: u8) -> bool {
    b.is_ascii_alphabetic() || b == b'_'
}

fn is_ident_cont(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kinds(src: &str) -> Vec<TokenKind> {
        lex(src).unwrap().into_iter().map(|t| t.kind).collect()
    }

    #[test]
    fn empty_source_is_just_eof() {
        assert_eq!(kinds(""), vec![TokenKind::Eof]);
    }

    #[test]
    fn process_block_skeleton() {
        assert_eq!(
            kinds("process { out = 0.5 }"),
            vec![
                TokenKind::Kw(Keyword::Process),
                TokenKind::LBrace,
                TokenKind::Kw(Keyword::Out),
                TokenKind::Eq,
                TokenKind::Number { value: 0.5, suffix: None },
                TokenKind::RBrace,
                TokenKind::Eof,
            ]
        );
    }

    #[test]
    fn line_comment_trivia() {
        assert_eq!(
            kinds("// hi\nprocess { } // bye"),
            vec![
                TokenKind::Kw(Keyword::Process),
                TokenKind::LBrace,
                TokenKind::RBrace,
                TokenKind::Eof,
            ]
        );
    }

    #[test]
    fn block_comment_trivia() {
        assert_eq!(
            kinds("process /* inner */ { /* ok */ }"),
            vec![
                TokenKind::Kw(Keyword::Process),
                TokenKind::LBrace,
                TokenKind::RBrace,
                TokenKind::Eof,
            ]
        );
    }

    #[test]
    fn all_keywords() {
        let kws = "process feedback out param tempo sample_rate channels";
        let toks = kinds(kws);
        let expected = vec![
            TokenKind::Kw(Keyword::Process),
            TokenKind::Kw(Keyword::Feedback),
            TokenKind::Kw(Keyword::Out),
            TokenKind::Kw(Keyword::Param),
            TokenKind::Kw(Keyword::Tempo),
            TokenKind::Kw(Keyword::SampleRate),
            TokenKind::Kw(Keyword::Channels),
            TokenKind::Eof,
        ];
        assert_eq!(toks, expected);
    }

    #[test]
    fn arrows() {
        assert_eq!(
            kinds("|> ->"),
            vec![TokenKind::PipeGt, TokenKind::RArrow, TokenKind::Eof]
        );
    }

    #[test]
    fn comparisons() {
        assert_eq!(
            kinds("< > <= >= == != ="),
            vec![
                TokenKind::Lt,
                TokenKind::Gt,
                TokenKind::LtEq,
                TokenKind::GtEq,
                TokenKind::EqEq,
                TokenKind::NotEq,
                TokenKind::Eq,
                TokenKind::Eof
            ]
        );
    }

    #[test]
    fn arithmetic() {
        assert_eq!(
            kinds("+ - * /"),
            vec![TokenKind::Plus, TokenKind::Minus, TokenKind::Star, TokenKind::Slash, TokenKind::Eof]
        );
    }

    #[test]
    fn a_power_is_refused_where_it_stands() {
        let err = lex("a ^ 2").unwrap_err();
        assert_eq!(err.span, 2..3);
        assert!(err.message.contains("pow(a, b)"), "{}", err.message);
    }

    #[test]
    fn punctuation() {
        assert_eq!(
            kinds("{ } ( ) [ ] , ; : ."),
            vec![
                TokenKind::LBrace,
                TokenKind::RBrace,
                TokenKind::LParen,
                TokenKind::RParen,
                TokenKind::LBracket,
                TokenKind::RBracket,
                TokenKind::Comma,
                TokenKind::Semi,
                TokenKind::Colon,
                TokenKind::Dot,
                TokenKind::Eof,
            ]
        );
    }

    #[test]
    fn numbers_int_decimal_leading_dot() {
        assert_eq!(
            kinds("440 0.5 .25"),
            vec![
                TokenKind::Number { value: 440.0, suffix: None },
                TokenKind::Number { value: 0.5, suffix: None },
                TokenKind::Number { value: 0.25, suffix: None },
                TokenKind::Eof,
            ]
        );
    }

    #[test]
    fn numbers_with_units() {
        let toks = kinds("440Hz 2.5kHz 5ms 100us 1.84s 92bpm -12dB");
        // (negative is a unary op on a separate Number; lexer doesn't fold it)
        assert_eq!(
            toks,
            vec![
                TokenKind::Number { value: 440.0, suffix: Some(UnitSuffix::Hz) },
                TokenKind::Number { value: 2.5, suffix: Some(UnitSuffix::Khz) },
                TokenKind::Number { value: 5.0, suffix: Some(UnitSuffix::Ms) },
                TokenKind::Number { value: 100.0, suffix: Some(UnitSuffix::Us) },
                TokenKind::Number { value: 1.84, suffix: Some(UnitSuffix::S) },
                TokenKind::Number { value: 92.0, suffix: Some(UnitSuffix::Bpm) },
                TokenKind::Minus,
                TokenKind::Number { value: 12.0, suffix: Some(UnitSuffix::Db) },
                TokenKind::Eof,
            ]
        );
    }

    #[test]
    fn unit_suffixes_are_case_sensitive() {
        // SI spelling is the only spelling: `Hz`/`kHz`/`dB` capitalised.
        // The lowercase forms are a lex error, not a frequency.
        for bad in ["40hz", "2khz", "12db", "440HZ", "2KHz"] {
            assert!(
                lex(bad).is_err(),
                "`{bad}` must be rejected — units are case-sensitive"
            );
        }
        // The correct spellings lex clean.
        assert!(lex("40Hz 2kHz 12dB").is_ok());
    }

    #[test]
    fn number_with_exponent() {
        assert_eq!(
            kinds("1e3 1.5e-2 2E10"),
            vec![
                TokenKind::Number { value: 1000.0, suffix: None },
                TokenKind::Number { value: 0.015, suffix: None },
                TokenKind::Number { value: 2e10, suffix: None },
                TokenKind::Eof,
            ]
        );
    }

    #[test]
    fn unknown_unit_errors() {
        let err = lex("440foo").unwrap_err();
        assert!(err.message.contains("unknown unit"), "msg: {}", err.message);
    }

    #[test]
    fn mini_notation_string() {
        let toks = kinds(r#""1 ~ ~ 1""#);
        assert_eq!(toks.len(), 2);
        match &toks[0] {
            TokenKind::Str(s) => assert_eq!(s, "1 ~ ~ 1"),
            other => panic!("expected Str, got {other:?}"),
        }
    }

    #[test]
    fn string_with_escapes() {
        let toks = kinds(r#""a\"b\\c\nd""#);
        match &toks[0] {
            TokenKind::Str(s) => assert_eq!(s, "a\"b\\c\nd"),
            other => panic!("expected Str, got {other:?}"),
        }
    }

    #[test]
    fn unterminated_string_errors() {
        let err = lex(r#""no end"#).unwrap_err();
        assert!(err.message.contains("unterminated"), "msg: {}", err.message);
    }

    #[test]
    fn first_taste_lexes_clean() {
        // A kick with `param.log`.
        let src = "process kick(trig) {\n    freq = param.log(40Hz, 200Hz) 55Hz\n    out = sine(freq) * env\n}";
        let toks = lex(src).unwrap();
        let last_two: Vec<_> = toks.iter().rev().take(2).rev().map(|t| t.kind.clone()).collect();
        assert_eq!(last_two, vec![TokenKind::RBrace, TokenKind::Eof]);
        let kinds: Vec<_> = toks.iter().map(|t| &t.kind).collect();
        let mut iter = kinds.iter();
        assert!(iter.any(|k| matches!(k, TokenKind::Kw(Keyword::Process))));
        assert!(iter.any(|k| matches!(k, TokenKind::Dot)));
        assert!(iter.any(|k| matches!(k, TokenKind::Number { value, suffix: Some(UnitSuffix::Hz) } if *value == 40.0)));
    }

    #[test]
    fn dotted_access() {
        // `param.log` `kick.gain` `fx.dub_delay`
        assert_eq!(
            kinds("param.log kick.gain fx.dub_delay"),
            vec![
                TokenKind::Kw(Keyword::Param),
                TokenKind::Dot,
                TokenKind::Ident("log".to_string()),
                TokenKind::Ident("kick".to_string()),
                TokenKind::Dot,
                TokenKind::Ident("gain".to_string()),
                TokenKind::Ident("fx".to_string()),
                TokenKind::Dot,
                TokenKind::Ident("dub_delay".to_string()),
                TokenKind::Eof,
            ]
        );
    }

    #[test]
    fn spans_are_accurate() {
        let toks = lex("process { out }").unwrap();
        // `process` 0..7, `{` 8..9, `out` 10..13, `}` 14..15, EOF 15..15
        let spans: Vec<_> = toks.iter().map(|t| (t.span.start, t.span.end)).collect();
        assert_eq!(spans, vec![(0, 7), (8, 9), (10, 13), (14, 15), (15, 15)]);
    }
}
