//! Same-authority C2 boundary fields; lakes are not connected ocean.
use super::super::global_circulation::{
    ClimateBoundaryFields, GlobalCirculationGenerator, GlobalClimateForcing,
    GlobalClimateForcingBuilder,
};
use super::{geometry::BuiltGeometry, AtlasGenerationError};
use crate::engine::{BuildCancellation, StageTimer};
use crate::generators::natural::circulation::CubedSphereGrid;
use crate::generators::spatial::remap_intensive_f32_cancellable;
use crate::world::natural::atlas_terrain::AtlasSiteWater;
use crate::world::natural::{
    formation_runoff_fraction, AtlasCellFields, ClimateModelProfile, ClimateSpec,
    ClimateWorkDomainSnapshot, GlobalCirculationSnapshot, NaturalQualityProfile,
    NaturalQualityReport, QualityMetricStatus,
    GLOBAL_CIRCULATION_MECHANICAL_COARSE_RESOLUTION_DIVISOR,
};
use crate::world::spatial::{SphericalSurfaceSnapshot, SurfaceRef};
use civ_atlas_terrain::FineTerrain;
#[cfg(not(target_arch = "wasm32"))]
use rayon::prelude::*;

/// Solves and validates current climate on the Atlas source bed. The Standard
/// schedule must also pass the same physical diagnostics used by the map.
pub(super) fn solve(
    (surface, domain, forcing): (
        &SphericalSurfaceSnapshot,
        &ClimateWorkDomainSnapshot,
        &GlobalClimateForcing,
    ),
    fields: (&AtlasCellFields, [u8; 32]),
    cancellation: &BuildCancellation,
) -> Result<(GlobalCirculationSnapshot, NaturalQualityReport), AtlasGenerationError> {
    let quality = |climate: &GlobalCirculationSnapshot| -> Result<_, AtlasGenerationError> {
        use crate::generators::natural::quality::{
            evaluate_global_circulation_quality_for_atlas_cancellable,
            validate_global_circulation_quality_report,
        };

        let report = evaluate_global_circulation_quality_for_atlas_cancellable(
            surface,
            fields,
            forcing,
            climate,
            cancellation,
        )?;
        validate_global_circulation_quality_report(
            &report,
            SurfaceRef::for_spherical(surface),
            climate.checkpoint().fingerprint(),
        )
        .map_err(AtlasGenerationError::Geometry)?;
        Ok(report)
    };

    let mut adaptive_elapsed = std::time::Duration::ZERO;
    if domain.profile() == NaturalQualityProfile::Standard {
        let start = StageTimer::now();
        let (climate, used_atlas_schedule) = GlobalCirculationGenerator::generate_atlas_adaptive(
            surface,
            domain,
            forcing,
            cancellation,
        )?;
        adaptive_elapsed = start.elapsed();
        let report = quality(&climate)?;
        if !used_atlas_schedule
            || !report
                .metrics()
                .iter()
                .any(|metric| metric.status() == QualityMetricStatus::Fail)
        {
            log::debug!("Atlas C2 ms={}", adaptive_elapsed.as_millis());
            return Ok((climate, report));
        }
        log::debug!(
            "Atlas C2 schedule failed a climate diagnostic, retrying the original schedule"
        );
    }

    let start = StageTimer::now();
    let climate = GlobalCirculationGenerator::generate_from_validated(
        surface,
        domain,
        forcing,
        ClimateModelProfile::C2LayeredV1,
        cancellation,
    )?;
    log::debug!(
        "Atlas C2 ms={}",
        (adaptive_elapsed + start.elapsed()).as_millis()
    );
    let report = quality(&climate)?;
    Ok((climate, report))
}

