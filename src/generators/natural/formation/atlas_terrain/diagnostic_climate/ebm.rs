//! Converged periodic 12-month Fourier Energy Balance Model (North 1975;
//! North & Coakley 1979; North, Cahalan & Coakley 1981; Sellers 1969) with
//! coupled snow/ice albedo feedback, conservative Stommel ocean heat transport,
//! and consistent linearized OLR.

use std::f64::consts::TAU;

#[cfg(any(not(target_arch = "wasm32"), target_feature = "atomics"))]
use rayon::prelude::*;

use super::super::super::global_circulation::{daily_mean_insolation, LIQUID_MIXED_LAYER_MIN_C};
use super::super::{check_cancelled, AtlasGenerationError};
use super::topology::{
    ComplexGraphMatrix, LinearSolveStats, RealBicgstabScratch, VoronoiTopology, C64,
};
use crate::engine::BuildCancellation;
use crate::world::natural::{
    absorbed_shortwave_w_m2, gray_equilibrium_surface_temperature_c, gray_longwave_slope_w_m2_k,
    linearized_outgoing_longwave_w_m2, planetary_albedo_from_surface,
    sea_ice_heat_exchange_fraction, ClimateLayerLayout, ClimateLayerRole, ClimateModelProfile,
    CLIMATE_MONTH_COUNT, CLIMATE_OROGRAPHIC_LAPSE_RATE_C_PER_M, CLIMATOLOGICAL_YEAR_SECONDS,
    DIAGNOSTIC_ALBEDO_PICARD_PASSES, DIAGNOSTIC_EBM_MERIDIONAL_DIFFUSIVITY_W_M2_K,
    DIAGNOSTIC_LINEAR_RELATIVE_TOLERANCE, DIAGNOSTIC_SNOW_ICE_ALBEDO_FULL_C,
    DIAGNOSTIC_SNOW_ICE_ALBEDO_ONSET_C, P4_AIR_TARGET_RANGE_C, P4_SEA_ICE_SURFACE_ALBEDO,
    P4_SURFACE_TARGET_RANGE_C,
};

/// Result of the converged periodic seasonal EBM across all 12 climatological months.
pub(super) struct EbmSolution {
    /// Annual-mean sea-level equivalent temperature `T_sl_ann(i)` in `°C`.
    pub(super) t_sl_annual: Vec<f64>,
    /// Sea-level equivalent temperature `T_sl(m, i)` in `°C`, month-major `[12][n]`.
    pub(super) t_sl_by_month: Vec<Vec<f64>>,
    /// Elevation-adjusted near-surface air temperature in `°C`, month-major `[12][n]`.
    pub(super) air_temp_c_by_month: Vec<Vec<f32>>,
    /// Sea-surface temperature in `°C`, month-major `[12][n]`.
    pub(super) sst_c_by_month: Vec<Vec<f32>>,
    /// Absorbed shortwave radiation in `W m^-2`, month-major `[12][n]`.
    pub(super) asr_by_month: Vec<Vec<f64>>,
    /// Annual-mean absorbed shortwave radiation per cell in `W m^-2`.
    pub(super) annual_asr: Vec<f64>,
    /// Consistent linearized OLR in `W m^-2`, month-major `[12][n]`.
    pub(super) olr_by_month: Vec<Vec<f32>>,
    /// Settled annual surface albedo including snow/ice feedback.
    pub(super) surface_albedo: Vec<f32>,
    pub(super) planetary_albedo_global_mean: f64,
    pub(super) annual_asr_global_mean_w_m2: f64,
    pub(super) annual_olr_global_mean_w_m2: f64,
    pub(super) stats: LinearSolveStats,
}

