//! Upstream Civ Atlas site classes as the water truth, and fixed fan quadrature
//! of the canonical bed under the shared marine-connectivity and lake rules
//! (`2026-11-03-world-truth-scope-design.md` R3).

use super::AtlasGenerationError;
use crate::engine::BuildCancellation;
use crate::generators::natural::subdivision_children;
use crate::world::natural::atlas_terrain::{source_corners, AtlasSiteBody, AtlasSiteWater};
use crate::world::natural::{
    AtlasCellFields, AtlasLake, AtlasTectonicFields, BedrockKind, BoundaryKind, CrustKind,
    LandOceanField, LandOceanKind, SurfaceWaterKind, ATLAS_BOUNDARY_CONVERGENCE_THRESHOLD,
    ATLAS_BOUNDARY_STRENGTH_SCALE, ATLAS_PLATE_VELOCITY_SCALE_CM_PER_YEAR, CLIMATE_MONTH_COUNT,
};
use crate::world::spatial::{
    canonical_east_north_basis, cross, dot, spherical_triangle_area_unit, SphericalSurfaceSnapshot,
    UnitVector3,
};
use civ_atlas_terrain::{FineSurfaceSampler, FineTerrain, Terrain};
#[cfg(any(not(target_arch = "wasm32"), target_feature = "atomics"))]
use rayon::prelude::*;
use std::collections::VecDeque;

/// Upstream coarse water class codes (`Terrain::water_classification`).
const UPSTREAM_OCEAN: u8 = 1;
const UPSTREAM_LAKE: u8 = 2;

pub(super) struct BuiltGeometry {
    pub water: AtlasSiteWater,
    pub fields: AtlasCellFields,
    pub tectonics: AtlasTectonicFields,
    pub lakes: Vec<AtlasLake>,
    /// Lake area inside each source cell: (cell, lake, square metres).
    pub lake_cells: Vec<(usize, usize, f64)>,
}

/// Neighbours of source site `i` in the upstream adjacency (CSR).
pub(super) fn site_neighbors(terrain: &Terrain, i: usize) -> &[usize] {
    let offsets = terrain.site_neighbor_offsets();
    &terrain.site_neighbors()[offsets[i]..offsets[i + 1]]
}

/// Per-site bodies from the upstream classes. Each connected group of lake sites
/// is one lake whose constant surface is the highest upstream surface in it.
pub(super) fn site_water(terrain: &Terrain) -> (Vec<Option<AtlasSiteBody>>, Vec<f64>) {
    let class = terrain.water_classification();
    let surface = terrain.water_surface_elevation_m();
    let n = class.len();
    let mut lake_of = vec![None; n];
    let mut lake_surface = Vec::new();
    for start in 0..n {
        if class[start] != UPSTREAM_LAKE || lake_of[start].is_some() {
            continue;
        }
        let lake = lake_surface.len();
        let mut level = f64::from(surface[start]);
        lake_of[start] = Some(lake);
        let mut queue = VecDeque::from([start]);
        while let Some(i) = queue.pop_front() {
            level = level.max(f64::from(surface[i]));
            for &j in site_neighbors(terrain, i) {
                if class[j] == UPSTREAM_LAKE && lake_of[j].is_none() {
                    lake_of[j] = Some(lake);
                    queue.push_back(j);
                }
            }
        }
        lake_surface.push(level);
    }
    let sites = (0..n)
        .map(|i| match (class[i], lake_of[i]) {
            (UPSTREAM_OCEAN, _) => Some(AtlasSiteBody::Ocean),
            (_, Some(lake)) => Some(AtlasSiteBody::Lake {
                lake,
                surface_m: lake_surface[lake],
            }),
            _ => None,
        })
        .collect();
    (sites, lake_surface)
}

#[derive(Default)]
struct CellQuadrature {
    area: f64,
    bed: f64,
    exposed: f64,
    dry_area: f64,
    ocean_area: f64,
    shelf_ocean_area: f64,
    lake_area: f64,
    ocean_volume: f64,
    lake_volume: f64,
    /// (lake, area, volume) for each lake wetting this cell.
    lakes: Vec<(usize, f64, f64)>,
}

struct QuadratureScratch<'terrain> {
    sampler: FineSurfaceSampler<'terrain>,
    leaves: Vec<[UnitVector3; 3]>,
    next_leaves: Vec<[UnitVector3; 3]>,
}

