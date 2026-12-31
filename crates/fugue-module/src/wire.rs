//! `Module` to bytes and back, so a patch compiled on one machine plays on
//! another that has the engine and no compiler (docs/DESIGN.md §23).
//!
//! A magic number, [`FORMAT`], then the module's fields in the order they are
//! listed here, with nothing between them: integers as LEB128 (signed ones
//! zigzag), floats as their bits, a count before a list or a string, and a tag
//! before a variant. A field or a variant that is missing from the lists does
//! not compile. Changing a list, or what a field or a stage's ports mean, takes
//! a new [`FORMAT`]: a patch that would play and sound different is refused.

use alloc::{boxed::Box, string::String, sync::Arc, vec::Vec};

use crate::module::*;
use crate::{ContentHash, Edge, Graph, Node, NodeId, Op, ParamKind, ParamManifest, ParamSpec, Patch, SourceLoc, Taper};

/// The version written, and the one that is read.
pub const FORMAT: u8 = 10;

/// The first byte is in no UTF-8 text, so no source file starts like this.
const MAGIC: &[u8] = b"\xFFfugue";

/// How deep lists and patterns nest: what the compiler allows a pattern
/// (`fugue_compiler::limits::PATTERN_NESTING`), and the list the patterns
/// are in. The reader calls itself for each level.
const DEPTH: usize = 264;

/// Why bytes are not a module.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WireError {
    NotAModule,
    /// Written by another version of fugue, in this format.
    Format(u8),
    /// Cut short or changed; the byte that made no sense.
    Damaged(usize),
    /// There is no memory to read it into.
    Memory,
}

impl core::fmt::Display for WireError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            WireError::NotAModule => f.write_str("this is not a compiled patch"),
            WireError::Format(n) => {
                write!(f, "this patch was compiled to format {n} and this fugue reads {FORMAT}: compile it again from its source")
            }
            WireError::Damaged(at) => write!(f, "this compiled patch is damaged at byte {at}"),
            WireError::Memory => f.write_str("there is no memory to read this compiled patch into"),
        }
    }
}

impl core::error::Error for WireError {}

impl Module {
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = [MAGIC, &[FORMAT]].concat();
        self.put(&mut out);
        out
    }

    /// Whether `bytes` start as [`Self::to_bytes`]' do.
    pub fn is_compiled(bytes: &[u8]) -> bool {
        bytes.starts_with(MAGIC)
    }

    /// Read what [`Self::to_bytes`] wrote. The module is as whole as its bytes,
    /// not yet as sound: the engine runs the verifier on it, as on any other.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, WireError> {
        let rest = bytes.strip_prefix(MAGIC).ok_or(WireError::NotAModule)?;
        let (&format, rest) = rest.split_first().ok_or(WireError::Damaged(bytes.len()))?;
        if format != FORMAT {
            return Err(WireError::Format(format));
        }
        let mut from = Reader::new(rest);
        let module = Module::take(&mut from).filter(|_| from.rest.is_empty());
        module.ok_or(if from.full { WireError::Memory } else { WireError::Damaged(bytes.len() - from.rest.len()) })
    }
}

pub struct Reader<'a> {
    rest: &'a [u8],
    depth: usize,
    /// Whether the memory ran out.
    full: bool,
}

impl<'a> Reader<'a> {
    pub fn new(rest: &'a [u8]) -> Self {
        Reader { rest, depth: 0, full: false }
    }

    fn bytes(&mut self, n: usize) -> Option<&'a [u8]> {
        let (head, rest) = self.rest.split_at_checked(n)?;
        self.rest = rest;
        Some(head)
    }

    /// An empty list with room for `n`.
    fn list<T>(&mut self, n: usize) -> Option<Vec<T>> {
        let mut list = Vec::new();
        self.full = list.try_reserve_exact(n).is_err();
        (!self.full).then_some(list)
    }

    fn inside<T>(&mut self, read: impl FnOnce(&mut Self) -> Option<T>) -> Option<T> {
        self.depth += 1;
        let value = if self.depth > DEPTH { None } else { read(self) };
        self.depth -= 1;
        value
    }
}

/// What can be written and read back. The engine writes its own notes on a module this
/// way too (`fugue_eval::arrangement::prepare`).
pub trait Wire: Sized {
    fn put(&self, out: &mut Vec<u8>);
    fn take(from: &mut Reader) -> Option<Self>;
}

