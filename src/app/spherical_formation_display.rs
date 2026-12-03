//! Immutable field document for the formation-product chain (P2v5→P5).
//!
//! Mirrors the natural-foundation document boundary: it extracts shared
//! siblings from one complete causal-formation bundle build outcome,
//! cross-validates their identities, and exposes the same renderer-independent
//! [`FieldDocument`] surface the spherical presenters already consume.

use std::sync::Arc;

use thiserror::Error;

use super::field_document::{owned_view_diagnostics, FieldDocument};
use super::natural_field_payloads::elevation_display_radius_m;
use crate::engine::{
    ArtifactError, BuildOutcome, BuildOutcomeIntegrityError, BuildProvenance, BuildReport,
    BuildResultHash,
};
use crate::generators::natural::{
    NaturalFormationBundleArtifact, ReliefSpecArtifact, ResolvedTectonicInput,
    ResolvedTectonicInputArtifact,
};
use crate::generators::spatial::SphericalSurfaceArtifact;
use crate::view::{
    DisplayRangeMode, FieldCatalog, FieldPayloadRef, FieldViewError, OwnedViewDiagnostic,
    SphericalPresentationSource, ALBEDO_DISPLAY_MAX, ALBEDO_DISPLAY_MIN, ARIDITY_INDEX_DISPLAY_MAX,
    BUDYKO_RUNOFF_DISPLAY_MAX_MM_YR, EADY_STORM_DISPLAY_MAX_PER_DAY,
    MONSOON_REVERSAL_DISPLAY_MAX_M_S, PRECIPITATION_DISPLAY_MAX_MM_YR,
    PRESSURE_HEIGHT_DISPLAY_RADIUS_M, SSH_ANOMALY_DISPLAY_RADIUS_M, SST_ANOMALY_DISPLAY_RADIUS_C,
    TEMPERATURE_DISPLAY_MAX_C, TEMPERATURE_DISPLAY_MIN_C, TEMPERATURE_SEASONALITY_DISPLAY_MAX_C,
    TERRAIN_SLOPE_DISPLAY_MAX_DEG, WATER_BALANCE_DISPLAY_RADIUS_MM_YR,
};
use crate::world::fields::{FieldId, FieldRegistry, ValueRange};
use crate::world::natural::{
    annual_local_runoff_mm_field_id, budyko_fu_evaporation_fraction,
    circulation_annual_evaporation_mm_field_id,
    circulation_annual_orographic_precipitation_mm_field_id,
    circulation_annual_precipitation_mm_field_id, circulation_aridity_index_field_id,
    circulation_budyko_runoff_mm_field_id, circulation_eady_storm_activity_per_day_field_id,
    circulation_january_air_temperature_c_field_id, circulation_january_ocean_current_m_s_field_id,
    circulation_january_precipitation_mm_field_id, circulation_january_pressure_height_m_field_id,
    circulation_january_wind_m_s_field_id, circulation_july_air_temperature_c_field_id,
    circulation_july_ocean_current_m_s_field_id, circulation_july_precipitation_mm_field_id,
    circulation_july_pressure_height_m_field_id, circulation_july_wind_m_s_field_id,
    circulation_koppen_climate_field_id, circulation_mean_absorbed_shortwave_w_m2_field_id,
    circulation_mean_air_temperature_c_field_id, circulation_mean_outgoing_longwave_w_m2_field_id,
    circulation_mean_relative_humidity_pct_field_id, circulation_monsoon_reversal_m_s_field_id,
    circulation_prevailing_wind_m_s_field_id, circulation_sea_surface_height_anomaly_m_field_id,
    circulation_sst_zonal_anomaly_c_field_id, circulation_surface_albedo_field_id,
    circulation_surface_ocean_current_m_s_field_id, circulation_temperature_seasonality_c_field_id,
    circulation_upper_wind_m_s_field_id, circulation_water_balance_mm_field_id,
    classify_koppen_peel_2007, climatological_annual_total_mm, climatological_monthly_mean,
    coastal_deposition_m_field_id, coastal_deposition_rate_m_per_year_field_id,
    coastal_erosion_m_field_id, coastal_erosion_rate_m_per_year_field_id, crust_kind_field_id,
    crust_thickness_field_id, drainage_area_km2_field_id, fluvial_erosion_depth_m_field_id,
    fluvial_erosion_rate_m_per_year_field_id, hillslope_deposition_m_field_id,
    hillslope_deposition_rate_m_per_year_field_id, hillslope_erosion_m_field_id,
    hillslope_erosion_rate_m_per_year_field_id, isostatic_response_m_field_id,
    isostatic_response_rate_m_per_year_field_id, lake_depth_m_field_id, land_ocean_field_id,
    mean_annual_discharge_m3_s_field_id, ocean_age_myr_field_id, plate_id_field_id,
    priestley_taylor_pet_mm_day, primary_elevation_m_field_id,
    routed_sediment_deposition_m_field_id, routed_sediment_deposition_rate_m_per_year_field_id,
    saturation_specific_humidity_kg_kg, sediment_deposition_thickness_m_field_id,
    spherical_formation_field_registry, strahler_stream_order_field_id,
    surface_elevation_m_field_id, surface_terrain_slope_deg_field_id, surface_water_kind_field_id,
    tectonic_displacement_m_field_id, tectonic_displacement_rate_m_per_year_field_id,
    ClimateBudgetReport, ClimateLayerRole, GlobalCirculationSnapshot, LandOceanField,
    LandOceanKind, NaturalFieldRegistryError, PrimaryReliefValidationError, SeaLevelPolicy,
    CLIMATE_MONTH_COUNT,
};
use crate::world::spatial::{
    canonical_east_north_basis, central_angle, SphericalSurfaceSnapshot, SurfaceRef,
};
use crate::world::RootSeed;

const SPHERICAL_FORMATION_GRAPH_CONTRACT_VERSION: u16 = 3;

/// Stable provenance identity for one complete formation-product document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct SphericalFormationBuildIdentity {
    root_seed: RootSeed,
    surface_ref: SurfaceRef,
    build_result_hash: BuildResultHash,
    graph_contract_version: u16,
}

impl SphericalFormationBuildIdentity {
    fn new(provenance: &BuildProvenance, surface_ref: SurfaceRef) -> Self {
        Self {
            root_seed: provenance.root_seed(),
            surface_ref,
            build_result_hash: *provenance.result_hash(),
            graph_contract_version: SPHERICAL_FORMATION_GRAPH_CONTRACT_VERSION,
        }
    }

    /// Returns the root seed that drove the authoritative graph.
    pub(super) const fn root_seed(&self) -> RootSeed {
        self.root_seed
    }

    /// Returns the exact authoritative surface identity.
    pub(super) const fn surface_ref(&self) -> SurfaceRef {
        self.surface_ref
    }

    /// Returns the engine-audited result hash of the complete build.
    pub(super) const fn build_result_hash(&self) -> &BuildResultHash {
        &self.build_result_hash
    }

    /// Returns the presentation contract version of the formation graph.
    pub(super) const fn graph_contract_version(&self) -> u16 {
        self.graph_contract_version
    }
}

/// Read-only water and energy budget copied from the final P5 climate.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct P4WaterEnergySummary {
    evaporation_global_mean_mm_day: f64,
    precipitation_global_mean_mm_day: f64,
    evaporation_minus_precipitation_global_mean_mm_day: f64,
    evaporation_precipitation_relative_imbalance: f64,
    absorbed_shortwave_global_mean_w_m2: f64,
    outgoing_longwave_global_mean_w_m2: f64,
    toa_net_radiation_global_mean_w_m2: f64,
    planetary_albedo_global_mean: f64,
}