impl<'terrain> QuadratureScratch<'terrain> {
    fn new(fine: &'terrain FineTerrain) -> Self {
        Self {
            sampler: fine.surface_sampler(),
            leaves: Vec::with_capacity(64),
            next_leaves: Vec::with_capacity(64),
        }
    }
}

/// Integrate one source cell: every fan triangle (cell centroid, two adjacent Voronoi
/// vertices) is split `depth - 1` times and sampled at leaf centres, matching
/// `DetailEvaluator::Atlas` subdivision geometry identically.
fn integrate_cell(
    fine: &FineTerrain,
    surface: &SphericalSurfaceSnapshot,
    water: &AtlasSiteWater,
    cell: usize,
    depth: u8,
    scratch: &mut QuadratureScratch<'_>,
    cancellation: &BuildCancellation,
) -> Result<CellQuadrature, AtlasGenerationError> {
    super::check_cancelled(cancellation)?;
    let source = &surface.cells()[cell];
    let ring = &source.boundary_vertices;
    let ring_len = ring.len();
    let vertices = surface.vertices();
    scratch.leaves.clear();
    for k in 0..ring_len {
        let a = vertices[ring[k].raw() as usize].position;
        let b = vertices[ring[(k + 1) % ring_len].raw() as usize].position;
        scratch.leaves.push([source.centroid, a, b]);
    }
    for _ in 1..depth {
        scratch.next_leaves.clear();
        for &tri in &scratch.leaves {
            scratch.next_leaves.extend(subdivision_children(tri));
        }
        std::mem::swap(&mut scratch.leaves, &mut scratch.next_leaves);
    }
    let radius2 = surface.radius().get().powi(2);
    let mut out = CellQuadrature::default();
    for &leaf in &scratch.leaves {
        super::check_cancelled(cancellation)?;
        let [a, b, c] = leaf;
        let sum = std::array::from_fn::<f64, 3, _>(|i| {
            a.components()[i] + b.components()[i] + c.components()[i]
        });
        let norm = sum.iter().map(|x| x * x).sum::<f64>().sqrt();
        let centre = sum.map(|x| x / norm);
        let sample = scratch.sampler.located_surface(centre)?;
        let area = spherical_triangle_area_unit(a, b, c) * radius2;
        let bed = sample.bed_elevation_m;
        let (kind, level, lake) = water.classify(source_corners(fine, sample.source_face), &sample);
        out.area += area;
        out.bed += area * bed;
        out.exposed += area * level.map_or(bed, |level| level.max(bed));
        let volume = level.map_or(0.0, |level| area * (level - bed));
        match kind {
            SurfaceWaterKind::Ocean => {
                out.ocean_area += area;
                out.ocean_volume += volume;
                let depth_m = level.map_or(0.0, |level| (level - bed).max(0.0));
                if depth_m <= crate::world::natural::CONTINENTAL_SHELF_MAX_DEPTH_M {
                    out.shelf_ocean_area += area;
                }
            }
            SurfaceWaterKind::Lake => {
                let lake = lake.expect("lake samples name their lake");
                out.lake_area += area;
                out.lake_volume += volume;
                match out.lakes.iter_mut().find(|entry| entry.0 == lake) {
                    Some(entry) => {
                        entry.1 += area;
                        entry.2 += volume;
                    }
                    None => out.lakes.push((lake, area, volume)),
                }
            }
            SurfaceWaterKind::DryLand => out.dry_area += area,
        }
    }
    Ok(out)
}

