//! Token definitions — the alphabet the `lexer` emits and `parser`
//! consumes.
//!
//! Surface scope:
//! - Reserved keywords (process, feedback, out, param, tempo, and the two
//!   host-owned names sample_rate and channels, kept reserved so a line that
//!   tries to set them is refused by name).
//! - Two arrows: `|>` (pipeline) and `->` (route, and a process's output type).
//! - Comparison ops: `<` `>` `<=` `>=` `==` `!=`
//! - Arithmetic: `+ - * /`
//! - Delay by a number of samples: `@`
//! - Unit suffixes on numbers: Hz, kHz, s, ms, us, dB, bpm
//! - String literals (mini-notation carrier).

use alloc::string::String;
use core::fmt;
use core::ops::Range;

pub type Span = Range<usize>;

#[derive(Debug, Clone, PartialEq)]
pub struct Token {
    pub kind: TokenKind,
    pub span: Span,
    /// True when trivia (whitespace/comments) between the previous token and
    /// this one contained a newline — i.e. this token begins a new source
    /// line. The parser uses it as a lightweight statement-boundary signal
    /// (e.g. so an implicit param default isn't absorbed across a line break).
    pub newline_before: bool,
    /// A `-`, `(` or `[` first on a line of the score or after a `;`, outside
    /// every bracket: it starts a statement, and is not more of the line above.
    pub starts_statement: bool,
}

impl Token {
    /// Construct a token. `lex` fills in `newline_before` and
    /// `starts_statement`.
    pub fn new(kind: TokenKind, span: Span) -> Self {
        Token { kind, span, newline_before: false, starts_statement: false }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum TokenKind {
    Ident(String),
    Number { value: f64, suffix: Option<UnitSuffix> },
    /// `"…"` — used by mini-notation. The body is the unescaped content.
    Str(String),

    Kw(Keyword),

    // Single-char punct
    LBrace,
    RBrace,
    LParen,
    RParen,
    LBracket,
    RBracket,
    Comma,
    Semi,
    Colon,
    Dot,
    Eq,
    Plus,
    Minus,
    Star,
    Slash,
    At,
    Lt,
    Gt,

    // Multi-char
    LtEq,    // <=
    GtEq,    // >=
    EqEq,    // ==
    NotEq,   // !=
    PipeGt,  // |>  pipeline
    RArrow,  // ->  route, and a process's output type

    Eof,
}

impl fmt::Display for TokenKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            TokenKind::Ident(s) => write!(f, "identifier `{s}`"),
            TokenKind::Number { value, suffix: None } => write!(f, "number `{value}`"),
            TokenKind::Number { value, suffix: Some(u) } => {
                write!(f, "number `{value}{}`", u.as_str())
            }
            TokenKind::Str(s) => write!(f, "string `{s}`"),
            TokenKind::Kw(k) => write!(f, "`{}`", k.as_str()),
            TokenKind::Eof => write!(f, "end of file"),
            mark => write!(f, "`{}`", PUNCTUATION.iter().find(|(_, kind)| kind == mark).map_or("", |(s, _)| *s)),
        }
    }
}

/// Every operator and bracket, as it is written. The operators of one precedence
/// stand in the order the docs list them.
pub(crate) const PUNCTUATION: &[(&str, TokenKind)] = &[
    ("|>", TokenKind::PipeGt),
    ("<", TokenKind::Lt),
    (">", TokenKind::Gt),
    ("<=", TokenKind::LtEq),
    (">=", TokenKind::GtEq),
    ("==", TokenKind::EqEq),
    ("!=", TokenKind::NotEq),
    ("+", TokenKind::Plus),
    ("-", TokenKind::Minus),
    ("*", TokenKind::Star),
    ("/", TokenKind::Slash),
    ("->", TokenKind::RArrow),
    ("=", TokenKind::Eq),
    ("@", TokenKind::At),
    ("{", TokenKind::LBrace),
    ("}", TokenKind::RBrace),
    ("(", TokenKind::LParen),
    (")", TokenKind::RParen),
    ("[", TokenKind::LBracket),
    ("]", TokenKind::RBracket),
    (",", TokenKind::Comma),
    (";", TokenKind::Semi),
    (":", TokenKind::Colon),
    (".", TokenKind::Dot),
];

/// Reserved keywords. Anything else is `Ident`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Keyword {
    // Block / declaration
    Process,
    Feedback,
    Out,
    Param,
    // Top-level config. Only `tempo` is set by a patch; the host owns the
    // other two, and the parser refuses a line that sets them.
    Tempo,
    SampleRate,
    Channels,
}

impl Keyword {
    pub fn lookup(s: &str) -> Option<Self> {
        use Keyword::*;
        [Process, Feedback, Out, Param, Tempo, SampleRate, Channels].into_iter().find(|k| k.as_str() == s)
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Process => "process",
            Self::Feedback => "feedback",
            Self::Out => "out",
            Self::Param => "param",
            Self::Tempo => "tempo",
            Self::SampleRate => "sample_rate",
            Self::Channels => "channels",
        }
    }
}

/// Numeric literal unit suffix.
///
/// Suffixes are **case-sensitive** and spelled per SI convention: units
/// named after a person take a capital (`Hz`, `kHz`, `dB`); the rest are
/// lowercase (`s`, `ms`, `us`, `bpm`). `40hz` is a lex error
/// (`unknown unit suffix `hz``), not a frequency.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum UnitSuffix {
    Hz,
    Khz,
    S,
    Ms,
    Us,
    Db,
    Bpm,
}

impl UnitSuffix {
    pub fn lookup(s: &str) -> Option<Self> {
        use UnitSuffix::*;
        [Hz, Khz, S, Ms, Us, Db, Bpm].into_iter().find(|u| u.as_str() == s)
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Hz => "Hz",
            Self::Khz => "kHz",
            Self::S => "s",
            Self::Ms => "ms",
            Self::Us => "us",
            Self::Db => "dB",
            Self::Bpm => "bpm",
        }
    }

    /// Multiplicative factor relative to the SI base unit.
    pub fn scale(self) -> f64 {
        match self {
            Self::Hz | Self::S | Self::Db | Self::Bpm => 1.0,
            Self::Khz => 1_000.0,
            Self::Ms => 0.001,
            Self::Us => 0.000_001,
        }
    }
}