impl P4WaterEnergySummary {
    pub(super) fn from_budget_report(report: &ClimateBudgetReport) -> Self {
        Self {
            evaporation_global_mean_mm_day: report.evaporation_global_mean_mm_day(),
            precipitation_global_mean_mm_day: report.precipitation_global_mean_mm_day(),
            evaporation_minus_precipitation_global_mean_mm_day: report
                .evaporation_minus_precipitation_global_mean_mm_day(),
            evaporation_precipitation_relative_imbalance: report
                .evaporation_precipitation_relative_imbalance(),
            absorbed_shortwave_global_mean_w_m2: report.absorbed_shortwave_global_mean_w_m2(),
            outgoing_longwave_global_mean_w_m2: report.outgoing_longwave_global_mean_w_m2(),
            toa_net_radiation_global_mean_w_m2: report.toa_net_radiation_global_mean_w_m2(),
            planetary_albedo_global_mean: report.planetary_albedo_global_mean(),
        }
    }

    pub const fn evaporation_global_mean_mm_day(&self) -> f64 {
        self.evaporation_global_mean_mm_day
    }

    pub const fn precipitation_global_mean_mm_day(&self) -> f64 {
        self.precipitation_global_mean_mm_day
    }

    pub const fn evaporation_minus_precipitation_global_mean_mm_day(&self) -> f64 {
        self.evaporation_minus_precipitation_global_mean_mm_day
    }

    pub const fn evaporation_precipitation_relative_imbalance(&self) -> f64 {
        self.evaporation_precipitation_relative_imbalance
    }

    pub const fn absorbed_shortwave_global_mean_w_m2(&self) -> f64 {
        self.absorbed_shortwave_global_mean_w_m2
    }

    pub const fn outgoing_longwave_global_mean_w_m2(&self) -> f64 {
        self.outgoing_longwave_global_mean_w_m2
    }

    pub const fn toa_net_radiation_global_mean_w_m2(&self) -> f64 {
        self.toa_net_radiation_global_mean_w_m2
    }

    pub const fn planetary_albedo_global_mean(&self) -> f64 {
        self.planetary_albedo_global_mean
    }
}

/// Build-time authoring-compliance measurements for the formation product.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FormationAreaSummary {
    authored_continental_fraction: f32,
    evolved_continental_fraction: f64,
    target_land_fraction: f32,
    actual_land_fraction: f64,
    sea_level_m: f32,
    sea_level_policy: SeaLevelPolicy,
    water_inventory_ratio: f64,
    p4_water_energy: P4WaterEnergySummary,
}

impl FormationAreaSummary {
    pub(super) const fn new(
        authored_continental_fraction: f32,
        evolved_continental_fraction: f64,
        target_land_fraction: f32,
        actual_land_fraction: f64,
        sea_level_m: f32,
        sea_level_policy: SeaLevelPolicy,
        water_inventory_ratio: f64,
        p4_water_energy: P4WaterEnergySummary,
    ) -> Self {
        Self {
            authored_continental_fraction,
            evolved_continental_fraction,
            target_land_fraction,
            actual_land_fraction,
            sea_level_m,
            sea_level_policy,
            water_inventory_ratio,
            p4_water_energy,
        }
    }

    /// Returns the author-requested initial continental crust area fraction.
    pub const fn authored_continental_fraction(&self) -> f32 {
        self.authored_continental_fraction
    }

    /// Returns the area-weighted evolved continental crust fraction.
    pub const fn evolved_continental_fraction(&self) -> f64 {
        self.evolved_continental_fraction
    }

    /// Returns the authored nominal land fraction carried by the built relief spec.
    pub const fn target_land_fraction(&self) -> f32 {
        self.target_land_fraction
    }

    /// Returns the area-weighted land fraction of the published surface.
    pub const fn actual_land_fraction(&self) -> f64 {
        self.actual_land_fraction
    }

    /// Returns the published global sea level selected by the active driver.
    pub const fn sea_level_m(&self) -> f32 {
        self.sea_level_m
    }

    /// Returns the sea-level driver used by the published build.
    pub const fn sea_level_policy(&self) -> SeaLevelPolicy {
        self.sea_level_policy
    }

    /// Returns P3 inventory relative to the area-scaled Earth ocean reference.
    pub const fn water_inventory_ratio(&self) -> f64 {
        self.water_inventory_ratio
    }

    /// Returns the final formation climate's authoritative P4 budget.
    pub const fn p4_water_energy(&self) -> P4WaterEnergySummary {
        self.p4_water_energy
    }
}

/// Display arrays derived once from published current circulation.
/// Formation and Atlas documents share the same monthly reductions and units.
pub(super) struct FormationDisplayCache {
    annual_evaporation_mm: Vec<f32>,
    annual_precipitation_mm: Vec<f32>,
    january_precipitation_mm: Vec<f32>,
    july_precipitation_mm: Vec<f32>,
    annual_orographic_precipitation_mm: Vec<f32>,
    mean_absorbed_shortwave_w_m2: Vec<f32>,
    mean_air_temperature_c: Vec<f32>,
    january_air_temperature_c: Vec<f32>,
    july_air_temperature_c: Vec<f32>,
    temperature_seasonality_c: Vec<f32>,
    mean_outgoing_longwave_w_m2: Vec<f32>,
    monsoon_reversal_m_s: Vec<f32>,
    sst_zonal_anomaly_c: Vec<f32>,
    sea_surface_height_anomaly_m: Vec<f32>,
    koppen_climate: Vec<u32>,
    mean_relative_humidity_pct: Vec<f32>,
    water_balance_mm: Vec<f32>,
    aridity_index: Vec<f32>,
    budyko_runoff_mm: Vec<f32>,
    january_pressure_height_m: Vec<f32>,
    july_pressure_height_m: Vec<f32>,
    eady_storm_activity_per_day: Vec<f32>,
    terrain_slope_deg: Vec<f32>,
    prevailing_wind_m_s: Vec<[f32; 2]>,
    january_wind_m_s: Vec<[f32; 2]>,
    july_wind_m_s: Vec<[f32; 2]>,
    upper_wind_m_s: Vec<[f32; 2]>,
    surface_ocean_current_m_s: Vec<[f32; 2]>,
    january_ocean_current_m_s: Vec<[f32; 2]>,
    july_ocean_current_m_s: Vec<[f32; 2]>,
}

