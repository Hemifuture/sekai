//! Conservative upwind + transient-eddy diffusive finite-volume moisture balance
//! solved by Semismooth Newton (Hintermüller, Ito & Kunisch 2002) with 2-level
//! Galerkin-preconditioned BiCGSTAB, Sundqvist (1978) / Trenberth (1998) subgrid
//! condensation, SSOT large-scale saturation condensation, Bolton-LCL Smith &
//! Barstad (2004) orographic condensation + hydrometeor fallout advection, and
//! Priestley–Taylor / Budyko–Fu land evapotranspiration.

use super::super::{check_cancelled, AtlasGenerationError};
use super::topology::{LinearSolveStats, RealGraphMatrix, VoronoiTopology};
use crate::engine::BuildCancellation;
use crate::world::natural::{
    budyko_fu_evaporation_fraction, lcl_adjusted_orographic_condensation_kg_m2_s,
    priestley_taylor_pet_mm_day, saturation_specific_humidity_kg_kg,
    BULK_MOISTURE_TRANSFER_COEFFICIENT, DIAGNOSTIC_EDDY_MOISTURE_DIFFUSIVITY_M2_S,
    DIAGNOSTIC_LINEAR_RELATIVE_TOLERANCE, DIAGNOSTIC_MOISTURE_NEWTON_MAX_PASSES,
    DIAGNOSTIC_MONTHLY_MEAN_WIND_FLOOR_M_S, DIAGNOSTIC_SMITH_BARSTAD_FALLOUT_SECONDS,
    DIAGNOSTIC_SUBGRID_CONDENSATION_RH_THRESHOLD, DIAGNOSTIC_VAPOR_RESIDENCE_SECONDS,
    MEAN_SOLAR_DAY_SECONDS, P4_LARGE_SCALE_CONDENSATION_RELATIVE_HUMIDITY,
    P4_LARGE_SCALE_CONDENSATION_RELAXATION_SECONDS, P4_MAX_SPECIFIC_HUMIDITY_KG_KG,
    P4_REFERENCE_AIR_DENSITY_KG_M3, REFERENCE_SURFACE_RELATIVE_HUMIDITY,
    SEAWATER_SATURATION_VAPOR_PRESSURE_FRACTION,
};
use crate::world::spatial::dot;

/// Inexact-Newton inner tolerance while the active set is still settling (Eisenstat & Walker 1996).
const MOISTURE_INEXACT_NEWTON_TOL: f64 = 1.0e-4;

/// Converged monthly hydrological state on the source Voronoi mesh.
pub(super) struct MonthMoistureSolution {
    pub(super) humidity: Vec<f32>,
    pub(super) evaporation_mm_day: Vec<f32>,
    pub(super) precipitation_mm_day: Vec<f32>,
    pub(super) orographic_mm_day: Vec<f32>,
    pub(super) mean_evap_mm_day: f64,
    pub(super) mean_precip_mm_day: f64,
    pub(super) newton_passes: u64,
    pub(super) linear_stats: LinearSolveStats,
}

