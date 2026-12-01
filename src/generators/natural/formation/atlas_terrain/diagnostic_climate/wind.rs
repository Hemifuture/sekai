//! Planetary three-cell winds, Lindzen–Nigam / Held–Suarez thermal-anomaly
//! monsoons, hydrostatic lower-atmosphere height anomalies, and smooth
//! equatorial-regularized thermal-wind vertical shear.

use std::f64::consts::PI;

use super::topology::{project_tangent, VoronoiTopology};
use crate::world::natural::{
    ATMOSPHERE_COLUMN_DEPTH_M, CELSIUS_TO_KELVIN_OFFSET_K, DIAGNOSTIC_FERREL_MERIDIONAL_PEAK_M_S,
    DIAGNOSTIC_HADLEY_MERIDIONAL_PEAK_M_S, DIAGNOSTIC_ITCZ_DECLINATION_SHIFT_FACTOR,
    DIAGNOSTIC_MONSOON_RAYLEIGH_FRICTION_S_INV, DIAGNOSTIC_MONSOON_WIND_CAP_M_S,
    DIAGNOSTIC_POLAR_EASTERLY_ZONAL_PEAK_M_S, DIAGNOSTIC_POLAR_MERIDIONAL_PEAK_M_S,
    DIAGNOSTIC_SHEAR_CAP_M_S, DIAGNOSTIC_THERMAL_WIND_REG_LAT_DEG,
    DIAGNOSTIC_TRADE_WIND_ZONAL_PEAK_M_S, DIAGNOSTIC_WESTERLY_ZONAL_PEAK_M_S,
    DIAGNOSTIC_ZONAL_BAND_COUNT, EARTH_ROTATION_RATE_RAD_S, HELD_SUAREZ_BOUNDARY_LAYER_TOP_SIGMA,
    STANDARD_GRAVITY_M_S2,
};
use crate::world::spatial::dot;

/// Number of latitude bands used for area-weighted zonal-mean temperature `[T_sl]`.
const ZONAL_BAND_COUNT: usize = DIAGNOSTIC_ZONAL_BAND_COUNT;

/// Diagnosed monthly atmospheric flow and hydrostatic height anomaly fields.
pub(super) struct MonthWinds {
    pub(super) near_wind_f64: Vec<[f64; 3]>,
    pub(super) near_wind: Vec<[f32; 3]>,
    pub(super) upper_wind: Vec<[f32; 3]>,
    pub(super) shear: Vec<[f32; 3]>,
    pub(super) wind_speed: Vec<f64>,
    pub(super) lower_height_anomaly_m: Vec<f32>,
}

/// Evaluates the planetary three-cell near-surface wind belt (Holton & Hakim 2013 §10;
/// Vallis 2017 §14) with a `cos^2(lat)` tropical ITCZ shift envelope so polar cells
/// remain anchored at the poles.
pub(super) fn planetary_belt_wind(topo: &VoronoiTopology, declination_rad: f64) -> Vec<[f64; 3]> {
    let n = topo.areas_m2.len();
    let itcz_base = DIAGNOSTIC_ITCZ_DECLINATION_SHIFT_FACTOR * declination_rad;
    let mut wind = Vec::with_capacity(n);
    for i in 0..n {
        let lat = topo.cell_lat_rad[i];
        let (u_e, u_n) = belt_components(lat, itcz_base);
        let east = topo.cell_east[i];
        let north = topo.cell_north[i];
        wind.push(project_tangent(
            [
                u_e * east[0] + u_n * north[0],
                u_e * east[1] + u_n * north[1],
                u_e * east[2] + u_n * north[2],
            ],
            topo.cell_radial[i],
        ));
    }
    wind
}

