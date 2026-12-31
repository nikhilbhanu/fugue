//! Identity-diff planner for zero-dropout patch hot-swap.
//!
//! The "edit `.fugue` → hear change → no audio dropout" loop runs on top of
//! this module. The core responsibility:
//!
//! [`SwapPlan::diff`] — compare two [`Graph`]s by `Node::identity` (stable
//! across recompiles; see [`fugue_module::Node::identity`]) and produce
//! `(matched, added, removed)` lists. The audio thread iterates `matched` to
//! `mem::swap` per-node state across engines — swap, never `mem::replace`,
//! which would drop the destination's old state on the audio thread. New
//! nodes get default state from the fresh `Engine::build`; removed nodes
//! drop their state when the old engine is dropped.
//!
//! The planner is non-RT — it allocates Vecs. `fugue-play` runs it on the file-watcher
//! thread and ships the result to the audio thread with the engine; the browser's worklet
//! runs it between two blocks (docs/DESIGN.md "Hot-swap DSP state migration", In the browser).

use alloc::vec::Vec;
use fugue_module::{ContentHash, EdgesBy, Graph, NodeId, Op};
use crate::{Engine, ParamSlot, StageState};
use fugue_stdlib::registry::{self, PortKind};

// ── SwapPlan ────────────────────────────────────────────────────────────

/// Result of diffing two patches by `Node::identity`.
///
/// Each `matched` entry holds `(old_id, new_id)` — both indices are
/// valid in their respective engines and refer to nodes with the same
/// identity (a hash of `name_path + op_kind_tag`) whose built state has the
/// same shape: the same op, stage, delay length and constant seed (see
/// `same_state`). A same-identity pair that fails that check is listed as
/// removed + added, so its state restarts.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SwapPlan {
    /// Nodes whose identity exists in both patches. Listed as
    /// `(old_node_id, new_node_id)`; the audio thread moves state from
    /// old to new at each pair.
    pub matched: Vec<(NodeId, NodeId)>,
    /// Nodes of `new` that take no state: their identity is absent from
    /// `old`, or present with a different state. The new engine built
    /// default state for these — no migration work.
    pub added: Vec<NodeId>,
    /// Nodes of `old` whose state is not carried (the mirror of `added`).
    /// It drops with the old engine after the swap commits.
    pub removed: Vec<NodeId>,
}

impl SwapPlan {
    /// Diff two patches' graphs, each with its [`by_identity`], and produce the
    /// migration plan, in the order of the identities. Pure function. It allocates, and
    /// takes time by the number of nodes: the browser runs it on the audio thread,
    /// between blocks.
    pub fn diff((old, olds): &Sorted, (new, news): &Sorted) -> Option<Self> {
        let twice = |ids: &[(ContentHash, NodeId)]| ids.windows(2).any(|w| matches!(w, [a, b] if a.0 == b.0));
        if twice(olds) || twice(news) {
            return None;
        }
        let (fed, feeds) = (old.edges_by(|e| e.to), new.edges_by(|e| e.to));
        let mut plan = SwapPlan::default();
        let mut news = news.iter().peekable();
        for &(identity, o) in olds {
            plan.added.extend(core::iter::from_fn(|| news.next_if(|n| n.0 < identity)).map(|n| n.1));
            match news.next_if(|n| n.0 == identity) {
                Some(&(_, n)) if same_state((old, &fed, o), (new, &feeds, n)) => plan.matched.push((o, n)),
                // Same identity but a different state, or none: the old node goes
                // and the new one, if there is one, starts fresh.
                other => {
                    plan.removed.push(o);
                    plan.added.extend(other.map(|n| n.1));
                }
            }
        }
        plan.added.extend(news.map(|n| n.1));
        Some(plan)
    }

    /// True if every node of both graphs is matched, so nothing starts fresh.
    /// The edges and the constants may still differ. `plan_migration` asks it of
    /// each pair of graphs, to choose between a cut (all true) and a crossfade.
    /// A port that changes width is a cut either way.
    pub fn is_structurally_identical(&self) -> bool {
        self.added.is_empty() && self.removed.is_empty()
    }
}

