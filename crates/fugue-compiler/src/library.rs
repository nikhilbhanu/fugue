//! The built-in library: finished instruments and effects, written in fugue
//! and used in one line (`process kick = drums.kick { decay = 160ms }`).
//!
//! An item is a `.fugue` file under `crates/fugue-compiler/library/`, compiled into the
//! binary, so every host has the same ones and none is fetched. It is an
//! ordinary patch: one process named as the file, its `//` first line saying
//! what it is, and a score that plays it alone. [`expand`] writes a use of one,
//! or of a process of the file, out as a process under the user's name, before
//! `plan`; nothing after it knows the library is there (docs/DESIGN.md §20).

use alloc::{collections::BTreeMap, string::{String, ToString}, vec, vec::Vec};
use crate::Diagnostic;
use crate::check::{did_you_mean, literal, literal_ty, si, stands_on_whole};
use crate::lexer::lex;
use crate::parser::parse_tokens;
use crate::plan::{PlannedKind, PlannedParam};
use crate::surface::{Expr, File, ItemUse, KnobValue, ProcessDef, ProcessStmt, Taper, TopItem, UnOp};
use crate::token::TokenKind as K;

macro_rules! sources {
    ($($ns:literal: $($item:literal)*;)*) => {
        &[$($((concat!($ns, ".", $item), include_str!(concat!("../library/", $ns, "/", $item, ".fugue"))),)*)*]
    };
}

/// Each item's name and its file (`tests/library.rs` holds this to the folder).
const SOURCES: &[(&str, &str)] = sources! {
    "synth": "acid_bass" "keys" "pad" "supersaw" "pluck" "analog_poly";
    "drums": "kick" "snare" "clap" "hat";
    "fx": "echo" "tape_echo" "room" "hall" "space" "chorus" "phaser" "shifter" "lush" "compressor";
    "rig": "texas_blues" "chime_echo" "op_amp_distortion" "modern_metal" "fuzz_and_vibe"
        "sustain_lead" "shoegaze" "triplet_haze" "funk_quack" "barberpole"
        "grain_cloud" "one_world" "chord_strings";
    "pedal": "clean_boost" "clean_blend" "mid_drive" "op_amp_dist" "round_fuzz" "wall_fuzz" "vibe" "phase" "chorus"
        "tape_echo" "spring" "shimmer" "bloom" "cloud" "wide";
    "amp": "clean_us" "chime_uk";
    "cab": "open_112" "closed_412";
};

/// The functions that ship as text, which a file calls as it does its own.
pub const FUNCTIONS: &str = include_str!("../library/functions.txt");

/// What [`FUNCTIONS`] defines (`tests/library.rs` holds this to the file).
pub const FUNCTION_NAMES: [&str; 16] = [
    "bit_crush", "ceil", "clamp", "comb_ff", "diodes", "down", "fract", "latch", "lerp", "mod", "rails", "rc_high", "rc_low", "round",
    "sign", "up",
];

/// [`FUNCTIONS`], what else it names under names that nobody can write.
pub(crate) fn functions() -> File {
    let mut tokens = lex(FUNCTIONS).expect("the functions lex (tests/library.rs)");
    for t in &mut tokens {
        if let K::Ident(n) = &mut t.kind && matches!(n.as_str(), "UP" | "DOWN") {
            *n = format!("fugue.{n}");
        }
    }
    parse_tokens(tokens).expect("the functions parse (tests/library.rs)")
}

/// What the first word of an item's name says about it, in reading order.
pub const NAMESPACES: [(&str, &str); 7] = [
    ("synth", "pitched instruments: route notes in"),
    ("drums", "drums: route a rhythm in"),
    ("fx", "effects: route audio in"),
    ("rig", "whole guitar chains, pedals to speaker: route `live` in"),
    ("pedal", "guitar pedals, a few lines each: route a dry guitar or `live` in"),
    ("amp", "short guitar amps, no speaker: route a guitar or a pedal in, a `cab` after"),
    ("cab", "guitar speakers: route an amp in"),
];

