//! Voronoi surface topology, finite-volume differential operators, and
//! 2-level Galerkin-preconditioned Krylov linear solvers (real and complex).

use super::super::{check_cancelled, AtlasGenerationError};
use crate::engine::BuildCancellation;
use crate::world::natural::{
    DIAGNOSTIC_LINEAR_MAX_ITERATIONS, DIAGNOSTIC_LINEAR_RELATIVE_TOLERANCE,
};
use crate::world::spatial::{canonical_east_north_basis, cross, dot, SphericalSurfaceSnapshot};

/// Convergence telemetry returned by a linear solve.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct LinearSolveStats {
    pub(super) iterations: u64,
    pub(super) initial_residual: f64,
    pub(super) final_residual: f64,
}

impl LinearSolveStats {
    pub(super) fn merge(&mut self, other: Self) {
        self.iterations = self.iterations.saturating_add(other.iterations);
        self.initial_residual = self.initial_residual.max(other.initial_residual);
        self.final_residual = self.final_residual.max(other.final_residual);
    }
}

/// Complex number in `f64` for harmonic EBM solves (avoids adding an external crate).
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct C64 {
    pub(super) re: f64,
    pub(super) im: f64,
}

impl C64 {
    pub(super) const ZERO: Self = Self { re: 0.0, im: 0.0 };
    pub(super) const ONE: Self = Self { re: 1.0, im: 0.0 };

    #[inline]
    pub(super) const fn new(re: f64, im: f64) -> Self {
        Self { re, im }
    }

    #[inline]
    pub(super) const fn add(self, rhs: Self) -> Self {
        Self {
            re: self.re + rhs.re,
            im: self.im + rhs.im,
        }
    }

    #[inline]
    pub(super) const fn sub(self, rhs: Self) -> Self {
        Self {
            re: self.re - rhs.re,
            im: self.im - rhs.im,
        }
    }

    #[inline]
    pub(super) const fn mul(self, rhs: Self) -> Self {
        Self {
            re: self.re * rhs.re - self.im * rhs.im,
            im: self.re * rhs.im + self.im * rhs.re,
        }
    }

    #[inline]
    pub(super) const fn scale(self, s: f64) -> Self {
        Self {
            re: self.re * s,
            im: self.im * s,
        }
    }

    #[inline]
    pub(super) const fn conj(self) -> Self {
        Self {
            re: self.re,
            im: -self.im,
        }
    }

    #[inline]
    pub(super) const fn norm_sq(self) -> f64 {
        self.re * self.re + self.im * self.im
    }

    #[inline]
    pub(super) fn div(self, rhs: Self) -> Self {
        let denom = rhs.norm_sq();
        if denom == 0.0 {
            Self::ZERO
        } else {
            Self {
                re: (self.re * rhs.re + self.im * rhs.im) / denom,
                im: (self.im * rhs.re - self.re * rhs.im) / denom,
            }
        }
    }
}

/// Sparse real matrix on the Voronoi adjacency graph:
/// `(A x)_i = diag[i] * x[i] + sum_{k in offsets[i]..offsets[i+1]} off[k] * x[neighbors[k].0]`.
pub(super) struct RealGraphMatrix {
    pub(super) diag: Vec<f64>,
    pub(super) off: Vec<f64>,
}

/// Sparse complex matrix on the Voronoi adjacency graph with complex diagonal
/// and real off-diagonal entries (exact form of periodic Fourier EBM `B + i*w*C + L`).
pub(super) struct ComplexGraphMatrix {
    pub(super) diag: Vec<C64>,
    pub(super) off: Vec<f64>,
}

/// Unstructured greedy 3-hop aggregation for Galerkin 2-level V-cycle preconditioning.
pub(super) struct CoarseGraph {
    pub(super) coarse_count: usize,
    /// `u32::MAX` denotes an inactive (Dirichlet-excluded) fine cell.
    pub(super) cell_to_coarse: Vec<u32>,
    pub(super) coarse_offsets: Vec<usize>,
    pub(super) coarse_neighbors: Vec<u32>,
}

/// Immutable source-surface geometry and finite-volume topology.
pub(super) struct VoronoiTopology {
    pub(super) offsets: Vec<usize>,
    /// `(neighbor_cell, edge_index, sign_from_i_to_j)` in CSR order.
    pub(super) neighbors: Vec<(u32, u32, f32)>,
    pub(super) areas_m2: Vec<f64>,
    pub(super) total_area_m2: f64,
    pub(super) radius_m: f64,
    pub(super) edge_lengths_m: Vec<f64>,
    pub(super) edge_geom_factor: Vec<f64>,
    pub(super) edge_normals: Vec<[f64; 3]>,
    pub(super) edge_cells: Vec<[u32; 2]>,
    /// Oriented Voronoi vertex endpoints `(v_start, v_end)` walking CCW around `edge_cells[0]`.
    pub(super) edge_ccw_vertices: Vec<[u32; 2]>,
    pub(super) vertex_count: usize,
    pub(super) cell_lat_rad: Vec<f64>,
    pub(super) cell_east: Vec<[f64; 3]>,
    pub(super) cell_north: Vec<[f64; 3]>,
    pub(super) cell_radial: Vec<[f64; 3]>,
    pub(super) terrain_gradient: Vec<[f64; 3]>,
    pub(super) global_coarse: CoarseGraph,
}

