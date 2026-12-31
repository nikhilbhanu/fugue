//! **`fugue_kernel::core`** — the interface layer.
//!
//! Every consumer of the kernel touches one or more of these types.
//!
//! - [`Sf`] — the stage interface (Mealy coalgebra).
//! - [`Rec`] / [`RecBody`] — the guarded-feedback wrapper around `Sf`.

// ─────────────────────────────────────────────────────────────────────────────
// The one trait that defines the category.
//
// A Mealy coalgebra: state is *self*; `step` is the structure map
//     ⟨next, out⟩ : Self × A^IN → Self × A^OUT
// in destructive-update form.
// ─────────────────────────────────────────────────────────────────────────────

pub trait Sf<const IN: usize, const OUT: usize>: Sized {
    fn step(&mut self, x: [f32; IN]) -> [f32; OUT];
}

// ─────────────────────────────────────────────────────────────────────────────
// The trace  `Tr^X`  (`~` in Faust, guarded by unit delay z⁻¹).
//
// `Rec<F, X, IN, OUT>` wraps a body `F : RecBody<X, IN, OUT>` (which is
// the curried form of `Sf<X+IN, X+OUT>`) and exposes `Sf<IN, OUT>`.
//
// Mathematically: `RecBody::body(z, x) = (z', y)` is the structure map
//     f32^X × f32^IN → f32^X × f32^OUT
// of the joint Mealy machine. Faust's `~` is the unique fixed point of the
// guarded equation y[t] = body_y(z[t], x[t]),  z[t+1] = body_z(z[t], x[t]),
// z[0] given. The unit-delay guard is the t→t+1 step on z. This is exactly
// Hasegawa (1997)'s trace on a category of guarded stream functions.
//
// Why a curried trait instead of `Sf<X+IN, X+OUT>`: with const-generic
// arithmetic in trait bounds, the compiler does not normalise `X + IN = 2`
// against a body's known `Sf<2, 2>` impl during selection. The curried
// form has no const arithmetic at all, so trait selection runs forward and
// the impl resolves cleanly.
// ─────────────────────────────────────────────────────────────────────────────

/// The body of a feedback loop: takes the prior feedback state `z` and the
/// external input `x`, returns the next feedback state and the output.
pub trait RecBody<const X: usize, const IN: usize, const OUT: usize> {
    fn body(&mut self, z: [f32; X], x: [f32; IN]) -> ([f32; X], [f32; OUT]);
}

/// The trace `Tr^X`. Wraps a `RecBody<X, IN, OUT>` and exposes `Sf<IN, OUT>`.
pub struct Rec<F, const X: usize, const IN: usize, const OUT: usize> {
    inner: F,
    z: [f32; X],
}

impl<F, const X: usize, const IN: usize, const OUT: usize> Rec<F, X, IN, OUT> {
    pub fn new(inner: F) -> Self {
        Self {
            inner,
            z: [0.0; X],
        }
    }

    /// Mutable access to the body — for parameter updates etc.
    pub fn body_mut(&mut self) -> &mut F {
        &mut self.inner
    }
}

impl<F, const X: usize, const IN: usize, const OUT: usize> Sf<IN, OUT> for Rec<F, X, IN, OUT>
where
    F: RecBody<X, IN, OUT>,
{
    #[inline(always)]
    fn step(&mut self, x: [f32; IN]) -> [f32; OUT] {
        // Read fed-back state from t-1, apply body, commit for t+1.
        // The borrow checker accepts this because `self.z` is consumed by
        // value (Copy) into `body`, then overwritten from the result.
        let (zn, y) = self.inner.body(self.z, x);
        self.z = zn;
        y
    }
}