impl FormationDisplayCache {
    pub(super) fn payloads(&self) -> Vec<(FieldId, FieldPayloadRef<'_>)> {
        vec![
            (
                circulation_annual_evaporation_mm_field_id(),
                FieldPayloadRef::ScalarF32(&self.annual_evaporation_mm),
            ),
            (
                circulation_annual_precipitation_mm_field_id(),
                FieldPayloadRef::ScalarF32(&self.annual_precipitation_mm),
            ),
            (
                circulation_january_precipitation_mm_field_id(),
                FieldPayloadRef::ScalarF32(&self.january_precipitation_mm),
            ),
            (
                circulation_july_precipitation_mm_field_id(),
                FieldPayloadRef::ScalarF32(&self.july_precipitation_mm),
            ),
            (
                circulation_annual_orographic_precipitation_mm_field_id(),
                FieldPayloadRef::ScalarF32(&self.annual_orographic_precipitation_mm),
            ),
            (
                circulation_mean_absorbed_shortwave_w_m2_field_id(),
                FieldPayloadRef::ScalarF32(&self.mean_absorbed_shortwave_w_m2),
            ),
            (
                circulation_mean_air_temperature_c_field_id(),
                FieldPayloadRef::ScalarF32(&self.mean_air_temperature_c),
            ),
            (
                circulation_january_air_temperature_c_field_id(),
                FieldPayloadRef::ScalarF32(&self.january_air_temperature_c),
            ),
            (
                circulation_july_air_temperature_c_field_id(),
                FieldPayloadRef::ScalarF32(&self.july_air_temperature_c),
            ),
            (
                circulation_temperature_seasonality_c_field_id(),
                FieldPayloadRef::ScalarF32(&self.temperature_seasonality_c),
            ),
            (
                circulation_mean_outgoing_longwave_w_m2_field_id(),
                FieldPayloadRef::ScalarF32(&self.mean_outgoing_longwave_w_m2),
            ),
            (
                circulation_monsoon_reversal_m_s_field_id(),
                FieldPayloadRef::ScalarF32(&self.monsoon_reversal_m_s),
            ),
            (
                circulation_sst_zonal_anomaly_c_field_id(),
                FieldPayloadRef::ScalarF32(&self.sst_zonal_anomaly_c),
            ),
            (
                circulation_sea_surface_height_anomaly_m_field_id(),
                FieldPayloadRef::ScalarF32(&self.sea_surface_height_anomaly_m),
            ),
            (
                circulation_koppen_climate_field_id(),
                FieldPayloadRef::CategoryU32(&self.koppen_climate),
            ),
            (
                circulation_mean_relative_humidity_pct_field_id(),
                FieldPayloadRef::ScalarF32(&self.mean_relative_humidity_pct),
            ),
            (
                circulation_water_balance_mm_field_id(),
                FieldPayloadRef::ScalarF32(&self.water_balance_mm),
            ),
            (
                circulation_aridity_index_field_id(),
                FieldPayloadRef::ScalarF32(&self.aridity_index),
            ),
            (
                circulation_budyko_runoff_mm_field_id(),
                FieldPayloadRef::ScalarF32(&self.budyko_runoff_mm),
            ),
            (
                circulation_january_pressure_height_m_field_id(),
                FieldPayloadRef::ScalarF32(&self.january_pressure_height_m),
            ),
            (
                circulation_july_pressure_height_m_field_id(),
                FieldPayloadRef::ScalarF32(&self.july_pressure_height_m),
            ),
            (
                circulation_eady_storm_activity_per_day_field_id(),
                FieldPayloadRef::ScalarF32(&self.eady_storm_activity_per_day),
            ),
            (
                surface_terrain_slope_deg_field_id(),
                FieldPayloadRef::ScalarF32(&self.terrain_slope_deg),
            ),
            (
                circulation_prevailing_wind_m_s_field_id(),
                FieldPayloadRef::Vector2F32(&self.prevailing_wind_m_s),
            ),
            (
                circulation_january_wind_m_s_field_id(),
                FieldPayloadRef::Vector2F32(&self.january_wind_m_s),
            ),
            (
                circulation_july_wind_m_s_field_id(),
                FieldPayloadRef::Vector2F32(&self.july_wind_m_s),
            ),
            (
                circulation_upper_wind_m_s_field_id(),
                FieldPayloadRef::Vector2F32(&self.upper_wind_m_s),
            ),
            (
                circulation_surface_ocean_current_m_s_field_id(),
                FieldPayloadRef::Vector2F32(&self.surface_ocean_current_m_s),
            ),
            (
                circulation_january_ocean_current_m_s_field_id(),
                FieldPayloadRef::Vector2F32(&self.january_ocean_current_m_s),
            ),
            (
                circulation_july_ocean_current_m_s_field_id(),
                FieldPayloadRef::Vector2F32(&self.july_ocean_current_m_s),
            ),
        ]
    }