pub(super) fn build_forcing(
    input: (
        &FineTerrain,
        &SphericalSurfaceSnapshot,
        &BuiltGeometry,
        [u8; 32],
    ),
    domain: &ClimateWorkDomainSnapshot,
    spec: &ClimateSpec,
    cancellation: &BuildCancellation,
) -> Result<GlobalClimateForcing, AtlasGenerationError> {
    let (fine, surface, geometry, fingerprint) = input;
    domain
        .validate_binding_against(surface)
        .map_err(|e| AtlasGenerationError::Geometry(e.to_string()))?;
    let fields = &geometry.fields;
    let remap = |values: &[f32]| {
        remap_intensive_f32_cancellable(domain.source_to_climate(), values, &|| {
            cancellation.is_cancelled()
        })
        .map_err(|e| AtlasGenerationError::Geometry(e.to_string()))
    };
    let source_land_fraction = fields
        .ocean_fraction
        .iter()
        .map(|v| 1.0 - v)
        .collect::<Vec<_>>();
    let land_evapotranspiration = fields
        .dry_fraction
        .iter()
        .zip(&fields.relative_permeability)
        .map(|(&dry, &k)| (f64::from(dry) * (1.0 - formation_runoff_fraction(k))) as f32)
        .collect::<Vec<_>>();
    let depth = source_ocean_depth(fields, surface);
    let source_publishes_land = (0..fields.land_ocean().len())
        .map(|i| {
            match fields
                .land_ocean()
                .get(i)
                .expect("validated source centre category")
            {
                crate::world::natural::LandOceanKind::Land => 1.0,
                crate::world::natural::LandOceanKind::Ocean => 0.0,
            }
        })
        .collect();
    let ocean_edge_permeability = ocean_edges(
        fine,
        &geometry.water,
        domain.climate_surface(),
        cancellation,
    )?;
    let coarse = CubedSphereGrid::new_cancellable(
        domain.face_resolution() / GLOBAL_CIRCULATION_MECHANICAL_COARSE_RESOLUTION_DIVISOR,
        surface.radius().get(),
        &|| cancellation.is_cancelled(),
    )
    .map_err(|e| AtlasGenerationError::Geometry(e.to_string()))?
    .to_surface_snapshot_cancellable(&|| cancellation.is_cancelled())
    .map_err(|e| AtlasGenerationError::Geometry(e.to_string()))?;
    let mechanical_ocean_edge_permeability =
        Some(ocean_edges(fine, &geometry.water, &coarse, cancellation)?);
    Ok(GlobalClimateForcingBuilder::build_from_boundary_fields(
        ClimateBoundaryFields {
            source_ref: SurfaceRef::for_spherical(surface),
            source_fingerprint: fingerprint,
            source_land_fraction: source_land_fraction.clone(),
            source_publishes_land,
            elevation_m: remap(&fields.exposed_elevation_m)?,
            land_fraction: remap(&source_land_fraction)?,
            ocean_depth_m: remap(&depth)?,
            land_evapotranspiration_fraction: remap(&land_evapotranspiration)?,
            ocean_edge_permeability,
            mechanical_ocean_edge_permeability,
            sea_level_m: 0.0,
        },
        spec,
        domain,
        cancellation,
    )?)
}

pub(super) fn source_ocean_depth(
    fields: &crate::world::natural::AtlasCellFields,
    surface: &SphericalSurfaceSnapshot,
) -> Vec<f32> {
    fields
        .ocean_volume_m3
        .iter()
        .zip(surface.cells())
        .map(|(volume, cell)| (volume / cell.area.get()) as f32)
        .collect()
}

/// Composite midpoint line quadrature at the fixed source angular pixel interval.
/// Each canonical climate edge is integrated once under the published marine point rule.
fn ocean_edges(
    fine: &FineTerrain,
    water: &AtlasSiteWater,
    target: &SphericalSurfaceSnapshot,
    cancellation: &BuildCancellation,
) -> Result<Vec<f32>, AtlasGenerationError> {
    let spacing = fine.canonical_angular_step_radians();
    // Edges have independent scratch. Preserve the canonical order on both targets.
    #[cfg(not(target_arch = "wasm32"))]
    let edges = target.edges().par_iter();
    #[cfg(target_arch = "wasm32")]
    let edges = target.edges().iter();
    edges
        .map(|edge| {
            super::check_cancelled(cancellation)?;
            let ends = edge
                .vertices
                .map(|v| target.vertices()[v.raw() as usize].position);
            let arc = super::MinorArc::new(ends);
            let steps = (arc.angle / spacing).ceil().max(1.0) as usize;
            let queries = (0..steps)
                .map(|i| arc.direction((i as f64 + 0.5) / steps as f64))
                .collect::<Vec<_>>();
            let samples =
                fine.sample_located_surface_batch(&queries, &|| cancellation.is_cancelled())?;
            let wet = samples
                .iter()
                .filter(|sample| water.is_ocean(sample))
                .count();
            Ok(wet as f32 / steps as f32)
        })
        .collect()
}