/// Build source classifications, marine connectivity and cell fields. Cells are integrated in
/// parallel; each cell's sum is sequential, so results do not depend on threads.
pub(super) fn build_geometry(
    fine: &FineTerrain,
    surface: &SphericalSurfaceSnapshot,
    depth: u8,
    coast_profile: crate::world::natural::atlas_terrain::AtlasCoastProfile,
    cancellation: &BuildCancellation,
) -> Result<BuiltGeometry, AtlasGenerationError> {
    let terrain = fine.coarse_terrain();
    let n = surface.cells().len();
    if terrain.water_classification().len() != n {
        return Err(AtlasGenerationError::Geometry(
            "upstream classes do not match the source cells".into(),
        ));
    }
    let (sites, lake_surface) = site_water(terrain);
    let coast = super::coast::build(fine, &sites, coast_profile, cancellation)?;
    let lakes_map =
        super::lakes::build_lake_map(fine, &sites, &coast, &lake_surface, cancellation)?;
    let mut water = AtlasSiteWater::new(sites, coast, lakes_map, lake_surface.clone());
    // Each worker reuses one fine-surface sampler (preserving gully/triangle caches)
    // and scratch leaf buffers across all cells; each cell's sum is sequential.
    #[cfg(any(not(target_arch = "wasm32"), target_feature = "atomics"))]
    let cells = (0..n)
        .into_par_iter()
        .map_init(
            || QuadratureScratch::new(fine),
            |scratch, cell| {
                integrate_cell(fine, surface, &water, cell, depth, scratch, cancellation)
            },
        )
        .collect::<Result<Vec<_>, _>>()?;
    #[cfg(all(target_arch = "wasm32", not(target_feature = "atomics")))]
    let cells = {
        let mut scratch = QuadratureScratch::new(fine);
        (0..n)
            .map(|cell| {
                integrate_cell(
                    fine,
                    surface,
                    &water,
                    cell,
                    depth,
                    &mut scratch,
                    cancellation,
                )
            })
            .collect::<Result<Vec<_>, _>>()?
    };
    let mut raw_lakes = lake_surface
        .iter()
        .map(|&surface_m| AtlasLake {
            surface_elevation_m: surface_m,
            area_m2: 0.0,
            volume_m3: 0.0,
            resolved_monthly_inflow_m3_s: [0.0; CLIMATE_MONTH_COUNT],
            resolved_monthly_outflow_m3_s: [0.0; CLIMATE_MONTH_COUNT],
            resolved_monthly_evaporation_m3_s: [0.0; CLIMATE_MONTH_COUNT],
            direct_monthly_precipitation_m3_s: [0.0; CLIMATE_MONTH_COUNT],
        })
        .collect::<Vec<_>>();
    let mut raw_lake_cells = Vec::new();
    for (cell, q) in cells.iter().enumerate() {
        for &(lake, area, volume) in &q.lakes {
            raw_lakes[lake].area_m2 += area;
            raw_lakes[lake].volume_m3 += volume;
            raw_lake_cells.push((cell, lake, area));
        }
    }

    // Prune unresolved zero-area/zero-volume lake priors (below truth quadrature
    // resolution per 2026-11-03 spec) so they never trap runoff with zero evaporation
    // or create ghost lakes at deep LOD.
    let mut remap = vec![None; raw_lakes.len()];
    let mut lakes = Vec::with_capacity(raw_lakes.len());
    let mut new_surfaces = Vec::with_capacity(raw_lakes.len());
    for (old_id, lake) in raw_lakes.into_iter().enumerate() {
        if lake.area_m2 > 0.0 && lake.volume_m3 > 0.0 {
            let new_id = lakes.len();
            remap[old_id] = Some(new_id);
            new_surfaces.push(lake.surface_elevation_m);
            lakes.push(lake);
        }
    }
    let lake_cells = if lakes.len() < remap.len() {
        water.prune_lakes(&remap, new_surfaces);
        raw_lake_cells
            .into_iter()
            .filter_map(|(cell, old_lake, area)| Some((cell, remap[old_lake]?, area)))
            .collect()
    } else {
        raw_lake_cells
    };

    // Reconcile coarse site water bodies where fine shoreline warping flipped a cell
    // completely between ocean and dry land, preventing rivers from terminating inland
    // or ocean currents from leaking onto 100% dry cells.
    for (slot, q) in water.sites.iter_mut().zip(&cells) {
        match *slot {
            Some(AtlasSiteBody::Ocean) if q.ocean_area == 0.0 => {
                *slot = None;
            }
            None if q.ocean_area > 0.0 && q.dry_area == 0.0 && q.lake_area == 0.0 => {
                *slot = Some(AtlasSiteBody::Ocean);
            }
            _ => {}
        }
    }

    let mean = |f: fn(&CellQuadrature) -> f64| {
        cells
            .iter()
            .map(|q| (f(q) / q.area) as f32)
            .collect::<Vec<_>>()
    };
    let relative_permeability = terrain
        .continental_origin()
        .iter()
        .map(|&c| {
            (if c == 0 {
                BedrockKind::OceanicMafic
            } else {
                BedrockKind::ContinentalCrystalline
            })
            .base_transport_properties()
            .1
        })
        .collect();
    let fields = AtlasCellFields {
        // Majority ocean fraction from resolved fine quadrature so climate ocean
        // currents/SSH never leak onto 100% dry warped coastal cells.
        land_ocean: LandOceanField::from_kinds(
            cells
                .iter()
                .map(|q| {
                    if q.ocean_area > q.dry_area + q.lake_area {
                        LandOceanKind::Ocean
                    } else {
                        LandOceanKind::Land
                    }
                })
                .collect(),
        ),
        bed_elevation_m: mean(|q| q.bed),
        exposed_elevation_m: mean(|q| q.exposed),
        ocean_fraction: mean(|q| q.ocean_area),
        shelf_ocean_fraction: mean(|q| q.shelf_ocean_area),
        lake_fraction: mean(|q| q.lake_area),
        dry_fraction: mean(|q| q.dry_area),
        ocean_volume_m3: cells.iter().map(|q| q.ocean_volume).collect(),
        lake_volume_m3: cells.iter().map(|q| q.lake_volume).collect(),
        relative_permeability,
    };
    let tectonics = build_tectonic_fields(terrain, surface)?;
    log::debug!(
        "Atlas water sites={n} plates={} lakes={} quadrature_depth={depth}",
        tectonics.plate_count(),
        lakes.len()
    );
    Ok(BuiltGeometry {
        water,
        fields,
        tectonics,
        lakes,
        lake_cells,
    })
}