    pub(super) fn build(
        surface: &SphericalSurfaceSnapshot,
        climate: &GlobalCirculationSnapshot,
        land_ocean: &LandOceanField,
        elevation_m: &[f32],
    ) -> Result<Self, SphericalFormationDisplayError> {
        let fields = climate.fields();
        let cell_count = surface.cells().len();
        if fields.cell_count() != cell_count {
            return Err(SphericalFormationDisplayError::CirculationCardinality {
                circulation_cells: fields.cell_count(),
                surface_cells: cell_count,
            });
        }
        let monthly_precipitation = fields.monthly_precipitation_mm_day().values();
        let monthly_orographic = fields.monthly_orographic_precipitation_mm_day().values();
        let monthly_evaporation = fields.monthly_evaporation_mm_day().values();
        let monthly_humidity = fields.monthly_specific_humidity().values();
        let monthly_absorbed_shortwave = fields.monthly_absorbed_shortwave_w_m2().values();
        let monthly_temperature = fields.monthly_air_temperature_c().values();
        let monthly_sst = fields.monthly_sea_surface_temperature_c().values();
        let monthly_ssh = fields.monthly_sea_surface_height_anomaly_m().values();
        let monthly_height_anom = fields.monthly_lower_atmosphere_height_anomaly_m().values();
        let monthly_outgoing_longwave = fields.monthly_outgoing_longwave_w_m2().values();
        let monthly_wind = fields.near_surface_wind_m_s().values();
        let monthly_upper_wind = fields.upper_wind_m_s().map(|f| f.values());
        let monthly_shear = fields.vertical_wind_shear_m_s().map(|f| f.values());
        let monthly_current = fields.surface_ocean_current_m_s().values();

        let layer_separation_m = {
            let thickness = |role| {
                climate
                    .layout()
                    .layers()
                    .iter()
                    .find(|layer| layer.role() == role)
                    .map(|layer| layer.reference_thickness_m())
            };
            thickness(ClimateLayerRole::LowerAtmosphere)
                .zip(thickness(ClimateLayerRole::UpperAtmosphere))
                .map(|(lo, hi)| 0.5 * (lo + hi))
        };

        // Precompute cell-to-neighbor maximum topographic slope in degrees.
        let radius_m = surface.radius().get();
        let mut terrain_slope_deg = vec![0.0_f32; cell_count];
        if elevation_m.len() == cell_count {
            for edge in surface.edges() {
                let a = edge.cells[0].raw() as usize;
                let b = edge.cells[1].raw() as usize;
                let dist_m = (radius_m
                    * central_angle(surface.cells()[a].site, surface.cells()[b].site))
                .max(1.0);
                let dz = (f64::from(elevation_m[a]) - f64::from(elevation_m[b])).abs();
                let deg = (dz / dist_m).atan().to_degrees() as f32;
                terrain_slope_deg[a] = terrain_slope_deg[a].max(deg);
                terrain_slope_deg[b] = terrain_slope_deg[b].max(deg);
            }
        }

        // Compute area-weighted zonal mean annual SST over ocean cells (36 x 5° bands)
        // so warm western boundary currents (+) and cold eastern boundary currents (-)
        // stand out cleanly on the warm/cold current anomaly overlay.
        const SST_BANDS: usize = 36;
        let mut band_sst_sum = [0.0_f64; SST_BANDS];
        let mut band_area_sum = [0.0_f64; SST_BANDS];
        let mut annual_sst = Vec::with_capacity(cell_count);
        for (index, cell) in surface.cells().iter().enumerate() {
            let sst_mean = climatological_monthly_mean(&monthly_sst[index]);
            annual_sst.push(sst_mean);
            if land_ocean.get(index) == Some(LandOceanKind::Ocean) {
                let lat_deg = cell.centroid.components()[2]
                    .clamp(-1.0, 1.0)
                    .asin()
                    .to_degrees();
                let band = (((lat_deg + 90.0) / 5.0).floor() as isize)
                    .clamp(0, (SST_BANDS - 1) as isize) as usize;
                let area = cell.area.get();
                band_sst_sum[band] += f64::from(sst_mean) * area;
                band_area_sum[band] += area;
            }
        }

        let mut annual_evaporation_mm = Vec::with_capacity(cell_count);
        let mut annual_precipitation_mm = Vec::with_capacity(cell_count);
        let mut january_precipitation_mm = Vec::with_capacity(cell_count);
        let mut july_precipitation_mm = Vec::with_capacity(cell_count);
        let mut annual_orographic_precipitation_mm = Vec::with_capacity(cell_count);
        let mut mean_absorbed_shortwave_w_m2 = Vec::with_capacity(cell_count);
        let mut mean_air_temperature_c = Vec::with_capacity(cell_count);
        let mut january_air_temperature_c = Vec::with_capacity(cell_count);
        let mut july_air_temperature_c = Vec::with_capacity(cell_count);
        let mut temperature_seasonality_c = Vec::with_capacity(cell_count);
        let mut mean_outgoing_longwave_w_m2 = Vec::with_capacity(cell_count);
        let mut monsoon_reversal_m_s = Vec::with_capacity(cell_count);
        let mut sst_zonal_anomaly_c = Vec::with_capacity(cell_count);
        let mut sea_surface_height_anomaly_m = Vec::with_capacity(cell_count);
        let mut koppen_climate = Vec::with_capacity(cell_count);
        let mut mean_relative_humidity_pct = Vec::with_capacity(cell_count);
        let mut water_balance_mm = Vec::with_capacity(cell_count);
        let mut aridity_index = Vec::with_capacity(cell_count);
        let mut budyko_runoff_mm = Vec::with_capacity(cell_count);
        let mut january_pressure_height_m = Vec::with_capacity(cell_count);
        let mut july_pressure_height_m = Vec::with_capacity(cell_count);
        let mut eady_storm_activity_per_day = Vec::with_capacity(cell_count);
        let mut prevailing_wind_m_s = Vec::with_capacity(cell_count);
        let mut january_wind_m_s = Vec::with_capacity(cell_count);
        let mut july_wind_m_s = Vec::with_capacity(cell_count);
        let mut upper_wind_m_s = Vec::with_capacity(cell_count);
        let mut surface_ocean_current_m_s = Vec::with_capacity(cell_count);
        let mut january_ocean_current_m_s = Vec::with_capacity(cell_count);
        let mut july_ocean_current_m_s = Vec::with_capacity(cell_count);

        for (index, cell) in surface.cells().iter().enumerate() {
            let lat_rad = cell.centroid.components()[2].clamp(-1.0, 1.0).asin();
            let evap_yr = display_annual_water_total_mm(
                "circulation_annual_evaporation_mm",
                index,
                &monthly_evaporation[index],
            )?;
            let precip_yr = display_annual_water_total_mm(
                "circulation_annual_precipitation_mm",
                index,
                &monthly_precipitation[index],
            )?;
            annual_evaporation_mm.push(evap_yr);
            annual_precipitation_mm.push(precip_yr);
            water_balance_mm.push(precip_yr - evap_yr);
            january_precipitation_mm.push(crate::world::natural::climatological_annual_total_mm(
                &[monthly_precipitation[index][0]; CLIMATE_MONTH_COUNT],
            ) as f32);
            july_precipitation_mm.push(crate::world::natural::climatological_annual_total_mm(
                &[monthly_precipitation[index][6]; CLIMATE_MONTH_COUNT],
            ) as f32);
            annual_orographic_precipitation_mm.push(display_annual_water_total_mm(
                "circulation_annual_orographic_precipitation_mm",
                index,
                &monthly_orographic[index],
            )?);
            mean_absorbed_shortwave_w_m2.push(climatological_monthly_mean(
                &monthly_absorbed_shortwave[index],
            ));
            let temps = &monthly_temperature[index];
            mean_air_temperature_c.push(climatological_monthly_mean(temps));
            january_air_temperature_c.push(temps[0]);
            july_air_temperature_c.push(temps[6]);
            let (t_min, t_max) = temps
                .iter()
                .copied()
                .fold((f32::INFINITY, f32::NEG_INFINITY), |(lo, hi), v| {
                    (lo.min(v), hi.max(v))
                });
            temperature_seasonality_c.push((t_max - t_min).max(0.0));
            mean_outgoing_longwave_w_m2.push(climatological_monthly_mean(
                &monthly_outgoing_longwave[index],
            ));

            let is_ocean = land_ocean.get(index) == Some(LandOceanKind::Ocean);
            // Classify every cell's potential dry-land Köppen regime (identical to
            // PotentialVegetation::from_climate) so fine-LOD coastal peninsulas and
            // mid-ocean islands inside coarse-ocean Voronoi cells always receive full
            // climate coverage; the amplified LOD mesh masks water leaves to bathymetry.
            koppen_climate.push(classify_koppen_peel_2007(
                false,
                lat_rad,
                temps,
                &monthly_precipitation[index],
            ));

            let mut rh_sum = 0.0_f64;
            let mut pet_yr = 0.0_f64;
            let mut runoff_yr = 0.0_f64;
            let days_per_month = crate::world::natural::SECONDS_PER_CLIMATOLOGICAL_MONTH
                / crate::world::natural::MEAN_SOLAR_DAY_SECONDS;
            for m in 0..CLIMATE_MONTH_COUNT {
                let t_c = f64::from(temps[m]);
                let q_sat = saturation_specific_humidity_kg_kg(t_c);
                if q_sat > 0.0 {
                    rh_sum += (f64::from(monthly_humidity[index][m]) / q_sat).clamp(0.0, 1.0);
                }
                let p_mm_day = f64::from(monthly_precipitation[index][m]);
                let pet_mm_day = priestley_taylor_pet_mm_day(
                    t_c,
                    f64::from(monthly_absorbed_shortwave[index][m]),
                );
                pet_yr += pet_mm_day * days_per_month;
                let rf = (1.0 - budyko_fu_evaporation_fraction(pet_mm_day, p_mm_day)).max(0.0);
                runoff_yr += p_mm_day * days_per_month * rf;
            }
            mean_relative_humidity_pct
                .push(((rh_sum / CLIMATE_MONTH_COUNT as f64) * 100.0).clamp(0.0, 100.0) as f32);
            let ai = match crate::world::natural::unep_aridity_index(f64::from(precip_yr), pet_yr) {
                crate::world::natural::UnepAridityIndex::Finite(ratio) => ratio.min(10.0),
                crate::world::natural::UnepAridityIndex::WetLimit => 10.0,
                crate::world::natural::UnepAridityIndex::Undefined => 0.0,
            };
            aridity_index.push(ai as f32);
            budyko_runoff_mm.push(runoff_yr as f32);
            january_pressure_height_m.push(monthly_height_anom[index][0]);
            july_pressure_height_m.push(monthly_height_anom[index][6]);

            let peak_eady = match (monthly_shear, layer_separation_m) {
                (Some(shear), Some(sep)) => {
                    let mut best = 0.0_f64;
                    for m in [0usize, 6usize] {
                        let s = shear[index][m].map(f64::from);
                        let mag = (s[0] * s[0] + s[1] * s[1] + s[2] * s[2]).sqrt();
                        let sigma = crate::generators::natural::eady_growth_rate_per_day(
                            lat_rad,
                            mag,
                            sep,
                            f64::from(temps[m]),
                        );
                        if sigma.is_finite() {
                            best = best.max(sigma);
                        }
                    }
                    best as f32
                }
                _ => 0.0,
            };
            eady_storm_activity_per_day.push(peak_eady);

            if is_ocean {
                let lat_deg = lat_rad.to_degrees();
                let band = (((lat_deg + 90.0) / 5.0).floor() as isize)
                    .clamp(0, (SST_BANDS - 1) as isize) as usize;
                let zonal_mean = if band_area_sum[band] > 0.0 {
                    (band_sst_sum[band] / band_area_sum[band]) as f32
                } else {
                    annual_sst[index]
                };
                sst_zonal_anomaly_c.push(annual_sst[index] - zonal_mean);
                sea_surface_height_anomaly_m.push(climatological_monthly_mean(&monthly_ssh[index]));
            } else {
                sst_zonal_anomaly_c.push(0.0);
                sea_surface_height_anomaly_m.push(0.0);
            }

            let (east, north) = canonical_east_north_basis(cell.centroid);
            let project_en = |vec: [f64; 3]| -> [f32; 2] {
                [
                    (east[0] * vec[0] + east[1] * vec[1] + east[2] * vec[2]) as f32,
                    (north[0] * vec[0] + north[1] * vec[1] + north[2] * vec[2]) as f32,
                ]
            };
            let mut mean_wind = [0.0_f64; 3];
            let mut mean_upper = [0.0_f64; 3];
            let mut mean_curr = [0.0_f64; 3];
            for month in 0..CLIMATE_MONTH_COUNT {
                for axis in 0..3 {
                    mean_wind[axis] += f64::from(monthly_wind[index][month][axis]);
                    mean_curr[axis] += f64::from(monthly_current[index][month][axis]);
                    if let Some(upper) = monthly_upper_wind {
                        mean_upper[axis] += f64::from(upper[index][month][axis]);
                    }
                }
            }
            for axis in 0..3 {
                mean_wind[axis] /= CLIMATE_MONTH_COUNT as f64;
                mean_upper[axis] /= CLIMATE_MONTH_COUNT as f64;
                mean_curr[axis] /= CLIMATE_MONTH_COUNT as f64;
            }
            let jan_w = monthly_wind[index][0].map(f64::from);
            let jul_w = monthly_wind[index][6].map(f64::from);
            let diff = [
                jul_w[0] - jan_w[0],
                jul_w[1] - jan_w[1],
                jul_w[2] - jan_w[2],
            ];
            monsoon_reversal_m_s
                .push((diff[0] * diff[0] + diff[1] * diff[1] + diff[2] * diff[2]).sqrt() as f32);
            prevailing_wind_m_s.push(project_en(mean_wind));
            january_wind_m_s.push(project_en(jan_w));
            july_wind_m_s.push(project_en(jul_w));
            upper_wind_m_s.push(if monthly_upper_wind.is_some() {
                project_en(mean_upper)
            } else {
                [0.0, 0.0]
            });
            if is_ocean {
                surface_ocean_current_m_s.push(project_en(mean_curr));
                january_ocean_current_m_s
                    .push(project_en(monthly_current[index][0].map(f64::from)));
                july_ocean_current_m_s.push(project_en(monthly_current[index][6].map(f64::from)));
            } else {
                surface_ocean_current_m_s.push([0.0, 0.0]);
                january_ocean_current_m_s.push([0.0, 0.0]);
                july_ocean_current_m_s.push([0.0, 0.0]);
            }
        }
        // Propagate adjacent ocean SST/SSH anomalies onto coastal coarse-land cells
        // so fine-LOD coastal bays and straits rendered via the amplified mesh never
        // display zero-anomaly holes.
        let mut sst_nb_sum = vec![0.0_f32; cell_count];
        let mut ssh_nb_sum = vec![0.0_f32; cell_count];
        let mut ocean_nb_cnt = vec![0u32; cell_count];
        for edge in surface.edges() {
            let a = edge.cells[0].raw() as usize;
            let b = edge.cells[1].raw() as usize;
            let oa = land_ocean.get(a) == Some(LandOceanKind::Ocean);
            let ob = land_ocean.get(b) == Some(LandOceanKind::Ocean);
            if !oa && ob {
                sst_nb_sum[a] += sst_zonal_anomaly_c[b];
                ssh_nb_sum[a] += sea_surface_height_anomaly_m[b];
                ocean_nb_cnt[a] += 1;
            } else if oa && !ob {
                sst_nb_sum[b] += sst_zonal_anomaly_c[a];
                ssh_nb_sum[b] += sea_surface_height_anomaly_m[a];
                ocean_nb_cnt[b] += 1;
            }
        }
        for i in 0..cell_count {
            if ocean_nb_cnt[i] > 0 {
                let denom = ocean_nb_cnt[i] as f32;
                sst_zonal_anomaly_c[i] = sst_nb_sum[i] / denom;
                sea_surface_height_anomaly_m[i] = ssh_nb_sum[i] / denom;
            }
        }
        Ok(Self {
            annual_evaporation_mm,
            annual_precipitation_mm,
            january_precipitation_mm,
            july_precipitation_mm,
            annual_orographic_precipitation_mm,
            mean_absorbed_shortwave_w_m2,
            mean_air_temperature_c,
            january_air_temperature_c,
            july_air_temperature_c,
            temperature_seasonality_c,
            mean_outgoing_longwave_w_m2,
            monsoon_reversal_m_s,
            sst_zonal_anomaly_c,
            sea_surface_height_anomaly_m,
            koppen_climate,
            mean_relative_humidity_pct,
            water_balance_mm,
            aridity_index,
            budyko_runoff_mm,
            january_pressure_height_m,
            july_pressure_height_m,
            eady_storm_activity_per_day,
            terrain_slope_deg,
            prevailing_wind_m_s,
            january_wind_m_s,
            july_wind_m_s,
            upper_wind_m_s,
            surface_ocean_current_m_s,
            january_ocean_current_m_s,
            july_ocean_current_m_s,
        })
    }
}