/// One finished instrument or effect.
#[derive(Debug, Clone)]
pub struct Item {
    /// `drums.kick`.
    pub name: &'static str,
    /// Its file's first line.
    pub about: &'static str,
    pub source: &'static str,
    /// Its ports, event ports as named and audio ports as `in: audio`.
    pub ports: Vec<String>,
    pub voices: u32,
    pub knobs: Vec<Knob>,
}

/// An item's knob, its numbers as the file writes them (`160ms`).
#[derive(Debug, Clone)]
pub struct Knob {
    pub name: String,
    pub taper: Taper,
    pub lo: String,
    pub hi: String,
    pub default: String,
}

/// Every item, by namespace and then as listed above.
pub fn items() -> Vec<Item> {
    SOURCES
        .iter()
        .map(|&(name, source)| {
            let def = read(source, None).0;
            let ports = def.args.iter().zip(&def.arg_types).map(|(arg, ty)| match ty {
                Some(crate::surface::PortType::Stereo) => format!("{arg}: (audio, audio)"),
                Some(crate::surface::PortType::Audio) => format!("{arg}: audio"),
                _ => arg.clone(),
            });
            Item {
                name,
                about: source.lines().next().unwrap_or_default().trim_start_matches('/').trim(),
                source,
                ports: ports.collect(),
                voices: def.voices,
                knobs: knobs(&def)
                    .map(|k| Knob {
                        name: k.name.into(),
                        taper: k.taper,
                        lo: written(k.lo),
                        hi: written(k.hi),
                        default: written(k.default),
                    })
                    .collect(),
            }
        })
        .collect()
}

/// The source of the item called `name`, else the reason there is none.
pub fn source(name: &str) -> Result<&'static str, String> {
    if let Some((_, source)) = SOURCES.iter().find(|(n, _)| *n == name) {
        return Ok(source);
    }
    // `kick` for `drums.kick`, `fx.kick` for the same, `drums.kik`.
    let last = |n: &str| n.rsplit('.').next().unwrap_or_default().to_string();
    let same: Vec<String> =
        SOURCES.iter().filter(|(n, _)| last(n) == last(name)).map(|(n, _)| format!("`{n}`")).collect();
    let near = if same.is_empty() {
        did_you_mean(name, SOURCES.iter().map(|s| s.0))
    } else {
        Some(same.join(" or "))
    };
    if let Some(near) = near {
        return Err(format!("no `{name}` in the library; did you mean {near}?"));
    }
    let ns = name.split('.').next().unwrap_or_default();
    let of: Vec<String> = SOURCES
        .iter()
        .filter(|(n, _)| n.strip_prefix(ns).is_some_and(|r| r.starts_with('.')))
        .map(|(n, _)| format!("`{n}`"))
        .collect();
    Err(match &of[..] {
        [] => {
            let spaces = NAMESPACES.map(|(ns, _)| format!("`{ns}.…`"));
            format!("no `{name}` in the library: an item is {} (listed in docs/CHEATSHEET.md)", spaces.join(", "))
        }
        _ => format!("no `{name}` in the library; `{ns}` has {}", of.join(", ")),
    })
}

/// An item with this name, or with it as the last word (`kick`).
pub(crate) fn named(name: &str) -> Option<&'static str> {
    SOURCES.iter().map(|s| s.0).find(|n| *n == name || n.rsplit('.').next() == Some(name))
}

/// What to write for an item met where a process or a stage belongs: in the
/// score by its own name, or called in a body.
pub(crate) fn use_line(item: &str) -> String {
    let (name, def) = (item.rsplit('.').next().unwrap_or(item), read(source(item).unwrap_or_default(), None).0);
    let own: Vec<String> = knobs(&def).map(|k| format!("`{}`", k.name)).collect();
    let own = if own.is_empty() { String::new() } else { format!("; its knobs go in braces after the name: {}", own.join(", ")) };
    format!(
        "`{item}` is a library item, not a stage: give it a line of its own, `process {name} = {item}`, and route \
         into that (`{}`){own}",
        play(&def, name)
    )
}