#[allow(clippy::too_many_arguments)]
pub(super) fn solve_month_moisture(
    topo: &VoronoiTopology,
    air_temp_c: &[f32],
    sst_c: &[f32],
    asr_w_m2: &[f64],
    ocean_fraction: &[f64],
    dry_fraction: &[f64],
    near_wind_f64: &[[f64; 3]],
    wind_speed: &[f64],
    moisture_column_kg_m2: f64,
    moisture_scale: f64,
    cancellation: &BuildCancellation,
) -> Result<MonthMoistureSolution, AtlasGenerationError> {
    let n = topo.areas_m2.len();
    let e_count = topo.edge_lengths_m.len();

    let mut edge_adv_flux = vec![0.0_f64; e_count];
    let mut edge_diff_cond = vec![0.0_f64; e_count];
    let mut edge_cloud_adv = vec![0.0_f64; e_count];
    let diff_prefactor = moisture_column_kg_m2 * DIAGNOSTIC_EDDY_MOISTURE_DIFFUSIVITY_M2_S;
    for e in 0..e_count {
        let [a, b] = topo.edge_cells[e];
        let ua = near_wind_f64[a as usize];
        let ub = near_wind_f64[b as usize];
        let u_mid = [
            0.5 * (ua[0] + ub[0]),
            0.5 * (ua[1] + ub[1]),
            0.5 * (ua[2] + ub[2]),
        ];
        let un = dot(u_mid, topo.edge_normals[e]);
        edge_cloud_adv[e] = topo.edge_lengths_m[e] * un;
        edge_adv_flux[e] = moisture_column_kg_m2 * edge_cloud_adv[e];
        edge_diff_cond[e] = diff_prefactor * topo.edge_geom_factor[e];
    }

    let mut base_diag = vec![0.0_f64; n];
    let mut off = vec![0.0_f64; topo.neighbors.len()];
    for i in 0..n {
        let mut d = 0.0_f64;
        for k in topo.offsets[i]..topo.offsets[i + 1] {
            let (_, edge_idx_u32, sign) = topo.neighbors[k];
            let e = edge_idx_u32 as usize;
            let flux = edge_adv_flux[e] * f64::from(sign);
            let diff = edge_diff_cond[e];
            if flux >= 0.0 {
                d += flux + diff;
                off[k] = -diff;
            } else {
                d += diff;
                off[k] = flux - diff;
            }
        }
        base_diag[i] = d;
    }

    let mut q_sub_thresh = Vec::with_capacity(n);
    let mut q_sat_thresh = Vec::with_capacity(n);
    let mut q_sat_sea = Vec::with_capacity(n);
    let mut evap_coeff = Vec::with_capacity(n);
    let mut w_oro = Vec::with_capacity(n);
    let mut pet_mm_day = Vec::with_capacity(n);
    let mut q = Vec::with_capacity(n);
    let mut land_et_fraction = Vec::with_capacity(n);
    let mut k_oro_rate = vec![0.0_f64; n];

    for i in 0..n {
        let t_air = f64::from(air_temp_c[i]);
        let qs_air = saturation_specific_humidity_kg_kg(t_air);
        let qs_sea = SEAWATER_SATURATION_VAPOR_PRESSURE_FRACTION
            * saturation_specific_humidity_kg_kg(f64::from(sst_c[i]));
        q_sub_thresh.push(DIAGNOSTIC_SUBGRID_CONDENSATION_RH_THRESHOLD * qs_air);
        q_sat_thresh.push(P4_LARGE_SCALE_CONDENSATION_RELATIVE_HUMIDITY * qs_air);
        q_sat_sea.push(qs_sea);

        let bulk_speed = wind_speed[i].max(DIAGNOSTIC_MONTHLY_MEAN_WIND_FLOOR_M_S);
        evap_coeff.push(
            ocean_fraction[i]
                * moisture_scale
                * BULK_MOISTURE_TRANSFER_COEFFICIENT
                * P4_REFERENCE_AIR_DENSITY_KG_M3
                * bulk_speed,
        );
        w_oro.push(dot(near_wind_f64[i], topo.terrain_gradient[i]).max(0.0));
        pet_mm_day.push(priestley_taylor_pet_mm_day(t_air, asr_w_m2[i]));
        q.push((REFERENCE_SURFACE_RELATIVE_HUMIDITY * qs_air).min(P4_MAX_SPECIFIC_HUMIDITY_KG_KG));
        land_et_fraction.push(0.5 * dry_fraction[i]);
    }

    let mut sub_active = vec![false; n];
    let mut sat_active = vec![false; n];
    let mut evap_active = vec![true; n];
    for i in 0..n {
        sub_active[i] = q[i] > q_sub_thresh[i];
        sat_active[i] = q[i] > q_sat_thresh[i];
        evap_active[i] = evap_coeff[i] > 0.0 && q[i] < q_sat_sea[i];
    }

    // Sundqvist (1978) fractional subgrid condensation above RH_0 = 0.45 normalized by
    // `(1 - RH_0)` so turnover at saturation equals the exact Trenberth (1998) residence time.
    let inv_tau_sub = 1.0
        / (DIAGNOSTIC_VAPOR_RESIDENCE_SECONDS
            * (1.0 - DIAGNOSTIC_SUBGRID_CONDENSATION_RH_THRESHOLD));
    let inv_tau_sat = 1.0 / P4_LARGE_SCALE_CONDENSATION_RELAXATION_SECONDS;
    let max_passes = DIAGNOSTIC_MOISTURE_NEWTON_MAX_PASSES as usize;
    let mut total_stats = LinearSolveStats::default();
    let mut newton_passes = 0u64;
    let mut tight_converged = false;

    for pass in 0..max_passes {
        check_cancelled(cancellation)?;
        newton_passes = (pass + 1) as u64;

        if pass < 5 {
            for i in 0..n {
                let qi = q[i];
                if w_oro[i] > 0.0 && qi > 1.0e-12 {
                    let s_oro = lcl_adjusted_orographic_condensation_kg_m2_s(
                        qi,
                        f64::from(air_temp_c[i]),
                        w_oro[i],
                        wind_speed[i],
                        topo.areas_m2[i],
                    );
                    k_oro_rate[i] = (s_oro / (moisture_column_kg_m2 * qi)).max(0.0);
                } else {
                    k_oro_rate[i] = 0.0;
                }
                if dry_fraction[i] > 0.0 {
                    let p_sub_kg =
                        (qi - q_sub_thresh[i]).max(0.0) * inv_tau_sub * moisture_column_kg_m2;
                    let p_sat_kg =
                        (qi - q_sat_thresh[i]).max(0.0) * inv_tau_sat * moisture_column_kg_m2;
                    let p_oro_kg = k_oro_rate[i] * moisture_column_kg_m2 * qi;
                    let p_mm = (p_sub_kg + p_sat_kg + p_oro_kg) * MEAN_SOLAR_DAY_SECONDS;
                    let target_et =
                        dry_fraction[i] * budyko_fu_evaporation_fraction(pet_mm_day[i], p_mm);
                    land_et_fraction[i] = if pass == 0 {
                        target_et
                    } else {
                        0.5 * land_et_fraction[i] + 0.5 * target_et
                    };
                } else {
                    land_et_fraction[i] = 0.0;
                }
            }
        }

        let mut diag = vec![0.0_f64; n];
        let mut rhs = vec![0.0_f64; n];
        for i in 0..n {
            let area = topo.areas_m2[i];
            let one_minus_et = (1.0 - land_et_fraction[i]).max(0.0);
            let mut d = base_diag[i] + one_minus_et * k_oro_rate[i] * moisture_column_kg_m2 * area;
            let mut b = 0.0_f64;
            if sub_active[i] {
                let c_sub = one_minus_et * moisture_column_kg_m2 * area * inv_tau_sub;
                d += c_sub;
                b += c_sub * q_sub_thresh[i];
            }
            if sat_active[i] {
                let c_sat = one_minus_et * moisture_column_kg_m2 * area * inv_tau_sat;
                d += c_sat;
                b += c_sat * q_sat_thresh[i];
            }
            if evap_active[i] {
                let c_evap = evap_coeff[i] * area;
                d += c_evap;
                b += c_evap * q_sat_sea[i];
            }
            diag[i] = d.max(1.0e-18);
            rhs[i] = b;
        }

        let mat = RealGraphMatrix {
            diag,
            off: off.clone(),
        };
        let is_tight_pass = tight_converged || pass >= 4 || pass + 1 == max_passes;
        let tol = if is_tight_pass {
            DIAGNOSTIC_LINEAR_RELATIVE_TOLERANCE
        } else {
            MOISTURE_INEXACT_NEWTON_TOL
        };
        let (q_next, stats) = topo.solve_real_bicgstab(
            &mat,
            &rhs,
            &q,
            &topo.global_coarse,
            tol,
            "moisture-newton",
            cancellation,
        )?;
        // Record true final residual only on tight passes so solve_report reflects converged accuracy.
        if is_tight_pass {
            total_stats.merge(stats);
        } else {
            total_stats.iterations = total_stats.iterations.saturating_add(stats.iterations);
            total_stats.initial_residual = total_stats.initial_residual.max(stats.initial_residual);
        }

        let mut flips = 0usize;
        for i in 0..n {
            let qi = q_next[i].clamp(0.0, P4_MAX_SPECIFIC_HUMIDITY_KG_KG);
            q[i] = qi;
            let new_sub = qi > q_sub_thresh[i];
            let new_sat = qi > q_sat_thresh[i];
            let new_evap = evap_coeff[i] > 0.0 && qi < q_sat_sea[i];
            if new_sub != sub_active[i] || new_sat != sat_active[i] || new_evap != evap_active[i] {
                flips += 1;
                sub_active[i] = new_sub;
                sat_active[i] = new_sat;
                evap_active[i] = new_evap;
            }
        }
        if flips == 0 && is_tight_pass {
            break;
        }
        if flips == 0 && pass >= 3 {
            tight_converged = true;
        }
    }

    let mut s_oro_kg = vec![0.0_f64; n];
    let mut p_non_oro_kg = vec![0.0_f64; n];
    for i in 0..n {
        let qi = q[i];
        let p_sub = (qi - q_sub_thresh[i]).max(0.0) * inv_tau_sub * moisture_column_kg_m2;
        let p_sat = (qi - q_sat_thresh[i]).max(0.0) * inv_tau_sat * moisture_column_kg_m2;
        p_non_oro_kg[i] = p_sub + p_sat;
        s_oro_kg[i] = k_oro_rate[i] * moisture_column_kg_m2 * qi;
    }

    // Smith & Barstad (2004) conservative upwind hydrometeor conversion & fallout advection.
    let p_oro_kg_vec = advect_orographic_fallout(topo, &edge_cloud_adv, &s_oro_kg);

    let mut humidity = Vec::with_capacity(n);
    let mut evaporation_mm_day = Vec::with_capacity(n);
    let mut precipitation_mm_day = Vec::with_capacity(n);
    let mut orographic_mm_day = Vec::with_capacity(n);
    let mut evap_area_sum = 0.0_f64;
    let mut precip_area_sum = 0.0_f64;

    for i in 0..n {
        let qi = q[i];
        let p_vapor_sink_kg = p_non_oro_kg[i] + s_oro_kg[i];
        let p_total_kg = p_non_oro_kg[i] + p_oro_kg_vec[i];
        let e_ocean_kg = evap_coeff[i] * (q_sat_sea[i] - qi).max(0.0);
        let e_land_kg = land_et_fraction[i] * p_vapor_sink_kg;
        let e_total_kg = e_ocean_kg + e_land_kg;

        let p_mm = p_total_kg * MEAN_SOLAR_DAY_SECONDS;
        let p_oro_mm = (p_oro_kg_vec[i] * MEAN_SOLAR_DAY_SECONDS).min(p_mm);
        let e_mm = e_total_kg * MEAN_SOLAR_DAY_SECONDS;

        humidity.push(qi as f32);
        evaporation_mm_day.push(e_mm as f32);
        precipitation_mm_day.push(p_mm as f32);
        orographic_mm_day.push(p_oro_mm as f32);
        evap_area_sum += e_mm * topo.areas_m2[i];
        precip_area_sum += p_mm * topo.areas_m2[i];
    }

    Ok(MonthMoistureSolution {
        humidity,
        evaporation_mm_day,
        precipitation_mm_day,
        orographic_mm_day,
        mean_evap_mm_day: evap_area_sum / topo.total_area_m2,
        mean_precip_mm_day: precip_area_sum / topo.total_area_m2,
        newton_passes,
        linear_stats: total_stats,
    })
}