fn display_annual_water_total_mm(
    field: &'static str,
    cell: usize,
    monthly_mm_day: &[f32; CLIMATE_MONTH_COUNT],
) -> Result<f32, SphericalFormationDisplayError> {
    let annual = climatological_annual_total_mm(monthly_mm_day) as f32;
    if !annual.is_finite() {
        return Err(SphericalFormationDisplayError::ReductionOverflow { field, cell });
    }
    Ok(annual)
}

/// Projection-free, immutable document for one complete formation world.
pub struct SphericalFormationFieldDocument {
    pub(super) surface: Arc<SphericalSurfaceArtifact>,
    resolved_tectonic: Arc<ResolvedTectonicInputArtifact>,
    pub(super) formation: Arc<NaturalFormationBundleArtifact>,
    registry: FieldRegistry,
    diagnostics: Vec<OwnedViewDiagnostic>,
    cache: FormationDisplayCache,
    elevation_display_radius_m: Option<f32>,
    area_summary: FormationAreaSummary,
    identity: SphericalFormationBuildIdentity,
}

impl SphericalFormationFieldDocument {
    /// Extracts shared artifacts of a verified build and binds their identities.
    pub fn from_build_outcome(
        outcome: &BuildOutcome,
    ) -> Result<Self, SphericalFormationDisplayError> {
        let provenance = match outcome.verified_provenance() {
            Ok(provenance) => *provenance,
            Err(BuildOutcomeIntegrityError::MissingReportResultHash) => {
                return Err(SphericalFormationDisplayError::MissingBuildResultHash)
            }
            Err(error) => return Err(SphericalFormationDisplayError::BuildOutcomeIntegrity(error)),
        };
        Self::build(
            provenance,
            outcome.artifacts.get::<SphericalSurfaceArtifact>()?,
            outcome.artifacts.get::<ResolvedTectonicInputArtifact>()?,
            outcome.artifacts.get::<ReliefSpecArtifact>()?,
            outcome.artifacts.get::<NaturalFormationBundleArtifact>()?,
            &outcome.report,
        )
    }