/// Can node `o` of `old` hand its state to node `n` of `new`? Identity says
/// they sit at the same place in the source; this checks that what the engine
/// built there holds the same kind of state, fixed the same way: the same op,
/// the same stage, the same delay length, and the same constant seed. The seed
/// is the source's, so an edited `noise(42)` → `noise(7)` must start seed 7's
/// stream rather than carry on with 42's.
fn same_state((old, fed, o): (&Graph, &EdgesBy, NodeId), (new, feeds, n): (&Graph, &EdgesBy, NodeId)) -> bool {
    let (Some(a), Some(b)) = (old.node(o), new.node(n)) else {
        return false;
    };
    match (&a.op, &b.op) {
        (Op::Delay { samples: x }, Op::Delay { samples: y }) => x == y,
        (Op::Stage { name: x }, Op::Stage { name: y }) => {
            x == y && seeds(old, fed, o, x) == seeds(new, feeds, n, y)
        }
        (x, y) => core::mem::discriminant(x) == core::mem::discriminant(y),
    }
}

/// The constants feeding a stage's build-time seed ports, in port order, as
/// the engine reads them (`Engine::build`'s `ConstSeedU32` resolution).
fn seeds(graph: &Graph, fed: &EdgesBy, id: NodeId, stage: &str) -> Vec<Option<u32>> {
    let Some(meta) = registry::lookup(stage) else {
        return Vec::new();
    };
    meta.ports
        .iter()
        .enumerate()
        .filter(|(_, k)| matches!(k, PortKind::ConstSeedU32))
        .map(|(port, _)| {
            let e = fed.of(id).iter().find(|e| e.port == port as u32)?;
            match graph.node(e.from).map(|nd| &nd.op) {
                Some(Op::Const { value }) => Some(*value as u32),
                _ => None,
            }
        })
        .collect()
}

/// A graph with its [`by_identity`].
pub(crate) type Sorted = (Graph, Vec<(ContentHash, NodeId)>);

/// The nodes in the order of their identities. The build makes it, so that a swap,
/// which the browser plans on the audio thread, has nothing to sort.
pub(crate) fn by_identity(graph: &Graph) -> Vec<(ContentHash, NodeId)> {
    let mut ids: Vec<_> = graph.nodes.iter().map(|n| (n.identity, n.id)).collect();
    ids.sort_unstable();
    ids
}

// ── State migration ─────────────────────────────────────────────────────
//
// RT-safe per-node state move via `mem::swap`, driven on the audio thread by
// `ArrangementEngine::apply_migration` at swap commit.

impl Engine {
    /// Start param `idx` where `from`'s param `from_idx` stands. For a hot
    /// swap, on a param whose route writes its target on the next frame:
    /// without this its smoother glides up from the declared default.
    pub(crate) fn carry_param(&mut self, idx: usize, from: &Engine, from_idx: usize) {
        if from_idx < from.params.len()
            && let Some(ParamSlot::Smoothed { sp, .. }) = self.params.get_mut(idx)
        {
            // Within the new range: a loop runs as far at a time as that allows.
            let (lo, hi) = self.param_specs.get(idx).and_then(|s| s.range).unwrap_or((f64::MIN, f64::MAX));
            sp.snap(from.param_value(from_idx).max(lo as f32).min(hi as f32));
        }
    }

    /// Put param `idx` at the value `from`'s param `from_idx` was last set to,
    /// at once: a carried knob does not glide. A value the new range leaves
    /// out is dropped.
    pub(crate) fn hold_param(&mut self, idx: usize, from: &Engine, from_idx: usize) {
        let held = from.params.get(from_idx).map(ParamSlot::target);
        let Some(value) = held.and_then(|v| self.admitted(idx, v)) else { return };
        match self.params.get_mut(idx) {
            Some(ParamSlot::Smoothed { sp, left, .. }) => {
                sp.snap(value);
                *left = 0;
            }
            Some(slot) => slot.set(value),
            None => {}
        }
    }

