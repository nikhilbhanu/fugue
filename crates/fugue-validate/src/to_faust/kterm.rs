//! Tree-shaped scratch IR for Faust emission.
//!
//! `fugue_module::Patch` is the canonical IR — graph form, content-addressed,
//! schema-versioned, the artifact backends consume. Faust source, by
//! contrast, is naturally tree-shaped (`f : g : h`), so `to_faust_from_patch`
//! reconstructs this tree from the graph (see `graph_to_kernel_term`) and
//! then walks it once to emit `.dsp` text.
//!
//! Recursion (`Op::Rec`) and feedback wires (`FbWire`, `FwdWire`) appear
//! explicitly here because the reconstruction inverts the graph's `Op::Mem`
//! lowering: a `Mem` node's body root re-folds into a `Rec(fwd, fb)` shape.
//! Internal to `fugue_validate::to_faust`; not a public surface.

#[derive(Debug, Clone, PartialEq)]
pub struct KernelTerm {
    pub op: Op,
    pub args: Vec<KernelTerm>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Op {
    /// Audio-sample literal in SI units.
    Const(f64),
    /// Read a (smoothed-or-raw) param by name.
    Param(String),
    /// Read process input by index.
    Input(u32),
    /// A built-in primitive operation. Args correspond to the primitive's
    /// kernel arity.
    Prim(Prim),
    /// A stdlib stage call. Args are arg-subtrees in declaration order, with
    /// the first arg being the pipeline-threaded one (when applicable).
    Stage(String),
    /// Fixed N-sample feedforward delay (`@N(input)`). One arg.
    Delay { samples: u64 },
    /// Feedback. Two args: `[fwd, fb]`. The surface `feedback name = body` form
    /// lowers to `[body, FwdWire]` — `fwd` may contain [`Op::FbWire`]
    /// leaves; `fb` may contain [`Op::FwdWire`] leaves.
    Rec,
    /// Feedback wire reference. Only valid as a leaf inside an enclosing
    /// `Op::Rec`'s `fwd` subtree. Reads the prior-step output of `fb`.
    FbWire,
    /// Forward-output wire reference. Only valid as a leaf inside an
    /// enclosing `Op::Rec`'s `fb` subtree. Reads `fwd`'s current-sample
    /// output.
    FwdWire,
    /// Parallel composition (surface `,`). Variadic.
    Par,
    /// Outer-step sample counter source — mirrors `fugue_module::Op::SampleClock`.
    /// Outputs `(outer_step + offset) as f32`. Feeds the `time`
    /// port of the LFO stages.
    /// fugue_validate::to_faust emits these as `ba.time` regardless of offset (Faust's
    /// `~` handles `+offset` via buffer fusion).
    SampleClock { offset: i32 },
}

#[derive(Debug, Clone, PartialEq)]
pub enum Prim {
    BinAdd,
    BinSub,
    BinMul,
    BinDiv,
    Gain(f64),
    Sin,
    Cos,
    Tan,
    Ln,
    Sqrt,
    Abs,
    Floor,
    Pow,
    Gt,
    Min,
    Max,
}

impl KernelTerm {
    pub fn const_(v: f64) -> Self {
        Self {
            op: Op::Const(v),
            args: vec![],
        }
    }
    pub fn param(name: impl Into<String>) -> Self {
        Self {
            op: Op::Param(name.into()),
            args: vec![],
        }
    }
    pub fn prim(p: Prim, args: Vec<KernelTerm>) -> Self {
        Self {
            op: Op::Prim(p),
            args,
        }
    }
    pub fn stage(name: impl Into<String>, args: Vec<KernelTerm>) -> Self {
        Self {
            op: Op::Stage(name.into()),
            args,
        }
    }
    pub fn delay(samples: u64, input: KernelTerm) -> Self {
        Self {
            op: Op::Delay { samples },
            args: vec![input],
        }
    }
    pub fn rec(fwd: KernelTerm, fb: KernelTerm) -> Self {
        Self {
            op: Op::Rec,
            args: vec![fwd, fb],
        }
    }
    pub fn fb_wire() -> Self {
        Self {
            op: Op::FbWire,
            args: vec![],
        }
    }
    pub fn fwd_wire() -> Self {
        Self {
            op: Op::FwdWire,
            args: vec![],
        }
    }
    pub fn par(items: Vec<KernelTerm>) -> Self {
        Self {
            op: Op::Par,
            args: items,
        }
    }
    pub fn sample_clock(offset: i32) -> Self {
        Self {
            op: Op::SampleClock { offset },
            args: vec![],
        }
    }
}