impl VoronoiTopology {
    pub(super) fn build(
        surface: &SphericalSurfaceSnapshot,
        orography_m: &[f64],
        cancellation: &BuildCancellation,
    ) -> Result<Self, AtlasGenerationError> {
        let cells = surface.cells();
        let edges = surface.edges();
        let vertices = surface.vertices();
        let n = cells.len();
        let radius_m = surface.radius().get();

        let mut degrees = vec![0usize; n];
        for edge in edges {
            degrees[edge.cells[0].raw() as usize] += 1;
            degrees[edge.cells[1].raw() as usize] += 1;
        }
        let mut offsets = Vec::with_capacity(n + 1);
        let mut cursor = 0usize;
        for &deg in &degrees {
            offsets.push(cursor);
            cursor += deg;
        }
        offsets.push(cursor);
        let mut neighbors = vec![(0u32, 0u32, 0.0f32); cursor];
        let mut fill = offsets[..n].to_vec();

        let mut edge_lengths_m = Vec::with_capacity(edges.len());
        let mut edge_geom_factor = Vec::with_capacity(edges.len());
        let mut edge_normals = Vec::with_capacity(edges.len());
        let mut edge_cells = Vec::with_capacity(edges.len());
        let mut edge_ccw_vertices = Vec::with_capacity(edges.len());

        for (edge_idx, edge) in edges.iter().enumerate() {
            if edge_idx % 1024 == 0 {
                check_cancelled(cancellation)?;
            }
            let a = edge.cells[0].raw();
            let b = edge.cells[1].raw();
            let length = edge.length.get();
            let dist = edge.center_distance.get().max(1.0);
            let normal = edge.normal_from_first.components();
            let mid = edge.midpoint.components();
            let t_ccw = cross(mid, normal);
            let v0 = edge.vertices[0].raw();
            let v1 = edge.vertices[1].raw();
            let p0 = vertices[v0 as usize].position.components();
            let p1 = vertices[v1 as usize].position.components();
            let dv = [p1[0] - p0[0], p1[1] - p0[1], p1[2] - p0[2]];
            let oriented = if dot(dv, t_ccw) >= 0.0 {
                [v0, v1]
            } else {
                [v1, v0]
            };

            edge_lengths_m.push(length);
            edge_geom_factor.push(length / dist);
            edge_normals.push(normal);
            edge_cells.push([a, b]);
            edge_ccw_vertices.push(oriented);

            neighbors[fill[a as usize]] = (b, edge_idx as u32, 1.0);
            fill[a as usize] += 1;
            neighbors[fill[b as usize]] = (a, edge_idx as u32, -1.0);
            fill[b as usize] += 1;
        }

        let mut areas_m2 = Vec::with_capacity(n);
        let mut total_area_m2 = 0.0;
        let mut cell_lat_rad = Vec::with_capacity(n);
        let mut cell_east = Vec::with_capacity(n);
        let mut cell_north = Vec::with_capacity(n);
        let mut cell_radial = Vec::with_capacity(n);
        for (i, cell) in cells.iter().enumerate() {
            if i % 1024 == 0 {
                check_cancelled(cancellation)?;
            }
            let area = cell.area.get();
            areas_m2.push(area);
            total_area_m2 += area;
            let radial = cell.centroid.components();
            let (east, north) = canonical_east_north_basis(cell.centroid);
            cell_lat_rad.push(radial[2].clamp(-1.0, 1.0).asin());
            cell_east.push(east);
            cell_north.push(north);
            cell_radial.push(radial);
        }

        let global_coarse = build_coarse_graph(&offsets, &neighbors, n, None);
        let mut topo = Self {
            offsets,
            neighbors,
            areas_m2,
            total_area_m2,
            radius_m,
            edge_lengths_m,
            edge_geom_factor,
            edge_normals,
            edge_cells,
            edge_ccw_vertices,
            vertex_count: vertices.len(),
            cell_lat_rad,
            cell_east,
            cell_north,
            cell_radial,
            terrain_gradient: vec![[0.0; 3]; n],
            global_coarse,
        };
        topo.terrain_gradient = topo.gradient_tangent(orography_m);
        Ok(topo)
    }

    pub(super) fn build_masked_coarse(&self, active: &[bool]) -> CoarseGraph {
        build_coarse_graph(
            &self.offsets,
            &self.neighbors,
            self.areas_m2.len(),
            Some(active),
        )
    }

