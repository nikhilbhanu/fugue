//! Compile-time matrix values + built-in generators.
//!
//! Fugue matrices are *purely* a compile-time abstraction: a `Matrix`
//! value lives only in the planner and lowerer. By the time the audio
//! graph is built, every `x |> mix(M)` has been scalarized into a
//! sum-of-products of scalar `Op` nodes (one `Op::Gain` per coefficient
//! other than 0 and 1 feeding an `Op::Add` tree), and every `M[k]` is a list
//! of `Op::Const`. The matrix is gone from the runtime.
//!
//! This module owns:
//!   - The `Matrix` value type (row-major dense f32).
//!   - The built-in generators: `hadamard(N)` (Walsh-Hadamard, N a
//!     power of 2, scaled by 1/√N for unitarity), `householder(N)`
//!     (`I − (2/N)·1·1ᵀ`), and the literal `[[…],[…]]`.
//!   - The generator enum that `plan` builds from a matrix written at the top
//!     level or in place, and realizes into a concrete `Matrix`.
//!
//! There is no matrix arithmetic (`kron`, `transpose`, products).

use alloc::vec::Vec;
/// Compile-time matrix value. Dense, row-major, `f32` entries, laid out so
/// `row(k)` is a cheap slice.
#[derive(Debug, Clone, PartialEq)]
pub struct Matrix {
    rows: u32,
    cols: u32,
    /// Row-major: entry at (r, c) is `data[r * cols + c]`.
    data: Vec<f32>,
}

impl Matrix {
    /// Dimensions (rows, cols).
    pub fn shape(&self) -> (u32, u32) {
        (self.rows, self.cols)
    }

    pub fn rows(&self) -> u32 {
        self.rows
    }

    pub fn cols(&self) -> u32 {
        self.cols
    }

    /// Read entry at (r, c). Panics if out of bounds.
    #[cfg(test)]
    fn get(&self, r: u32, c: u32) -> f32 {
        debug_assert!(
            r < self.rows && c < self.cols,
            "matrix index out of bounds: ({r}, {c}) for shape ({}, {})",
            self.rows,
            self.cols
        );
        self.data[(r * self.cols + c) as usize]
    }

    /// Read one row as a slice — the lowerer's access pattern for
    /// `M[k]` and each row of `mix(M)`. `check` keeps `r` in range.
    pub fn row(&self, r: u32) -> &[f32] {
        debug_assert!(r < self.rows, "row {r} out of bounds (rows={})", self.rows);
        let start = (r * self.cols) as usize;
        let end = start + self.cols as usize;
        &self.data[start..end]
    }
}

/// Named built-in matrix generators. `plan` builds one from a matrix
/// written at the top level (`H = hadamard(8)`, `W = [[…],[…]]`) or in place,
/// and `realize`s it into a concrete `Matrix`, or an error if the args are
/// invalid — e.g. Hadamard for a non-power-of-2 N.
#[derive(Debug, Clone, PartialEq)]
pub enum MatrixGenerator {
    /// `hadamard(N)` — Walsh-Hadamard matrix of order N, scaled by
    /// 1/√N for unitarity. N must be a power of 2.
    Hadamard { n: u32 },
    /// `householder(N)` — reflection across the hyperplane orthogonal to
    /// the all-ones vector: `I − (2/N)·1·1ᵀ`. Orthogonal for any N ≥ 1.
    Householder { n: u32 },
    /// A row-major matrix literal (`W = [[1,0,…],[0,1,…]]`, docs/DESIGN.md §14):
    /// a list of lists of plain numbers, at the top level or in place. Rows are
    /// the outer list; each inner list is a row's entries.
    /// Ragged rows are rejected at [`realize`](MatrixGenerator::realize);
    /// non-number / unit-suffixed elements are rejected earlier, in `plan`.
    Literal(Vec<Vec<f64>>),
}

/// Errors raised when a generator can't produce a valid matrix.
#[derive(Debug, Clone, PartialEq)]
pub enum MatrixError {
    /// Hadamard requested for a non-power-of-2 N. The Walsh-Hadamard
    /// construction (`H_{2N} = [[H_N, H_N], [H_N, −H_N]]`) only
    /// produces orthogonal matrices when N is a power of 2.
    HadamardNonPowerOfTwo(u32),
    /// Dimension was zero — degenerate matrix.
    ZeroDimension,
    /// A matrix literal had rows of differing lengths. `row` is the 0-based
    /// index of the offending row; `expected` is the first row's width and
    /// `found` the offender's.
    RaggedRows {
        row: usize,
        expected: usize,
        found: usize,
    },
}

impl core::fmt::Display for MatrixError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            MatrixError::HadamardNonPowerOfTwo(n) => write!(
                f,
                "hadamard(N) requires N to be a power of 2; got {n}"
            ),
            MatrixError::ZeroDimension => f.write_str("matrix dimension must be ≥ 1"),
            MatrixError::RaggedRows { row, expected, found } => write!(
                f,
                "matrix literal rows must all have the same length; \
                 row {row} has {found} entries, expected {expected}"
            ),
        }
    }
}

