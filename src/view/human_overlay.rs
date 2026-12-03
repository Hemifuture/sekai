//! Renderer-neutral presentation preparation for human-geography markers on truth layer T.
//!
//! Resolves dry-land presentation anchors using the same fine-bed classifier and
//! `ATLAS_SUPPORT_DEPTH = 2` fan quadrature support as terrain water fractions,
//! without mutating authoritative truth-layer `CellId` identities.

use super::palette::{PASS_MARKER_FILL_LINEAR, PASS_MARKER_OUTLINE_LINEAR};
use super::spherical_mesh::project_unit_direction;
use super::spherical_projection::SphericalProjection;
use crate::world::human::HabitatSnapshot;
use crate::world::natural::{AtlasTerrainSnapshot, SurfaceWaterKind};
use crate::world::CellId;

/// Screen-space logical radius (in physical pixels before DPR or logical px) of a pass marker.
const PASS_MARKER_RADIUS_PX: f32 = 6.5;

/// Shape discriminator shared between presentation and the GPU marker shader.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub enum HumanMarkerShape {
    /// Strategic mountain-pass diamond marker (M1).
    PassDiamond = 0,
}

/// One projected 2D map marker ready for GPU upload.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HumanMapMarker {
    /// Projected 2D map coordinates.
    pub position: [f32; 2],
    /// Billboard half-extent in pixels.
    pub radius_px: f32,
    /// Linear-space interior fill color.
    pub fill_color: [f32; 4],
    /// Linear-space border outline color.
    pub outline_color: [f32; 4],
    /// Marker shape discriminator.
    pub shape: HumanMarkerShape,
}

/// One 3D globe marker ready for GPU upload.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HumanGlobeMarker {
    /// Unit direction on the sphere.
    pub position: [f32; 3],
    /// Billboard half-extent in pixels.
    pub radius_px: f32,
    /// Linear-space interior fill color.
    pub fill_color: [f32; 4],
    /// Linear-space border outline color.
    pub outline_color: [f32; 4],
    /// Marker shape discriminator.
    pub shape: HumanMarkerShape,
}

/// Prepares projected 2D map markers and 3D globe markers for all M1 mountain passes.
///
/// Uses batch fine-bed surface checks on every pass cell's `site`, falling back to
/// the nearest `DryLand` fan-quadrature leaf center when `site` falls in water,
/// and deterministically to `cell.centroid` if all quadrature samples are wet.
pub fn prepare_pass_markers(
    atlas: &AtlasTerrainSnapshot,
    habitat: &HabitatSnapshot,
    projection: SphericalProjection,
) -> (Vec<HumanMapMarker>, Vec<HumanGlobeMarker>) {
    let passes = habitat.mountain_passes();
    if passes.is_empty() {
        return (Vec::new(), Vec::new());
    }
    let cell_ids: Vec<CellId> = passes.iter().map(|pass| pass.cell).collect();
    let anchors = resolve_dry_anchors(atlas, &cell_ids);

    let mut map_markers = Vec::with_capacity(anchors.len());
    let mut globe_markers = Vec::with_capacity(anchors.len());
    for anchor in anchors {
        globe_markers.push(HumanGlobeMarker {
            position: [anchor[0] as f32, anchor[1] as f32, anchor[2] as f32],
            radius_px: PASS_MARKER_RADIUS_PX,
            fill_color: PASS_MARKER_FILL_LINEAR,
            outline_color: PASS_MARKER_OUTLINE_LINEAR,
            shape: HumanMarkerShape::PassDiamond,
        });
        if let Some(projected) = project_unit_direction(projection, anchor) {
            map_markers.push(HumanMapMarker {
                position: [projected[0] as f32, projected[1] as f32],
                radius_px: PASS_MARKER_RADIUS_PX,
                fill_color: PASS_MARKER_FILL_LINEAR,
                outline_color: PASS_MARKER_OUTLINE_LINEAR,
                shape: HumanMarkerShape::PassDiamond,
            });
        }
    }
    (map_markers, globe_markers)
}