    /// Gauss–Green finite-volume tangent gradient on the Voronoi surface.
    pub(super) fn gradient_tangent(&self, field: &[f64]) -> Vec<[f64; 3]> {
        let n = self.areas_m2.len();
        let mut grad = vec![[0.0; 3]; n];
        for i in 0..n {
            let fi = field[i];
            let inv_area = 1.0 / self.areas_m2[i];
            let mut acc = [0.0_f64; 3];
            for &(j, edge_idx, sign) in &self.neighbors[self.offsets[i]..self.offsets[i + 1]] {
                let df = 0.5 * (field[j as usize] - fi);
                let w = df * self.edge_lengths_m[edge_idx as usize] * f64::from(sign);
                let normal = self.edge_normals[edge_idx as usize];
                acc[0] += w * normal[0];
                acc[1] += w * normal[1];
                acc[2] += w * normal[2];
            }
            let raw = [acc[0] * inv_area, acc[1] * inv_area, acc[2] * inv_area];
            grad[i] = project_tangent(raw, self.cell_radial[i]);
        }
        grad
    }

    /// Finite-volume surface divergence `nabla . F` via Gauss's theorem on Voronoi cells.
    pub(super) fn divergence_tangent(&self, vector_field: &[[f64; 3]]) -> Vec<f64> {
        let n = self.areas_m2.len();
        let mut div = vec![0.0_f64; n];
        for i in 0..n {
            let vi = vector_field[i];
            let mut acc = 0.0_f64;
            for &(j, edge_idx, sign) in &self.neighbors[self.offsets[i]..self.offsets[i + 1]] {
                let vj = vector_field[j as usize];
                let v_mid = [
                    0.5 * (vi[0] + vj[0]),
                    0.5 * (vi[1] + vj[1]),
                    0.5 * (vi[2] + vj[2]),
                ];
                let e = edge_idx as usize;
                let un = dot(v_mid, self.edge_normals[e]) * f64::from(sign);
                acc += un * self.edge_lengths_m[e];
            }
            div[i] = acc / self.areas_m2[i];
        }
        div
    }

    /// Finite-volume surface curl `(nabla x F) . r_hat` via Stokes' theorem on Voronoi cells.
    pub(super) fn curl_radial(&self, vector_field: &[[f64; 3]]) -> Vec<f64> {
        let n = self.areas_m2.len();
        let mut curl = vec![0.0_f64; n];
        for i in 0..n {
            let vi = vector_field[i];
            let radial = self.cell_radial[i];
            let mut acc = 0.0_f64;
            for &(j, edge_idx, sign) in &self.neighbors[self.offsets[i]..self.offsets[i + 1]] {
                let vj = vector_field[j as usize];
                let v_mid = [
                    0.5 * (vi[0] + vj[0]),
                    0.5 * (vi[1] + vj[1]),
                    0.5 * (vi[2] + vj[2]),
                ];
                let n_out = [
                    self.edge_normals[edge_idx as usize][0] * f64::from(sign),
                    self.edge_normals[edge_idx as usize][1] * f64::from(sign),
                    self.edge_normals[edge_idx as usize][2] * f64::from(sign),
                ];
                // Counterclockwise tangent around cell i is `r_hat x n_out`.
                let t_ccw = cross(radial, n_out);
                acc += dot(v_mid, t_ccw) * self.edge_lengths_m[edge_idx as usize];
            }
            curl[i] = acc / self.areas_m2[i];
        }
        curl
    }

