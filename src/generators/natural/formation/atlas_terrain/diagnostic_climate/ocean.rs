//! Stommel (1948) wind-driven barotropic ocean gyre streamfunction, geostrophic
//! sea-surface height anomaly, surface Ekman wind drift, and discretely
//! divergence-free ocean heat fluxes.

use super::super::AtlasGenerationError;
use super::topology::{project_tangent, LinearSolveStats, RealGraphMatrix, VoronoiTopology};
use crate::engine::BuildCancellation;
use crate::world::natural::{
    neutral_surface_momentum_transfer_velocity_m_s, ClimateLayerLayout, ClimateLayerRole,
    ClimateModelProfile, DIAGNOSTIC_LINEAR_RELATIVE_TOLERANCE, DIAGNOSTIC_OCEAN_CURRENT_CAP_M_S,
    DIAGNOSTIC_OCEAN_EKMAN_DEFLECTION_RAD, DIAGNOSTIC_OCEAN_EKMAN_DRIFT_RATIO,
    DIAGNOSTIC_SSH_CAP_M, DIAGNOSTIC_STOMMEL_BOTTOM_FRICTION_S_INV,
    DIAGNOSTIC_STOMMEL_GYRE_DEPTH_M, EARTH_ROTATION_RATE_RAD_S, P4_REFERENCE_AIR_DENSITY_KG_M3,
    STANDARD_GRAVITY_M_S2,
};
use crate::world::spatial::{cross, dot};

/// Output of the annual Stommel (1948) ocean gyre solve.
pub(super) struct OceanGyreSolution {
    pub(super) geostrophic_current_m_s: Vec<[f64; 3]>,
    pub(super) ssh_anomaly_m: Vec<f32>,
    /// Discretely divergence-free edge heat-capacity transport `C_mix * (psi_start - psi_end)`
    /// in `W K^-1` (positive from `edge_cells[0]` to `edge_cells[1]`, strictly zero on coasts).
    pub(super) edge_heat_flux_w_k: Vec<f64>,
    pub(super) stats: LinearSolveStats,
}