impl Wire for u64 {
    fn put(&self, out: &mut Vec<u8>) {
        let mut v = *self;
        while v > 127 {
            out.push(v as u8 | 128);
            v >>= 7;
        }
        out.push(v as u8);
    }
    fn take(from: &mut Reader) -> Option<Self> {
        let mut v = 0;
        for shift in (0..64).step_by(7) {
            let byte = u64::from(*from.bytes(1)?.first()?);
            v |= (byte & 127) << shift;
            if byte < 128 {
                return Some(v);
            }
        }
        None
    }
}

impl Wire for i64 {
    fn put(&self, out: &mut Vec<u8>) {
        ((self << 1) ^ (self >> 63)).cast_unsigned().put(out);
    }
    fn take(from: &mut Reader) -> Option<Self> {
        let v = u64::take(from)?;
        Some((v >> 1).cast_signed() ^ -(v & 1).cast_signed())
    }
}

/// The narrower integers go as the wide ones, floats and hashes as they are.
macro_rules! plain {
    ($($t:ident as $wide:ident),*; $($raw:ty: $n:literal, $to:ident, $of:ident;)*) => {
        $(impl Wire for $t {
            fn put(&self, out: &mut Vec<u8>) { (*self as $wide).put(out) }
            fn take(from: &mut Reader) -> Option<Self> { $wide::take(from)?.try_into().ok() }
        })*
        $(impl Wire for $raw {
            fn put(&self, out: &mut Vec<u8>) { out.extend_from_slice(&self.$to()) }
            fn take(from: &mut Reader) -> Option<Self> { Some(Self::$of(from.bytes($n)?.try_into().ok()?)) }
        })*
    };
}
plain! { u32 as u64, usize as u64, i32 as i64; f32: 4, to_le_bytes, from_le_bytes; f64: 8, to_le_bytes, from_le_bytes; }

impl Wire for bool {
    fn put(&self, out: &mut Vec<u8>) { out.push((*self).into()) }
    fn take(from: &mut Reader) -> Option<Self> {
        match from.bytes(1)? {
            [0] => Some(false),
            [1] => Some(true),
            _ => None,
        }
    }
}

impl Wire for ContentHash {
    fn put(&self, out: &mut Vec<u8>) { out.extend_from_slice(&self.0) }
    fn take(from: &mut Reader) -> Option<Self> { Some(Self(from.bytes(8)?.try_into().ok()?)) }
}

impl Wire for String {
    fn put(&self, out: &mut Vec<u8>) {
        (self.len() as u64).put(out);
        out.extend_from_slice(self.as_bytes());
    }
    fn take(from: &mut Reader) -> Option<Self> {
        let len = u64::take(from)?.try_into().ok()?;
        let text = from.bytes(len)?;
        let mut own = from.list(len)?;
        own.extend_from_slice(text);
        String::from_utf8(own).ok()
    }
}

impl<T: Wire> Wire for Vec<T> {
    fn put(&self, out: &mut Vec<u8>) {
        (self.len() as u64).put(out);
        self.iter().for_each(|v| v.put(out));
    }
    fn take(from: &mut Reader) -> Option<Self> {
        let len = u64::take(from)?;
        // Room for what was counted (an edge is 12 bytes from 3), unless the
        // count lies: then for four times the bytes that are left, at most.
        let mut list = from.list(len.min(4 * from.rest.len() as u64 / size_of::<T>() as u64) as usize)?;
        from.inside(|from| {
            for _ in 0..len {
                let item = T::take(from)?;
                if list.try_reserve(1).is_err() {
                    from.full = true;
                    return None;
                }
                list.push(item);
            }
            Some(list)
        })
    }
}

impl<T: Wire> Wire for Box<T> {
    fn put(&self, out: &mut Vec<u8>) { (**self).put(out) }
    fn take(from: &mut Reader) -> Option<Self> {
        let item = from.inside(T::take)?;
        // `Box::new` cannot be refused, so ask first for what it takes.
        core::hint::black_box(from.list::<T>(1)?);
        Some(Box::new(item))
    }
}

impl<T: Wire> Wire for Arc<T> {
    fn put(&self, out: &mut Vec<u8>) { (**self).put(out) }
    fn take(from: &mut Reader) -> Option<Self> {
        let item = from.inside(T::take)?;
        // As for a `Box`, with the two counts an `Arc` keeps beside what it holds.
        core::hint::black_box(from.list::<(usize, usize, T)>(1)?);
        Some(Arc::new(item))
    }
}