    /// Solves real sparse linear system `A x = b` via 2-level Galerkin-preconditioned
    /// BiCGSTAB (van der Vorst 1992), verifying true relative residual `<= rel_tol`.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn solve_real_bicgstab(
        &self,
        mat: &RealGraphMatrix,
        rhs: &[f64],
        initial_guess: &[f64],
        coarse: &CoarseGraph,
        rel_tol: f64,
        label: &str,
        cancellation: &BuildCancellation,
    ) -> Result<(Vec<f64>, LinearSolveStats), AtlasGenerationError> {
        let n = self.areas_m2.len();
        let mut x = initial_guess.to_vec();
        let b_norm = l2_norm_real(rhs);
        if b_norm == 0.0 {
            x.fill(0.0);
            return Ok((
                x,
                LinearSolveStats {
                    iterations: 1,
                    initial_residual: 0.0,
                    final_residual: 0.0,
                },
            ));
        }
        let mut ax = vec![0.0_f64; n];
        self.spmv_real(mat, &x, &mut ax);
        let mut r = vec![0.0_f64; n];
        for i in 0..n {
            r[i] = rhs[i] - ax[i];
        }
        let initial_residual = l2_norm_real(&r) / b_norm;
        if initial_residual <= rel_tol {
            return Ok((
                x,
                LinearSolveStats {
                    iterations: 1,
                    initial_residual,
                    final_residual: initial_residual,
                },
            ));
        }

        let coarse_mat = self.assemble_coarse_real(mat, coarse);
        let r_hat = r.clone();
        let mut p = vec![0.0_f64; n];
        let mut v = vec![0.0_f64; n];
        let mut s = vec![0.0_f64; n];
        let mut t = vec![0.0_f64; n];
        let mut y = vec![0.0_f64; n];
        let mut z = vec![0.0_f64; n];
        let mut rho_prev = 1.0_f64;
        let mut alpha = 1.0_f64;
        let mut omega = 1.0_f64;
        let mut iterations = 0u64;
        let mut rel_res = initial_residual;

        for iter in 1..=DIAGNOSTIC_LINEAR_MAX_ITERATIONS {
            if iter % 4 == 0 {
                check_cancelled(cancellation)?;
            }
            iterations = u64::from(iter);
            let rho = dot_real(&r_hat, &r);
            if rho.abs() <= 1.0e-300 {
                break;
            }
            if iter == 1 {
                p.copy_from_slice(&r);
            } else {
                let beta = (rho / rho_prev) * (alpha / omega);
                for i in 0..n {
                    p[i] = r[i] + beta * (p[i] - omega * v[i]);
                }
            }
            self.apply_vcycle_real(mat, coarse, &coarse_mat, &p, &mut y);
            self.spmv_real(mat, &y, &mut v);
            let r_hat_v = dot_real(&r_hat, &v);
            if r_hat_v.abs() <= 1.0e-300 {
                break;
            }
            alpha = rho / r_hat_v;
            for i in 0..n {
                s[i] = r[i] - alpha * v[i];
            }
            let s_rel = l2_norm_real(&s) / b_norm;
            if s_rel <= rel_tol {
                for i in 0..n {
                    x[i] += alpha * y[i];
                }
                rel_res = s_rel;
                break;
            }
            self.apply_vcycle_real(mat, coarse, &coarse_mat, &s, &mut z);
            self.spmv_real(mat, &z, &mut t);
            let tt = dot_real(&t, &t);
            if tt <= 1.0e-300 {
                for i in 0..n {
                    x[i] += alpha * y[i];
                }
                rel_res = s_rel;
                break;
            }
            omega = dot_real(&t, &s) / tt;
            for i in 0..n {
                x[i] += alpha * y[i] + omega * z[i];
                r[i] = s[i] - omega * t[i];
            }
            rel_res = l2_norm_real(&r) / b_norm;
            if rel_res <= rel_tol {
                break;
            }
            if omega.abs() <= 1.0e-300 {
                break;
            }
            rho_prev = rho;
        }

        // Verify true unpreconditioned residual directly against `A x - b`.
        self.spmv_real(mat, &x, &mut ax);
        let mut true_sq = 0.0_f64;
        for i in 0..n {
            let d = rhs[i] - ax[i];
            true_sq += d * d;
        }
        let true_res = true_sq.sqrt() / b_norm;
        if !true_res.is_finite() || true_res > rel_tol {
            return Err(AtlasGenerationError::Geometry(format!(
                "diagnostic {label} linear solve failed to converge: rel_res={true_res:.3e} (iter={iterations}, last_krylov={rel_res:.3e})"
            )));
        }
        Ok((
            x,
            LinearSolveStats {
                iterations,
                initial_residual,
                final_residual: true_res.min(initial_residual),
            },
        ))
    }

    /// Solves complex sparse linear system `A z = b` via 2-level Galerkin-preconditioned
    /// complex BiCGSTAB, verifying true relative residual `<= tol`.
    pub(super) fn solve_complex_bicgstab(
        &self,
        mat: &ComplexGraphMatrix,
        rhs: &[C64],
        coarse: &CoarseGraph,
        label: &str,
        cancellation: &BuildCancellation,
    ) -> Result<(Vec<C64>, LinearSolveStats), AtlasGenerationError> {
        let n = self.areas_m2.len();
        let mut x = vec![C64::ZERO; n];
        let b_norm = l2_norm_complex(rhs);
        if b_norm == 0.0 {
            return Ok((
                x,
                LinearSolveStats {
                    iterations: 1,
                    initial_residual: 0.0,
                    final_residual: 0.0,
                },
            ));
        }
        let mut r = rhs.to_vec();
        let initial_residual = 1.0;
        let coarse_mat = self.assemble_coarse_complex(mat, coarse);

        let r_hat = r.clone();
        let mut p = vec![C64::ZERO; n];
        let mut v = vec![C64::ZERO; n];
        let mut s = vec![C64::ZERO; n];
        let mut t = vec![C64::ZERO; n];
        let mut y = vec![C64::ZERO; n];
        let mut z = vec![C64::ZERO; n];
        let mut rho_prev = C64::ONE;
        let mut alpha = C64::ONE;
        let mut omega = C64::ONE;
        let mut iterations = 0u64;
        let mut rel_res = initial_residual;

        for iter in 1..=DIAGNOSTIC_LINEAR_MAX_ITERATIONS {
            if iter % 4 == 0 {
                check_cancelled(cancellation)?;
            }
            iterations = u64::from(iter);
            let rho = dot_hermitian(&r_hat, &r);
            if rho.norm_sq() <= 1.0e-300 {
                break;
            }
            if iter == 1 {
                p.copy_from_slice(&r);
            } else {
                let beta = rho.div(rho_prev).mul(alpha.div(omega));
                for i in 0..n {
                    p[i] = r[i].add(beta.mul(p[i].sub(omega.mul(v[i]))));
                }
            }
            self.apply_vcycle_complex(mat, coarse, &coarse_mat, &p, &mut y);
            self.spmv_complex(mat, &y, &mut v);
            let r_hat_v = dot_hermitian(&r_hat, &v);
            if r_hat_v.norm_sq() <= 1.0e-300 {
                break;
            }
            alpha = rho.div(r_hat_v);
            for i in 0..n {
                s[i] = r[i].sub(alpha.mul(v[i]));
            }
            let s_rel = l2_norm_complex(&s) / b_norm;
            if s_rel <= DIAGNOSTIC_LINEAR_RELATIVE_TOLERANCE {
                for i in 0..n {
                    x[i] = x[i].add(alpha.mul(y[i]));
                }
                rel_res = s_rel;
                break;
            }
            self.apply_vcycle_complex(mat, coarse, &coarse_mat, &s, &mut z);
            self.spmv_complex(mat, &z, &mut t);
            let tt = dot_hermitian(&t, &t);
            if tt.norm_sq() <= 1.0e-300 {
                for i in 0..n {
                    x[i] = x[i].add(alpha.mul(y[i]));
                }
                rel_res = s_rel;
                break;
            }
            omega = dot_hermitian(&t, &s).div(tt);
            for i in 0..n {
                x[i] = x[i].add(alpha.mul(y[i])).add(omega.mul(z[i]));
                r[i] = s[i].sub(omega.mul(t[i]));
            }
            rel_res = l2_norm_complex(&r) / b_norm;
            if rel_res <= DIAGNOSTIC_LINEAR_RELATIVE_TOLERANCE {
                break;
            }
            if omega.norm_sq() <= 1.0e-300 {
                break;
            }
            rho_prev = rho;
        }

        let mut ax = vec![C64::ZERO; n];
        self.spmv_complex(mat, &x, &mut ax);
        let mut true_sq = 0.0_f64;
        for i in 0..n {
            true_sq += rhs[i].sub(ax[i]).norm_sq();
        }
        let true_res = true_sq.sqrt() / b_norm;
        if !true_res.is_finite() || true_res > DIAGNOSTIC_LINEAR_RELATIVE_TOLERANCE {
            return Err(AtlasGenerationError::Geometry(format!(
                "diagnostic {label} complex linear solve failed to converge: rel_res={true_res:.3e} (iter={iterations}, last_krylov={rel_res:.3e})"
            )));
        }
        Ok((
            x,
            LinearSolveStats {
                iterations,
                initial_residual,
                final_residual: true_res.min(initial_residual),
            },
        ))
    }

    fn spmv_real(&self, mat: &RealGraphMatrix, x: &[f64], out: &mut [f64]) {
        for i in 0..mat.diag.len() {
            let mut acc = mat.diag[i] * x[i];
            for k in self.offsets[i]..self.offsets[i + 1] {
                acc += mat.off[k] * x[self.neighbors[k].0 as usize];
            }
            out[i] = acc;
        }
    }

    fn spmv_complex(&self, mat: &ComplexGraphMatrix, x: &[C64], out: &mut [C64]) {
        for i in 0..mat.diag.len() {
            let mut acc = mat.diag[i].mul(x[i]);
            for k in self.offsets[i]..self.offsets[i + 1] {
                acc = acc.add(x[self.neighbors[k].0 as usize].scale(mat.off[k]));
            }
            out[i] = acc;
        }
    }

    fn assemble_coarse_real(
        &self,
        mat: &RealGraphMatrix,
        coarse: &CoarseGraph,
    ) -> CoarseRealMatrix {
        let nc = coarse.coarse_count;
        let mut diag = vec![0.0_f64; nc];
        let mut off = vec![0.0_f64; coarse.coarse_neighbors.len()];
        for i in 0..mat.diag.len() {
            let ci = coarse.cell_to_coarse[i];
            if ci == u32::MAX {
                continue;
            }
            let ci_u = ci as usize;
            diag[ci_u] += mat.diag[i];
            for k in self.offsets[i]..self.offsets[i + 1] {
                let cj = coarse.cell_to_coarse[self.neighbors[k].0 as usize];
                if cj == u32::MAX {
                    continue;
                }
                if cj == ci {
                    diag[ci_u] += mat.off[k];
                } else {
                    let row = &coarse.coarse_neighbors
                        [coarse.coarse_offsets[ci_u]..coarse.coarse_offsets[ci_u + 1]];
                    if let Ok(pos) = row.binary_search(&cj) {
                        off[coarse.coarse_offsets[ci_u] + pos] += mat.off[k];
                    }
                }
            }
        }
        CoarseRealMatrix { diag, off }
    }

    fn assemble_coarse_complex(
        &self,
        mat: &ComplexGraphMatrix,
        coarse: &CoarseGraph,
    ) -> CoarseComplexMatrix {
        let nc = coarse.coarse_count;
        let mut diag = vec![C64::ZERO; nc];
        let mut off = vec![0.0_f64; coarse.coarse_neighbors.len()];
        for i in 0..mat.diag.len() {
            let ci = coarse.cell_to_coarse[i];
            if ci == u32::MAX {
                continue;
            }
            let ci_u = ci as usize;
            diag[ci_u] = diag[ci_u].add(mat.diag[i]);
            for k in self.offsets[i]..self.offsets[i + 1] {
                let cj = coarse.cell_to_coarse[self.neighbors[k].0 as usize];
                if cj == u32::MAX {
                    continue;
                }
                if cj == ci {
                    diag[ci_u].re += mat.off[k];
                } else {
                    let row = &coarse.coarse_neighbors
                        [coarse.coarse_offsets[ci_u]..coarse.coarse_offsets[ci_u + 1]];
                    if let Ok(pos) = row.binary_search(&cj) {
                        off[coarse.coarse_offsets[ci_u] + pos] += mat.off[k];
                    }
                }
            }
        }
        CoarseComplexMatrix { diag, off }
    }

    fn apply_vcycle_real(
        &self,
        mat: &RealGraphMatrix,
        coarse: &CoarseGraph,
        coarse_mat: &CoarseRealMatrix,
        rhs: &[f64],
        out: &mut [f64],
    ) {
        let n = mat.diag.len();
        out.fill(0.0);
        // Forward Gauss–Seidel pre-smooth.
        for i in 0..n {
            let d = mat.diag[i];
            if d == 0.0 {
                continue;
            }
            let mut sum = rhs[i];
            for k in self.offsets[i]..self.offsets[i + 1] {
                sum -= mat.off[k] * out[self.neighbors[k].0 as usize];
            }
            out[i] = sum / d;
        }
        // Restrict residual `r_c = P^T (rhs - A out)`.
        if coarse.coarse_count > 0 {
            let mut rc = vec![0.0_f64; coarse.coarse_count];
            for i in 0..n {
                let ci = coarse.cell_to_coarse[i];
                if ci == u32::MAX {
                    continue;
                }
                let mut ax_i = mat.diag[i] * out[i];
                for k in self.offsets[i]..self.offsets[i + 1] {
                    ax_i += mat.off[k] * out[self.neighbors[k].0 as usize];
                }
                rc[ci as usize] += rhs[i] - ax_i;
            }
            let ec = solve_coarse_real(coarse, coarse_mat, &rc);
            for i in 0..n {
                let ci = coarse.cell_to_coarse[i];
                if ci != u32::MAX {
                    out[i] += ec[ci as usize];
                }
            }
        }
        // Backward Gauss–Seidel post-smooth.
        for i in (0..n).rev() {
            let d = mat.diag[i];
            if d == 0.0 {
                continue;
            }
            let mut sum = rhs[i];
            for k in self.offsets[i]..self.offsets[i + 1] {
                sum -= mat.off[k] * out[self.neighbors[k].0 as usize];
            }
            out[i] = sum / d;
        }
    }

    fn apply_vcycle_complex(
        &self,
        mat: &ComplexGraphMatrix,
        coarse: &CoarseGraph,
        coarse_mat: &CoarseComplexMatrix,
        rhs: &[C64],
        out: &mut [C64],
    ) {
        let n = mat.diag.len();
        out.fill(C64::ZERO);
        for i in 0..n {
            let d = mat.diag[i];
            if d.norm_sq() == 0.0 {
                continue;
            }
            let mut sum = rhs[i];
            for k in self.offsets[i]..self.offsets[i + 1] {
                sum = sum.sub(out[self.neighbors[k].0 as usize].scale(mat.off[k]));
            }
            out[i] = sum.div(d);
        }
        if coarse.coarse_count > 0 {
            let mut rc = vec![C64::ZERO; coarse.coarse_count];
            for i in 0..n {
                let ci = coarse.cell_to_coarse[i];
                if ci == u32::MAX {
                    continue;
                }
                let mut ax_i = mat.diag[i].mul(out[i]);
                for k in self.offsets[i]..self.offsets[i + 1] {
                    ax_i = ax_i.add(out[self.neighbors[k].0 as usize].scale(mat.off[k]));
                }
                rc[ci as usize] = rc[ci as usize].add(rhs[i].sub(ax_i));
            }
            let ec = solve_coarse_complex(coarse, coarse_mat, &rc);
            for i in 0..n {
                let ci = coarse.cell_to_coarse[i];
                if ci != u32::MAX {
                    out[i] = out[i].add(ec[ci as usize]);
                }
            }
        }
        for i in (0..n).rev() {
            let d = mat.diag[i];
            if d.norm_sq() == 0.0 {
                continue;
            }
            let mut sum = rhs[i];
            for k in self.offsets[i]..self.offsets[i + 1] {
                sum = sum.sub(out[self.neighbors[k].0 as usize].scale(mat.off[k]));
            }
            out[i] = sum.div(d);
        }
    }
}