/// Solves `-r nabla^2 psi - beta d(psi)/dx = -(1 / (rho_0 H_gyre)) (nabla x tau)_z`
/// on ocean cells with Dirichlet `psi = 0` on published land cells (Stommel 1948;
/// Vallis 2017 §14.1.2).
pub(super) fn solve_stommel_gyre(
    topo: &VoronoiTopology,
    published_land: &[bool],
    wind_m_s: &[[f64; 3]],
    ocean_coarse: &super::topology::CoarseGraph,
    cancellation: &BuildCancellation,
) -> Result<OceanGyreSolution, AtlasGenerationError> {
    let n = topo.areas_m2.len();
    let layout = ClimateLayerLayout::canonical(ClimateModelProfile::DiagnosticSeasonalV1);
    let mixed = layout
        .layers()
        .iter()
        .find(|layer| layer.role() == ClimateLayerRole::OceanMixedLayer)
        .expect("DiagnosticSeasonalV1 declares OceanMixedLayer");
    let rho_w = mixed.density_kg_m3();
    let h_mix = mixed.reference_thickness_m();
    let c_w = mixed.heat_capacity_j_kg_k();
    let c_mix_j_m2_k = rho_w * h_mix * c_w;

    // Wind stress tau = rho_air * (C_D |u|) * u using Large & Yeager (2004) SSOT.
    let mut stress = vec![[0.0_f64; 3]; n];
    for i in 0..n {
        let u = wind_m_s[i];
        let speed = (u[0] * u[0] + u[1] * u[1] + u[2] * u[2]).sqrt();
        let cd_u = neutral_surface_momentum_transfer_velocity_m_s(speed);
        let factor = P4_REFERENCE_AIR_DENSITY_KG_M3 * cd_u;
        stress[i] = [u[0] * factor, u[1] * factor, u[2] * factor];
    }
    let curl_tau = topo.curl_radial(&stress);

    // Assemble positive-diagonal M-matrix for `-r nabla^2 psi - beta d(psi)/dx`.
    let r_drag = DIAGNOSTIC_STOMMEL_BOTTOM_FRICTION_S_INV;
    let inv_rho_h = 1.0 / (rho_w * DIAGNOSTIC_STOMMEL_GYRE_DEPTH_M);
    let mut diag = vec![0.0_f64; n];
    let mut off = vec![0.0_f64; topo.neighbors.len()];
    let mut rhs = vec![0.0_f64; n];

    for i in 0..n {
        if published_land[i] {
            diag[i] = 1.0;
            rhs[i] = 0.0;
            continue;
        }
        let beta_i = 2.0 * EARTH_ROTATION_RATE_RAD_S * topo.cell_lat_rad[i].cos() / topo.radius_m;
        let east_i = topo.cell_east[i];
        let mut d = 0.0_f64;
        for k in topo.offsets[i]..topo.offsets[i + 1] {
            let (j_u32, edge_idx_u32, sign) = topo.neighbors[k];
            let j = j_u32 as usize;
            let e = edge_idx_u32 as usize;
            let diff_g = r_drag * topo.edge_geom_factor[e];
            d += diff_g;
            if !published_land[j] {
                off[k] -= diff_g;
            }
            let beta_j =
                2.0 * EARTH_ROTATION_RATE_RAD_S * topo.cell_lat_rad[j].cos() / topo.radius_m;
            let beta_mid = 0.5 * (beta_i + beta_j);
            let east_j = topo.cell_east[j];
            let east_mid = [
                0.5 * (east_i[0] + east_j[0]),
                0.5 * (east_i[1] + east_j[1]),
                0.5 * (east_i[2] + east_j[2]),
            ];
            let n_out = [
                topo.edge_normals[e][0] * f64::from(sign),
                topo.edge_normals[e][1] * f64::from(sign),
                topo.edge_normals[e][2] * f64::from(sign),
            ];
            let flux = -topo.edge_lengths_m[e] * beta_mid * dot(east_mid, n_out);
            if flux >= 0.0 {
                d += flux;
            } else if !published_land[j] {
                off[k] += flux;
            }
        }
        diag[i] = d.max(1.0e-18);
        rhs[i] = -topo.areas_m2[i] * inv_rho_h * curl_tau[i];
    }

    let mat = RealGraphMatrix { diag, off };
    let zero_guess = vec![0.0_f64; n];
    let (psi, stats) = topo.solve_real_bicgstab(
        &mat,
        &rhs,
        &zero_guess,
        ocean_coarse,
        DIAGNOSTIC_LINEAR_RELATIVE_TOLERANCE,
        "stommel-gyre",
        cancellation,
    )?;

    // Vertex streamfunction (strictly zero on any vertex touching land) for exact
    // discretely divergence-free ocean heat fluxes `C_mix * (psi_start - psi_end)`.
    let mut vertex_sum = vec![0.0_f64; topo.vertex_count];
    let mut vertex_count = vec![0u32; topo.vertex_count];
    let mut vertex_touches_land = vec![false; topo.vertex_count];
    for (e, &[a, b]) in topo.edge_cells.iter().enumerate() {
        let [v0, v1] = topo.edge_ccw_vertices[e];
        for cell in [a as usize, b as usize] {
            let land = published_land[cell];
            for v in [v0 as usize, v1 as usize] {
                if land {
                    vertex_touches_land[v] = true;
                } else {
                    vertex_sum[v] += psi[cell];
                    vertex_count[v] += 1;
                }
            }
        }
    }
    let mut vertex_psi = vec![0.0_f64; topo.vertex_count];
    for v in 0..topo.vertex_count {
        if !vertex_touches_land[v] && vertex_count[v] > 0 {
            vertex_psi[v] = vertex_sum[v] / f64::from(vertex_count[v]);
        }
    }
    let mut edge_heat_flux_w_k = vec![0.0_f64; topo.edge_cells.len()];
    for (e, &[a, b]) in topo.edge_cells.iter().enumerate() {
        if !published_land[a as usize] && !published_land[b as usize] {
            let [v_start, v_end] = topo.edge_ccw_vertices[e];
            edge_heat_flux_w_k[e] =
                c_mix_j_m2_k * (vertex_psi[v_start as usize] - vertex_psi[v_end as usize]);
        }
    }

    let grad_psi = topo.gradient_tangent(&psi);
    let mut geostrophic_current_m_s = Vec::with_capacity(n);
    let mut ssh_anomaly_m = Vec::with_capacity(n);
    for i in 0..n {
        if published_land[i] {
            geostrophic_current_m_s.push([0.0; 3]);
            ssh_anomaly_m.push(0.0);
        } else {
            let u = project_tangent(cross(topo.cell_radial[i], grad_psi[i]), topo.cell_radial[i]);
            geostrophic_current_m_s.push(u);
            let f_cor = 2.0 * EARTH_ROTATION_RATE_RAD_S * topo.cell_lat_rad[i].sin();
            let ssh = (f_cor / STANDARD_GRAVITY_M_S2 * psi[i])
                .clamp(-DIAGNOSTIC_SSH_CAP_M, DIAGNOSTIC_SSH_CAP_M);
            ssh_anomaly_m.push(ssh as f32);
        }
    }

    Ok(OceanGyreSolution {
        geostrophic_current_m_s,
        ssh_anomaly_m,
        edge_heat_flux_w_k,
        stats,
    })
}

