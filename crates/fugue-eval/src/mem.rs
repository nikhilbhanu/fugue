//! Asking for memory in ways that can be refused (docs/DESIGN.md §21). What the
//! build makes in the length of a graph, a pool or a block goes through [`list`];
//! what is small and of a fixed kind is covered by [`has_room`], asked beforehand.

use alloc::vec::Vec;

use crate::BuildError;
use crate::footprint::Cost;

/// So many bytes were asked for and not given.
#[derive(Debug)]
pub(crate) struct Full(pub usize);

impl From<Full> for BuildError {
    /// [`crate::arrangement::build_arrangement`] puts what it had counted in its place.
    fn from(Full(bytes): Full) -> Self {
        BuildError::Memory { needs: bytes, limit: usize::MAX, most: Cost { voice: None, what: "one buffer", bytes, block: bytes } }
    }
}

/// An empty list with room for `n`.
pub(crate) fn reserve<T>(n: usize) -> Result<Vec<T>, Full> {
    let mut list = Vec::new();
    list.try_reserve_exact(n).map_err(|_| Full(n.saturating_mul(size_of::<T>())))?;
    Ok(list)
}

/// `collect`, which may be refused.
pub(crate) fn list<T>(items: impl IntoIterator<Item = T>) -> Result<Vec<T>, Full> {
    let mut items = items.into_iter();
    let known = items.size_hint().0;
    let mut list = reserve(known)?;
    list.extend(items.by_ref().take(known));
    for item in items {
        push(&mut list, item)?;
    }
    Ok(list)
}

/// `Vec::push`, which may be refused.
pub(crate) fn push<T>(list: &mut Vec<T>, item: T) -> Result<(), Full> {
    list.try_reserve(1).map_err(|_| Full(size_of_val(&list[..]) + size_of::<T>()))?;
    list.push(item);
    Ok(())
}

/// `n` times `value`.
pub(crate) fn filled<T: Clone>(value: T, n: usize) -> Result<Vec<T>, Full> {
    let mut list = reserve(n)?;
    list.resize(n, value);
    Ok(list)
}

/// Whether the allocator has so many bytes now, in one piece: it is asked for them,
/// and they are given back for the build to take. Whatever allocations add up to no more
/// then fit there, unless someone else takes the memory first.
///
/// An operating system is asked for [`PLENTY`] first.
pub fn has_room(bytes: usize) -> bool {
    let first = if cfg!(feature = "std") { bytes.max(PLENTY) } else { bytes };
    [first, bytes].into_iter().any(|n| {
        let mut all = Vec::<u8>::new();
        let got = all.try_reserve_exact(n).is_ok();
        // Or the compiler may see a buffer nobody uses, and never ask.
        core::hint::black_box(&mut all);
        got
    })
}

/// So large that an allocator maps it by itself, and freeing it touches nothing else.
/// macOS keeps a block of up to 8 MB to use again, and when one is freed tells the
/// system that its pages may go. The build then has to have them back, which made
/// `effects/grains` (5.3 MB) take 17% to 40% longer (`sample`: the time is in `madvise`).
const PLENTY: usize = 16 << 20;