struct CoarseRealMatrix {
    diag: Vec<f64>,
    off: Vec<f64>,
}

struct CoarseComplexMatrix {
    diag: Vec<C64>,
    off: Vec<f64>,
}

fn solve_coarse_real(coarse: &CoarseGraph, mat: &CoarseRealMatrix, rhs: &[f64]) -> Vec<f64> {
    let nc = coarse.coarse_count;
    let mut x = vec![0.0_f64; nc];
    let b_norm = l2_norm_real(rhs);
    if b_norm == 0.0 {
        return x;
    }
    let spmv = |v: &[f64], out: &mut [f64]| {
        for i in 0..nc {
            let mut acc = mat.diag[i] * v[i];
            for k in coarse.coarse_offsets[i]..coarse.coarse_offsets[i + 1] {
                acc += mat.off[k] * v[coarse.coarse_neighbors[k] as usize];
            }
            out[i] = acc;
        }
    };
    let mut r = rhs.to_vec();
    let r_hat = r.clone();
    let mut p = vec![0.0_f64; nc];
    let mut v = vec![0.0_f64; nc];
    let mut s = vec![0.0_f64; nc];
    let mut t = vec![0.0_f64; nc];
    let mut y = vec![0.0_f64; nc];
    let mut z = vec![0.0_f64; nc];
    let mut rho_prev = 1.0_f64;
    let mut alpha = 1.0_f64;
    let mut omega = 1.0_f64;
    for iter in 1..=32 {
        let rho = dot_real(&r_hat, &r);
        if rho.abs() <= 1.0e-300 {
            break;
        }
        if iter == 1 {
            p.copy_from_slice(&r);
        } else {
            let beta = (rho / rho_prev) * (alpha / omega);
            for i in 0..nc {
                p[i] = r[i] + beta * (p[i] - omega * v[i]);
            }
        }
        for i in 0..nc {
            y[i] = if mat.diag[i] != 0.0 {
                p[i] / mat.diag[i]
            } else {
                0.0
            };
        }
        spmv(&y, &mut v);
        let r_hat_v = dot_real(&r_hat, &v);
        if r_hat_v.abs() <= 1.0e-300 {
            break;
        }
        alpha = rho / r_hat_v;
        for i in 0..nc {
            s[i] = r[i] - alpha * v[i];
        }
        if l2_norm_real(&s) <= 1.0e-2 * b_norm {
            for i in 0..nc {
                x[i] += alpha * y[i];
            }
            break;
        }
        for i in 0..nc {
            z[i] = if mat.diag[i] != 0.0 {
                s[i] / mat.diag[i]
            } else {
                0.0
            };
        }
        spmv(&z, &mut t);
        let tt = dot_real(&t, &t);
        if tt <= 1.0e-300 {
            for i in 0..nc {
                x[i] += alpha * y[i];
            }
            break;
        }
        omega = dot_real(&t, &s) / tt;
        for i in 0..nc {
            x[i] += alpha * y[i] + omega * z[i];
            r[i] = s[i] - omega * t[i];
        }
        if l2_norm_real(&r) <= 1.0e-2 * b_norm || omega.abs() <= 1.0e-300 {
            break;
        }
        rho_prev = rho;
    }
    x
}