    fn build(
        provenance: BuildProvenance,
        surface: Arc<SphericalSurfaceArtifact>,
        resolved_tectonic: Arc<ResolvedTectonicInputArtifact>,
        relief_spec: Arc<ReliefSpecArtifact>,
        formation: Arc<NaturalFormationBundleArtifact>,
        report: &BuildReport,
    ) -> Result<Self, SphericalFormationDisplayError> {
        // Publication validated every artifact, and the formation stage
        // validated each sibling against this surface and relief spec, so the
        // verified outcome only needs the cheap identity bindings below.
        let authoritative = SurfaceRef::try_for_spherical(surface.snapshot())
            .expect("published spherical surfaces have a supported, non-empty identity");
        let bundle = formation.bundle();
        let formation_snapshot = bundle.surface_formation();
        if formation_snapshot.surface_ref() != authoritative {
            return Err(SphericalFormationDisplayError::FormationSurfaceMismatch {
                snapshot: formation_snapshot.surface_ref(),
                authoritative,
            });
        }
        bundle
            .primary_relief()
            .validate_authored_policy(surface.snapshot(), relief_spec.spec())?;

        let compatibility = bundle.tectonics().compatibility();
        let plate_count = u16::try_from(compatibility.plates().len())
            .map_err(|_| SphericalFormationDisplayError::PlateCountOverflow)?;
        let registry = spherical_formation_field_registry(
            plate_count,
            surface.snapshot().total_cell_area().get(),
        )?;
        let terrain = formation_snapshot.terrain_fields();
        let cache = FormationDisplayCache::build(
            surface.snapshot(),
            bundle.climate(),
            terrain.land_ocean(),
            terrain.current_elevation_m(),
        )?;
        let areas = surface.snapshot().cells();
        let total_area = surface.snapshot().total_cell_area().get();
        let crust_kinds = compatibility.crust_kinds().raw_values();
        let mut continental_area = 0.0_f64;
        for (index, cell) in areas.iter().enumerate() {
            if crust_kinds[index] == 1 {
                continental_area += cell.area.get();
            }
        }
        let actual_land_fraction = terrain
            .surface_water_geometry()
            .global_land_area_fraction(surface.snapshot())?;
        let area_summary = FormationAreaSummary::new(
            resolved_tectonic.input().spec().continental_crust_fraction,
            continental_area / total_area,
            relief_spec.spec().target_land_fraction,
            f64::from(actual_land_fraction),
            terrain.sea_level_m(),
            relief_spec.spec().sea_level_policy,
            bundle.primary_relief().water_inventory_ratio(total_area)?,
            P4WaterEnergySummary::from_budget_report(bundle.climate().budget_report()),
        );
        let elevation_display_radius_m =
            elevation_display_radius_m(terrain.sea_level_m(), terrain.current_elevation_m());
        let identity = SphericalFormationBuildIdentity::new(&provenance, authoritative);
        let document = Self {
            surface,
            resolved_tectonic,
            formation,
            registry,
            diagnostics: owned_view_diagnostics(report),
            cache,
            elevation_display_radius_m,
            area_summary,
            identity,
        };
        document.catalog()?;
        Ok(document)
    }

    /// Returns the immutable audited identity of this document.
    pub(super) const fn identity(&self) -> &SphericalFormationBuildIdentity {
        &self.identity
    }

    /// Derives the presentation identity from this document's validated build identity.
    pub fn presentation_source(&self) -> SphericalPresentationSource {
        let identity = self.identity();
        SphericalPresentationSource::new(
            identity.root_seed(),
            identity.surface_ref(),
            *identity.build_result_hash(),
            identity.graph_contract_version(),
        )
    }

    /// Borrows the sole authoritative topology used by every presentation derivative.
    pub fn surface(&self) -> &crate::world::spatial::SphericalSurfaceSnapshot {
        self.surface.snapshot()
    }

    /// Returns the quality tier the published formation product was built at.
    pub fn quality_profile(&self) -> crate::world::natural::NaturalQualityProfile {
        self.formation
            .bundle()
            .surface_formation()
            .checkpoint()
            .quality_profile()
    }

    /// Borrows the resolved tectonic input that authored this world.
    pub fn resolved_tectonic_input(&self) -> &ResolvedTectonicInput {
        self.resolved_tectonic.input()
    }

    /// Borrows the validated catalog used to prepare fill and annotation layers.
    /// Returns the evolved plate-compatibility snapshot (T1 conditioning input).
    pub fn evolved_compatibility(&self) -> &crate::world::natural::SphericalTectonicSnapshot {
        self.formation.bundle().tectonics().compatibility()
    }

    /// Returns the geologic substrate snapshot (T1 erodibility source).
    pub fn substrate(&self) -> &crate::world::natural::GeologicSubstrateSnapshot {
        self.formation.bundle().substrate()
    }

    /// Returns the published formation snapshot (T1 terrain source).
    pub fn formation_snapshot(&self) -> &crate::world::natural::NaturalSurfaceFormationSnapshot {
        self.formation.bundle().surface_formation()
    }

    /// Returns the sibling endpoint P4 snapshot used by UI and T1.
    pub fn formation_climate(&self) -> &crate::world::natural::GlobalCirculationSnapshot {
        self.formation.bundle().climate()
    }

    /// Sea level (m) and the sea-anchored hypsometric display radius (m) the
    /// cell view renders with; the amplified bake reuses both for color parity.
    pub fn amplified_color_anchors(&self) -> Option<(f32, f32)> {
        let radius = self.elevation_display_radius_m?;
        Some((self.area_summary.sea_level_m, radius))
    }

    pub fn catalog(&self) -> Result<FieldCatalog<'_>, FieldViewError> {
        <Self as FieldDocument>::catalog(self)
    }

    /// Borrows immutable document diagnostics used to prepare the shared mask.
    pub fn diagnostics(&self) -> &[OwnedViewDiagnostic] {
        &self.diagnostics
    }

    /// Borrows the build-time cached authoring-compliance measurements in O(1).
    pub const fn area_summary(&self) -> &FormationAreaSummary {
        &self.area_summary
    }

    /// Borrows the field schemas that provide presentation labels and units.
    pub(super) const fn field_registry(&self) -> &FieldRegistry {
        &self.registry
    }

    /// Returns the product-preferred initial fill field.
    pub fn preferred_field(&self) -> Option<FieldId> {
        <Self as FieldDocument>::preferred_field(self)
    }

    /// Returns the document-authoritative preferred range for a field.
    pub fn preferred_range(&self, field: &FieldId) -> Option<DisplayRangeMode> {
        <Self as FieldDocument>::preferred_range(self, field)
    }
}