/// Resolves deterministic dry-land unit directions for a batch of source cells.
///
/// Checks `cell.site` for every cell in one `sample_surface_batch` call, then
/// batch-checks the `ATLAS_SUPPORT_DEPTH = 2` fan-quadrature leaf centers for
/// any cell whose `site` landed in ocean or lake, selecting the dry leaf closest
/// to `cell.site`. Falls back deterministically to `cell.centroid` if none is dry.
pub fn resolve_dry_anchors(atlas: &AtlasTerrainSnapshot, cells: &[CellId]) -> Vec<[f64; 3]> {
    let surface = atlas.surface();
    let surface_cells = surface.cells();
    let vertices = surface.vertices();
    let site_dirs: Vec<[f64; 3]> = cells
        .iter()
        .map(|&id| surface_cells[id.raw() as usize].site.components())
        .collect();
    let mut anchors = site_dirs.clone();

    let Ok(site_samples) = atlas.sample_surface_batch(&site_dirs, &|| false) else {
        return anchors;
    };

    // Collect wet cells that need quadrature fallback.
    let mut wet_indices = Vec::new();
    let mut candidate_dirs = Vec::new();
    let mut candidate_ranges = Vec::new();
    for (pos, sample) in site_samples.iter().enumerate() {
        if sample.water == SurfaceWaterKind::DryLand {
            continue;
        }
        let cell = &surface_cells[cells[pos].raw() as usize];
        let start = candidate_dirs.len();
        let center = cell.centroid.components();
        let ring = &cell.boundary_vertices;
        for k in 0..ring.len() {
            let va = vertices[ring[k].raw() as usize].position.components();
            let vb = vertices[ring[(k + 1) % ring.len()].raw() as usize]
                .position
                .components();
            // Level-2 fan quadrature leaf centers (splitting each sector triangle once into 4).
            let mab = normalize3(add3(va, vb));
            let mca = normalize3(add3(center, va));
            let mcb = normalize3(add3(center, vb));
            for (p0, p1, p2) in [
                (center, mca, mcb),
                (mca, va, mab),
                (mcb, mab, vb),
                (mca, mab, mcb),
            ] {
                candidate_dirs.push(normalize3(add3(add3(p0, p1), p2)));
            }
        }
        wet_indices.push(pos);
        candidate_ranges.push(start..candidate_dirs.len());
    }

    if candidate_dirs.is_empty() {
        return anchors;
    }

    if let Ok(leaf_samples) = atlas.sample_surface_batch(&candidate_dirs, &|| false) {
        for (pos, range) in wet_indices.into_iter().zip(candidate_ranges) {
            let site = site_dirs[pos];
            let mut best_dot = f64::NEG_INFINITY;
            let mut best_dir = None;
            for idx in range {
                if leaf_samples[idx].water == SurfaceWaterKind::DryLand {
                    let dir = candidate_dirs[idx];
                    let d = dir[0] * site[0] + dir[1] * site[1] + dir[2] * site[2];
                    if d > best_dot {
                        best_dot = d;
                        best_dir = Some(dir);
                    }
                }
            }
            if let Some(dir) = best_dir {
                anchors[pos] = dir;
            } else {
                let cell = &surface_cells[cells[pos].raw() as usize];
                log::debug!(
                    "dry-anchor quadrature fallback found no dry leaf for cell {}; using centroid",
                    cell.id.raw()
                );
                anchors[pos] = cell.centroid.components();
            }
        }
    }

    anchors
}

fn add3(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

fn normalize3(v: [f64; 3]) -> [f64; 3] {
    let len = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    if len > 0.0 {
        [v[0] / len, v[1] / len, v[2] / len]
    } else {
        [1.0, 0.0, 0.0]
    }
}