impl MatrixGenerator {
    /// Realize the generator into a concrete `Matrix`, or error if the
    /// args are invalid.
    pub fn realize(&self) -> Result<Matrix, MatrixError> {
        match self {
            MatrixGenerator::Hadamard { n } => hadamard(*n),
            MatrixGenerator::Householder { n } => householder(*n),
            MatrixGenerator::Literal(rows) => matrix_literal(rows),
        }
    }
}

/// Realize a row-major matrix literal (`[[…],[…]]`). Rows must be non-empty
/// and equal-length (ragged rows → [`MatrixError::RaggedRows`]); elements are
/// cast `f64 → f32` to match the dense `Matrix` store.
pub fn matrix_literal(rows: &[Vec<f64>]) -> Result<Matrix, MatrixError> {
    if rows.is_empty() {
        return Err(MatrixError::ZeroDimension);
    }
    let cols = rows[0].len();
    if cols == 0 {
        return Err(MatrixError::ZeroDimension);
    }
    for (r, row) in rows.iter().enumerate() {
        if row.len() != cols {
            return Err(MatrixError::RaggedRows {
                row: r,
                expected: cols,
                found: row.len(),
            });
        }
    }
    let data: Vec<f32> = rows
        .iter()
        .flat_map(|row| row.iter().map(|&v| v as f32))
        .collect();
    Ok(Matrix {
        rows: rows.len() as u32,
        cols: cols as u32,
        data,
    })
}

/// Walsh-Hadamard matrix of order N (power of 2), scaled by 1/√N.
///
/// Built recursively via the Sylvester construction:
///   `H₁ = [1]`
///   `H_{2k} = [[H_k, H_k], [H_k, −H_k]]`
/// then scaled by 1/√N so `M·Mᵀ = I` (orthogonal).
///
/// For N=8 the matrix has entries `±1/√8 ≈ ±0.35355`.
pub fn hadamard(n: u32) -> Result<Matrix, MatrixError> {
    if n == 0 {
        return Err(MatrixError::ZeroDimension);
    }
    if !n.is_power_of_two() {
        return Err(MatrixError::HadamardNonPowerOfTwo(n));
    }
    // Build the ±1 sign matrix first (Sylvester), then scale once.
    let n_usize = n as usize;
    let mut signs: Vec<i8> = vec![1; n_usize * n_usize];
    let mut size = 1usize;
    while size < n_usize {
        let new_size = size * 2;
        // Quadrant copy: the bottom-right gets negated copies of top-left.
        for r in 0..size {
            for c in 0..size {
                let s = signs[r * n_usize + c];
                signs[r * n_usize + (c + size)] = s; // top-right = top-left
                signs[(r + size) * n_usize + c] = s; // bottom-left = top-left
                signs[(r + size) * n_usize + (c + size)] = -s; // bottom-right = negated
            }
        }
        size = new_size;
    }
    let scale = 1.0 / fugue_kernel::math::sqrt(n as f32);
    let data: Vec<f32> = signs.into_iter().map(|s| s as f32 * scale).collect();
    Ok(Matrix {
        rows: n,
        cols: n,
        data,
    })
}