    /// Go on with param `idx` where `from`'s param `from_idx` is, on the way to somewhere
    /// else too.
    pub(crate) fn take_param(&mut self, idx: usize, from: &mut Engine, from_idx: usize) {
        if let (Some(to), Some(from)) = (self.params.get_mut(idx), from.params.get_mut(from_idx)) {
            core::mem::swap(to, from);
        }
    }

    /// Swap per-node state between `self.nodes[from_id]` and
    /// `into.nodes[to_id]`. Used to migrate matched-by-identity nodes
    /// across an `Engine` swap. After the call, the
    /// destination holds what the source previously held — including
    /// any `Box<dyn Stage>`, `Vec` delay buffer, or `Mem` cell, by
    /// value transfer (no heap alloc, no clone, **no drop**).
    /// The source now holds what the destination previously held
    /// (typically the default state from a fresh `Engine::build`).
    ///
    /// A stage's buffer that the edit made longer goes over with its sound. One
    /// it made shorter stays as it was: `bar` glides to a shorter bar from the
    /// old one, and a delay on it reaches back that far until it lands.
    ///
    /// Silently no-ops on out-of-bounds `NodeId`s and on a pair whose states
    /// differ in kind or shape (an `@N` of another length, another stage):
    /// the audio thread must not `panic!` (rtsan would trip on unwind), and
    /// a stale `SwapPlan` is a recoverable miscalibration, not an emergency.
    /// Moving such a state would leave a node unable to step.
    ///
    /// # RT-safety
    ///
    /// Implementation uses `mem::swap`, **not** `mem::replace + assign`.
    /// The former is a pure byte-swap; the latter would drop the
    /// destination's previous state right here, which calls `free` for
    /// any `Box<dyn Stage>` — which rtsan catches.
    /// The destination's previous state ends up in the source slot,
    /// where it's released when the source engine is dropped: on the
    /// watcher thread in `fugue-play`, in parts between blocks in the browser.
    ///
    /// # API contract
    ///
    /// The source `Engine` should still be defer-dropped after a swap
    /// (it now holds default-state, but its parameters and topology may
    /// have diverged from anything currently active). `fugue-play`
    /// already drops the source off-thread; callers outside the swap
    /// path should do the same to avoid stepping an engine with
    /// inconsistent state.
    pub fn move_node_state(&mut self, from_id: NodeId, into: &mut Engine, to_id: NodeId) {
        let Some(from_idx) = self.nodes.get_mut(from_id.idx()) else {
            return;
        };
        let Some(to_idx) = into.nodes.get_mut(to_id.idx()) else {
            return;
        };
        let same_shape = match (&from_idx.state, &to_idx.state) {
            (StageState::None, StageState::None) | (StageState::Mem { .. }, StageState::Mem { .. })
            | (StageState::Bar { .. }, StageState::Bar { .. }) => true,
            (StageState::Delay { ring: a }, StageState::Delay { ring: b }) => a.reach() == b.reach(),
            (StageState::Boxed { meta: a, .. }, StageState::Boxed { meta: b, .. }) => core::ptr::eq(*a, *b),
            _ => false,
        };
        if !same_shape {
            return;
        }
        // A swap, never an assignment, which would drop (RT-safety, above).
        core::mem::swap(&mut from_idx.state, &mut to_idx.state);
        if let (StageState::Boxed { inner: fresh, .. }, StageState::Boxed { inner: kept, .. }) = (&mut from_idx.state, &mut to_idx.state) {
            for (kept, fresh) in kept.rings().iter_mut().zip(fresh.rings()) {
                kept.grow_into(fresh);
            }
        }
    }