/// Diagnoses near-surface winds (planetary belts + seasonal land–sea thermal monsoon),
/// hydrostatic height anomaly, and smooth equatorial thermal-wind vertical shear.
pub(super) fn diagnose_month_winds(
    topo: &VoronoiTopology,
    t_sl: &[f64],
    t_sl_annual: &[f64],
    declination_rad: f64,
    layer_separation_m: f64,
) -> MonthWinds {
    let n = topo.areas_m2.len();
    // Seasonal departure from annual mean `(T_sl(m) - T_sl_ann)` minus its zonal mean:
    // isolates genuine summer-heat-low / winter-cold-high land–sea monsoon forcing
    // without a permanent cold-high bias on equatorial continents from snow-free land albedo.
    let mut t_seasonal = Vec::with_capacity(n);
    for i in 0..n {
        t_seasonal.push(t_sl[i] - t_sl_annual[i]);
    }
    let zonal_seasonal = zonal_mean_profile(topo, &t_seasonal);
    let mut t_anom = Vec::with_capacity(n);
    for i in 0..n {
        t_anom
            .push(t_seasonal[i] - interpolate_zonal_profile(&zonal_seasonal, topo.cell_lat_rad[i]));
    }
    let grad_t_sl = topo.gradient_tangent(t_sl);
    let grad_t_anom = topo.gradient_tangent(&t_anom);

    // Lindzen & Nigam (1987) effective thermal boundary-layer depth:
    // linear decay of T' over the Held & Suarez (1994) boundary layer `(1 - sigma_b) H_atm`.
    let h_thermal_m =
        0.5 * (1.0 - HELD_SUAREZ_BOUNDARY_LAYER_TOP_SIGMA) * ATMOSPHERE_COLUMN_DEPTH_M;
    let eps = DIAGNOSTIC_MONSOON_RAYLEIGH_FRICTION_S_INV;
    let itcz_base = DIAGNOSTIC_ITCZ_DECLINATION_SHIFT_FACTOR * declination_rad;
    let f0 =
        2.0 * EARTH_ROTATION_RATE_RAD_S * DIAGNOSTIC_THERMAL_WIND_REG_LAT_DEG.to_radians().sin();
    let f0_sq = f0 * f0;

    let mut near_wind_f64 = Vec::with_capacity(n);
    let mut near_wind = Vec::with_capacity(n);
    let mut upper_wind = Vec::with_capacity(n);
    let mut shear = Vec::with_capacity(n);
    let mut wind_speed = Vec::with_capacity(n);
    let mut lower_height_anomaly_m = Vec::with_capacity(n);

    for i in 0..n {
        let lat = topo.cell_lat_rad[i];
        let east = topo.cell_east[i];
        let north = topo.cell_north[i];
        let radial = topo.cell_radial[i];
        let f_cor = 2.0 * EARTH_ROTATION_RATE_RAD_S * lat.sin();
        let t_kelvin = (t_sl[i] + CELSIUS_TO_KELVIN_OFFSET_K).max(180.0);

        let (u_belt, v_belt) = belt_components(lat, itcz_base);

        // Lindzen & Nigam (1987) / Held & Suarez (1994) Ekman-balanced thermal monsoon
        // driven solely by the zonal thermal anomaly `T' = T_sl - [T_sl]`:
        // `eps * u' + f * (k x u') = (g * H_T / T_K) * grad T'`.
        // In local `(east, north)`: `k x (g_e, g_n) = (-g_n, g_e)`.
        let ga_e = dot(grad_t_anom[i], east);
        let ga_n = dot(grad_t_anom[i], north);
        let mon_coeff =
            STANDARD_GRAVITY_M_S2 * h_thermal_m / (t_kelvin * (eps * eps + f_cor * f_cor));
        let mut mon_e = mon_coeff * (eps * ga_e + f_cor * ga_n);
        let mut mon_n = mon_coeff * (eps * ga_n - f_cor * ga_e);
        // Guard against extreme authored terrain spikes violating the 200 m/s wind contract.
        let mon_speed = mon_e.hypot(mon_n);
        if mon_speed > DIAGNOSTIC_MONSOON_WIND_CAP_M_S {
            let s = DIAGNOSTIC_MONSOON_WIND_CAP_M_S / mon_speed;
            mon_e *= s;
            mon_n *= s;
        }

        let u_e = u_belt + mon_e;
        let u_n = v_belt + mon_n;
        let u_vec = project_tangent(
            [
                u_e * east[0] + u_n * north[0],
                u_e * east[1] + u_n * north[1],
                u_e * east[2] + u_n * north[2],
            ],
            radial,
        );
        wind_speed.push(u_e.hypot(u_n));
        near_wind_f64.push(u_vec);
        let near_f32 = [u_vec[0] as f32, u_vec[1] as f32, u_vec[2] as f32];
        near_wind.push(near_f32);

        // Hydrostatic lower-atmosphere geopotential height anomaly `h' = -(H_T / T_K) * T'`.
        lower_height_anomaly_m.push((-h_thermal_m / t_kelvin * t_anom[i]) as f32);

        // Smooth, odd, continuous equatorial-regularized thermal wind (Gill 1980; Holton & Hakim §3.4):
        // `Delta u = (g * Delta z / T_K) * (f / (f^2 + f0^2)) * (k x grad T_sl)`.
        let gt_e = dot(grad_t_sl[i], east);
        let gt_n = dot(grad_t_sl[i], north);
        let tw_coeff = STANDARD_GRAVITY_M_S2 * layer_separation_m * f_cor
            / (t_kelvin * (f_cor * f_cor + f0_sq));
        let mut sh_e = tw_coeff * (-gt_n);
        let mut sh_n = tw_coeff * gt_e;
        let sh_mag = sh_e.hypot(sh_n);
        if sh_mag > DIAGNOSTIC_SHEAR_CAP_M_S {
            let s = DIAGNOSTIC_SHEAR_CAP_M_S / sh_mag;
            sh_e *= s;
            sh_n *= s;
        }
        let sh_vec = project_tangent(
            [
                sh_e * east[0] + sh_n * north[0],
                sh_e * east[1] + sh_n * north[1],
                sh_e * east[2] + sh_n * north[2],
            ],
            radial,
        );
        let up_f32 = [
            (f64::from(near_f32[0]) + sh_vec[0]) as f32,
            (f64::from(near_f32[1]) + sh_vec[1]) as f32,
            (f64::from(near_f32[2]) + sh_vec[2]) as f32,
        ];
        let sh_f32 = [
            up_f32[0] - near_f32[0],
            up_f32[1] - near_f32[1],
            up_f32[2] - near_f32[2],
        ];
        upper_wind.push(up_f32);
        shear.push(sh_f32);
    }

    MonthWinds {
        near_wind_f64,
        near_wind,
        upper_wind,
        shear,
        wind_speed,
        lower_height_anomaly_m,
    }
}