impl<T: Wire> Wire for Option<T> {
    fn put(&self, out: &mut Vec<u8>) {
        self.is_some().put(out);
        self.iter().for_each(|v| v.put(out));
    }
    fn take(from: &mut Reader) -> Option<Self> {
        if bool::take(from)? { T::take(from).map(Some) } else { Some(None) }
    }
}

impl<A: Wire, B: Wire> Wire for (A, B) {
    fn put(&self, out: &mut Vec<u8>) {
        self.0.put(out);
        self.1.put(out);
    }
    fn take(from: &mut Reader) -> Option<Self> { Some((A::take(from)?, B::take(from)?)) }
}

macro_rules! wire {
    ([$($id:ident)*] $(struct $s:ident { $($f:ident),* })* $(enum $e:ident { $($tag:literal $v:ident { $($g:ident),* })* })*) => {
        $(impl Wire for $id {
            fn put(&self, out: &mut Vec<u8>) { self.0.put(out) }
            fn take(from: &mut Reader) -> Option<Self> { Wire::take(from).map(Self) }
        })*
        $(impl Wire for $s {
            fn put(&self, out: &mut Vec<u8>) {
                let Self { $($f),* } = self;
                $($f.put(out);)*
            }
            fn take(from: &mut Reader) -> Option<Self> { Some(Self { $($f: Wire::take(from)?),* }) }
        })*
        $(impl Wire for $e {
            fn put(&self, out: &mut Vec<u8>) {
                match self { $(Self::$v { $($g),* } => { out.push($tag); $($g.put(out);)* })* }
            }
            fn take(from: &mut Reader) -> Option<Self> {
                Some(match from.bytes(1)?.first()? { $($tag => Self::$v { $($g: Wire::take(from)?),* },)* _ => return None })
            }
        })*
    };
}

wire! {
    [NodeId LocalSymbolId PatternId SignalId ItemRef PatternRef SignalRef]

    struct Module { exports, signal, patterns, schedule, transport }
    struct Exports { processes }
    struct ExportedProcess { local, name, patch_node_root, voices, inputs, knobs, unheard, item, span }
    struct ExportedKnob { param, span }
    struct Patch { name, graph, params }
    struct Graph { nodes, edges, inputs, outputs }
    struct Node { id, identity, op, source }
    struct Edge { from, to, port }
    struct SourceLoc { start, end }
    struct ParamManifest { params }
    struct ParamSpec { name, kind, default, range, smooth_seconds, taper }
    struct PatternDef { id, name, expr }
    struct Cycle { num, den }
    struct Schedule { bindings, signals }
    struct SignalDef { id, patch }
    struct ScheduleBinding { identity, node, span }
    struct BindingIdentity { target }
    struct Carry { gain, mask, pan }
    struct ItemId { local }
    struct Transport { bpm, beats_per_cycle }

    enum Op {
        0 Const { value } 1 Param { name } 2 Input { idx } 3 Mem { init } 4 Delay { samples } 5 Stage { name }
        6 SampleClock { offset } 7 Bar { seconds } 8 Add {} 9 Sub {} 10 Mul {} 11 Div {} 12 Gain { factor }
        13 Sin {} 14 Cos {} 15 Tan {} 16 Ln {} 17 Sqrt {} 18 Abs {} 19 Floor {} 20 Pow {} 21 Gt {} 22 Min {} 23 Max {}
        24 Pick { items, table }
    }
    enum ParamKind { 0 Real {} 1 Bool {} 2 Quantity { unit } }
    enum Taper { 0 Linear {} 1 Log {} 2 Step {} }
    enum PatternAtom { 0 Real { value } 1 Int { value } }
    enum PatternExpr {
        0 Pure { atom } 1 Cat { children } 2 Stack { children } 3 Fast { factor, child } 4 Slow { factor, child }
        5 Shift { amount, child } 6 Every { period, transform, child } 7 Rev { child } 8 Degrade { prob, child }
        9 Mini { source, offset, places } 10 Lift2 { op, lhs, rhs } 11 ScaleDeg { tonic_midi, steps, child }
        12 Voicing { child } 13 ChordTone { index, child } 14 SwingBy { x, n, child } 15 Chunk { n, transform, child }
        16 Legato { factor, child }
    }
    enum LiftOp { 0 Mul {} }
    enum ScheduleNode { 0 Route { source, target } }
    enum RouteSource { 0 Pattern { pattern } 1 Process { process, name, carry } 2 Signal { signal } 3 Live { carry } }
    enum RouteTarget {
        0 Voice { process, name } 1 Param { process, name, param } 2 Input { process, name, port, port_idx } 3 Out {}
    }
}