/// What to write for `name = from`, where `from` is a process or an item to make another of.
pub(crate) fn made_from(name: &str, from: &str) -> String {
    format!(
        "`{name} = {from}` makes no process: write `process {name} = {from}`, with any knobs you change in braces \
         (`process {name} = {from} {{ knob = value }}`)"
    )
}

/// The score line that makes `def` sound under the name `name`.
pub(crate) fn play(def: &ProcessDef, name: &str) -> String {
    let has = |port: &str| def.args.iter().any(|a| a == port);
    if has("note") {
        format!("\"c3 ~ e3 g3\" -> {name} -> out")
    } else if has("trig") || has("gate") {
        format!("\"1 ~ ~ ~\" -> {name} -> out")
    } else {
        format!("live -> {name} -> out")
    }
}

struct Decl<'a> {
    name: &'a str,
    taper: Taper,
    lo: &'a Expr,
    hi: &'a Expr,
    default: &'a Expr,
}

fn knobs(def: &ProcessDef) -> impl Iterator<Item = Decl<'_>> {
    def.body.iter().filter_map(|s| match s {
        ProcessStmt::ParamDecl { name, taper, lo, hi, default, .. } => {
            Some(Decl { name, taper: *taper, lo, hi, default })
        }
        _ => None,
    })
}

/// A number as it would be written (`160ms`, `-6dB`).
fn written(e: &Expr) -> String {
    match e {
        Expr::Number { value, suffix, .. } => format!("{value}{}", suffix.map_or("", |s| s.as_str())),
        Expr::Unary { op: UnOp::Neg, expr, .. } => format!("-{}", written(expr)),
        _ => String::new(),
    }
}

/// An item's process, and the names its body reads: its functions and what it binds
/// at the top level. With a use, everything in it is spanned at the item's name on
/// the user's line, so no message can point into a file the user is not looking at,
/// and those names become ones (`rig.H8`) that nobody can write. A word after a `.`
/// is a part of another name (`param.log`), and stays.
fn read(source: &str, at: Option<&ItemUse>) -> (ProcessDef, Vec<TopItem>) {
    let mut tokens = lex(source).expect("a library item lexes (tests/library.rs)");
    let parse = |tokens| parse_tokens(tokens).expect("a library item parses (tests/library.rs)").items;
    if let Some(u) = at {
        let own: Vec<String> = parse(tokens.clone()).iter().filter_map(own_name).collect();
        let mut after_dot = false;
        for t in &mut tokens {
            t.span = u.path_span.clone();
            if let K::Ident(n) = &mut t.kind && !after_dot && own.contains(n) {
                *n = format!("{}.{n}", u.name);
            }
            after_dot = matches!(t.kind, K::Dot);
        }
    }
    let items = parse(tokens);
    let def = items.iter().find_map(|i| match i {
        TopItem::Process(def) => Some(def.clone()),
        _ => None,
    });
    (def.expect("a library item has a process"), items.into_iter().filter(|i| own_name(i).is_some()).collect())
}

/// The name that `item` binds for the lines around it. The other top-level lines are
/// the score an item plays alone, and its tempo, and stay behind.
fn own_name(item: &TopItem) -> Option<String> {
    match item {
        TopItem::Function(f) => Some(f.name.clone()),
        TopItem::Binding { lhs, .. } => lhs.first().filter(|name| *name != "tempo").cloned(),
        _ => None,
    }
}

