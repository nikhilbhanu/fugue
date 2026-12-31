//! Per-node identity: the hot-swap key on a `Patch`'s nodes.

use fugue_module::{Node, Op};

#[test]
fn node_identity_stable_across_compute() {
    // Same (path, op kind) → same identity, each time it is computed: the
    // hot-swap planner matches nodes across recompiles by it. Source position
    // is not part of the hash (see `Node::compute_identity` docstring).
    let a = Node::compute_identity(
        "process.body",
        &Op::Param {
            name: "freq".into(),
        },
    );
    let b = Node::compute_identity(
        "process.body",
        &Op::Param {
            name: "freq".into(),
        },
    );
    assert_eq!(a, b);

    // Distinct structural paths must produce distinct identities.
    let d = Node::compute_identity(
        "process.body.elsewhere",
        &Op::Param {
            name: "freq".into(),
        },
    );
    assert_ne!(a, d);
}

#[test]
fn node_identity_ignores_op_payload_within_kind() {
    // The "change `440Hz` to `880Hz`" edit should not delete + readd the
    // Const node — it should be identified as the same node with a new value.
    let a = Node::compute_identity("process.body.const[0]", &Op::Const { value: 440.0 });
    let b = Node::compute_identity("process.body.const[0]", &Op::Const { value: 880.0 });
    assert_eq!(
        a, b,
        "identity should be path+kind, not payload — payload edit is a retune, not a topology change",
    );
}