/// Classifies one plate-crossing edge using Civ Atlas's dimensionless convergence threshold
/// (`±0.25`) and strength scale (`0.9`) against Sekai's canonical [`BoundaryKind`] categories.
fn classify_atlas_boundary_edge(
    omega_first: [f32; 3],
    omega_second: [f32; 3],
    midpoint: UnitVector3,
    normal_from_first: UnitVector3,
    crust_continental: [bool; 2],
) -> (BoundaryKind, f32) {
    let d_omega = [
        f64::from(omega_first[0]) - f64::from(omega_second[0]),
        f64::from(omega_first[1]) - f64::from(omega_second[1]),
        f64::from(omega_first[2]) - f64::from(omega_second[2]),
    ];
    let dv = cross(d_omega, midpoint.components());
    let vn = dot(dv, normal_from_first.components());
    let rel_sq = dot(dv, dv);
    let rel = rel_sq.sqrt();
    let vt = (rel_sq - vn * vn).max(0.0).sqrt();
    let norm = |speed: f64| (speed / ATLAS_BOUNDARY_STRENGTH_SCALE).clamp(0.0, 1.0) as f32;

    if vn > ATLAS_BOUNDARY_CONVERGENCE_THRESHOLD {
        let kind = if crust_continental[0] && crust_continental[1] {
            BoundaryKind::ContinentalCollision
        } else {
            BoundaryKind::Subduction
        };
        (kind, norm(vn))
    } else if vn < -ATLAS_BOUNDARY_CONVERGENCE_THRESHOLD {
        let kind = if !crust_continental[0] && !crust_continental[1] {
            BoundaryKind::OceanicRidge
        } else {
            BoundaryKind::ContinentalRift
        };
        (kind, norm(-vn))
    } else if rel >= ATLAS_BOUNDARY_CONVERGENCE_THRESHOLD {
        (BoundaryKind::Transform, norm(vt))
    } else {
        (BoundaryKind::Weak, norm(rel))
    }
}