/// `file` with every `process b = a { … }` written out as a process of its own: the
/// body of `a`, a library item or a process of the file, under the name `b`. What the
/// braces set is put in by `plan` ([`set_knob`]), which knows what the file's names are.
pub(crate) fn expand(file: &File, errors: &mut Vec<Diagnostic>) -> File {
    let mut out: Vec<TopItem> = Vec::with_capacity(file.items.len());
    let mut processes = Processes::new();
    for item in &file.items {
        if let TopItem::Process(ProcessDef { name, .. }) | TopItem::Item(ItemUse { name, .. }) = item {
            processes.entry(name).or_insert(item);
        }
    }
    for item in &file.items {
        let TopItem::Item(u) = item else {
            out.push(item.clone());
            continue;
        };
        let (mut def, own) = match written_out(&processes, u) {
            Ok(made) => made,
            // One name that leads nowhere is one fault, however many copies lead to it.
            Err(e) => {
                if !errors.contains(&e) {
                    errors.push(e);
                }
                continue;
            }
        };
        def.name = u.name.clone();
        def.voices = def.uses.iter().rev().find_map(|u| u.voices).unwrap_or(def.voices);
        def.span = u.span.clone();
        // A second process of this name is an error of its own (`plan`).
        if !out.iter().any(|i| matches!(i, TopItem::Process(p) if p.name == u.name)) {
            out.extend(own);
        }
        out.push(TopItem::Process(def));
    }
    File { items: out }
}

/// The processes of a file, by name: the first of each.
type Processes<'f> = BTreeMap<&'f str, &'f TopItem>;

/// What `u` is made from, through as many copies as there are, and the names that
/// its body brings along.
fn written_out(processes: &Processes, u: &ItemUse) -> Result<(ProcessDef, Vec<TopItem>), Diagnostic> {
    let mut uses = vec![u.clone()];
    let mut last = u;
    // A process of the file goes by one word, and an item by two.
    let of_the_file = |u: &ItemUse| if let [name] = &u.path[..] { processes.get(name.as_str()).copied() } else { None };
    let (mut def, own) = loop {
        match of_the_file(last) {
            Some(TopItem::Item(next)) if uses.len() > crate::limits::NESTING => return Err(no_end(&uses, next)),
            Some(TopItem::Item(next)) => {
                uses.push(next.clone());
                last = next;
            }
            Some(TopItem::Process(original)) => {
                let mut def = original.clone();
                for line in &mut def.body {
                    // A knob turned here is written on this line, and not on the original's.
                    if let ProcessStmt::ParamDecl { span, .. } = line {
                        *span = u.path_span.clone();
                    }
                }
                break (def, Vec::new());
            }
            _ => {
                let path = last.path.join(".");
                let found = source(&path).map_err(|no_item| Diagnostic::new(last.path_span.clone(), no_process(processes, last).unwrap_or(no_item)));
                let (mut def, own) = read(found?, Some(u));
                def.item = Some(path);
                break (def, own);
            }
        }
    };
    uses.reverse();
    def.uses = uses;
    Ok((def, own))
}

/// The copies `uses`, the next of which is `next`, never come to a body.
fn no_end(uses: &[ItemUse], next: &ItemUse) -> Diagnostic {
    let Some(k) = uses.iter().rposition(|u| u.name == next.name) else {
        let message = format!("a copy of a copy, more than {} deep: make it from one nearer the first", crate::limits::NESTING);
        return Diagnostic::new(uses[0].path_span.clone(), message);
    };
    // Told of at the one that stands first, whichever led here.
    let ring = &uses[k..];
    let first = (0..ring.len()).min_by_key(|&i| ring[i].span.start).unwrap_or(0);
    let round: Vec<String> = ring[first..].iter().chain(&ring[..first]).map(|u| format!("`{}` is made from `{}`", u.name, u.path[0])).collect();
    let start = match named(&next.name).filter(|_| ring.len() == 1) {
        Some(item) => format!("the library's is `{item}`"),
        None => "give one of them a body".into(),
    };
    Diagnostic::new(ring[first].path_span.clone(), format!("{}, so there is nothing to start from: {start}", round.join(", ")))
}