fn advect_orographic_fallout(
    topo: &VoronoiTopology,
    edge_cloud_adv: &[f64],
    s_oro_kg: &[f64],
) -> Vec<f64> {
    let n = topo.areas_m2.len();
    let inv_tau = 1.0 / DIAGNOSTIC_SMITH_BARSTAD_FALLOUT_SECONDS;
    let mut wc = vec![0.0_f64; n];
    for i in 0..n {
        wc[i] = s_oro_kg[i] * DIAGNOSTIC_SMITH_BARSTAD_FALLOUT_SECONDS;
    }
    for sweep in 0..64 {
        let mut max_delta = 0.0_f64;
        let reverse = sweep % 2 == 1;
        for step in 0..n {
            let i = if reverse { n - 1 - step } else { step };
            let area = topo.areas_m2[i];
            let mut outflow = area * inv_tau;
            let mut inflow = s_oro_kg[i] * area;
            for &(j, edge_idx, sign) in &topo.neighbors[topo.offsets[i]..topo.offsets[i + 1]] {
                let flux = edge_cloud_adv[edge_idx as usize] * f64::from(sign);
                if flux >= 0.0 {
                    outflow += flux;
                } else {
                    inflow += (-flux) * wc[j as usize];
                }
            }
            let next = (inflow / outflow).max(0.0);
            let scale = wc[i].max(next).max(1.0e-12);
            max_delta = max_delta.max((next - wc[i]).abs() / scale);
            wc[i] = next;
        }
        if max_delta < 1.0e-11 {
            break;
        }
    }
    wc.into_iter().map(|w| w * inv_tau).collect()
}