/// Solves the coupled periodic seasonal EBM in Fourier space (`k = 0..=6`):
/// - `k = 0` (annual mean) solves `(B_i A_i + L_diff + A_ocean) T_0 = B_i A_i T_eq_ann`
///   iterated for `DIAGNOSTIC_ALBEDO_PICARD_PASSES` passes to settle the snow/ice albedo line.
/// - `k = 1..=6` (seasonal harmonics) solve `(B_i A_i + i * omega_k * C_i * A_i + L_diff) T_k = A_i ASR_k`
///   in parallel across harmonics, preserving crisp land/ocean continentality and phase lag.
#[allow(clippy::too_many_arguments)]
pub(super) fn solve_periodic_ebm(
    topo: &VoronoiTopology,
    base_albedo: &[f64],
    orography_m: &[f64],
    ocean_fraction: &[f64],
    declinations: &[f64; CLIMATE_MONTH_COUNT],
    temperature_offset_c: f64,
    ocean_edge_heat_flux_w_k: &[f64],
    cancellation: &BuildCancellation,
) -> Result<EbmSolution, AtlasGenerationError> {
    let n = topo.areas_m2.len();
    let layout = ClimateLayerLayout::canonical(ClimateModelProfile::DiagnosticSeasonalV1);
    let layer_heat_capacity = |role: ClimateLayerRole| -> f64 {
        let layer = layout
            .layers()
            .iter()
            .find(|l| l.role() == role)
            .expect("DiagnosticSeasonalV1 declares thermal storage layer");
        layer.density_kg_m3() * layer.reference_thickness_m() * layer.heat_capacity_j_kg_k()
    };
    let c_air = layer_heat_capacity(ClimateLayerRole::LowerAtmosphere);
    let c_mix = layer_heat_capacity(ClimateLayerRole::OceanMixedLayer);
    let diff_w_k = DIAGNOSTIC_EBM_MERIDIONAL_DIFFUSIVITY_W_M2_K * topo.radius_m * topo.radius_m;

    // Precompute daily-mean insolation fraction per cell and month.
    let fill_insolation =
        |(i, row): (usize, &mut [f64; CLIMATE_MONTH_COUNT])| -> Result<(), AtlasGenerationError> {
            if i % 1024 == 0 {
                check_cancelled(cancellation)?;
            }
            let lat = topo.cell_lat_rad[i];
            for (m, slot) in row.iter_mut().enumerate() {
                *slot = daily_mean_insolation(lat, declinations[m]);
            }
            Ok(())
        };
    let mut insolation = vec![[0.0_f64; CLIMATE_MONTH_COUNT]; n];
    #[cfg(any(not(target_arch = "wasm32"), target_feature = "atomics"))]
    insolation
        .par_iter_mut()
        .enumerate()
        .try_for_each(fill_insolation)?;
    #[cfg(all(target_arch = "wasm32", not(target_feature = "atomics")))]
    insolation
        .iter_mut()
        .enumerate()
        .try_for_each(fill_insolation)?;

    let mut surface_albedo = base_albedo.to_vec();
    let mut annual_asr = vec![0.0_f64; n];
    let mut annual_sl_eq = vec![0.0_f64; n];
    let mut b_slope = vec![0.0_f64; n];
    let mut t_annual = vec![15.0_f64; n];
    let mut total_stats = LinearSolveStats::default();

    // Precompute the Picard-invariant diffusion + ocean-advection operator once.
    let (base_diag, off0) = build_annual_ebm_base(topo, diff_w_k, ocean_edge_heat_flux_w_k);
    let mut diag0 = vec![0.0_f64; n];
    let mut rhs0 = vec![0.0_f64; n];
    let mut scratch0 = RealBicgstabScratch::new(n, &topo.global_coarse);
    topo.precompute_coarse_real_off(&off0, &topo.global_coarse, &mut scratch0);

    // Annual k=0 Picard passes to settle the Sellers (1969) / North (1975) snow/ice line.
    for pass in 0..DIAGNOSTIC_ALBEDO_PICARD_PASSES {
        check_cancelled(cancellation)?;
        for i in 0..n {
            let alb = surface_albedo[i];
            let mut sum_asr = 0.0_f64;
            for &ins in &insolation[i] {
                sum_asr += absorbed_shortwave_w_m2(ins, alb);
            }
            let ann = sum_asr / CLIMATE_MONTH_COUNT as f64;
            let eq = (gray_equilibrium_surface_temperature_c(ann) + temperature_offset_c)
                .clamp(P4_SURFACE_TARGET_RANGE_C[0], P4_SURFACE_TARGET_RANGE_C[1]);
            annual_asr[i] = ann;
            annual_sl_eq[i] = eq;
            let b = gray_longwave_slope_w_m2_k(eq);
            b_slope[i] = b;
            let ba = b * topo.areas_m2[i];
            diag0[i] = base_diag[i] + ba;
            rhs0[i] = ba * eq;
        }
        if pass == 0 {
            t_annual.copy_from_slice(&annual_sl_eq);
        }
        // Intermediate snow/ice-line Picard passes only need a coarse solve; the
        // final pass enforces the full `DIAGNOSTIC_LINEAR_RELATIVE_TOLERANCE`.
        let picard_tol = if pass + 1 == DIAGNOSTIC_ALBEDO_PICARD_PASSES {
            DIAGNOSTIC_LINEAR_RELATIVE_TOLERANCE
        } else if pass == 0 {
            1.0e-4
        } else {
            1.0e-5
        };
        let stats = topo.solve_real_bicgstab_in_place(
            &diag0,
            &off0,
            &rhs0,
            &mut t_annual,
            &topo.global_coarse,
            &mut scratch0,
            picard_tol,
            "ebm-annual",
            cancellation,
        )?;
        if pass + 1 == DIAGNOSTIC_ALBEDO_PICARD_PASSES {
            total_stats.merge(stats);
        } else {
            total_stats.iterations = total_stats.iterations.saturating_add(stats.iterations);
            total_stats.initial_residual = total_stats.initial_residual.max(stats.initial_residual);
        }

        if pass + 1 < DIAGNOSTIC_ALBEDO_PICARD_PASSES {
            let span = DIAGNOSTIC_SNOW_ICE_ALBEDO_ONSET_C - DIAGNOSTIC_SNOW_ICE_ALBEDO_FULL_C;
            for i in 0..n {
                let t_surface =
                    t_annual[i] - CLIMATE_OROGRAPHIC_LAPSE_RATE_C_PER_M * orography_m[i];
                let ice_frac =
                    ((DIAGNOSTIC_SNOW_ICE_ALBEDO_ONSET_C - t_surface) / span).clamp(0.0, 1.0);
                // Blend smoothly toward Perovich et al. (2002) snow/ice albedo on cold surfaces.
                surface_albedo[i] = base_albedo[i]
                    + ice_frac * (P4_SEA_ICE_SURFACE_ALBEDO - base_albedo[i]).max(0.0);
            }
        }
    }

    // Final monthly ASR and DFT coefficients for harmonics k = 1..=6.
    let mut asr_by_month = vec![vec![0.0_f64; n]; CLIMATE_MONTH_COUNT];
    let mut planetary_albedo_area_sum = 0.0_f64;
    let mut annual_asr_area_sum = 0.0_f64;
    for i in 0..n {
        let alb = surface_albedo[i];
        planetary_albedo_area_sum += planetary_albedo_from_surface(alb) * topo.areas_m2[i];
        annual_asr_area_sum += annual_asr[i] * topo.areas_m2[i];
        for m in 0..CLIMATE_MONTH_COUNT {
            asr_by_month[m][i] = absorbed_shortwave_w_m2(insolation[i][m], alb);
        }
    }

    // Cell heat capacity `C_i`: sea-ice insulation reuses the SSOT conductive/open-water ratio.
    let ice_insulation = 1.0 - sea_ice_heat_exchange_fraction().clamp(0.0, 1.0);
    let mut heat_capacity = Vec::with_capacity(n);
    for i in 0..n {
        let sea_ice_cover = if ocean_fraction[i] > 0.0 {
            let span = DIAGNOSTIC_SNOW_ICE_ALBEDO_ONSET_C - DIAGNOSTIC_SNOW_ICE_ALBEDO_FULL_C;
            ((DIAGNOSTIC_SNOW_ICE_ALBEDO_ONSET_C - t_annual[i]) / span).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let eff_ocean = ocean_fraction[i] * (1.0 - ice_insulation * sea_ice_cover);
        heat_capacity.push(c_air + eff_ocean * c_mix);
    }

    // Solve seasonal Fourier harmonics k = 1..=6 in parallel.
    let harmonic_count = CLIMATE_MONTH_COUNT / 2;
    let solve_harmonic = |k: usize| -> Result<(Vec<C64>, LinearSolveStats), AtlasGenerationError> {
        check_cancelled(cancellation)?;
        let omega = TAU * (k as f64) / CLIMATOLOGICAL_YEAR_SECONDS;
        let mut rhs_k = vec![C64::ZERO; n];
        for (m, asr_m) in asr_by_month.iter().enumerate() {
            let angle = -TAU * (k as f64) * (m as f64) / (CLIMATE_MONTH_COUNT as f64);
            let (sin_a, cos_a) = angle.sin_cos();
            for i in 0..n {
                let d_asr = (asr_m[i] - annual_asr[i]) * topo.areas_m2[i];
                rhs_k[i].re += d_asr * cos_a;
                rhs_k[i].im += d_asr * sin_a;
            }
        }
        let inv_m = 1.0 / CLIMATE_MONTH_COUNT as f64;
        for v in &mut rhs_k {
            v.re *= inv_m;
            v.im *= inv_m;
        }
        let mat_k = build_harmonic_ebm_system(topo, &b_slope, &heat_capacity, omega, diff_w_k);
        topo.solve_complex_bicgstab(
            &mat_k,
            &rhs_k,
            &topo.global_coarse,
            "ebm-harmonic",
            cancellation,
        )
    };

    #[cfg(any(not(target_arch = "wasm32"), target_feature = "atomics"))]
    let harmonics = (1..=harmonic_count)
        .into_par_iter()
        .map(solve_harmonic)
        .collect::<Result<Vec<_>, _>>()?;
    #[cfg(all(target_arch = "wasm32", not(target_feature = "atomics")))]
    let harmonics = (1..=harmonic_count)
        .map(solve_harmonic)
        .collect::<Result<Vec<_>, _>>()?;

    for (_, stats) in &harmonics {
        total_stats.merge(*stats);
    }

    // Reconstruct exact 12-month periodic sea-level temperature `T_sl(m, i)` by inverse DFT
    // and diagnose monthly air temperature, SST, and physically consistent OLR in parallel.
    let build_month = |m: usize| {
        let mut t_sl = t_annual.clone();
        for (idx, (hat_k, _)) in harmonics.iter().enumerate() {
            let k = idx + 1;
            let weight = if k == harmonic_count { 1.0 } else { 2.0 };
            let angle = TAU * (k as f64) * (m as f64) / (CLIMATE_MONTH_COUNT as f64);
            let (sin_a, cos_a) = angle.sin_cos();
            for i in 0..n {
                t_sl[i] += weight * (hat_k[i].re * cos_a - hat_k[i].im * sin_a);
            }
        }
        let mut air_temp = Vec::with_capacity(n);
        let mut sst = Vec::with_capacity(n);
        let mut olr_f64 = Vec::with_capacity(n);
        let mut olr_f32 = Vec::with_capacity(n);
        for i in 0..n {
            let lapse = CLIMATE_OROGRAPHIC_LAPSE_RATE_C_PER_M * orography_m[i];
            let air_c = (t_sl[i] - lapse).clamp(P4_AIR_TARGET_RANGE_C[0], P4_AIR_TARGET_RANGE_C[1]);
            let sst_c = t_sl[i].clamp(f64::from(LIQUID_MIXED_LAYER_MIN_C), 60.0);
            // Exact EBM linearized OLR law: OLR(m) = ASR_ann + B(T_eq_ann) * (T_sl(m) - T_eq_ann).
            let olr = linearized_outgoing_longwave_w_m2(annual_asr[i], annual_sl_eq[i], t_sl[i]);
            air_temp.push(air_c as f32);
            sst.push(sst_c as f32);
            olr_f64.push(olr);
            olr_f32.push(olr as f32);
        }
        (t_sl, air_temp, sst, olr_f64, olr_f32)
    };
    #[cfg(any(not(target_arch = "wasm32"), target_feature = "atomics"))]
    let months_data: Vec<_> = (0..CLIMATE_MONTH_COUNT)
        .into_par_iter()
        .map(build_month)
        .collect();
    #[cfg(all(target_arch = "wasm32", not(target_feature = "atomics")))]
    let months_data: Vec<_> = (0..CLIMATE_MONTH_COUNT).map(build_month).collect();

    let mut t_sl_by_month = Vec::with_capacity(CLIMATE_MONTH_COUNT);
    let mut air_temp_c_by_month = Vec::with_capacity(CLIMATE_MONTH_COUNT);
    let mut sst_c_by_month = Vec::with_capacity(CLIMATE_MONTH_COUNT);
    let mut olr_by_month = Vec::with_capacity(CLIMATE_MONTH_COUNT);
    let mut annual_olr_area_sum = 0.0_f64;
    for (t_sl, air_temp, sst, olr_f64, olr_f32) in months_data {
        for (i, &olr) in olr_f64.iter().enumerate() {
            annual_olr_area_sum += olr * topo.areas_m2[i] / CLIMATE_MONTH_COUNT as f64;
        }
        t_sl_by_month.push(t_sl);
        air_temp_c_by_month.push(air_temp);
        sst_c_by_month.push(sst);
        olr_by_month.push(olr_f32);
    }

    Ok(EbmSolution {
        t_sl_annual: t_annual,
        t_sl_by_month,
        air_temp_c_by_month,
        sst_c_by_month,
        asr_by_month,
        annual_asr,
        olr_by_month,
        surface_albedo: surface_albedo.into_iter().map(|v| v as f32).collect(),
        planetary_albedo_global_mean: (planetary_albedo_area_sum / topo.total_area_m2)
            .clamp(0.0, 1.0),
        annual_asr_global_mean_w_m2: annual_asr_area_sum / topo.total_area_m2,
        annual_olr_global_mean_w_m2: annual_olr_area_sum / topo.total_area_m2,
        stats: total_stats,
    })
}

fn build_annual_ebm_base(
    topo: &VoronoiTopology,
    diff_w_k: f64,
    ocean_edge_heat_flux_w_k: &[f64],
) -> (Vec<f64>, Vec<f64>) {
    let n = topo.areas_m2.len();
    let mut base_diag = vec![0.0_f64; n];
    let mut off = vec![0.0_f64; topo.neighbors.len()];

    for i in 0..n {
        let mut d = 0.0_f64;
        for k in topo.offsets[i]..topo.offsets[i + 1] {
            let (_, edge_idx_u32, sign) = topo.neighbors[k];
            let e = edge_idx_u32 as usize;
            let g = diff_w_k * topo.edge_geom_factor[e];
            d += g;
            off[k] -= g;

            // Discretely divergence-free upwind ocean heat transport on ocean-ocean edges.
            let q_oc = ocean_edge_heat_flux_w_k[e] * f64::from(sign);
            if q_oc >= 0.0 {
                d += q_oc;
            } else {
                off[k] += q_oc;
            }
        }
        base_diag[i] = d;
    }
    (base_diag, off)
}

fn build_harmonic_ebm_system(
    topo: &VoronoiTopology,
    b_slope: &[f64],
    heat_capacity: &[f64],
    omega: f64,
    diff_w_k: f64,
) -> ComplexGraphMatrix {
    let n = topo.areas_m2.len();
    let mut diag = vec![C64::ZERO; n];
    let mut off = vec![0.0_f64; topo.neighbors.len()];
    for i in 0..n {
        let mut re = b_slope[i] * topo.areas_m2[i];
        let im = omega * heat_capacity[i] * topo.areas_m2[i];
        for k in topo.offsets[i]..topo.offsets[i + 1] {
            let (_, edge_idx_u32, _) = topo.neighbors[k];
            let g = diff_w_k * topo.edge_geom_factor[edge_idx_u32 as usize];
            re += g;
            off[k] = -g;
        }
        diag[i] = C64::new(re, im);
    }
    ComplexGraphMatrix { diag, off }
}