/// What to say of `u`, made from one word that is no process of the file and no item's.
fn no_process(processes: &Processes, u: &ItemUse) -> Option<String> {
    let [name] = &u.path[..] else { return None };
    if named(name).is_some() || NAMESPACES.iter().any(|(ns, _)| ns == name) {
        return None;
    }
    Some(match did_you_mean(name, processes.keys().copied().filter(|n| *n != u.name)) {
        Some(near) => format!("no process `{name}` in this file; did you mean {near}?"),
        None => format!("no process `{name}` in this file, and an item of the library is two words, `drums.kick` (listed in docs/CHEATSHEET.md)"),
    })
}

/// Put `value`, what `k` in the braces of `u` comes to, in place of a knob's default.
/// `params` are the knobs of what `u` is made from.
pub(crate) fn set_knob(params: &mut [PlannedParam], u: &ItemUse, k: &KnobValue, value: Option<Expr>) -> Result<(), Diagnostic> {
    let (knob, item) = (&k.name, u.path.join("."));
    let Some(place) = params.iter().position(|p| p.local_name == *knob) else {
        let names = || params.iter().map(|p| p.local_name.as_str());
        return Err(Diagnostic::new(
            k.span.clone(),
            match did_you_mean(knob, names()) {
                Some(hint) => format!("`{item}` has no knob `{knob}`; did you mean {hint}?"),
                None => {
                    let all: Vec<String> = names().map(|n| format!("`{n}`")).collect();
                    let all = if all.is_empty() { "it has none".into() } else { format!("its knobs: {}", all.join(", ")) };
                    format!("`{item}` has no knob `{knob}` ({all})")
                }
            },
        ));
    };
    let PlannedKind::Decl { taper, lo, hi, default, .. } = &mut params[place].kind else { return Ok(()) };
    let at = k.value.span();
    let Some((value, (number, unit))) = value.and_then(|v| literal(&v).map(|n| (v, n))) else {
        return Err(Diagnostic::new(at, format!(
            "a knob in the braces is set to one number (`{knob} = {}`); a pattern or a signal is routed \
             into it (`… -> {}.{knob}`)",
            written(default),
            u.name
        )));
    };
    // A range that is no number is the fault of the line it stands on.
    if let (Some((low, low_unit)), Some((high, high_unit))) = (literal(lo), literal(hi)) {
        let runs = format!("`{knob}` of `{item}` runs from {} to {}", written(lo), written(hi));
        if literal_ty(unit) != literal_ty(low_unit) {
            let how = if low_unit.is_some() { "with its unit" } else { "as a plain number" };
            return Err(Diagnostic::new(at, format!("{runs}: write it {how} (`{knob} = {}`)", written(default))));
        }
        if !(si(low, low_unit)..=si(high, high_unit)).contains(&si(number, unit)) {
            return Err(Diagnostic::new(at, format!("{runs}, and {} is outside that", written(&value))));
        }
        if *taper == Taper::Step && number % 1.0 != 0.0 {
            return Err(Diagnostic::new(at, format!("{}: write one (`{knob} = {}`)", stands_on_whole(knob), written(default))));
        }
    }
    *default = value;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_word_after_a_dot_is_not_an_items_own_name() {
        let source = "// it\nlog(x) = x * 0.5\nprocess p(in: audio) { cut = param.log(40Hz, 8kHz) 800Hz\n out = log(in) |> lpf(cut, 0.7) }\nlive -> p -> out";
        let at = ItemUse {
            name: "mine".into(),
            path: ["fx", "p"].map(String::from).to_vec(),
            path_span: 0..4,
            voices: None,
            knobs: Vec::new(),
            span: 0..4,
        };
        let (def, own) = read(source, Some(&at));
        assert_eq!(knobs(&def).map(|k| k.name).collect::<Vec<_>>(), ["cut"]);
        assert_eq!(own.iter().filter_map(own_name).collect::<Vec<_>>(), ["mine.log"]);
    }
}