/// Householder reflection matrix: `M = I − (2/N)·1·1ᵀ`. Orthogonal
/// (M·Mᵀ = I) and self-inverse (M² = I). The all-ones direction is
/// reflected to its negative; the (N−1)-dimensional hyperplane
/// orthogonal to 1 is fixed.
///
/// For N=4, entries are: diagonal 0.5, off-diagonal −0.5.
pub fn householder(n: u32) -> Result<Matrix, MatrixError> {
    if n == 0 {
        return Err(MatrixError::ZeroDimension);
    }
    let n_usize = n as usize;
    let off_diag = -2.0 / (n as f32);
    let diag = 1.0 + off_diag;
    let mut data = vec![off_diag; n_usize * n_usize];
    for k in 0..n_usize {
        data[k * n_usize + k] = diag;
    }
    Ok(Matrix {
        rows: n,
        cols: n,
        data,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn approx_eq(a: f32, b: f32, tol: f32) -> bool {
        (a - b).abs() < tol
    }

    #[test]
    fn hadamard_2_is_canonical() {
        let h = hadamard(2).unwrap();
        let s = 1.0 / 2f32.sqrt();
        assert!(approx_eq(h.get(0, 0), s, 1e-6));
        assert!(approx_eq(h.get(0, 1), s, 1e-6));
        assert!(approx_eq(h.get(1, 0), s, 1e-6));
        assert!(approx_eq(h.get(1, 1), -s, 1e-6));
    }

    #[test]
    fn hadamard_4_is_orthogonal() {
        let h = hadamard(4).unwrap();
        // M·Mᵀ = I; check a few entries.
        for r in 0..4 {
            for c in 0..4 {
                let dot: f32 = (0..4).map(|k| h.get(r, k) * h.get(c, k)).sum();
                let expected = if r == c { 1.0 } else { 0.0 };
                assert!(
                    approx_eq(dot, expected, 1e-6),
                    "H4·H4ᵀ[{r},{c}] = {dot}, expected {expected}"
                );
            }
        }
    }

    #[test]
    fn hadamard_8_is_orthogonal_and_signed_correctly() {
        let h = hadamard(8).unwrap();
        let s = 1.0 / (8f32.sqrt());
        // Row 0 is all +1/√8.
        for c in 0..8 {
            assert!(approx_eq(h.get(0, c), s, 1e-6));
        }
        // Row 1 alternates +,−,+,−,+,−,+,−.
        for c in 0..8 {
            let expected = if c % 2 == 0 { s } else { -s };
            assert!(approx_eq(h.get(1, c), expected, 1e-6));
        }
        // Orthogonality on a sample pair.
        let dot: f32 = (0..8).map(|k| h.get(2, k) * h.get(5, k)).sum();
        assert!(approx_eq(dot, 0.0, 1e-6), "rows 2,5 should be orthogonal");
    }

    #[test]
    fn hadamard_rejects_non_power_of_two() {
        assert!(matches!(
            hadamard(3),
            Err(MatrixError::HadamardNonPowerOfTwo(3))
        ));
        assert!(matches!(
            hadamard(6),
            Err(MatrixError::HadamardNonPowerOfTwo(6))
        ));
    }

    #[test]
    fn householder_4_diagonal_off_diagonal() {
        let m = householder(4).unwrap();
        for r in 0..4 {
            for c in 0..4 {
                let v = m.get(r, c);
                let expected = if r == c { 0.5 } else { -0.5 };
                assert!(
                    approx_eq(v, expected, 1e-6),
                    "M[{r},{c}] = {v}, expected {expected}"
                );
            }
        }
    }

    #[test]
    fn householder_is_self_inverse() {
        // M² = I.
        let m = householder(4).unwrap();
        for r in 0..4 {
            for c in 0..4 {
                let dot: f32 = (0..4).map(|k| m.get(r, k) * m.get(k, c)).sum();
                let expected = if r == c { 1.0 } else { 0.0 };
                assert!(
                    approx_eq(dot, expected, 1e-6),
                    "M²[{r},{c}] = {dot}, expected {expected}"
                );
            }
        }
    }

    #[test]
    fn row_slice_matches_get() {
        let h = hadamard(8).unwrap();
        for r in 0..8 {
            let row = h.row(r);
            assert_eq!(row.len(), 8);
            for c in 0..8 {
                assert_eq!(row[c as usize], h.get(r, c));
            }
        }
    }

    #[test]
    fn matrix_literal_square_realizes() {
        // `[[1,0],[0,1]]` — the 2×2 identity, realized from a literal.
        let m = matrix_literal(&[vec![1.0, 0.0], vec![0.0, 1.0]]).unwrap();
        assert_eq!(m.shape(), (2, 2));
        assert_eq!(m.get(0, 0), 1.0);
        assert_eq!(m.get(0, 1), 0.0);
        assert_eq!(m.get(1, 0), 0.0);
        assert_eq!(m.get(1, 1), 1.0);
    }

    #[test]
    fn matrix_literal_non_square_realizes() {
        // 2×4 selection matrix: even lanes, odd lanes.
        let m = matrix_literal(&[
            vec![1.0, 0.0, 1.0, 0.0],
            vec![0.0, 1.0, 0.0, 1.0],
        ])
        .unwrap();
        assert_eq!(m.shape(), (2, 4));
        assert_eq!(m.row(0), &[1.0f32, 0.0, 1.0, 0.0]);
        assert_eq!(m.row(1), &[0.0f32, 1.0, 0.0, 1.0]);
    }

    #[test]
    fn matrix_literal_rejects_ragged() {
        assert!(matches!(
            matrix_literal(&[vec![1.0, 0.0], vec![0.0]]),
            Err(MatrixError::RaggedRows { row: 1, expected: 2, found: 1 })
        ));
    }

    #[test]
    fn matrix_literal_rejects_empty() {
        assert!(matches!(matrix_literal(&[]), Err(MatrixError::ZeroDimension)));
        assert!(matches!(
            matrix_literal(&[vec![]]),
            Err(MatrixError::ZeroDimension)
        ));
    }

    #[test]
    fn matrix_literal_generator_realizes_via_enum() {
        let g = MatrixGenerator::Literal(vec![vec![2.0, -1.0], vec![-1.0, 2.0]]);
        let m = g.realize().unwrap();
        assert_eq!(m.shape(), (2, 2));
        assert_eq!(m.get(0, 1), -1.0);
    }
}