fn belt_components(lat_rad: f64, itcz_base_rad: f64) -> (f64, f64) {
    let cos_lat = lat_rad.cos();
    let phi_eff = (lat_rad - itcz_base_rad * cos_lat * cos_lat).clamp(-0.5 * PI, 0.5 * PI);
    let abs_deg = phi_eff.abs().to_degrees();
    let hemi_eff = if phi_eff >= 0.0 { 1.0 } else { -1.0 };
    if abs_deg <= 30.0 {
        let frac = abs_deg / 30.0;
        (
            -DIAGNOSTIC_TRADE_WIND_ZONAL_PEAK_M_S * (0.5 * PI * frac).cos(),
            -DIAGNOSTIC_HADLEY_MERIDIONAL_PEAK_M_S * hemi_eff * (PI * frac).sin(),
        )
    } else if abs_deg <= 60.0 {
        let frac = (abs_deg - 30.0) / 30.0;
        (
            DIAGNOSTIC_WESTERLY_ZONAL_PEAK_M_S * (PI * frac).sin(),
            DIAGNOSTIC_FERREL_MERIDIONAL_PEAK_M_S * hemi_eff * (PI * frac).sin(),
        )
    } else {
        let frac = ((abs_deg - 60.0) / 30.0).min(1.0);
        (
            -DIAGNOSTIC_POLAR_EASTERLY_ZONAL_PEAK_M_S * (PI * frac).sin(),
            -DIAGNOSTIC_POLAR_MERIDIONAL_PEAK_M_S * hemi_eff * (PI * frac).sin(),
        )
    }
}

fn zonal_mean_profile(topo: &VoronoiTopology, field: &[f64]) -> [f64; ZONAL_BAND_COUNT] {
    let mut sum_wt = [0.0_f64; ZONAL_BAND_COUNT];
    let mut sum_w = [0.0_f64; ZONAL_BAND_COUNT];
    for (i, &val) in field.iter().enumerate() {
        let u = (topo.cell_lat_rad[i] / PI + 0.5).clamp(0.0, 0.999_999_999);
        let band = (u * ZONAL_BAND_COUNT as f64) as usize;
        let area = topo.areas_m2[i];
        sum_wt[band] += val * area;
        sum_w[band] += area;
    }
    let mut mean = [0.0_f64; ZONAL_BAND_COUNT];
    for b in 0..ZONAL_BAND_COUNT {
        if sum_w[b] > 0.0 {
            mean[b] = sum_wt[b] / sum_w[b];
        }
    }
    // Fill any empty polar band from nearest populated band.
    for b in 0..ZONAL_BAND_COUNT {
        if sum_w[b] == 0.0 {
            let nearest = (0..ZONAL_BAND_COUNT)
                .filter(|&k| sum_w[k] > 0.0)
                .min_by_key(|&k| k.abs_diff(b));
            if let Some(k) = nearest {
                mean[b] = mean[k];
            }
        }
    }
    mean
}

fn interpolate_zonal_profile(profile: &[f64; ZONAL_BAND_COUNT], lat_rad: f64) -> f64 {
    let x = (lat_rad / PI + 0.5) * ZONAL_BAND_COUNT as f64 - 0.5;
    if x <= 0.0 {
        return profile[0];
    }
    let last = (ZONAL_BAND_COUNT - 1) as f64;
    if x >= last {
        return profile[ZONAL_BAND_COUNT - 1];
    }
    let lo = x.floor() as usize;
    let hi = lo + 1;
    let t = x - lo as f64;
    profile[lo] * (1.0 - t) + profile[hi] * t
}