    /// Carry the sample clock across a hot swap, for the LFO stages
    /// (`tremolo`, `vibrato`, `chorus`, `flanger`, `phaser`, `delay_mod`) that
    /// the edit adds: each takes its first phase from the clock. One that
    /// was there keeps its phase in its state ([`move_node_state`](Self::move_node_state)).
    pub fn carry_sample_clock(&mut self, from: &Engine) {
        self.sample_n = from.sample_n;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fugue_module::{Node, SourceLoc};

    fn diff(old: &Graph, new: &Graph) -> Option<SwapPlan> {
        SwapPlan::diff(&(old.clone(), by_identity(old)), &(new.clone(), by_identity(new)))
    }

    /// Build a tiny patch with the given (identity-name, op-kind) nodes.
    /// Identities are derived from the name_path + Op::kind_tag, so two
    /// patches that pass the same name strings get matching identities.
    fn patch_with_nodes(specs: &[(&str, Op)]) -> Graph {
        let nodes: Vec<Node> = specs
            .iter()
            .enumerate()
            .map(|(i, (name, op))| {
                let identity = Node::compute_identity(name, op);
                Node {
                    id: NodeId(i as u32),
                    identity,
                    op: op.clone(),
                    source: SourceLoc::new(0, 0),
                }
            })
            .collect();
        Graph { nodes, ..Graph::default() }
    }

    #[test]
    fn identical_patches_all_matched() {
        let a = patch_with_nodes(&[("x", Op::Add), ("y", Op::Mul)]);
        let b = patch_with_nodes(&[("x", Op::Add), ("y", Op::Mul)]);
        let plan = diff(&a, &b).unwrap();
        assert_eq!(plan.matched.len(), 2);
        assert!(plan.added.is_empty());
        assert!(plan.removed.is_empty());
        assert!(plan.is_structurally_identical());
    }

    #[test]
    fn disjoint_patches_all_added_or_removed() {
        let a = patch_with_nodes(&[("x", Op::Add)]);
        let b = patch_with_nodes(&[("y", Op::Mul)]);
        let plan = diff(&a, &b).unwrap();
        assert!(plan.matched.is_empty());
        assert_eq!(plan.added.len(), 1);
        assert_eq!(plan.removed.len(), 1);
        assert!(!plan.is_structurally_identical());
    }

    #[test]
    fn partial_overlap_distinguishes() {
        // Old: [x:Add, y:Mul, z:Sub]. New: [x:Add, w:Abs, y:Mul].
        // Matched: x, y. Added: w. Removed: z.
        let a = patch_with_nodes(&[("x", Op::Add), ("y", Op::Mul), ("z", Op::Sub)]);
        let b = patch_with_nodes(&[("x", Op::Add), ("w", Op::Abs), ("y", Op::Mul)]);
        let plan = diff(&a, &b).unwrap();
        assert_eq!(plan.matched.len(), 2);
        assert_eq!(plan.added.len(), 1);
        assert_eq!(plan.removed.len(), 1);
        // Matched pair semantics: (old_id, new_id) — and "x" is id 0 in
        // both because it sits at index 0 in both patches, while "y"
        // is id 1 in old (index 1) but id 2 in new (index 2).
        assert!(plan.matched.contains(&(NodeId(0), NodeId(0))));
        assert!(plan.matched.contains(&(NodeId(1), NodeId(2))));
    }

    #[test]
    fn op_kind_change_at_same_name_is_not_matched() {
        // Same name_path but different op_kind ⇒ different identity ⇒
        // counts as removed+added, not matched. The audio thread
        // cannot soundly carry state from an Add node to a Mul node.
        let a = patch_with_nodes(&[("x", Op::Add)]);
        let b = patch_with_nodes(&[("x", Op::Mul)]);
        let plan = diff(&a, &b).unwrap();
        assert!(plan.matched.is_empty());
        assert_eq!(plan.added.len(), 1);
        assert_eq!(plan.removed.len(), 1);
    }

    #[test]
    fn duplicate_identity_in_one_patch_errors() {
        // Two nodes with the same name_path + op_kind ⇒ same
        // identity. The lowerer should never produce this; the planner
        // refuses rather than guess which state to carry.
        let a = patch_with_nodes(&[("dup", Op::Add), ("dup", Op::Add)]);
        let b = patch_with_nodes(&[("dup", Op::Add)]);
        assert_eq!(diff(&a, &b), None);
        assert_eq!(diff(&b, &a), None);
    }
}
