//! Fast seasonal diagnostic climate solved directly on the Atlas source Voronoi surface.
//!
//! Design truth and citations: `docs/superpowers/specs/2026-11-30-atlas-diagnostic-climate-design.md`.
//! Reuses existing `world::natural` radiative, seasonal-storage, Bolton saturation,
//! and runoff constants without introducing duplicate physics definitions.

use std::f64::consts::{PI, TAU};

#[cfg(not(target_arch = "wasm32"))]
use rayon::prelude::*;

use super::super::global_circulation::{daily_mean_insolation, LIQUID_MIXED_LAYER_MIN_C};
use super::{check_cancelled, geometry::BuiltGeometry, AtlasGenerationError};
use crate::engine::{BuildCancellation, StageTimer};
use crate::world::natural::{
    absorbed_shortwave_w_m2, atmospheric_reference_surface_height_m,
    diagnostic_seasonal_model_fingerprint, expected_diagnostic_climate_dense_state_bytes,
    formation_runoff_fraction, gray_equilibrium_surface_temperature_c, gray_longwave_slope_w_m2_k,
    linearized_outgoing_longwave_w_m2, p4_seasonal_storage_heat_capacities_j_m2_k,
    planetary_albedo_from_surface, saturation_specific_humidity_kg_kg,
    seasonal_storage_equilibrium_temperature_c, ClimateBudgetReport, ClimateCapabilitySet,
    ClimateCheckpoint, ClimateLayerLayout, ClimateLayerRole, ClimateModelProfile,
    ClimateQuantizationId, ClimateRemapReport, ClimateSolveReport, ClimateSpec,
    GlobalCirculationFields, GlobalCirculationSnapshot, LandOceanKind, MonthlyScalarField,
    MonthlyVector3Field, NaturalQualityProfile, NaturalQualityReport, ProductionIntegratorId,
    BULK_MOISTURE_TRANSFER_COEFFICIENT, CELSIUS_TO_KELVIN_OFFSET_K, CLIMATE_MONTH_COUNT,
    CLIMATE_OROGRAPHIC_LAPSE_RATE_C_PER_M, EARTH_ROTATION_RATE_RAD_S, GLOBAL_CIRCULATION_SCHEMA_V3,
    LOWER_ATMOSPHERE_REFERENCE_THICKNESS_M, MEAN_SOLAR_DAY_SECONDS, P4_AIR_TARGET_RANGE_C,
    P4_HIGHLAND_ALBEDO_RAMP_ONSET_M, P4_HIGHLAND_ALBEDO_RAMP_SPAN_M,
    P4_HIGHLAND_SURFACE_ALBEDO_INCREMENT, P4_MAX_SPECIFIC_HUMIDITY_KG_KG,
    P4_OPEN_OCEAN_SURFACE_ALBEDO, P4_REFERENCE_AIR_DENSITY_KG_M3,
    P4_SNOW_FREE_LAND_SURFACE_ALBEDO_INCREMENT, P4_SURFACE_TARGET_RANGE_C, STANDARD_GRAVITY_M_S2,
    UPPER_ATMOSPHERE_REFERENCE_THICKNESS_M,
};
use crate::world::spatial::{
    canonical_east_north_basis, dot, SphericalSurfaceSnapshot, SurfaceRef,
};

const MONTH_PHASE_OFFSET: f64 = 0.5;
/// Meridional heat-transport diffusivity `D` in `W m^-2 K^-1` (North 1975, Table 1).
const NORTH_MERIDIONAL_DIFFUSIVITY_W_M2_K: f64 = 0.60;
/// Conjugate-gradient cap and relative residual tolerance for the SPD diffusive EBM.
const EBM_CG_MAX_ITERATIONS: usize = 64;
const EBM_CG_RELATIVE_TOLERANCE: f64 = 1.0e-5;
/// Ratio of seasonal ITCZ latitude shift to solar declination (Vallis 2017 §14).
const ITCZ_DECLINATION_SHIFT_FACTOR: f64 = 0.5;
/// Planetary three-cell surface wind peak amplitudes, `m s^-1` (Holton & Hakim 2013 §10).
const TRADE_WIND_ZONAL_PEAK_M_S: f64 = 7.5;
const WESTERLY_ZONAL_PEAK_M_S: f64 = 9.5;
const POLAR_EASTERLY_ZONAL_PEAK_M_S: f64 = 4.0;
const HADLEY_MERIDIONAL_PEAK_M_S: f64 = 2.5;
const FERREL_MERIDIONAL_PEAK_M_S: f64 = 1.8;
const POLAR_MERIDIONAL_PEAK_M_S: f64 = 1.2;
/// Thermal-low monsoon coupling scale `m^2 s^-1 K^-1` (Gill 1980; Holton & Hakim 2013 §4.3).
const MONSOON_THERMAL_GRADIENT_SCALE_M2_S_K: f64 = 4.0e5;
const MONSOON_WIND_CAP_M_S: f64 = 6.0;
/// Boundary-layer Ekman cross-isobar deflection toward low pressure, radians (~30 deg).
const EKMAN_FRICTION_DEFLECTION_RAD: f64 = PI / 6.0;
/// Surface ocean wind-drift ratio and Ekman deflection (Vallis 2017 §2.12).
const OCEAN_EKMAN_DRIFT_RATIO: f64 = 0.035;
const OCEAN_EKMAN_DEFLECTION_RAD: f64 = 35.0 * PI / 180.0;
/// Equatorial Coriolis regularization latitude for thermal wind (10 deg; Gill 1980).
const THERMAL_WIND_EQUATORIAL_REG_LAT_RAD: f64 = 10.0 * PI / 180.0;
const THERMAL_WIND_SHEAR_CAP_M_S: f64 = 60.0;
/// Global mean atmospheric water-vapor residence time, seconds (~8.5 days; Trenberth 1998).
const BASE_VAPOR_RESIDENCE_SECONDS: f64 = 8.5 * MEAN_SOLAR_DAY_SECONDS;
/// Supersaturation condensation relaxation time, seconds (6 hours).
const SUPERSATURATION_CONDENSATION_SECONDS: f64 = 6.0 * 3_600.0;
const CONDENSATION_RELATIVE_HUMIDITY_THRESHOLD: f64 = 0.85;
/// Characteristic orographic uplift condensation scale height, metres (Smith & Barstad 2004).
const OROGRAPHIC_CONDENSATION_SCALE_HEIGHT_M: f64 = 650.0;
/// Minimum surface wind speed in bulk aerodynamic ocean evaporation, `m s^-1`.
const BULK_EVAPORATION_MIN_WIND_M_S: f64 = 2.5;
/// Upwind finite-volume moisture transport relaxation sweep cap per month.
const MOISTURE_GAUSS_SEIDEL_SWEEPS: usize = 256;
/// Convergence tolerance on per-cell relative humidity update and global E/P closure.
const MOISTURE_RELATIVE_TOLERANCE: f64 = 1.0e-4;
const MOISTURE_GLOBAL_CLOSURE_TOLERANCE: f64 = 5.0e-3;