fn solve_coarse_complex(coarse: &CoarseGraph, mat: &CoarseComplexMatrix, rhs: &[C64]) -> Vec<C64> {
    let nc = coarse.coarse_count;
    let mut x = vec![C64::ZERO; nc];
    let b_norm = l2_norm_complex(rhs);
    if b_norm == 0.0 {
        return x;
    }
    let spmv = |v: &[C64], out: &mut [C64]| {
        for i in 0..nc {
            let mut acc = mat.diag[i].mul(v[i]);
            for k in coarse.coarse_offsets[i]..coarse.coarse_offsets[i + 1] {
                acc = acc.add(v[coarse.coarse_neighbors[k] as usize].scale(mat.off[k]));
            }
            out[i] = acc;
        }
    };
    let mut r = rhs.to_vec();
    let r_hat = r.clone();
    let mut p = vec![C64::ZERO; nc];
    let mut v = vec![C64::ZERO; nc];
    let mut s = vec![C64::ZERO; nc];
    let mut t = vec![C64::ZERO; nc];
    let mut y = vec![C64::ZERO; nc];
    let mut z = vec![C64::ZERO; nc];
    let mut rho_prev = C64::ONE;
    let mut alpha = C64::ONE;
    let mut omega = C64::ONE;
    for iter in 1..=32 {
        let rho = dot_hermitian(&r_hat, &r);
        if rho.norm_sq() <= 1.0e-300 {
            break;
        }
        if iter == 1 {
            p.copy_from_slice(&r);
        } else {
            let beta = rho.div(rho_prev).mul(alpha.div(omega));
            for i in 0..nc {
                p[i] = r[i].add(beta.mul(p[i].sub(omega.mul(v[i]))));
            }
        }
        for i in 0..nc {
            y[i] = p[i].div(mat.diag[i]);
        }
        spmv(&y, &mut v);
        let r_hat_v = dot_hermitian(&r_hat, &v);
        if r_hat_v.norm_sq() <= 1.0e-300 {
            break;
        }
        alpha = rho.div(r_hat_v);
        for i in 0..nc {
            s[i] = r[i].sub(alpha.mul(v[i]));
        }
        if l2_norm_complex(&s) <= 1.0e-2 * b_norm {
            for i in 0..nc {
                x[i] = x[i].add(alpha.mul(y[i]));
            }
            break;
        }
        for i in 0..nc {
            z[i] = s[i].div(mat.diag[i]);
        }
        spmv(&z, &mut t);
        let tt = dot_hermitian(&t, &t);
        if tt.norm_sq() <= 1.0e-300 {
            for i in 0..nc {
                x[i] = x[i].add(alpha.mul(y[i]));
            }
            break;
        }
        omega = dot_hermitian(&t, &s).div(tt);
        for i in 0..nc {
            x[i] = x[i].add(alpha.mul(y[i])).add(omega.mul(z[i]));
            r[i] = s[i].sub(omega.mul(t[i]));
        }
        if l2_norm_complex(&r) <= 1.0e-2 * b_norm || omega.norm_sq() <= 1.0e-300 {
            break;
        }
        rho_prev = rho;
    }
    x
}