/// Combines the steady geostrophic Stommel gyre current with monthly wind-driven
/// surface Ekman drift (Vallis 2017 §2.12), strictly zero on published land cells.
pub(super) fn surface_current_with_ekman(
    topo: &VoronoiTopology,
    published_land: &[bool],
    geostrophic_current: &[[f64; 3]],
    month_wind: &[[f64; 3]],
) -> Vec<[f32; 3]> {
    let n = topo.areas_m2.len();
    let mut current = Vec::with_capacity(n);
    for i in 0..n {
        if published_land[i] {
            current.push([0.0; 3]);
            continue;
        }
        let east = topo.cell_east[i];
        let north = topo.cell_north[i];
        let radial = topo.cell_radial[i];
        let u_e = dot(month_wind[i], east);
        let u_n = dot(month_wind[i], north);
        let hemi = if topo.cell_lat_rad[i] >= 0.0 {
            1.0
        } else {
            -1.0
        };
        let (sin_a, cos_a) = (hemi * DIAGNOSTIC_OCEAN_EKMAN_DEFLECTION_RAD).sin_cos();
        let ek_e = DIAGNOSTIC_OCEAN_EKMAN_DRIFT_RATIO * (u_e * cos_a + u_n * sin_a);
        let ek_n = DIAGNOSTIC_OCEAN_EKMAN_DRIFT_RATIO * (-u_e * sin_a + u_n * cos_a);
        let raw = [
            geostrophic_current[i][0] + ek_e * east[0] + ek_n * north[0],
            geostrophic_current[i][1] + ek_e * east[1] + ek_n * north[1],
            geostrophic_current[i][2] + ek_e * east[2] + ek_n * north[2],
        ];
        let u = project_tangent(raw, radial);
        let speed = (u[0] * u[0] + u[1] * u[1] + u[2] * u[2]).sqrt();
        let scale = if speed > DIAGNOSTIC_OCEAN_CURRENT_CAP_M_S {
            DIAGNOSTIC_OCEAN_CURRENT_CAP_M_S / speed
        } else {
            1.0
        };
        current.push([
            (u[0] * scale) as f32,
            (u[1] * scale) as f32,
            (u[2] * scale) as f32,
        ]);
    }
    current
}