struct MonthSolution {
    air_temp_c: Vec<f32>,
    sst_c: Vec<f32>,
    olr_w_m2: Vec<f32>,
    near_wind: Vec<[f32; 3]>,
    upper_wind: Vec<[f32; 3]>,
    shear: Vec<[f32; 3]>,
    ocean_current: Vec<[f32; 3]>,
    humidity: Vec<f32>,
    evaporation_mm_day: Vec<f32>,
    precipitation_mm_day: Vec<f32>,
    orographic_mm_day: Vec<f32>,
    mean_evap_mm_day: f64,
    mean_precip_mm_day: f64,
    mean_asr_w_m2: f64,
    mean_olr_w_m2: f64,
}

struct VoronoiTopology {
    /// Adjacency CSR over `surface.cells()` storing `(neighbor_cell, edge_index, sign_from_i_to_j)`.
    offsets: Vec<usize>,
    neighbors: Vec<(u32, u32, f32)>,
    areas_m2: Vec<f64>,
    total_area_m2: f64,
    edge_lengths_m: Vec<f64>,
    edge_conductances_w_k: Vec<f64>,
    edge_normals: Vec<[f64; 3]>,
    cell_lat_rad: Vec<f64>,
    cell_east: Vec<[f64; 3]>,
    cell_north: Vec<[f64; 3]>,
    cell_radial: Vec<[f64; 3]>,
    terrain_gradient: Vec<[f64; 3]>,
}