/// Derives authoritative cell and edge tectonic fields from pinned Civ Atlas `Terrain`
/// onto the validated source Voronoi surface.
fn build_tectonic_fields(
    terrain: &Terrain,
    surface: &SphericalSurfaceSnapshot,
) -> Result<AtlasTectonicFields, AtlasGenerationError> {
    let plate_count = u16::try_from(terrain.plate_count())
        .map_err(|_| AtlasGenerationError::Geometry("upstream plate count overflows u16".into()))?;
    let plate_id = terrain.plate_id().to_vec();
    let continental = terrain.continental_origin();
    let omegas = terrain.plate_angular_velocity();
    let n = surface.cells().len();
    if plate_id.len() != n
        || continental.len() != n
        || terrain.volcanic_influence().len() != n
        || terrain.subduction_arc_influence().len() != n
        || omegas.len() != usize::from(plate_count)
    {
        return Err(AtlasGenerationError::Geometry(
            "upstream tectonic arrays do not match the source surface".into(),
        ));
    }

    let crust_kind: Vec<u32> = continental
        .iter()
        .map(|&c| {
            if c == 0 {
                CrustKind::Oceanic.raw()
            } else {
                CrustKind::Continental.raw()
            }
        })
        .collect();

    let mut plate_velocity_cm_per_year = Vec::with_capacity(n);
    for (cell, &plate) in surface.cells().iter().zip(&plate_id) {
        let omega = omegas[plate as usize];
        let v = cross(
            [
                f64::from(omega[0]),
                f64::from(omega[1]),
                f64::from(omega[2]),
            ],
            cell.site.components(),
        );
        let (east, north) = canonical_east_north_basis(cell.site);
        plate_velocity_cm_per_year.push([
            (dot(v, east) as f32) * ATLAS_PLATE_VELOCITY_SCALE_CM_PER_YEAR,
            (dot(v, north) as f32) * ATLAS_PLATE_VELOCITY_SCALE_CM_PER_YEAR,
        ]);
    }

    let edges = surface.edges();
    let mut boundary_kind = Vec::with_capacity(edges.len());
    let mut boundary_strength = Vec::with_capacity(edges.len());
    for edge in edges {
        let a = edge.cells[0].raw() as usize;
        let b = edge.cells[1].raw() as usize;
        let pa = plate_id[a] as usize;
        let pb = plate_id[b] as usize;
        if pa == pb {
            boundary_kind.push(BoundaryKind::None.raw());
            boundary_strength.push(0.0);
        } else {
            let (kind, strength) = classify_atlas_boundary_edge(
                omegas[pa],
                omegas[pb],
                edge.midpoint,
                edge.normal_from_first,
                [continental[a] != 0, continental[b] != 0],
            );
            boundary_kind.push(kind.raw());
            boundary_strength.push(strength);
        }
    }

    Ok(AtlasTectonicFields {
        plate_count,
        plate_id,
        crust_kind,
        plate_velocity_cm_per_year,
        boundary_kind,
        boundary_strength,
        volcanic_influence: terrain.volcanic_influence().to_vec(),
        subduction_arc_influence: terrain.subduction_arc_influence().to_vec(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn atlas_boundary_classifier_matches_convergence_divergence_transform_and_symmetry() {
        let mid = UnitVector3::new(1.0, 0.0, 0.0).unwrap();
        let east_normal = UnitVector3::new(0.0, 1.0, 0.0).unwrap();
        let west_normal = UnitVector3::new(0.0, -1.0, 0.0).unwrap();
        // Omega = [0, 0, 1] gives v = omega x [1,0,0] = [0, 1, 0] (east).
        let moving_east = [0.0_f32, 0.0, 0.6];
        let still = [0.0_f32, 0.0, 0.0];
        let moving_west = [0.0_f32, 0.0, -0.6];
        // Omega = [0, -0.6, 0] gives v = [0, -0.6, 0] x [1,0,0] = [0, 0, +0.6] (north, tangential).
        let moving_north = [0.0_f32, -0.6, 0.0];
        let slow = [0.0_f32, 0.0, 0.1];

        let (k_coll, s_coll) =
            classify_atlas_boundary_edge(moving_east, still, mid, east_normal, [true, true]);
        assert_eq!(k_coll, BoundaryKind::ContinentalCollision);
        assert!((s_coll - (0.6 / 0.9) as f32).abs() < 1e-6);
        // Swapping cell order + flipping normal must give identical classification.
        let (k_coll_rev, s_coll_rev) =
            classify_atlas_boundary_edge(still, moving_east, mid, west_normal, [true, true]);
        assert_eq!((k_coll, s_coll), (k_coll_rev, s_coll_rev));

        let (k_sub, _) =
            classify_atlas_boundary_edge(moving_east, still, mid, east_normal, [false, true]);
        assert_eq!(k_sub, BoundaryKind::Subduction);

        let (k_ridge, _) =
            classify_atlas_boundary_edge(moving_west, still, mid, east_normal, [false, false]);
        assert_eq!(k_ridge, BoundaryKind::OceanicRidge);

        let (k_rift, _) =
            classify_atlas_boundary_edge(moving_west, still, mid, east_normal, [true, true]);
        assert_eq!(k_rift, BoundaryKind::ContinentalRift);

        let (k_trans, s_trans) =
            classify_atlas_boundary_edge(moving_north, still, mid, east_normal, [true, false]);
        assert_eq!(k_trans, BoundaryKind::Transform);
        assert!((s_trans - (0.6 / 0.9) as f32).abs() < 1e-6);

        let (k_weak, s_weak) =
            classify_atlas_boundary_edge(slow, still, mid, east_normal, [false, false]);
        assert_eq!(k_weak, BoundaryKind::Weak);
        assert!(s_weak > 0.0 && s_weak < 0.25);
    }
}