impl FieldDocument for SphericalFormationFieldDocument {
    fn catalog(&self) -> Result<FieldCatalog<'_>, FieldViewError> {
        let bundle = self.formation.bundle();
        let compatibility = bundle.tectonics().compatibility();
        let formation = bundle.surface_formation();
        let terrain = formation.terrain_fields();
        let components = terrain.elevation_components();
        let rates = formation.process_rates();
        let hydrology = formation.hydrology();
        let mut payloads: Vec<(FieldId, FieldPayloadRef<'_>)> = vec![
            (
                plate_id_field_id(),
                FieldPayloadRef::CategoryU32(compatibility.cell_plates().raw_values()),
            ),
            (
                crust_kind_field_id(),
                FieldPayloadRef::CategoryU32(compatibility.crust_kinds().raw_values()),
            ),
            (
                crust_thickness_field_id(),
                FieldPayloadRef::ScalarF32(compatibility.crust_thickness_km()),
            ),
            (
                ocean_age_myr_field_id(),
                FieldPayloadRef::ScalarF32(compatibility.crust_age_myr()),
            ),
            (
                primary_elevation_m_field_id(),
                FieldPayloadRef::ScalarF32(components.primary_elevation_m()),
            ),
            (
                tectonic_displacement_m_field_id(),
                FieldPayloadRef::ScalarF32(components.tectonic_displacement_m()),
            ),
            (
                fluvial_erosion_depth_m_field_id(),
                FieldPayloadRef::ScalarF32(components.fluvial_erosion_m()),
            ),
            (
                hillslope_erosion_m_field_id(),
                FieldPayloadRef::ScalarF32(components.hillslope_erosion_m()),
            ),
            (
                hillslope_deposition_m_field_id(),
                FieldPayloadRef::ScalarF32(components.hillslope_deposition_m()),
            ),
            (
                routed_sediment_deposition_m_field_id(),
                FieldPayloadRef::ScalarF32(components.routed_sediment_deposition_m()),
            ),
            (
                coastal_erosion_m_field_id(),
                FieldPayloadRef::ScalarF32(components.coastal_erosion_m()),
            ),
            (
                coastal_deposition_m_field_id(),
                FieldPayloadRef::ScalarF32(components.coastal_deposition_m()),
            ),
            (
                isostatic_response_m_field_id(),
                FieldPayloadRef::ScalarF32(components.isostatic_response_m()),
            ),
            (
                tectonic_displacement_rate_m_per_year_field_id(),
                FieldPayloadRef::ScalarF32(rates.tectonic_displacement_rate_m_per_year()),
            ),
            (
                fluvial_erosion_rate_m_per_year_field_id(),
                FieldPayloadRef::ScalarF32(rates.fluvial_erosion_rate_m_per_year()),
            ),
            (
                hillslope_erosion_rate_m_per_year_field_id(),
                FieldPayloadRef::ScalarF32(rates.hillslope_erosion_rate_m_per_year()),
            ),
            (
                hillslope_deposition_rate_m_per_year_field_id(),
                FieldPayloadRef::ScalarF32(rates.hillslope_deposition_rate_m_per_year()),
            ),
            (
                routed_sediment_deposition_rate_m_per_year_field_id(),
                FieldPayloadRef::ScalarF32(rates.routed_sediment_deposition_rate_m_per_year()),
            ),
            (
                coastal_erosion_rate_m_per_year_field_id(),
                FieldPayloadRef::ScalarF32(rates.coastal_erosion_rate_m_per_year()),
            ),
            (
                coastal_deposition_rate_m_per_year_field_id(),
                FieldPayloadRef::ScalarF32(rates.coastal_deposition_rate_m_per_year()),
            ),
            (
                isostatic_response_rate_m_per_year_field_id(),
                FieldPayloadRef::ScalarF32(rates.isostatic_response_rate_m_per_year()),
            ),
            (
                sediment_deposition_thickness_m_field_id(),
                FieldPayloadRef::ScalarF32(terrain.sediment().sediment_thickness_m()),
            ),
            (
                surface_elevation_m_field_id(),
                FieldPayloadRef::ScalarF32(terrain.current_elevation_m()),
            ),
            (
                land_ocean_field_id(),
                FieldPayloadRef::CategoryU32(terrain.land_ocean().raw_values()),
            ),
            (
                circulation_surface_albedo_field_id(),
                FieldPayloadRef::ScalarF32(
                    self.formation.bundle().climate().fields().surface_albedo(),
                ),
            ),
            (
                annual_local_runoff_mm_field_id(),
                FieldPayloadRef::ScalarF32(hydrology.annual_local_runoff_mm()),
            ),
            (
                lake_depth_m_field_id(),
                FieldPayloadRef::ScalarF32(hydrology.lake_depth_m()),
            ),
            (
                surface_water_kind_field_id(),
                FieldPayloadRef::CategoryU32(hydrology.surface_water().raw_values()),
            ),
            (
                mean_annual_discharge_m3_s_field_id(),
                FieldPayloadRef::ScalarF32(hydrology.mean_annual_discharge_m3_s()),
            ),
            (
                drainage_area_km2_field_id(),
                FieldPayloadRef::ScalarF32(hydrology.drainage_area_km2()),
            ),
            (
                strahler_stream_order_field_id(),
                FieldPayloadRef::CategoryU32(hydrology.strahler_order().raw_values()),
            ),
        ];
        payloads.extend(self.cache.payloads());
        FieldCatalog::from_payloads(&self.registry, payloads)
    }

    fn diagnostics(&self) -> &[OwnedViewDiagnostic] {
        &self.diagnostics
    }

    fn preferred_field(&self) -> Option<FieldId> {
        Some(surface_elevation_m_field_id())
    }

    fn preferred_range(&self, field: &FieldId) -> Option<DisplayRangeMode> {
        formation_preferred_range(
            &self.registry,
            self.formation
                .bundle()
                .surface_formation()
                .terrain_fields()
                .sea_level_m(),
            self.elevation_display_radius_m,
            field,
        )
    }
}

impl crate::app::field_document::SphericalFieldLayerDocument for SphericalFormationFieldDocument {
    fn presentation_source(&self) -> SphericalPresentationSource {
        self.presentation_source()
    }

    fn spherical_cell_count(&self) -> usize {
        self.surface.snapshot().cells().len()
    }

    fn spherical_edge_count(&self) -> usize {
        self.surface.snapshot().edges().len()
    }
}