impl VoronoiTopology {
    fn build(
        surface: &SphericalSurfaceSnapshot,
        orography_m: &[f64],
        cancellation: &BuildCancellation,
    ) -> Result<Self, AtlasGenerationError> {
        let cells = surface.cells();
        let edges = surface.edges();
        let n = cells.len();
        let radius_m = surface.radius().get();
        let diffusivity_w_k = NORTH_MERIDIONAL_DIFFUSIVITY_W_M2_K * radius_m * radius_m;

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
        let mut edge_conductances_w_k = Vec::with_capacity(edges.len());
        let mut edge_normals = Vec::with_capacity(edges.len());
        for (edge_idx, edge) in edges.iter().enumerate() {
            if edge_idx % 1024 == 0 {
                check_cancelled(cancellation)?;
            }
            let a = edge.cells[0].raw() as usize;
            let b = edge.cells[1].raw() as usize;
            let length = edge.length.get();
            let dist = edge.center_distance.get().max(1.0);
            edge_lengths_m.push(length);
            edge_conductances_w_k.push(diffusivity_w_k * length / dist);
            edge_normals.push(edge.normal_from_first.components());

            neighbors[fill[a]] = (b as u32, edge_idx as u32, 1.0);
            fill[a] += 1;
            neighbors[fill[b]] = (a as u32, edge_idx as u32, -1.0);
            fill[b] += 1;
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

        let mut topo = Self {
            offsets,
            neighbors,
            areas_m2,
            total_area_m2,
            edge_lengths_m,
            edge_conductances_w_k,
            edge_normals,
            cell_lat_rad,
            cell_east,
            cell_north,
            cell_radial,
            terrain_gradient: vec![[0.0; 3]; n],
        };
        topo.terrain_gradient = topo.gradient_tangent(orography_m);
        Ok(topo)
    }

    /// Gauss–Green finite-volume tangent gradient on the Voronoi surface.
    fn gradient_tangent(&self, field: &[f64]) -> Vec<[f64; 3]> {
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

    /// Solves `(diag_b[i] * A[i] + L_diff) x = diag_b[i] * A[i] * rhs[i]` by
    /// Jacobi-preconditioned conjugate gradients on the SPD graph Laplacian.
    fn solve_diffusive_ebm(&self, diag_b: &[f64], rhs: &[f64]) -> Vec<f64> {
        let n = self.areas_m2.len();
        let mut x = rhs.to_vec();
        let mut diag = vec![0.0_f64; n];
        let mut b_vec = vec![0.0_f64; n];
        for i in 0..n {
            let ba = diag_b[i] * self.areas_m2[i];
            b_vec[i] = ba * rhs[i];
            let mut sum_g = 0.0_f64;
            for &(_, edge_idx, _) in &self.neighbors[self.offsets[i]..self.offsets[i + 1]] {
                sum_g += self.edge_conductances_w_k[edge_idx as usize];
            }
            diag[i] = ba + sum_g;
        }
        let apply = |v: &[f64], out: &mut [f64]| {
            for i in 0..n {
                let vi = v[i];
                let mut acc = diag[i] * vi;
                for &(j, edge_idx, _) in &self.neighbors[self.offsets[i]..self.offsets[i + 1]] {
                    acc -= self.edge_conductances_w_k[edge_idx as usize] * v[j as usize];
                }
                out[i] = acc;
            }
        };

        let mut ap = vec![0.0_f64; n];
        apply(&x, &mut ap);
        let mut r = vec![0.0_f64; n];
        let mut z = vec![0.0_f64; n];
        let mut p = vec![0.0_f64; n];
        let mut b_norm_sq = 0.0_f64;
        let mut r_norm_sq = 0.0_f64;
        let mut rz_old = 0.0_f64;
        for i in 0..n {
            let ri = b_vec[i] - ap[i];
            let zi = ri / diag[i];
            r[i] = ri;
            z[i] = zi;
            p[i] = zi;
            b_norm_sq += b_vec[i] * b_vec[i];
            r_norm_sq += ri * ri;
            rz_old += ri * zi;
        }
        let tol_sq = EBM_CG_RELATIVE_TOLERANCE * EBM_CG_RELATIVE_TOLERANCE * b_norm_sq.max(1.0);
        if r_norm_sq <= tol_sq || rz_old <= 0.0 {
            return x;
        }
        for _ in 0..EBM_CG_MAX_ITERATIONS {
            apply(&p, &mut ap);
            let mut pap = 0.0_f64;
            for i in 0..n {
                pap += p[i] * ap[i];
            }
            if pap <= 0.0 {
                break;
            }
            let alpha = rz_old / pap;
            let mut r_sq = 0.0_f64;
            let mut rz_new = 0.0_f64;
            for i in 0..n {
                x[i] += alpha * p[i];
                let ri = r[i] - alpha * ap[i];
                let zi = ri / diag[i];
                r[i] = ri;
                z[i] = zi;
                r_sq += ri * ri;
                rz_new += ri * zi;
            }
            if r_sq <= tol_sq || rz_new <= 0.0 {
                break;
            }
            let beta = rz_new / rz_old;
            for i in 0..n {
                p[i] = z[i] + beta * p[i];
            }
            rz_old = rz_new;
        }
        x
    }
}

/// Solves `ClimateModelProfile::DiagnosticSeasonalV1` directly on the Atlas source surface.
pub(super) fn solve(
    surface: &SphericalSurfaceSnapshot,
    geometry: &BuiltGeometry,
    terrain_fingerprint: [u8; 32],
    spec: &ClimateSpec,
    quality_profile: NaturalQualityProfile,
    cancellation: &BuildCancellation,
) -> Result<(GlobalCirculationSnapshot, NaturalQualityReport, [u8; 32]), AtlasGenerationError> {
    let total_timer = StageTimer::now();
    check_cancelled(cancellation)?;
    spec.validate()
        .map_err(|e| AtlasGenerationError::Geometry(e.to_string()))?;

    let fields = &geometry.fields;
    let n = surface.cells().len();
    let surface_ref = SurfaceRef::try_for_spherical(surface)
        .map_err(|e| AtlasGenerationError::Geometry(e.to_string()))?;

    let mut orography_m = Vec::with_capacity(n);
    let mut ocean_fraction = Vec::with_capacity(n);
    let mut land_et_fraction = Vec::with_capacity(n);
    let mut published_land = Vec::with_capacity(n);
    let mut surface_albedo = Vec::with_capacity(n);
    for i in 0..n {
        if i % 1024 == 0 {
            check_cancelled(cancellation)?;
        }
        let ocean = f64::from(fields.ocean_fraction[i]).clamp(0.0, 1.0);
        let land = 1.0 - ocean;
        let dry = f64::from(fields.dry_fraction[i]).clamp(0.0, 1.0);
        let orog =
            atmospheric_reference_surface_height_m(fields.exposed_elevation_m[i], land as f32);
        let snow_prior = ((orog - P4_HIGHLAND_ALBEDO_RAMP_ONSET_M)
            / P4_HIGHLAND_ALBEDO_RAMP_SPAN_M)
            .clamp(0.0, 1.0);
        let albedo = P4_OPEN_OCEAN_SURFACE_ALBEDO
            + P4_SNOW_FREE_LAND_SURFACE_ALBEDO_INCREMENT * land
            + P4_HIGHLAND_SURFACE_ALBEDO_INCREMENT * snow_prior * land;
        orography_m.push(orog);
        ocean_fraction.push(ocean);
        land_et_fraction
            .push(dry * (1.0 - formation_runoff_fraction(fields.relative_permeability[i])));
        published_land.push(
            fields
                .land_ocean()
                .get(i)
                .expect("validated land/ocean field")
                == LandOceanKind::Land,
        );
        surface_albedo.push(albedo as f32);
    }

    let topo = VoronoiTopology::build(surface, &orography_m, cancellation)?;
    let axial_tilt_rad = f64::from(spec.axial_tilt_degrees()).to_radians();
    let temperature_offset_c = f64::from(spec.temperature_offset_c());
    let moisture_scale = f64::from(spec.moisture_scale());
    let (air_storage_j_m2_k, mixed_layer_storage_j_m2_k) =
        p4_seasonal_storage_heat_capacities_j_m2_k();

    // Precompute monthly ASR and North-Coakley seasonal storage equilibrium targets per cell.
    let mut asr_by_month = vec![vec![0.0_f64; n]; CLIMATE_MONTH_COUNT];
    let mut eq_air_sl_by_month = vec![vec![0.0_f64; n]; CLIMATE_MONTH_COUNT];
    let mut eq_sst_by_month = vec![vec![0.0_f64; n]; CLIMATE_MONTH_COUNT];
    let mut longwave_slope = vec![0.0_f64; n];
    let mut planetary_albedo_area_sum = 0.0_f64;
    let mut declinations = [0.0_f64; CLIMATE_MONTH_COUNT];
    for (month, decl) in declinations.iter_mut().enumerate() {
        let phase = TAU * (month as f64 + MONTH_PHASE_OFFSET) / CLIMATE_MONTH_COUNT as f64;
        *decl = axial_tilt_rad * (-phase.cos());
    }

    for i in 0..n {
        if i % 1024 == 0 {
            check_cancelled(cancellation)?;
        }
        let lat = topo.cell_lat_rad[i];
        let albedo = f64::from(surface_albedo[i]);
        planetary_albedo_area_sum += planetary_albedo_from_surface(albedo) * topo.areas_m2[i];

        let mut cell_asr = [0.0_f64; CLIMATE_MONTH_COUNT];
        for month in 0..CLIMATE_MONTH_COUNT {
            let ins = daily_mean_insolation(lat, declinations[month]);
            let asr = absorbed_shortwave_w_m2(ins, albedo);
            cell_asr[month] = asr;
            asr_by_month[month][i] = asr;
        }
        let annual_asr = cell_asr.iter().sum::<f64>() / CLIMATE_MONTH_COUNT as f64;
        let annual_sl_c = (gray_equilibrium_surface_temperature_c(annual_asr)
            + temperature_offset_c)
            .clamp(P4_SURFACE_TARGET_RANGE_C[0], P4_SURFACE_TARGET_RANGE_C[1]);
        let slope_b = gray_longwave_slope_w_m2_k(annual_sl_c);
        longwave_slope[i] = slope_b;

        let sst_months = seasonal_storage_equilibrium_temperature_c(
            &cell_asr,
            annual_sl_c,
            slope_b,
            mixed_layer_storage_j_m2_k,
        );
        let air_months = seasonal_storage_equilibrium_temperature_c(
            &cell_asr,
            annual_sl_c,
            slope_b,
            air_storage_j_m2_k + ocean_fraction[i] * mixed_layer_storage_j_m2_k,
        );
        for month in 0..CLIMATE_MONTH_COUNT {
            eq_sst_by_month[month][i] = sst_months[month];
            eq_air_sl_by_month[month][i] = air_months[month];
        }
    }

    let layout = ClimateLayerLayout::for_profile(ClimateModelProfile::DiagnosticSeasonalV1);
    let moisture_column_kg_m2 =
        layout.moisture_column_mass_per_area(ClimateLayerRole::LowerAtmosphere);
    let layer_separation_m =
        0.5 * (LOWER_ATMOSPHERE_REFERENCE_THICKNESS_M + UPPER_ATMOSPHERE_REFERENCE_THICKNESS_M);

    let solve_month = |month: usize| -> Result<MonthSolution, AtlasGenerationError> {
        check_cancelled(cancellation)?;
        solve_single_month(
            month,
            declinations[month],
            &topo,
            &orography_m,
            &ocean_fraction,
            &land_et_fraction,
            &published_land,
            &asr_by_month[month],
            &eq_air_sl_by_month[month],
            &eq_sst_by_month[month],
            &longwave_slope,
            moisture_column_kg_m2,
            layer_separation_m,
            moisture_scale,
            cancellation,
        )
    };

    #[cfg(not(target_arch = "wasm32"))]
    let months = (0..CLIMATE_MONTH_COUNT)
        .into_par_iter()
        .map(solve_month)
        .collect::<Result<Vec<_>, _>>()?;
    #[cfg(target_arch = "wasm32")]
    let months = (0..CLIMATE_MONTH_COUNT)
        .map(solve_month)
        .collect::<Result<Vec<_>, _>>()?;

    // Transpose month-major buffers into cell-major Monthly*Field containers.
    let mut near_wind = vec![[[0.0_f32; 3]; CLIMATE_MONTH_COUNT]; n];
    let mut upper_wind = vec![[[0.0_f32; 3]; CLIMATE_MONTH_COUNT]; n];
    let mut shear = vec![[[0.0_f32; 3]; CLIMATE_MONTH_COUNT]; n];
    let mut ocean_current = vec![[[0.0_f32; 3]; CLIMATE_MONTH_COUNT]; n];
    let mut air_temp = vec![[0.0_f32; CLIMATE_MONTH_COUNT]; n];
    let mut sst = vec![[0.0_f32; CLIMATE_MONTH_COUNT]; n];
    let mut asr_field = vec![[0.0_f32; CLIMATE_MONTH_COUNT]; n];
    let mut olr_field = vec![[0.0_f32; CLIMATE_MONTH_COUNT]; n];
    let mut humidity = vec![[0.0_f32; CLIMATE_MONTH_COUNT]; n];
    let mut evap = vec![[0.0_f32; CLIMATE_MONTH_COUNT]; n];
    let mut precip = vec![[0.0_f32; CLIMATE_MONTH_COUNT]; n];
    let mut oro_precip = vec![[0.0_f32; CLIMATE_MONTH_COUNT]; n];
    let zero_scalar = vec![[0.0_f32; CLIMATE_MONTH_COUNT]; n];

    let mut annual_evap = 0.0_f64;
    let mut annual_precip = 0.0_f64;
    let mut annual_asr = 0.0_f64;
    let mut annual_olr = 0.0_f64;
    for (m, sol) in months.iter().enumerate() {
        annual_evap += sol.mean_evap_mm_day / CLIMATE_MONTH_COUNT as f64;
        annual_precip += sol.mean_precip_mm_day / CLIMATE_MONTH_COUNT as f64;
        annual_asr += sol.mean_asr_w_m2 / CLIMATE_MONTH_COUNT as f64;
        annual_olr += sol.mean_olr_w_m2 / CLIMATE_MONTH_COUNT as f64;
        for i in 0..n {
            near_wind[i][m] = sol.near_wind[i];
            upper_wind[i][m] = sol.upper_wind[i];
            shear[i][m] = sol.shear[i];
            ocean_current[i][m] = sol.ocean_current[i];
            air_temp[i][m] = sol.air_temp_c[i];
            sst[i][m] = sol.sst_c[i];
            asr_field[i][m] = asr_by_month[m][i] as f32;
            olr_field[i][m] = sol.olr_w_m2[i];
            humidity[i][m] = sol.humidity[i];
            evap[i][m] = sol.evaporation_mm_day[i];
            precip[i][m] = sol.precipitation_mm_day[i];
            oro_precip[i][m] = sol.orographic_mm_day[i];
        }
    }

    let cancelled = || cancellation.is_cancelled();
    let map_climate_err = |e: crate::world::natural::ClimateValidationError| {
        AtlasGenerationError::Geometry(e.to_string())
    };
    let climate_fields = GlobalCirculationFields::new_diagnostic_cancellable(
        MonthlyVector3Field::from_values_cancellable(near_wind, &cancelled)
            .map_err(map_climate_err)?,
        MonthlyVector3Field::from_values_cancellable(upper_wind, &cancelled)
            .map_err(map_climate_err)?,
        MonthlyVector3Field::from_values_cancellable(shear, &cancelled).map_err(map_climate_err)?,
        MonthlyVector3Field::from_values_cancellable(ocean_current, &cancelled)
            .map_err(map_climate_err)?,
        MonthlyScalarField::from_values_cancellable(air_temp, &cancelled)
            .map_err(map_climate_err)?,
        MonthlyScalarField::from_values_cancellable(sst, &cancelled).map_err(map_climate_err)?,
        surface_albedo,
        MonthlyScalarField::from_values_cancellable(asr_field, &cancelled)
            .map_err(map_climate_err)?,
        MonthlyScalarField::from_values_cancellable(olr_field, &cancelled)
            .map_err(map_climate_err)?,
        MonthlyScalarField::from_values_cancellable(humidity, &cancelled)
            .map_err(map_climate_err)?,
        MonthlyScalarField::from_values_cancellable(evap, &cancelled).map_err(map_climate_err)?,
        MonthlyScalarField::from_values_cancellable(precip, &cancelled).map_err(map_climate_err)?,
        MonthlyScalarField::from_values_cancellable(oro_precip, &cancelled)
            .map_err(map_climate_err)?,
        MonthlyScalarField::from_values_cancellable(zero_scalar.clone(), &cancelled)
            .map_err(map_climate_err)?,
        MonthlyScalarField::from_values_cancellable(zero_scalar, &cancelled)
            .map_err(map_climate_err)?,
        &cancelled,
    )
    .map_err(|e| AtlasGenerationError::Geometry(e.to_string()))?;

    let sealed_fields = climate_fields
        .seal_cancellable(&cancelled)
        .map_err(|e| AtlasGenerationError::Geometry(e.to_string()))?;

    let forcing_fingerprint =
        diagnostic_forcing_fingerprint(surface_ref, terrain_fingerprint, spec);
    let model_fingerprint = diagnostic_seasonal_model_fingerprint();
    let input_fingerprint = diagnostic_input_fingerprint(
        surface_ref.fingerprint(),
        forcing_fingerprint,
        model_fingerprint,
        quality_profile,
    );
    let checkpoint = ClimateCheckpoint::new(
        quality_profile,
        ClimateModelProfile::DiagnosticSeasonalV1,
        ProductionIntegratorId::DiagnosticSeasonalV1,
        surface_ref.fingerprint(),
        forcing_fingerprint,
        model_fingerprint,
        input_fingerprint,
        ClimateQuantizationId::DeterministicF64V1,
        CLIMATE_MONTH_COUNT as u32,
        *sealed_fields.state_fingerprint(),
    )
    .map_err(|e| AtlasGenerationError::Geometry(e.to_string()))?;

    let dense_state_bytes = expected_diagnostic_climate_dense_state_bytes(n as u32)
        .ok_or_else(|| AtlasGenerationError::Geometry("diagnostic byte budget overflow".into()))?;
    let solve_report = ClimateSolveReport::new(
        1,
        CLIMATE_MONTH_COUNT as u64,
        CLIMATE_MONTH_COUNT as u64,
        0,
        0.0,
        0.0,
        0.0,
        dense_state_bytes,
    )
    .map_err(|e| AtlasGenerationError::Geometry(e.to_string()))?;

    let planetary_albedo = (planetary_albedo_area_sum / topo.total_area_m2).clamp(0.0, 1.0);
    let budget_report = ClimateBudgetReport::new_with_climatology(
        0.0,
        0.0,
        0.0,
        0.0,
        0.0,
        annual_evap,
        annual_precip,
        annual_asr,
        annual_olr,
        planetary_albedo,
    )
    .map_err(|e| AtlasGenerationError::Geometry(e.to_string()))?;

    let remap_report = ClimateRemapReport::new(0.0, 0.0, 0.0, 0.0, 0.0, n as u32, n as u32)
        .map_err(|e| AtlasGenerationError::Geometry(e.to_string()))?;

    let snapshot = GlobalCirculationSnapshot::new_cancellable(
        GLOBAL_CIRCULATION_SCHEMA_V3,
        surface_ref,
        layout,
        ProductionIntegratorId::DiagnosticSeasonalV1,
        ClimateCapabilitySet::for_profile(ClimateModelProfile::DiagnosticSeasonalV1),
        checkpoint,
        solve_report,
        budget_report,
        remap_report,
        sealed_fields,
        &cancelled,
    )
    .map_err(|e| AtlasGenerationError::Geometry(e.to_string()))?;

    let quality_report = crate::generators::natural::quality::evaluate_diagnostic_climate_quality_for_atlas_cancellable(
        surface,
        (&geometry.fields, terrain_fingerprint),
        &snapshot,
        cancellation,
    )?;
    log::debug!(
        "Atlas diagnostic seasonal climate ms={}",
        total_timer.elapsed().as_millis()
    );
    Ok((snapshot, quality_report, forcing_fingerprint))
}

#[allow(clippy::too_many_arguments)]
fn solve_single_month(
    month: usize,
    declination_rad: f64,
    topo: &VoronoiTopology,
    orography_m: &[f64],
    ocean_fraction: &[f64],
    land_et_fraction: &[f64],
    published_land: &[bool],
    asr_w_m2: &[f64],
    eq_air_sl_c: &[f64],
    eq_sst_c: &[f64],
    longwave_slope: &[f64],
    moisture_column_kg_m2: f64,
    layer_separation_m: f64,
    moisture_scale: f64,
    cancellation: &BuildCancellation,
) -> Result<MonthSolution, AtlasGenerationError> {
    let n = topo.areas_m2.len();
    let _ = month;

    // 1. Flux-conserving spherical heat-transport EBM (North 1975) using the exact
    // linearized OLR slope `B_i` at each cell's local radiative target so global
    // area-weighted `ASR - OLR` closes identically.
    let mut b_air_month = Vec::with_capacity(n);
    for i in 0..n {
        let eq_air_at_elev =
            eq_air_sl_c[i] - CLIMATE_OROGRAPHIC_LAPSE_RATE_C_PER_M * orography_m[i];
        b_air_month.push(gray_longwave_slope_w_m2_k(eq_air_at_elev));
    }
    let t_sl = topo.solve_diffusive_ebm(&b_air_month, eq_air_sl_c);
    check_cancelled(cancellation)?;
    let t_sst_raw = topo.solve_diffusive_ebm(longwave_slope, eq_sst_c);
    check_cancelled(cancellation)?;

    let mut air_temp_c = Vec::with_capacity(n);
    let mut sst_c = Vec::with_capacity(n);
    let mut olr_w_m2 = Vec::with_capacity(n);
    let mut mean_asr_sum = 0.0_f64;
    let mut mean_olr_sum = 0.0_f64;
    for i in 0..n {
        let lapse = CLIMATE_OROGRAPHIC_LAPSE_RATE_C_PER_M * orography_m[i];
        let air_c = (t_sl[i] - lapse).clamp(P4_AIR_TARGET_RANGE_C[0], P4_AIR_TARGET_RANGE_C[1]);
        let eq_air_at_elev = eq_air_sl_c[i] - lapse;
        let olr = linearized_outgoing_longwave_w_m2(asr_w_m2[i], eq_air_at_elev, air_c);
        let sst = t_sst_raw[i].clamp(f64::from(LIQUID_MIXED_LAYER_MIN_C), 60.0);
        air_temp_c.push(air_c as f32);
        sst_c.push(sst as f32);
        olr_w_m2.push(olr as f32);
        mean_asr_sum += asr_w_m2[i] * topo.areas_m2[i];
        mean_olr_sum += olr * topo.areas_m2[i];
    }

    // 2. Diagnostic near-surface wind, thermal monsoon, thermal-wind shear, and Ekman drift.
    let grad_t_sl = topo.gradient_tangent(&t_sl);
    let itcz_lat_rad = ITCZ_DECLINATION_SHIFT_FACTOR * declination_rad;
    let f0 = 2.0 * EARTH_ROTATION_RATE_RAD_S * THERMAL_WIND_EQUATORIAL_REG_LAT_RAD.sin();

    let mut near_wind_f64 = Vec::with_capacity(n);
    let mut near_wind = Vec::with_capacity(n);
    let mut upper_wind = Vec::with_capacity(n);
    let mut shear = Vec::with_capacity(n);
    let mut ocean_current = Vec::with_capacity(n);
    let mut wind_speed = Vec::with_capacity(n);

    for i in 0..n {
        let lat = topo.cell_lat_rad[i];
        let east = topo.cell_east[i];
        let north = topo.cell_north[i];
        let radial = topo.cell_radial[i];

        // Planetary three-cell wind in ITCZ-shifted coordinates.
        let phi_eff = (lat - itcz_lat_rad).clamp(-0.5 * PI, 0.5 * PI);
        let abs_deg = phi_eff.abs().to_degrees();
        let hemi_eff = if phi_eff >= 0.0 { 1.0 } else { -1.0 };
        let (u_belt, v_belt) = if abs_deg <= 30.0 {
            let frac = abs_deg / 30.0;
            (
                -TRADE_WIND_ZONAL_PEAK_M_S * (0.5 * PI * frac).cos(),
                -HADLEY_MERIDIONAL_PEAK_M_S * hemi_eff * (PI * frac).sin(),
            )
        } else if abs_deg <= 60.0 {
            let frac = (abs_deg - 30.0) / 30.0;
            (
                WESTERLY_ZONAL_PEAK_M_S * (PI * frac).sin(),
                FERREL_MERIDIONAL_PEAK_M_S * hemi_eff * (PI * frac).sin(),
            )
        } else {
            let frac = ((abs_deg - 60.0) / 30.0).min(1.0);
            (
                -POLAR_EASTERLY_ZONAL_PEAK_M_S * (PI * frac).sin(),
                -POLAR_MERIDIONAL_PEAK_M_S * hemi_eff * (PI * frac).sin(),
            )
        };

        // Thermal monsoon flow driven by horizontal temperature gradient with Ekman friction turn.
        let gt_e = dot(grad_t_sl[i], east);
        let gt_n = dot(grad_t_sl[i], north);
        let hemi = if lat >= 0.0 { 1.0 } else { -1.0 };
        let raw_e = MONSOON_THERMAL_GRADIENT_SCALE_M2_S_K * gt_e;
        let raw_n = MONSOON_THERMAL_GRADIENT_SCALE_M2_S_K * gt_n;
        let raw_mag = raw_e.hypot(raw_n);
        let cap_scale = if raw_mag > MONSOON_WIND_CAP_M_S {
            MONSOON_WIND_CAP_M_S / raw_mag
        } else {
            1.0
        };
        let (mon_e, mon_n) = rotate_right(
            raw_e * cap_scale,
            raw_n * cap_scale,
            hemi * EKMAN_FRICTION_DEFLECTION_RAD,
        );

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
        wind_speed.push((u_e * u_e + u_n * u_n).sqrt());
        near_wind_f64.push(u_vec);
        let near_f32 = [u_vec[0] as f32, u_vec[1] as f32, u_vec[2] as f32];
        near_wind.push(near_f32);

        // Thermal-wind vertical shear: Delta u = (g * Delta z / (f_eff * T_K)) * (k x grad T_sl).
        // In local (east, north): k x (gt_e, gt_n) = (-gt_n, gt_e).
        let f_coriolis = 2.0 * EARTH_ROTATION_RATE_RAD_S * lat.sin();
        let f_eff = hemi * (f_coriolis * f_coriolis + f0 * f0).sqrt();
        let t_kelvin = (t_sl[i] + CELSIUS_TO_KELVIN_OFFSET_K).max(180.0);
        let coeff = STANDARD_GRAVITY_M_S2 * layer_separation_m / (f_eff * t_kelvin);
        let mut sh_e = coeff * (-gt_n);
        let mut sh_n = coeff * gt_e;
        let sh_mag = sh_e.hypot(sh_n);
        if sh_mag > THERMAL_WIND_SHEAR_CAP_M_S {
            let scale = THERMAL_WIND_SHEAR_CAP_M_S / sh_mag;
            sh_e *= scale;
            sh_n *= scale;
        }
        let sh_vec = project_tangent(
            [
                sh_e * east[0] + sh_n * north[0],
                sh_e * east[1] + sh_n * north[1],
                sh_e * east[2] + sh_n * north[2],
            ],
            radial,
        );
        let up_vec = [
            f64::from(near_f32[0]) + sh_vec[0],
            f64::from(near_f32[1]) + sh_vec[1],
            f64::from(near_f32[2]) + sh_vec[2],
        ];
        let up_f32 = [up_vec[0] as f32, up_vec[1] as f32, up_vec[2] as f32];
        // Exact float identity: shear = upper - near_surface.
        let sh_f32 = [
            up_f32[0] - near_f32[0],
            up_f32[1] - near_f32[1],
            up_f32[2] - near_f32[2],
        ];
        upper_wind.push(up_f32);
        shear.push(sh_f32);

        // Wind-driven Ekman ocean current; strictly zero on published land cells.
        if published_land[i] {
            ocean_current.push([0.0; 3]);
        } else {
            let (oc_e, oc_n) = rotate_right(
                u_e * OCEAN_EKMAN_DRIFT_RATIO,
                u_n * OCEAN_EKMAN_DRIFT_RATIO,
                hemi * OCEAN_EKMAN_DEFLECTION_RAD,
            );
            let oc_vec = project_tangent(
                [
                    oc_e * east[0] + oc_n * north[0],
                    oc_e * east[1] + oc_n * north[1],
                    oc_e * east[2] + oc_n * north[2],
                ],
                radial,
            );
            ocean_current.push([oc_vec[0] as f32, oc_vec[1] as f32, oc_vec[2] as f32]);
        }
    }

    check_cancelled(cancellation)?;

    // 3. Conservative upwind finite-volume moisture transport with Smith–Barstad orographic rain.
    // Edge volume flux M_q * L_e * u_n (kg s^-1 per unit q).
    let mut edge_volume_flux = vec![0.0_f64; topo.edge_lengths_m.len()];
    for i in 0..n {
        let ui = near_wind_f64[i];
        for &(j, edge_idx, sign) in &topo.neighbors[topo.offsets[i]..topo.offsets[i + 1]] {
            if sign > 0.0 {
                let uj = near_wind_f64[j as usize];
                let u_mid = [
                    0.5 * (ui[0] + uj[0]),
                    0.5 * (ui[1] + uj[1]),
                    0.5 * (ui[2] + uj[2]),
                ];
                let un = dot(u_mid, topo.edge_normals[edge_idx as usize]);
                edge_volume_flux[edge_idx as usize] =
                    moisture_column_kg_m2 * topo.edge_lengths_m[edge_idx as usize] * un;
            }
        }
    }

    let mut q_sat_air = Vec::with_capacity(n);
    let mut q_sat_sst = Vec::with_capacity(n);
    let mut evap_coeff = Vec::with_capacity(n);
    let mut k_bg = Vec::with_capacity(n);
    let mut k_oro = Vec::with_capacity(n);
    let mut q = Vec::with_capacity(n);

    for i in 0..n {
        let qs_air = saturation_specific_humidity_kg_kg(f64::from(air_temp_c[i]));
        let qs_sst = saturation_specific_humidity_kg_kg(f64::from(sst_c[i]));
        q_sat_air.push(qs_air);
        q_sat_sst.push(qs_sst);

        let bulk_speed = wind_speed[i].max(BULK_EVAPORATION_MIN_WIND_M_S);
        // Bulk ocean evaporation coefficient in kg m^-2 s^-1 per unit (q_sat - q).
        evap_coeff.push(
            ocean_fraction[i]
                * moisture_scale
                * BULK_MOISTURE_TRANSFER_COEFFICIENT
                * P4_REFERENCE_AIR_DENSITY_KG_M3
                * bulk_speed,
        );

        let lat = topo.cell_lat_rad[i];
        let d_itcz_deg = (lat - itcz_lat_rad).to_degrees().abs();
        let abs_lat_deg = lat.abs().to_degrees();
        let itcz_boost = 1.6 * (-(d_itcz_deg / 12.0).powi(2)).exp();
        let subtrop_dry = 1.0 - 0.65 * (-((d_itcz_deg - 27.0) / 10.0).powi(2)).exp();
        let storm_boost = 0.8 * (-((abs_lat_deg - 50.0) / 12.0).powi(2)).exp();
        let rate_bg = (subtrop_dry + itcz_boost + storm_boost) / BASE_VAPOR_RESIDENCE_SECONDS;
        k_bg.push(rate_bg);

        // Smith & Barstad (2004) upslope orographic condensation rate.
        let w_oro = dot(near_wind_f64[i], topo.terrain_gradient[i]).max(0.0);
        k_oro.push(w_oro / OROGRAPHIC_CONDENSATION_SCALE_HEIGHT_M);

        q.push((0.65 * qs_air).min(P4_MAX_SPECIFIC_HUMIDITY_KG_KG));
    }

    // Gauss–Seidel upwind M-matrix relaxation for steady-state conservative column moisture.
    // Each cell solves its exact 3-segment piecewise-linear monotonic balance equation
    // so there is no threshold oscillation across `q_thresh` or `q_sat_sst`.
    for sweep in 0..MOISTURE_GAUSS_SEIDEL_SWEEPS {
        if sweep % 8 == 0 {
            check_cancelled(cancellation)?;
        }
        let mut max_rel_delta = 0.0_f64;
        for i in 0..n {
            let area = topo.areas_m2[i];
            let mut outflow = 0.0_f64;
            let mut inflow_flux = 0.0_f64;
            for &(j, edge_idx, sign) in &topo.neighbors[topo.offsets[i]..topo.offsets[i + 1]] {
                let flux = edge_volume_flux[edge_idx as usize] * f64::from(sign);
                if flux >= 0.0 {
                    outflow += flux;
                } else {
                    inflow_flux += (-flux) * q[j as usize];
                }
            }
            let one_minus_et = 1.0 - land_et_fraction[i];
            let a0 = outflow + one_minus_et * (k_bg[i] + k_oro[i]) * moisture_column_kg_m2 * area;
            let a_sat = one_minus_et
                * (moisture_column_kg_m2 * area / SUPERSATURATION_CONDENSATION_SECONDS);
            let a_evap = evap_coeff[i] * area;
            let q_thresh = CONDENSATION_RELATIVE_HUMIDITY_THRESHOLD * q_sat_air[i];
            let q_new =
                solve_cell_moisture_root(a0, a_sat, q_thresh, a_evap, q_sat_sst[i], inflow_flux)
                    .clamp(0.0, P4_MAX_SPECIFIC_HUMIDITY_KG_KG);
            let denom_scale = q[i].abs().max(q_new.abs()).max(1.0e-7);
            max_rel_delta = max_rel_delta.max((q_new - q[i]).abs() / denom_scale);
            q[i] = q_new;
        }
        if max_rel_delta < MOISTURE_RELATIVE_TOLERANCE && sweep >= 15 {
            let mut evap_sum = 0.0_f64;
            let mut precip_sum = 0.0_f64;
            for i in 0..n {
                let qi = q[i];
                let q_thresh = CONDENSATION_RELATIVE_HUMIDITY_THRESHOLD * q_sat_air[i];
                let p_kg = (k_bg[i] + k_oro[i]) * moisture_column_kg_m2 * qi
                    + ((qi - q_thresh).max(0.0) / SUPERSATURATION_CONDENSATION_SECONDS)
                        * moisture_column_kg_m2;
                let e_kg =
                    evap_coeff[i] * (q_sat_sst[i] - qi).max(0.0) + land_et_fraction[i] * p_kg;
                evap_sum += e_kg * topo.areas_m2[i];
                precip_sum += p_kg * topo.areas_m2[i];
            }
            let scale = evap_sum.max(precip_sum);
            if scale == 0.0
                || (evap_sum - precip_sum).abs() / scale < MOISTURE_GLOBAL_CLOSURE_TOLERANCE
            {
                break;
            }
        }
    }

    // Diagnose final evaporation, total precipitation, and orographic share in mm/day.
    let mut humidity = Vec::with_capacity(n);
    let mut evaporation_mm_day = Vec::with_capacity(n);
    let mut precipitation_mm_day = Vec::with_capacity(n);
    let mut orographic_mm_day = Vec::with_capacity(n);
    let mut evap_area_sum = 0.0_f64;
    let mut precip_area_sum = 0.0_f64;
    for i in 0..n {
        let qi = q[i];
        let q_thresh = CONDENSATION_RELATIVE_HUMIDITY_THRESHOLD * q_sat_air[i];
        let p_bg_kg = k_bg[i] * moisture_column_kg_m2 * qi;
        let p_sat_kg = ((qi - q_thresh).max(0.0) / SUPERSATURATION_CONDENSATION_SECONDS)
            * moisture_column_kg_m2;
        let p_oro_kg = k_oro[i] * moisture_column_kg_m2 * qi;
        let p_total_kg = p_bg_kg + p_sat_kg + p_oro_kg;
        let e_ocean_kg = evap_coeff[i] * (q_sat_sst[i] - qi).max(0.0);
        let e_land_kg = land_et_fraction[i] * p_total_kg;
        let e_total_kg = e_ocean_kg + e_land_kg;

        let p_mm = p_total_kg * MEAN_SOLAR_DAY_SECONDS;
        let p_oro_mm = (p_oro_kg * MEAN_SOLAR_DAY_SECONDS).min(p_mm);
        let e_mm = e_total_kg * MEAN_SOLAR_DAY_SECONDS;

        humidity.push(qi as f32);
        evaporation_mm_day.push(e_mm as f32);
        precipitation_mm_day.push(p_mm as f32);
        orographic_mm_day.push(p_oro_mm as f32);
        evap_area_sum += e_mm * topo.areas_m2[i];
        precip_area_sum += p_mm * topo.areas_m2[i];
    }

    Ok(MonthSolution {
        air_temp_c,
        sst_c,
        olr_w_m2,
        near_wind,
        upper_wind,
        shear,
        ocean_current,
        humidity,
        evaporation_mm_day,
        precipitation_mm_day,
        orographic_mm_day,
        mean_evap_mm_day: evap_area_sum / topo.total_area_m2,
        mean_precip_mm_day: precip_area_sum / topo.total_area_m2,
        mean_asr_w_m2: mean_asr_sum / topo.total_area_m2,
        mean_olr_w_m2: mean_olr_sum / topo.total_area_m2,
    })
}

/// Solves the strictly increasing piecewise-linear cell moisture balance:
/// `a0 * q + a_sat * max(0, q - q_thresh) - a_evap * max(0, q_sst - q) = inflow_flux`.
fn solve_cell_moisture_root(
    a0: f64,
    a_sat: f64,
    q_thresh: f64,
    a_evap: f64,
    q_sst: f64,
    inflow_flux: f64,
) -> f64 {
    let eval = |q: f64| {
        a0 * q + a_sat * (q - q_thresh).max(0.0) - a_evap * (q_sst - q).max(0.0) - inflow_flux
    };
    if eval(0.0) >= 0.0 {
        return 0.0;
    }
    let (b1, b2) = if q_thresh <= q_sst {
        (q_thresh, q_sst)
    } else {
        (q_sst, q_thresh)
    };
    // Segment 1: [0, b1] — below both thresholds (evaporation active, supersaturation inactive).
    if eval(b1) >= 0.0 {
        let denom = a0 + a_evap;
        return if denom > 0.0 {
            (inflow_flux + a_evap * q_sst) / denom
        } else {
            0.0
        };
    }
    // Segment 2: [b1, b2] — above the smaller threshold only.
    if eval(b2) >= 0.0 {
        if q_thresh <= q_sst {
            let denom = a0 + a_sat + a_evap;
            return (inflow_flux + a_sat * q_thresh + a_evap * q_sst) / denom;
        }
        return if a0 > 0.0 { inflow_flux / a0 } else { b1 };
    }
    // Segment 3: [b2, inf) — above both thresholds (evaporation inactive, supersaturation active).
    let denom = a0 + a_sat;
    if denom > 0.0 {
        (inflow_flux + a_sat * q_thresh) / denom
    } else {
        b2
    }
}

fn project_tangent(vector: [f64; 3], radial: [f64; 3]) -> [f64; 3] {
    let r = dot(vector, radial);
    [
        vector[0] - r * radial[0],
        vector[1] - r * radial[1],
        vector[2] - r * radial[2],
    ]
}

fn rotate_right(east: f64, north: f64, angle_rad: f64) -> (f64, f64) {
    let (sin, cos) = angle_rad.sin_cos();
    (east * cos + north * sin, -east * sin + north * cos)
}

fn diagnostic_forcing_fingerprint(
    surface_ref: SurfaceRef,
    terrain_fingerprint: [u8; 32],
    spec: &ClimateSpec,
) -> [u8; 32] {
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"sekai.diagnostic-seasonal-forcing.v1\0");
    hasher.update(&surface_ref.fingerprint());
    hasher.update(&terrain_fingerprint);
    hasher.update(&spec.schema_version.to_le_bytes());
    hasher.update(&spec.axial_tilt_centideg.to_le_bytes());
    hasher.update(&spec.temperature_offset_deci_c.to_le_bytes());
    hasher.update(&spec.moisture_scale_permille.to_le_bytes());
    *hasher.finalize().as_bytes()
}

fn diagnostic_input_fingerprint(
    grid_fingerprint: [u8; 32],
    forcing_fingerprint: [u8; 32],
    model_fingerprint: [u8; 32],
    quality_profile: NaturalQualityProfile,
) -> [u8; 32] {
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"sekai.diagnostic-seasonal-input.v1\0");
    hasher.update(&grid_fingerprint);
    hasher.update(&forcing_fingerprint);
    hasher.update(&model_fingerprint);
    hasher.update(&[match quality_profile {
        NaturalQualityProfile::Draft => 1,
        NaturalQualityProfile::Standard => 2,
        NaturalQualityProfile::High => 3,
    }]);
    *hasher.finalize().as_bytes()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::generators::natural::{sample_site_climatology, SiteClimatologyInputs};
    use crate::world::natural::atlas_terrain::{coast::CoastMap, AtlasSiteWater};
    use crate::world::natural::{
        AtlasCellFields, LandOceanField, SiteClimatologySource, SiteRegion, SiteTerrainSource,
        SurfaceWaterField, SurfaceWaterKind,
    };
    use crate::world::CellId;
    use civ_atlas_terrain::{TerrainParams, TerrainShape};