/// Deterministic greedy 2-hop graph aggregation producing `~n / 18` coarse nodes.
fn build_coarse_graph(
    offsets: &[usize],
    neighbors: &[(u32, u32, f32)],
    n: usize,
    active: Option<&[bool]>,
) -> CoarseGraph {
    let is_active = |i: usize| active.is_none_or(|mask| mask[i]);
    let mut cell_to_coarse = vec![u32::MAX; n];
    let mut coarse_count = 0u32;
    let mut frontier = Vec::new();
    for seed in 0..n {
        if !is_active(seed) || cell_to_coarse[seed] != u32::MAX {
            continue;
        }
        let c = coarse_count;
        coarse_count += 1;
        cell_to_coarse[seed] = c;
        frontier.clear();
        for &(nb, _, _) in &neighbors[offsets[seed]..offsets[seed + 1]] {
            let u = nb as usize;
            if is_active(u) && cell_to_coarse[u] == u32::MAX {
                cell_to_coarse[u] = c;
                frontier.push(u);
            }
        }
        for &u in &frontier {
            for &(nb, _, _) in &neighbors[offsets[u]..offsets[u + 1]] {
                let v = nb as usize;
                if is_active(v) && cell_to_coarse[v] == u32::MAX {
                    cell_to_coarse[v] = c;
                }
            }
        }
    }

    let nc = coarse_count as usize;
    let mut adj: Vec<Vec<u32>> = vec![Vec::new(); nc];
    for i in 0..n {
        let ci = cell_to_coarse[i];
        if ci == u32::MAX {
            continue;
        }
        for &(nb, _, _) in &neighbors[offsets[i]..offsets[i + 1]] {
            let cj = cell_to_coarse[nb as usize];
            if cj != u32::MAX && cj != ci {
                adj[ci as usize].push(cj);
            }
        }
    }
    let mut coarse_offsets = Vec::with_capacity(nc + 1);
    let mut coarse_neighbors = Vec::new();
    for row in &mut adj {
        row.sort_unstable();
        row.dedup();
        coarse_offsets.push(coarse_neighbors.len());
        coarse_neighbors.extend_from_slice(row);
    }
    coarse_offsets.push(coarse_neighbors.len());
    CoarseGraph {
        coarse_count: nc,
        cell_to_coarse,
        coarse_offsets,
        coarse_neighbors,
    }
}

#[inline]
pub(super) fn project_tangent(vector: [f64; 3], radial: [f64; 3]) -> [f64; 3] {
    let r = dot(vector, radial);
    [
        vector[0] - r * radial[0],
        vector[1] - r * radial[1],
        vector[2] - r * radial[2],
    ]
}

#[inline]
fn dot_real(a: &[f64], b: &[f64]) -> f64 {
    let mut s = 0.0_f64;
    for i in 0..a.len() {
        s += a[i] * b[i];
    }
    s
}

#[inline]
fn l2_norm_real(a: &[f64]) -> f64 {
    dot_real(a, a).sqrt()
}

#[inline]
fn dot_hermitian(a: &[C64], b: &[C64]) -> C64 {
    let mut s = C64::ZERO;
    for i in 0..a.len() {
        s = s.add(a[i].conj().mul(b[i]));
    }
    s
}

#[inline]
fn l2_norm_complex(a: &[C64]) -> f64 {
    let mut s = 0.0_f64;
    for v in a {
        s += v.norm_sq();
    }
    s.sqrt()
}