/// Returns the shared formation-field range preference for the atomic surface.
pub(super) fn formation_preferred_range(
    registry: &FieldRegistry,
    sea_level_m: f32,
    elevation_display_radius_m: Option<f32>,
    field: &FieldId,
) -> Option<DisplayRangeMode> {
    if [
        circulation_mean_air_temperature_c_field_id(),
        circulation_january_air_temperature_c_field_id(),
        circulation_july_air_temperature_c_field_id(),
    ]
    .contains(field)
    {
        return ValueRange::new(TEMPERATURE_DISPLAY_MIN_C, TEMPERATURE_DISPLAY_MAX_C)
            .ok()
            .map(DisplayRangeMode::Manual);
    }
    if field == &circulation_temperature_seasonality_c_field_id() {
        return ValueRange::new(0.0, TEMPERATURE_SEASONALITY_DISPLAY_MAX_C)
            .ok()
            .map(DisplayRangeMode::Manual);
    }
    if [
        circulation_annual_precipitation_mm_field_id(),
        circulation_january_precipitation_mm_field_id(),
        circulation_july_precipitation_mm_field_id(),
        circulation_annual_orographic_precipitation_mm_field_id(),
    ]
    .contains(field)
    {
        return ValueRange::new(0.0, PRECIPITATION_DISPLAY_MAX_MM_YR)
            .ok()
            .map(DisplayRangeMode::Manual);
    }
    if field == &circulation_monsoon_reversal_m_s_field_id() {
        return ValueRange::new(0.0, MONSOON_REVERSAL_DISPLAY_MAX_M_S)
            .ok()
            .map(DisplayRangeMode::Manual);
    }
    if field == &circulation_sst_zonal_anomaly_c_field_id() {
        return ValueRange::new(-SST_ANOMALY_DISPLAY_RADIUS_C, SST_ANOMALY_DISPLAY_RADIUS_C)
            .ok()
            .map(DisplayRangeMode::Manual);
    }
    if field == &circulation_sea_surface_height_anomaly_m_field_id() {
        return ValueRange::new(-SSH_ANOMALY_DISPLAY_RADIUS_M, SSH_ANOMALY_DISPLAY_RADIUS_M)
            .ok()
            .map(DisplayRangeMode::Manual);
    }
    if field == &circulation_mean_relative_humidity_pct_field_id() {
        return ValueRange::new(0.0, 100.0)
            .ok()
            .map(DisplayRangeMode::Manual);
    }
    if field == &circulation_water_balance_mm_field_id() {
        return ValueRange::new(
            -WATER_BALANCE_DISPLAY_RADIUS_MM_YR,
            WATER_BALANCE_DISPLAY_RADIUS_MM_YR,
        )
        .ok()
        .map(DisplayRangeMode::Manual);
    }
    if field == &circulation_aridity_index_field_id() {
        return ValueRange::new(0.0, ARIDITY_INDEX_DISPLAY_MAX)
            .ok()
            .map(DisplayRangeMode::Manual);
    }
    if field == &circulation_budyko_runoff_mm_field_id() {
        return ValueRange::new(0.0, BUDYKO_RUNOFF_DISPLAY_MAX_MM_YR)
            .ok()
            .map(DisplayRangeMode::Manual);
    }
    if field == &circulation_january_pressure_height_m_field_id()
        || field == &circulation_july_pressure_height_m_field_id()
    {
        return ValueRange::new(
            -PRESSURE_HEIGHT_DISPLAY_RADIUS_M,
            PRESSURE_HEIGHT_DISPLAY_RADIUS_M,
        )
        .ok()
        .map(DisplayRangeMode::Manual);
    }
    if field == &circulation_eady_storm_activity_per_day_field_id() {
        return ValueRange::new(0.0, EADY_STORM_DISPLAY_MAX_PER_DAY)
            .ok()
            .map(DisplayRangeMode::Manual);
    }
    if field == &surface_terrain_slope_deg_field_id() {
        return ValueRange::new(0.0, TERRAIN_SLOPE_DISPLAY_MAX_DEG)
            .ok()
            .map(DisplayRangeMode::Manual);
    }
    if field == &circulation_surface_albedo_field_id() {
        return ValueRange::new(ALBEDO_DISPLAY_MIN, ALBEDO_DISPLAY_MAX)
            .ok()
            .map(DisplayRangeMode::Manual);
    }
    if [
        annual_local_runoff_mm_field_id(),
        circulation_annual_evaporation_mm_field_id(),
        circulation_mean_absorbed_shortwave_w_m2_field_id(),
        circulation_mean_outgoing_longwave_w_m2_field_id(),
        coastal_deposition_m_field_id(),
        coastal_deposition_rate_m_per_year_field_id(),
        coastal_erosion_m_field_id(),
        coastal_erosion_rate_m_per_year_field_id(),
        drainage_area_km2_field_id(),
        fluvial_erosion_rate_m_per_year_field_id(),
        fluvial_erosion_depth_m_field_id(),
        hillslope_deposition_m_field_id(),
        hillslope_deposition_rate_m_per_year_field_id(),
        hillslope_erosion_m_field_id(),
        hillslope_erosion_rate_m_per_year_field_id(),
        isostatic_response_m_field_id(),
        isostatic_response_rate_m_per_year_field_id(),
        lake_depth_m_field_id(),
        mean_annual_discharge_m3_s_field_id(),
        ocean_age_myr_field_id(),
        routed_sediment_deposition_m_field_id(),
        routed_sediment_deposition_rate_m_per_year_field_id(),
        sediment_deposition_thickness_m_field_id(),
        tectonic_displacement_m_field_id(),
        tectonic_displacement_rate_m_per_year_field_id(),
    ]
    .contains(field)
    {
        return Some(DisplayRangeMode::Data);
    }
    (field == &surface_elevation_m_field_id() || field == &primary_elevation_m_field_id())
        .then_some(())?;
    registry.get(field)?;
    let radius = elevation_display_radius_m?;
    ValueRange::new(sea_level_m - radius, sea_level_m + radius)
        .ok()
        .map(DisplayRangeMode::Manual)
}

/// Errors returned while composing a complete formation-product document.
#[derive(Debug, Error)]
pub enum SphericalFormationDisplayError {
    #[error(transparent)]
    SurfaceWaterGeometry(#[from] crate::world::natural::SurfaceWaterGeometryValidationError),
    #[error(transparent)]
    Artifact(#[from] ArtifactError),
    #[error(transparent)]
    BuildOutcomeIntegrity(BuildOutcomeIntegrityError),
    #[error(transparent)]
    PrimaryRelief(#[from] PrimaryReliefValidationError),
    #[error(transparent)]
    Registry(#[from] NaturalFieldRegistryError),
    #[error(transparent)]
    FieldView(#[from] FieldViewError),
    #[error("successful formation build report is missing its result hash")]
    MissingBuildResultHash,
    #[error("formation plate count cannot be represented by the field registry")]
    PlateCountOverflow,
    #[error(
        "published circulation covers {circulation_cells} cells but the surface has {surface_cells}"
    )]
    CirculationCardinality {
        circulation_cells: usize,
        surface_cells: usize,
    },
    #[error("{field} reduction at cell {cell} cannot be represented as finite f32")]
    ReductionOverflow { field: &'static str, cell: usize },
    #[error(
        "formation product {snapshot:?} does not match authoritative surface {authoritative:?}"
    )]
    FormationSurfaceMismatch {
        snapshot: SurfaceRef,
        authoritative: SurfaceRef,
    },
}

#[cfg(test)]
mod tests {
    use super::{display_annual_water_total_mm, SphericalFormationDisplayError};
    use crate::world::natural::{
        climatological_annual_total_mm, ANNUAL_PRECIPITATION_MAX_MM, CLIMATE_MONTH_COUNT,
    };

    #[test]
    fn displayed_annual_water_total_preserves_values_above_the_legacy_p5_envelope() {
        for (field, monthly) in [
            (
                "circulation_annual_precipitation_mm",
                [100.0; CLIMATE_MONTH_COUNT],
            ),
            (
                "circulation_annual_evaporation_mm",
                [75.0; CLIMATE_MONTH_COUNT],
            ),
        ] {
            let displayed = display_annual_water_total_mm(field, 0, &monthly).unwrap();

            assert!(displayed > ANNUAL_PRECIPITATION_MAX_MM);
            assert_eq!(
                displayed.to_bits(),
                (climatological_annual_total_mm(&monthly) as f32).to_bits()
            );
        }
    }

    #[test]
    fn displayed_annual_water_total_reports_f32_overflow_without_clamping() {
        let monthly = [f32::MAX; CLIMATE_MONTH_COUNT];

        assert!(matches!(
            display_annual_water_total_mm("circulation_annual_precipitation_mm", 7, &monthly),
            Err(SphericalFormationDisplayError::ReductionOverflow {
                field: "circulation_annual_precipitation_mm",
                cell: 7,
            })
        ));
    }
}