    fn small_atlas_surface() -> SphericalSurfaceSnapshot {
        let params = TerrainParams {
            seed: 42,
            shape: TerrainShape {
                cells: 12_000,
                ..Default::default()
            },
        };
        let cancel = BuildCancellation::new();
        let (_fine, surface) =
            super::super::prepare_source(&params, crate::world::natural::ATLAS_FINE_SCALE, &cancel)
                .expect("small Atlas Voronoi fixture builds cleanly");
        (*surface).clone()
    }

    #[test]
    fn diagnostic_seasonal_climate_closes_budgets_and_produces_thermal_wind_eady() {
        let surface = small_atlas_surface();
        let n = surface.cells().len();
        let mut land_ocean_raw = Vec::with_capacity(n);
        let mut bed_elevation_m = Vec::with_capacity(n);
        let mut exposed_elevation_m = Vec::with_capacity(n);
        let mut ocean_fraction = Vec::with_capacity(n);
        let mut dry_fraction = Vec::with_capacity(n);
        let mut ocean_volume_m3 = Vec::with_capacity(n);
        for cell in surface.cells() {
            let [x, y, z] = cell.centroid.components();
            let lat_deg = z.asin().to_degrees();
            let lon_deg = y.atan2(x).to_degrees();
            // One continent with a north-south mountain ridge around lon 0° to test
            // thermal-wind shear, monsoons, and orographic rain shadows.
            let is_land = lat_deg.abs() < 65.0 && lon_deg.abs() < 50.0;
            if is_land {
                let ridge = (-(lon_deg / 12.0).powi(2)).exp();
                let elev = 200.0 + 2_800.0 * ridge;
                land_ocean_raw.push(LandOceanKind::Land.raw());
                bed_elevation_m.push(elev as f32);
                exposed_elevation_m.push(elev as f32);
                ocean_fraction.push(0.0);
                dry_fraction.push(1.0);
                ocean_volume_m3.push(0.0);
            } else {
                land_ocean_raw.push(LandOceanKind::Ocean.raw());
                bed_elevation_m.push(-3_000.0);
                exposed_elevation_m.push(0.0);
                ocean_fraction.push(1.0);
                dry_fraction.push(0.0);
                ocean_volume_m3.push(3_000.0 * cell.area.get());
            }
        }
        let geometry = BuiltGeometry {
            fields: AtlasCellFields {
                land_ocean: LandOceanField::from_raw(land_ocean_raw).unwrap(),
                bed_elevation_m,
                exposed_elevation_m: exposed_elevation_m.clone(),
                ocean_fraction,
                lake_fraction: vec![0.0; n],
                dry_fraction,
                ocean_volume_m3,
                lake_volume_m3: vec![0.0; n],
                relative_permeability: vec![0.5; n],
            },
            water: AtlasSiteWater::new(vec![None; n], CoastMap::unrefined(0)),
            lakes: Vec::new(),
            lake_cells: Vec::new(),
        };
        let cancel = BuildCancellation::new();
        let spec = ClimateSpec::default();
        let terrain_fp = [7u8; 32];

        let (snapshot, report, forcing_fp) = solve(
            &surface,
            &geometry,
            terrain_fp,
            &spec,
            NaturalQualityProfile::Standard,
            &cancel,
        )
        .unwrap();
        let (again, _, forcing_fp_again) = solve(
            &surface,
            &geometry,
            terrain_fp,
            &spec,
            NaturalQualityProfile::Standard,
            &cancel,
        )
        .unwrap();
        assert_eq!(forcing_fp, forcing_fp_again);
        assert_eq!(
            snapshot.checkpoint().fingerprint(),
            again.checkpoint().fingerprint()
        );
        assert_eq!(
            snapshot.profile(),
            ClimateModelProfile::DiagnosticSeasonalV1
        );
        assert_eq!(snapshot.work_face_resolution(), None);
        snapshot.validate_against(&surface).unwrap();

        let budget = snapshot.budget_report();
        assert!(
            budget.toa_net_radiation_global_mean_w_m2().abs() < 5.0,
            "TOA net should close tightly: {}",
            budget.toa_net_radiation_global_mean_w_m2()
        );
        assert!(
            budget.evaporation_precipitation_relative_imbalance() < 0.05,
            "E/P imbalance must stay below 5%: {}",
            budget.evaporation_precipitation_relative_imbalance()
        );
        assert!(budget.precipitation_global_mean_mm_day() > 0.5);

        for required in [
            "evaporation-precipitation-relative-imbalance",
            "toa-net-radiation-global-mean-w-m2",
            "ocean-current-land-leakage-max-m-s",
            "low-latitude-easterly-fraction",
            "midlatitude-westerly-fraction",
            "seasonal-hemisphere-phase-fraction",
            "vertical-shear-rms-m-s",
        ] {
            let metric = report
                .metrics()
                .iter()
                .find(|m| m.id().name() == required)
                .unwrap_or_else(|| panic!("missing metric {required}"));
            assert_eq!(
                metric.status(),
                crate::world::natural::QualityMetricStatus::Pass,
                "{metric:?}"
            );
        }

        // Verify Voxim site climatology export produces finite thermal-wind Eady rates
        // and stamps `DiagnosticSeasonalV1`.
        let anchor = surface
            .cells()
            .iter()
            .enumerate()
            .find(|&(i, c)| {
                let lat = c.centroid.components()[2].asin().to_degrees();
                geometry.fields.dry_fraction[i] > 0.5 && (35.0..=55.0).contains(&lat)
            })
            .map(|(i, _)| CellId::from_raw(i as u32))
            .unwrap();
        let surface_water = SurfaceWaterField::from_raw(
            geometry
                .fields
                .dry_fraction
                .iter()
                .map(|&d| {
                    if d > 0.5 {
                        SurfaceWaterKind::DryLand.raw()
                    } else {
                        SurfaceWaterKind::Ocean.raw()
                    }
                })
                .collect(),
        )
        .unwrap();
        let site = sample_site_climatology(
            &SiteClimatologyInputs {
                surface: &surface,
                climate: &snapshot,
                surface_water: &surface_water,
                elevation_m: &exposed_elevation_m,
                climate_face_resolution: 20,
            },
            &SiteRegion::new(anchor, 0.0, 1.0, 8_192.0).unwrap(),
            SiteClimatologySource {
                terrain_source: SiteTerrainSource::CivAtlas,
                fixed_terrain_scale: Some(4),
                world_seed: 42,
                surface_fingerprint: "test".into(),
                build_result_hash: "test".into(),
                graph_contract_version: 1,
                global_circulation_fingerprint: "test".into(),
                global_circulation_schema: GLOBAL_CIRCULATION_SCHEMA_V3,
                climate_profile: snapshot.profile(),
                quality_profile: NaturalQualityProfile::Standard,
                sekai_package_version: "0.1.0".into(),
            },
        )
        .unwrap();
        assert_eq!(
            site.source.climate_profile,
            ClimateModelProfile::DiagnosticSeasonalV1
        );
        assert_eq!(
            site.methods.eady_growth_rate,
            "thermal_wind_lindzen_farrell_1980_v1"
        );
        let mean_eady: f64 = site
            .months
            .iter()
            .map(|m| m.eady_growth_rate_per_day.unwrap())
            .sum::<f64>()
            / 12.0;
        assert!(
            mean_eady > 0.05 && mean_eady.is_finite(),
            "mid-latitude thermal-wind Eady rate must be positive: {mean_eady}"
        );
    }
}
