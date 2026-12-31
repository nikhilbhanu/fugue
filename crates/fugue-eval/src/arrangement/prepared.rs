//! A build whose first half is done elsewhere (docs/DESIGN.md "Hot-swap DSP state
//! migration", In the browser): [`prepare`] checks a module and works out how it is wired,
//! on any thread, and [`build_prepared`] makes the engine of its bytes in parts.

use alloc::vec::Vec;
use fugue_module::wire::{Reader, Wire};
use fugue_module::{Graph, Module};

use super::{ArrangementEngine, Full, Host, Pace, Parts, assemble, look_at};
use crate::{BuildError, Wiring};

fn put((graph, Wiring { incoming, topo, kept, bounds, order, late, by_identity }): &(Graph, Wiring), out: &mut Vec<u8>) {
    graph.put(out);
    incoming.put(out);
    [topo, kept, late].into_iter().for_each(|ids| ids.put(out));
    bounds.put(out);
    order.put(out);
    by_identity.put(out);
}

async fn take(from: &mut Reader<'_>, pace: &mut Pace) -> Option<(Graph, Wiring)> {
    let nodes = list(from, pace).await?;
    let edges = list(from, pace).await?;
    let graph = Graph { nodes, edges, inputs: Wire::take(from)?, outputs: Wire::take(from)? };
    let incoming = list(from, pace).await?;
    let (topo, kept, late) = (list(from, pace).await?, list(from, pace).await?, list(from, pace).await?);
    let (bounds, order) = (list(from, pace).await?, list(from, pace).await?);
    Some((graph, Wiring { incoming, topo, kept, bounds, order, late, by_identity: list(from, pace).await? }))
}

/// `Vec::take`, giving way every thousand.
async fn list<T: Wire>(from: &mut Reader<'_>, pace: &mut Pace) -> Option<Vec<T>> {
    let mut list = Vec::new();
    let len = usize::take(from)?;
    list.try_reserve_exact(len).ok()?;
    for _ in 0..len {
        list.push(T::take(from)?);
        pace.spend(4).await;
    }
    Some(list)
}

/// All of a build that asks for no buffer: the verifier, the wiring, the patterns'
/// event bounds and `host`'s limit. [`build_prepared`] can still refuse it.
/// The bytes are for it alone, in the same build of this crate, and for no
/// file: nothing checks the bytes again. Damaged ones are an error or a panic. With them,
/// what to say if the engine's host has no room for it.
pub fn prepare(mut module: Module, host: Host) -> Result<(Vec<u8>, BuildError), BuildError> {
    let (parts, refused) = look_at(&module, host)?;
    module.signal.graph = Graph::default(); // the parts have it
    let mut out = Vec::new();
    (parts.ask, (module, parts.graphs.len())).put(&mut out);
    parts.graphs.iter().for_each(|g| put(g, &mut out));
    Ok((out, refused))
}

/// The engine of what [`prepare`] wrote, a part at a time ([`crate::go_on`]).
pub async fn build_prepared(bytes: Vec<u8>, host: Host) -> Result<ArrangementEngine, BuildError> {
    let (mut pace, from) = (Pace::default(), &mut Reader::new(&bytes));
    let damaged = || BuildError::Invalid("the prepared patch is damaged".into());
    let ask = usize::take(from).ok_or_else(damaged)?;
    if !(host.room)(ask) {
        return Err(Full(ask).into());
    }
    let (module, count): (Module, usize) = Wire::take(from).ok_or_else(damaged)?;
    let mut graphs = Vec::new();
    for _ in 0..count {
        graphs.push(take(from, &mut pace).await.ok_or_else(damaged)?);
    }
    assemble(&module, Parts { ask, graphs }, host, &mut pace).await
}
