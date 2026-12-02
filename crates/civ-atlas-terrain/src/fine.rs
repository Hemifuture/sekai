// SPDX-License-Identifier: AGPL-3.0-only
// Fixed-scale source zoom evaluator and Sekai specification amendment A3 lake anchors.
use crate::{
    creeks,
    estuary::{self, Mouth},
    gully::Gullies,
    raster::{Coverage, RasterBase, HEIGHT, WIDTH},
    river_geometry::{self, DenseRiver},
    shoreline::{self, Detail, Raw, SampleSource},
    util::check_cancel,
    valleys::Valleys,
    Terrain, TerrainError,
};
use std::{
    f64::consts::{PI, TAU},
    sync::Arc,
};
/// Version of the canonical source evaluator and A3 lake-bed adaptation.
pub const FINE_TERRAIN_VERSION: u32 = 2;
/// Supported original source zoom scales. Each terrain fixes one scale for its lifetime.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum FineScale {
    /// Two source pixels per world unit.
    Two,
    /// Four source pixels per world unit.
    Four,
    /// Eight source pixels per world unit.
    Eight,
    /// Sixteen source pixels per world unit.
    Sixteen,
}
impl FineScale {
    /// Return original source pixels per world unit; this is not a physical accuracy claim.
    pub fn pixels_per_unit(self) -> u8 {
        match self {
            Self::Two => 2,
            Self::Four => 4,
            Self::Eight => 8,
            Self::Sixteen => 16,
        }
    }
}
/// An original lake-node initialization constraint, before spill and merged-basin closure.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LakePrior {
    /// Source mesh site, also the stable prior identifier within this terrain.
    pub site: usize,
    /// Original unit-sphere direction (source f32 coordinates promoted to f64).
    pub direction: [f64; 3],
    /// Original bed restored at this node, in metres.
    pub bed_elevation_m: f64,
    /// Original constant lake-level prior, in metres; not a closed final water surface.
    pub surface_elevation_m: f64,
}
/// Canonical point bed. Water classification and depth require initial water closure.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SurfaceSample {
    /// Bed height in metres, including the A3 nodal residual.
    pub bed_elevation_m: f64,
}

/// Fixed bed together with the source chart used to evaluate it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LocatedSurfaceSample {
    /// Canonical bed in metres, identical to the bed-only point query.
    pub bed_elevation_m: f64,
    /// Index of the source Delaunay triangle already located for the lake-bed interpolation.
    pub source_face: usize,
    /// Projective barycentric coordinates in that triangle, in source vertex order.
    pub weights: [f64; 3],
}
#[derive(Debug)]
struct FineSource {
    terrain: Arc<Terrain>,
    cover: Coverage,
    base: RasterBase,
    detail: Detail,
    mouths: Vec<Mouth>,
}
impl FineSource {
    fn new(
        terrain: Arc<Terrain>,
        cancel: &(dyn Fn() -> bool + Sync),
    ) -> Result<(Self, Vec<DenseRiver>), TerrainError> {
        check_cancel(cancel)?;
        let build_cover = || Coverage::new(&terrain.mesh, cancel);
        let build_detail_and_valleys = || {
            let detail = Detail::new(terrain.params.seed, terrain.mesh.spacing);
            check_cancel(cancel)?;
            let lines = river_geometry::river_geometry(
                &terrain.initial_rivers,
                terrain.river_threshold,
                WIDTH as f64,
            );
            let valleys = Valleys::new(
                &lines,
                terrain.river_threshold,
                1.,
                [WIDTH as f64, HEIGHT as f64],
            );
            Ok::<_, TerrainError>((detail, valleys))
        };
        #[cfg(any(not(target_arch = "wasm32"), target_feature = "atomics"))]
        let (cover, (detail, valleys)) = {
            let (cover, dv) = rayon::join(build_cover, build_detail_and_valleys);
            (cover?, dv?)
        };
        #[cfg(all(target_arch = "wasm32", not(target_feature = "atomics")))]
        let (cover, (detail, valleys)) = (build_cover()?, build_detail_and_valleys()?);
        let base = RasterBase::new(&terrain, &cover, cancel)?;
        check_cancel(cancel)?;
        let build_whole = || {
            shoreline::whole(
                &SampleSource {
                    base: &base,
                    cover: &cover,
                    xyz: &terrain.mesh.xyz,
                    valleys: &valleys,
                    scale: 1.,
                    zoom: false,
                },
                &detail,
                cancel,
            )
        };
        let build_all_lines = || {
            let mut rivers = terrain.initial_rivers.clone();
            rivers.extend(creeks::creeks(&terrain, cancel)?);
            Ok::<_, TerrainError>(river_geometry::river_geometry(
                &rivers,
                terrain.river_threshold,
                WIDTH as f64,
            ))
        };
        #[cfg(any(not(target_arch = "wasm32"), target_feature = "atomics"))]
        let (whole, lines) = {
            let (whole, lines) = rayon::join(build_whole, build_all_lines);
            (whole?, lines?)
        };
        #[cfg(all(target_arch = "wasm32", not(target_feature = "atomics")))]
        let (whole, lines) = (build_whole()?, build_all_lines()?);
        check_cancel(cancel)?;
        let mouths = estuary::mouths(&terrain, &lines, &whole, &base.elevation, cancel)?;
        Ok((
            Self {
                terrain,
                cover,
                base,
                detail,
                mouths,
            },
            lines,
        ))
    }
}
/// Immutable canonical terrain; thread-local sampling scratch never changes its identity.
/// This is an author initial bed, not the final water, climate or current river artifact.
#[derive(Debug)]
pub struct FineTerrain {
    source: Arc<FineSource>,
    scale: FineScale,
    valleys: Valleys,
    mouth_index: estuary::MouthIndex,
    residual: Vec<f64>,
    residual_bins: Vec<bool>,
    priors: Vec<LakePrior>,
}

/// A bed sampler whose noise scratch is reused across queries on one fixed terrain.
pub struct FineSurfaceSampler<'terrain> {
    terrain: &'terrain FineTerrain,
    scratch: Gullies,
}

impl FineSurfaceSampler<'_> {
    /// Returns the bed elevation in metres at `direction`, with the same direction
    /// and coverage errors as [`FineTerrain::sample_surface`].
    pub fn bed_elevation_m(&mut self, direction: [f64; 3]) -> Result<f64, TerrainError> {
        let xy = coordinates(direction)?;
        let raw = self.terrain.raw(xy, &mut self.scratch)?;
        if !self.terrain.residual_bins[crate::raster::bin_index(xy)] {
            let bed = raw.height as f64;
            if !bed.is_finite() {
                return Err(TerrainError::InvalidOutput { field: "fine bed" });
            }
            return Ok(bed);
        }
        Ok(self
            .terrain
            .restored_sample_cached(xy, direction, raw.height, &mut self.scratch.last_tri)?
            .bed_elevation_m)
    }

    /// Evaluates `direction` and returns its bed elevation and source chart,
    /// reusing this sampler's gully and triangle-location cache.
    pub fn located_surface(
        &mut self,
        direction: [f64; 3],
    ) -> Result<LocatedSurfaceSample, TerrainError> {
        self.terrain.sample(direction, &mut self.scratch)
    }

    /// Returns whether the canonical bed at `direction` is strictly below sea level (`< 0.0 m`).
    ///
    /// Exact equivalent of `self.bed_elevation_m(direction)? < 0.0`, skipping gully and neighbor
    /// stencil work whenever the sign is strictly proven without estuary or lake residuals.
    pub fn is_submerged(&mut self, direction: [f64; 3]) -> Result<bool, TerrainError> {
        Ok(self.probe_submerged_with_bed(direction)?.0)
    }

    /// Probes whether the canonical bed at `direction` is strictly below sea level (`< 0.0 m`),
    /// also returning `Some(exact_bed_m)` whenever the full bed height was computed anyway.
    ///
    /// Returns `(is_submerged, None)` when exact amplitude bounds proved the sign early without
    /// evaluating every gully octave; callers that later need the exact elevation only resample
    /// the subset where `None` was returned.
    pub fn probe_submerged_with_bed(
        &mut self,
        direction: [f64; 3],
    ) -> Result<(bool, Option<f64>), TerrainError> {
        let xy = coordinates(direction)?;
        let bin = crate::raster::bin_index(xy);
        if !self.terrain.residual_bins[bin] && self.terrain.mouth_index.at(xy).is_empty() {
            let scale = self.terrain.scale.pixels_per_unit() as f64;
            let (wet, maybe_bed) = self.terrain.source.detail.probe_submerged(
                &SampleSource {
                    base: &self.terrain.source.base,
                    cover: &self.terrain.source.cover,
                    xyz: &self.terrain.source.terrain.mesh.xyz,
                    valleys: &self.terrain.valleys,
                    scale,
                    zoom: true,
                },
                xy,
                &mut self.scratch,
            )?;
            if let Some(bed) = maybe_bed {
                if !bed.is_finite() {
                    return Err(TerrainError::InvalidOutput { field: "fine bed" });
                }
            }
            return Ok((wet, maybe_bed));
        }
        let bed = self.bed_elevation_m(direction)?;
        Ok((bed < 0.0, Some(bed)))
    }
}
impl FineTerrain {
    /// Locate the source triangle and its barycentric coordinates for a direction.
    ///
    /// Used by the terrain adapter for material ownership and support-grid lookup;
    /// returns the same invalid-direction/coverage errors as surface sampling.
    pub fn source_triangle(
        &self,
        direction: [f64; 3],
    ) -> Result<([usize; 3], [f64; 3]), TerrainError> {
        let xy = coordinates(direction)?;
        let mut last_tri = usize::MAX;
        let (triangle, weights) = self
            .locate_source_cached(xy, direction, &mut last_tri)
            .ok_or(TerrainError::InvalidOutput {
                field: "source triangle coverage",
            })?;
        Ok((self.source.cover.triangles[triangle].nodes, weights))
    }

    /// Borrow the original immutable coarse author data for substrate and spatial adaptation.
    pub fn coarse_terrain(&self) -> &Terrain {
        &self.source.terrain
    }
    fn locate_source_cached(
        &self,
        xy: [f64; 2],
        direction: [f64; 3],
        last_tri: &mut usize,
    ) -> Option<(usize, [f64; 3])> {
        let max = direction.iter().map(|v| v.abs()).fold(0.0, f64::max);
        self.source.cover.locate_direction_cached(
            xy,
            direction.map(|v| v / max),
            &self.source.terrain.mesh.xyz,
            last_tri,
        )
    }
    /// Build the original fine terrain at one fixed source scale.
    ///
    /// `terrain` supplies the complete coarse author state; `scale` is fixed independently
    /// of any camera. Native raster workers may poll `cancel` concurrently. Returns a finite bed evaluator
    /// and unclosed lake priors, or `Cancelled`/`InvalidOutput` on failure.
    pub fn new(
        terrain: Arc<Terrain>,
        scale: FineScale,
        cancel: &(dyn Fn() -> bool + Sync),
    ) -> Result<Self, TerrainError> {
        let (source, lines) = FineSource::new(terrain, cancel)?;
        Self::from_source(Arc::new(source), &lines, scale, cancel)
    }
    fn from_source(
        source: Arc<FineSource>,
        lines: &[DenseRiver],
        scale: FineScale,
        cancel: &dyn Fn() -> bool,
    ) -> Result<Self, TerrainError> {
        check_cancel(cancel)?;
        let valleys = Valleys::new(
            lines,
            source.terrain.river_threshold,
            scale.pixels_per_unit() as f64,
            [WIDTH as f64, HEIGHT as f64],
        );
        let mouth_index =
            estuary::MouthIndex::new(&source.mouths, f64::from(scale.pixels_per_unit()));
        let mut out = Self {
            residual: vec![0.; source.terrain.mesh.n],
            residual_bins: Vec::new(),
            source,
            scale,
            valleys,
            mouth_index,
            priors: Vec::new(),
        };
        let mut scratch = out.source.detail.workspace();
        for i in 0..out.source.terrain.mesh.n {
            check_cancel(cancel)?;
            if out.source.terrain.water[i] != 2 {
                continue;
            }
            let world = &out.source.terrain;
            let direction = std::array::from_fn(|j| world.mesh.xyz[3 * i + j] as f64);
            let bed = world.elevation[i] as f64;
            let level = world.water_level[i] as f64;
            let xy = coordinates(direction)?;
            out.residual[i] = bed - out.raw(xy, &mut scratch)?.height as f64;
            out.priors.push(LakePrior {
                site: i,
                direction,
                bed_elevation_m: bed,
                surface_elevation_m: level,
            });
        }
        out.residual_bins = out.source.cover.residual_bins(&out.residual);
        Ok(out)
    }
    /// Return the immutable canonical sampling scale.
    pub fn scale(&self) -> FineScale {
        self.scale
    }
    /// Canonical north–south angular pixel interval (also longitudinal at the
    /// equator). This describes the fixed source raster, not a physical error bound.
    pub fn canonical_angular_step_radians(&self) -> f64 {
        TAU / (WIDTH as f64 * f64::from(self.scale.pixels_per_unit()))
    }
    /// Return original lake constraints. Consumers must resolve connectivity, spill and
    /// overlapping basins before integrating or publishing physical water.
    pub fn lake_priors(&self) -> &[LakePrior] {
        &self.priors
    }
    /// Evaluate the fixed bed for any finite nonzero direction.
    ///
    /// Direction magnitude is ignored; exact poles use longitude zero.
    /// Returns `InvalidDirection` for zero/nonfinite
    /// inputs, or `InvalidOutput` if the source cannot locate a valid triangle.
    pub fn sample_surface(&self, direction: [f64; 3]) -> Result<SurfaceSample, TerrainError> {
        Ok(SurfaceSample {
            bed_elevation_m: self.sample_located_surface(direction)?.bed_elevation_m,
        })
    }

    /// Evaluate a finite nonzero direction and return its bed and barycentric location.
    /// Reports the same direction and coverage errors as the bed-only query.
    pub fn sample_located_surface(
        &self,
        direction: [f64; 3],
    ) -> Result<LocatedSurfaceSample, TerrainError> {
        self.sample(direction, &mut self.source.detail.workspace())
    }

    /// Starts an infallible sampling session for a series of bed-only queries on this terrain.
    pub fn surface_sampler(&self) -> FineSurfaceSampler<'_> {
        FineSurfaceSampler {
            terrain: self,
            scratch: self.source.detail.workspace(),
        }
    }
    /// Evaluate a bounded caller batch, reusing mutable noise scratch locally.
    ///
    /// Preserves input order. Returns the same errors as `sample_surface`, or `Cancelled`;
    /// a failed/cancelled batch returns no partial output and drops its owned allocations.
    pub fn sample_surface_batch(
        &self,
        directions: &[[f64; 3]],
        cancel: &dyn Fn() -> bool,
    ) -> Result<Vec<SurfaceSample>, TerrainError> {
        self.sample_batch(directions, cancel, |s| SurfaceSample {
            bed_elevation_m: s.bed_elevation_m,
        })
    }

    /// Evaluate directions in order together with their source charts. Returns the same
    /// errors as the scalar query, or `Cancelled` without returning a partial batch.
    pub fn sample_located_surface_batch(
        &self,
        directions: &[[f64; 3]],
        cancel: &dyn Fn() -> bool,
    ) -> Result<Vec<LocatedSurfaceSample>, TerrainError> {
        self.sample_batch(directions, cancel, std::convert::identity)
    }

    fn sample_batch<T>(
        &self,
        directions: &[[f64; 3]],
        cancel: &dyn Fn() -> bool,
        select: impl Fn(LocatedSurfaceSample) -> T,
    ) -> Result<Vec<T>, TerrainError> {
        check_cancel(cancel)?;
        let mut scratch = self.source.detail.workspace();
        let mut out = Vec::with_capacity(directions.len());
        for &d in directions {
            check_cancel(cancel)?;
            out.push(select(self.sample(d, &mut scratch)?));
        }
        Ok(out)
    }
    fn sample(
        &self,
        direction: [f64; 3],
        scratch: &mut Gullies,
    ) -> Result<LocatedSurfaceSample, TerrainError> {
        let xy = coordinates(direction)?;
        let raw = self.raw(xy, scratch)?;
        self.restored_sample_cached(xy, direction, raw.height, &mut scratch.last_tri)
    }
    fn restored_sample_cached(
        &self,
        xy: [f64; 2],
        direction: [f64; 3],
        raw: f32,
        last_tri: &mut usize,
    ) -> Result<LocatedSurfaceSample, TerrainError> {
        let mut bed = raw as f64;
        let (t, w) = self.locate_source_cached(xy, direction, last_tri).ok_or(
            TerrainError::InvalidOutput {
                field: "lake P1 coverage",
            },
        )?;
        let nodes = self.source.cover.triangles[t].nodes;
        if nodes.iter().any(|&i| self.residual[i] != 0.) {
            for j in 0..3 {
                bed += w[j] * self.residual[nodes[j]];
            }
        }
        if !bed.is_finite() {
            return Err(TerrainError::InvalidOutput { field: "fine bed" });
        }
        Ok(LocatedSurfaceSample {
            bed_elevation_m: bed,
            source_face: t,
            weights: w,
        })
    }
    fn raw(&self, xy: [f64; 2], scratch: &mut Gullies) -> Result<Raw, TerrainError> {
        let scale = self.scale.pixels_per_unit() as f64;
        let mut raw = self.source.detail.sample(
            &SampleSource {
                base: &self.source.base,
                cover: &self.source.cover,
                xyz: &self.source.terrain.mesh.xyz,
                valleys: &self.valleys,
                scale,
                zoom: true,
            },
            xy,
            scratch,
        )?;
        for &id in self.mouth_index.at(xy) {
            self.source.mouths[id].sample(xy, scale, self.source.terrain.river_threshold, &mut raw);
        }
        Ok(raw)
    }
}
fn coordinates(d: [f64; 3]) -> Result<[f64; 2], TerrainError> {
    if d.iter().any(|v| !v.is_finite()) {
        return Err(TerrainError::InvalidDirection);
    }
    let max = d.iter().map(|v| v.abs()).fold(0_f64, f64::max);
    if max == 0. {
        return Err(TerrainError::InvalidDirection);
    }
    let p = d.map(|v| v / max);
    let norm = (p[0] * p[0] + p[1] * p[1] + p[2] * p[2]).sqrt();
    let lat = (p[2] / norm).clamp(-1., 1.).asin();
    // Longitude is undefined at true poles. Test the original components because
    // normalization can underflow a nonzero horizontal component into zero.
    let lon = if d[0] == 0. && d[1] == 0. {
        0.
    } else {
        p[1].atan2(p[0])
    };
    Ok([
        ((lon + PI) / TAU * WIDTH as f64).rem_euclid(WIDTH as f64),
        (PI / 2. - lat) / PI * HEIGHT as f64,
    ])
}
#[cfg(test)]
mod tests {
    use super::*;
    #[allow(dead_code)]
    mod reference {
        include!("../reference/fine-world.rs");
    }
    fn hash(values: impl IntoIterator<Item = u32>) -> u64 {
        values.into_iter().fold(14695981039346656037, |h, v| {
            (h ^ u64::from(v)).wrapping_mul(1099511628211)
        })
    }
    fn exact_direction(xy: [f64; 2]) -> [f64; 3] {
        let lon = xy[0] / WIDTH as f64 * TAU - PI;
        let lat = PI / 2. - xy[1] / HEIGHT as f64 * PI;
        [lat.cos() * lon.cos(), lat.cos() * lon.sin(), lat.sin()]
    }
    fn pole_directions(sign: f64) -> impl Iterator<Item = [f64; 3]> {
        [1., f64::MAX, f64::from_bits(1)]
            .into_iter()
            .flat_map(move |amplitude| {
                [0., -0.]
                    .into_iter()
                    .flat_map(move |x| [0., -0.].into_iter().map(move |y| [x, y, sign * amplitude]))
            })
    }
    #[test]
    fn true_poles_have_one_longitude_for_signed_zero_and_amplitude() {
        for sign in [1., -1.] {
            let expected = coordinates([0., 0., sign]).expect("pole").map(f64::to_bits);
            for direction in pole_directions(sign) {
                assert_eq!(
                    coordinates(direction)
                        .expect("equivalent pole")
                        .map(f64::to_bits),
                    expected,
                    "{direction:?}"
                );
            }
        }
        // A nonzero horizontal component remains outside this exact-pole convention.
        assert_eq!(
            coordinates([-f64::from_bits(1), 0., 1.]).expect("near pole")[0],
            0.
        );
    }
    #[test]
    fn finite_direction_domain_and_immutable_thread_safety() {
        fn send_sync<T: Send + Sync>() {}
        send_sync::<FineTerrain>();
        for d in [[0.; 3], [f64::NAN, 1., 0.], [f64::INFINITY, 0., 0.]] {
            assert_eq!(coordinates(d), Err(TerrainError::InvalidDirection));
        }
        for d in [
            [f64::MAX, 0., 0.],
            [f64::from_bits(1), 0., 0.],
            [0., 0., 1.],
            [0., 0., -1.],
        ] {
            assert!(coordinates(d)
                .expect("finite direction")
                .iter()
                .all(|v| v.is_finite()));
        }
    }
    #[test]
    fn source_vertices_have_gap_free_direction_coverage() {
        let mesh = crate::mesh::build_mesh(
            2048.0,
            1024.0,
            crate::mesh::sphere_spacing(2048.0, 36000),
            &mut crate::random::Mulberry32::new(crate::random::sub_seed(42, "mesh")),
            &|| false,
        )
        .unwrap();
        let cover = Coverage::new(&mesh, &|| false).unwrap();
        for (index, p) in mesh.xyz.chunks_exact(3).enumerate() {
            let p: [f64; 3] = std::array::from_fn(|j| f64::from(p[j]));
            let length = p.iter().map(|v| v * v).sum::<f64>().sqrt();
            let p = p.map(|v| v / length);
            let maximum = p.iter().map(|v| v.abs()).fold(0.0, f64::max);
            assert!(
                cover
                    .locate_direction(coordinates(p).unwrap(), p.map(|v| v / maximum), &mesh.xyz)
                    .is_some(),
                "source node {index}: {p:?}"
            );
        }
    }
    #[test]
    #[ignore = "original default-size world/window fidelity audit; run serialized Release"]
    fn original_fine_windows() {
        let p = crate::TerrainParams {
            seed: 42,
            ..Default::default()
        };
        let terrain = Arc::new(crate::generate_terrain(&p, &|| false).expect("terrain"));
        let (source, lines) = FineSource::new(terrain, &|| false).expect("fine source");
        let source = Arc::new(source);
        let exact = crate::geometry_reference::trig_matches();
        let main_lines = river_geometry::river_geometry(
            &source.terrain.initial_rivers,
            source.terrain.river_threshold,
            WIDTH as f64,
        );
        let main_valleys = Valleys::new(
            &main_lines,
            source.terrain.river_threshold,
            1.,
            [WIDTH as f64, HEIGHT as f64],
        );
        let whole = shoreline::whole(
            &SampleSource {
                base: &source.base,
                cover: &source.cover,
                xyz: &source.terrain.mesh.xyz,
                valleys: &main_valleys,
                scale: 1.,
                zoom: false,
            },
            &source.detail,
            &|| false,
        )
        .expect("whole");
        if exact {
            assert_eq!(
                hash(source.base.elevation.iter().map(|v| v.to_bits())),
                reference::BASE_HASH,
                "base hash"
            );
            assert_eq!(
                hash(whole.iter().map(|r| r.height.to_bits())),
                reference::WHOLE_ELEVATION_HASH,
                "whole height hash"
            );
            assert_eq!(
                hash(whole.iter().map(|r| u32::from(r.water))),
                reference::WHOLE_WATER_HASH,
                "whole water hash"
            );
            assert_eq!(
                hash(
                    crate::initial_sea_ice::nodes(&source.terrain, &|| false)
                        .expect("ice")
                        .iter()
                        .map(|v| v.to_bits())
                ),
                reference::ICE_NODES_HASH
            );
            assert_eq!(source.mouths.len(), reference::MOUTH_COUNT);
            assert_eq!(
                creeks::creeks(&source.terrain, &|| false)
                    .expect("creeks")
                    .len(),
                reference::CREEK_COUNT
            );
        } else {
            eprintln!("host trig differs: skip exact upstream fine fixtures; domain and lake contracts still run");
        }
        let mut controlled = lines.clone();
        for d in &mut controlled {
            d.f.fill(1000.);
        }
        let controlled_mouths = estuary::mouths(
            &source.terrain,
            &controlled,
            &whole,
            &source.base.elevation,
            &|| false,
        )
        .expect("controlled mouths");
        for scale in [
            FineScale::Two,
            FineScale::Four,
            FineScale::Eight,
            FineScale::Sixteen,
        ] {
            let fine = FineTerrain::from_source(Arc::clone(&source), &lines, scale, &|| false)
                .expect("fixed fine");
            let mut scratch = source.detail.workspace();
            for sign in [1., -1.] {
                let expected = fine.sample_surface([0., 0., sign]).expect("pole surface");
                for direction in pole_directions(sign) {
                    assert_eq!(
                        fine.sample_surface(direction)
                            .expect("equivalent pole surface"),
                        expected
                    );
                }
            }
            let mut anchor_error = 0_f64;
            for p in fine.lake_priors() {
                let b = fine
                    .sample_surface(p.direction)
                    .expect("lake node")
                    .bed_elevation_m;
                anchor_error = anchor_error.max((b - p.bed_elevation_m).abs());
                assert_eq!(b as f32, p.bed_elevation_m as f32, "lake node {}", p.site);
            }
            eprintln!(
                "lake anchors {scale:?}: count {}, max f64 error {anchor_error}",
                fine.lake_priors().len()
            );
            let mut different = 0;
            let mut water_diff = 0;
            let mut max_error = 0_f64;
            let mut first = None;
            for &(s, x, y, e, w) in reference::WINDOW {
                if s != scale.pixels_per_unit() {
                    continue;
                }
                let raw = fine.raw([x, y], &mut scratch).expect("raw");
                if raw.height.to_bits() != e {
                    different += 1;
                    max_error = max_error.max((raw.height as f64 - f32::from_bits(e) as f64).abs());
                    first.get_or_insert((x, y, raw.height, f32::from_bits(e)));
                }
                if raw.water != w {
                    water_diff += 1;
                }
            }
            eprintln!("scale {scale:?}: height differences {different}, max {max_error}, water {water_diff}, first {first:?}");
            if exact {
                assert_eq!((different, water_diff), (0, 0));
            }
            if scale == FineScale::Four {
                let mut memberships = 0;
                let mut peak = 0;
                for y in (0..HEIGHT).step_by(crate::raster::BIN) {
                    for x in (0..WIDTH).step_by(crate::raster::BIN) {
                        let count = fine.mouth_index.at([x as f64, y as f64]).len();
                        memberships += count;
                        peak = peak.max(count);
                    }
                }
                eprintln!(
                    "mouths {}: {memberships} bin memberships, maximum {peak} candidates",
                    source.mouths.len()
                );
                let controlled_index = estuary::MouthIndex::new(
                    &controlled_mouths,
                    f64::from(scale.pixels_per_unit()),
                );
                let mut branch_diffs = 0;
                let mut branch_max = 0_f64;
                for &(controlled, x, y, e, w) in reference::ESTUARY_BRANCH {
                    let raw = if controlled {
                        let mut r = source
                            .detail
                            .sample(
                                &SampleSource {
                                    base: &source.base,
                                    cover: &source.cover,
                                    xyz: &source.terrain.mesh.xyz,
                                    valleys: &fine.valleys,
                                    scale: 4.,
                                    zoom: true,
                                },
                                [x, y],
                                &mut scratch,
                            )
                            .expect("pre mouth");
                        let mut unindexed = r;
                        for m in &controlled_mouths {
                            m.sample([x, y], 4., source.terrain.river_threshold, &mut unindexed);
                        }
                        for &id in controlled_index.at([x, y]) {
                            controlled_mouths[id].sample(
                                [x, y],
                                4.,
                                source.terrain.river_threshold,
                                &mut r,
                            );
                        }
                        assert_eq!(
                            (r.height.to_bits(), r.water, r.ice.to_bits()),
                            (
                                unindexed.height.to_bits(),
                                unindexed.water,
                                unindexed.ice.to_bits()
                            ),
                            "indexed mouth at ({x}, {y})"
                        );
                        r
                    } else {
                        fine.raw([x, y], &mut scratch).expect("bridge")
                    };
                    if (raw.height.to_bits(), raw.water) != (e, w) {
                        branch_diffs += 1;
                        branch_max =
                            branch_max.max((raw.height as f64 - f32::from_bits(e) as f64).abs());
                    }
                }
                eprintln!(
                    "bridge/delta branch differences {branch_diffs}, max height error {branch_max}"
                );
                if exact {
                    assert_eq!(branch_diffs, 0);
                }
                let dirs = reference::WINDOW
                    .iter()
                    .step_by(137)
                    .map(|&(_, x, y, _, _)| exact_direction([x, y]))
                    .chain(fine.priors.iter().map(|p| p.direction))
                    .chain([[0., 0., 1.], [0., 0., -1.], [-1., 0., 0.], [-1., -0., 0.]])
                    .collect::<Vec<_>>();
                let expected = fine
                    .sample_surface_batch(&dirs, &|| false)
                    .expect("forward");
                let located = fine
                    .sample_located_surface_batch(&dirs, &|| false)
                    .expect("located batch");
                for ((&dir, bed), sample) in dirs.iter().zip(&expected).zip(located) {
                    assert_eq!(
                        sample.bed_elevation_m.to_bits(),
                        bed.bed_elevation_m.to_bits()
                    );
                    let (nodes, weights) = fine.source_triangle(dir).expect("source chart");
                    assert_eq!(fine.source.cover.triangles[sample.source_face].nodes, nodes);
                    assert_eq!(sample.weights, weights);
                }
                let reverse = fine
                    .sample_surface_batch(&dirs.iter().copied().rev().collect::<Vec<_>>(), &|| {
                        false
                    })
                    .expect("reverse");
                assert_eq!(expected, reverse.into_iter().rev().collect::<Vec<_>>());
                let mut sampler = fine.surface_sampler();
                for (&direction, sample) in dirs.iter().zip(&expected).rev() {
                    assert_eq!(
                        sampler
                            .bed_elevation_m(direction)
                            .expect("reused sampler")
                            .to_bits(),
                        sample.bed_elevation_m.to_bits(),
                    );
                }
                let chunks = dirs
                    .chunks(7)
                    .flat_map(|c| fine.sample_surface_batch(c, &|| false).expect("tile"))
                    .collect::<Vec<_>>();
                assert_eq!(expected, chunks);
                let calls = std::cell::Cell::new(0);
                let cancel = || {
                    calls.set(calls.get() + 1);
                    calls.get() == 4
                };
                assert_eq!(
                    fine.sample_surface_batch(&dirs, &cancel),
                    Err(TerrainError::Cancelled)
                );
                assert_eq!(calls.get(), 4);
                use std::sync::atomic::{AtomicUsize, Ordering};
                let calls = AtomicUsize::new(0);
                let cancel = || calls.fetch_add(1, Ordering::Relaxed) + 1 >= 10;
                assert!(matches!(
                    FineTerrain::new(Arc::clone(&source.terrain), scale, &cancel),
                    Err(TerrainError::Cancelled)
                ));
                assert!(calls.load(Ordering::Relaxed) >= 10);
                assert!(matches!(
                    fine.sample_surface([f64::NAN, 0., 0.]),
                    Err(TerrainError::InvalidDirection)
                ));
                let prior = fine.priors[0];
                let mut outer_edges = 0;
                let mut edge_error = 0_f64;
                for tri in &source.cover.triangles {
                    if !tri.nodes.contains(&prior.site) {
                        continue;
                    }
                    let edge = tri
                        .nodes
                        .iter()
                        .copied()
                        .filter(|&i| i != prior.site)
                        .collect::<Vec<_>>();
                    if edge.iter().any(|&i| fine.residual[i] != 0.) {
                        continue;
                    }
                    let direction = std::array::from_fn(|j| {
                        source.terrain.mesh.xyz[3 * edge[0] + j] as f64
                            + source.terrain.mesh.xyz[3 * edge[1] + j] as f64
                    });
                    let bed = fine
                        .sample_surface(direction)
                        .expect("outer shared edge")
                        .bed_elevation_m;
                    let raw = fine
                        .raw(
                            coordinates(direction).expect("edge direction"),
                            &mut scratch,
                        )
                        .expect("raw edge");
                    edge_error = edge_error.max((bed - raw.height as f64).abs());
                    assert_eq!(bed as f32, raw.height);
                    outer_edges += 1;
                }
                assert!(outer_edges > 0);
                eprintln!(
                    "lake patch outer shared edges {outer_edges}, maximum residual {edge_error}"
                );
                for &direction in &dirs {
                    let xy = coordinates(direction).expect("direction");
                    let max = direction.iter().map(|v| v.abs()).fold(0_f64, f64::max);
                    let (t, _) = source
                        .cover
                        .locate(xy, direction.map(|v| v / max))
                        .expect("triangle");
                    if source.cover.triangles[t]
                        .nodes
                        .iter()
                        .all(|&i| fine.residual[i] == 0.)
                    {
                        assert_eq!(
                            fine.sample_surface(direction).expect("bed").bed_elevation_m,
                            fine.raw(xy, &mut scratch).expect("raw").height as f64
                        );
                    }
                }
                let center = coordinates(prior.direction).expect("lake location");
                let mut lake_disagreement = 0;
                let mut raw_lake_high = 0;
                for &(s, x, y, _, _) in reference::WINDOW {
                    if s != 4 || (x - center[0]).abs() > 16. || (y - center[1]).abs() > 16. {
                        continue;
                    }
                    let raw = fine.raw([x, y], &mut scratch).expect("lake raw");
                    let bed = fine
                        .sample_surface(exact_direction([x, y]))
                        .expect("lake bed")
                        .bed_elevation_m;
                    if (raw.water == 2) != (bed < prior.surface_elevation_m) {
                        lake_disagreement += 1;
                    }
                    if raw.water == 2 && bed >= prior.surface_elevation_m {
                        raw_lake_high += 1;
                    }
                }
                eprintln!("lake local prior sublevel/noisy-mask disagreements {lake_disagreement}, noisy lake still above prior {raw_lake_high}; connectivity awaits Task5");
            }
            let mut support_samples = 0;
            let mut ocean_intersections = 0;
            let mut whole_intersections = 0;
            let mut sign_changes = [0_usize; 2];
            let mut affected_bounds = [
                f64::INFINITY,
                f64::INFINITY,
                f64::NEG_INFINITY,
                f64::NEG_INFINITY,
            ];
            let mut affected_sites = std::collections::BTreeMap::<usize, usize>::new();
            let mut changed_raw = [f64::INFINITY, f64::NEG_INFINITY];
            let mut changed_bed = [f64::INFINITY, f64::NEG_INFINITY];
            let mut max_delta = 0_f64;
            for [x0, y0] in source.cover.support_tiles(&fine.residual) {
                let s = usize::from(scale.pixels_per_unit());
                for y in y0 * s..(y0 + crate::raster::BIN) * s {
                    for x in x0 * s..(x0 + crate::raster::BIN) * s {
                        let direction = exact_direction([
                            (x as f64 + 0.5) / s as f64,
                            (y as f64 + 0.5) / s as f64,
                        ]);
                        let xy = coordinates(direction).expect("canonical direction");
                        let max = direction.iter().map(|v| v.abs()).fold(0_f64, f64::max);
                        let (t, _) = source
                            .cover
                            .locate(xy, direction.map(|v| v / max))
                            .expect("support cover");
                        if !source.cover.triangles[t]
                            .nodes
                            .iter()
                            .any(|&i| fine.residual[i] != 0.)
                        {
                            continue;
                        }
                        support_samples += 1;
                        let raw = fine.raw(xy, &mut scratch).expect("lake star");
                        if raw.water == 1 {
                            ocean_intersections += 1;
                        }
                        if whole[y / s * WIDTH + x / s].water == 1 {
                            whole_intersections += 1;
                        }
                        let bed = fine
                            .restored_sample_cached(
                                xy,
                                direction,
                                raw.height,
                                &mut scratch.last_tri,
                            )
                            .expect("canonical bed")
                            .bed_elevation_m;
                        max_delta = max_delta.max((bed - raw.height as f64).abs());
                        if (bed < 0.) != (raw.height < 0.) {
                            sign_changes[usize::from(raw.height < 0.)] += 1;
                            affected_bounds[0] = affected_bounds[0].min(xy[0]);
                            affected_bounds[1] = affected_bounds[1].min(xy[1]);
                            affected_bounds[2] = affected_bounds[2].max(xy[0]);
                            affected_bounds[3] = affected_bounds[3].max(xy[1]);
                            for &i in &source.cover.triangles[t].nodes {
                                if fine.residual[i] != 0. {
                                    *affected_sites.entry(i).or_default() += 1;
                                }
                            }
                            changed_raw[0] = changed_raw[0].min(raw.height as f64);
                            changed_raw[1] = changed_raw[1].max(raw.height as f64);
                            changed_bed[0] = changed_bed[0].min(bed);
                            changed_bed[1] = changed_bed[1].max(bed);
                        }
                    }
                }
            }
            eprintln!("lake star {scale:?}: {support_samples} canonical pixels, raw ocean {ocean_intersections}, whole ocean {whole_intersections}");
            eprintln!("A3b {scale:?}: land-to-negative {}, negative-to-land {}, xy bounds {affected_bounds:?}, sites {affected_sites:?}, changed raw {changed_raw:?}, changed bed {changed_bed:?}, max star delta {max_delta}",sign_changes[0],sign_changes[1]);
        }
    }

    #[test]
    fn fine_coverage_resolves_rounded_raster_directions_on_boundary_seeds() {
        // Seeds 2226896486 and 7 have source vertices where f32-rounded raster::frame
        // directions fall on shared triangle boundaries and fail raw dot-product tests.
        // Detail::sample must fall back to Shewchuk's exact orient3d via locate_direction.
        let mut raw_dot_misses = 0usize;
        for seed in [2226896486_u32, 7] {
            let mesh = crate::mesh::build_mesh(
                WIDTH as f64,
                HEIGHT as f64,
                crate::mesh::sphere_spacing(WIDTH as f64, 36000),
                &mut crate::random::Mulberry32::new(crate::random::sub_seed(seed, "mesh")),
                &|| false,
            )
            .expect("mesh");
            let cover = Coverage::new(&mesh, &|| false).expect("coverage");
            for i in 0..mesh.n {
                let direction = std::array::from_fn(|j| f64::from(mesh.xyz[3 * i + j]));
                let xy = coordinates(direction).expect("coordinates");
                let clamped = [xy[0], xy[1].clamp(0.5 / 4.0, HEIGHT as f64 - 0.5 / 4.0)];
                let q = crate::raster::direction(crate::raster::frame(clamped));
                if cover.locate(xy, q).is_none() {
                    raw_dot_misses += 1;
                }
                assert!(
                    cover.locate_direction(xy, q, &mesh.xyz).is_some(),
                    "seed {seed} node {i} must resolve via exact orient3d fallback"
                );
            }
        }
        assert!(
            raw_dot_misses > 0,
            "regression seeds must exercise the raw dot-product boundary gap"
        );
    }

    #[test]
    fn fine_terrain_samples_all_source_vertices_on_boundary_seed() {
        let params = crate::TerrainParams {
            seed: 2226896486,
            ..Default::default()
        };
        let terrain = Arc::new(crate::generate_terrain(&params, &|| false).expect("terrain"));
        let fine = FineTerrain::new(Arc::clone(&terrain), FineScale::Four, &|| false)
            .expect("fine terrain");
        let centres: Vec<[f64; 3]> = (0..terrain.mesh.n)
            .map(|i| std::array::from_fn(|j| f64::from(terrain.mesh.xyz[3 * i + j])))
            .collect();
        let samples = fine
            .sample_located_surface_batch(&centres, &|| false)
            .expect("all source vertices must sample without fine coverage failure");
        assert_eq!(samples.len(), terrain.mesh.n);
        assert!(samples.iter().all(|s| s.bed_elevation_m.is_finite()));
    }

    #[test]
    fn estuary_mouths_stay_in_bounds_when_coast_hits_polyline_end() {
        // Seed 1106346057 at 12,000 cells previously panicked in estuary::mouths
        // because `k0` advanced to `xs.len() - 1` before indexing `along[k0 + 1]`.
        let mut params = crate::TerrainParams {
            seed: 1106346057,
            ..Default::default()
        };
        params.shape.cells = 12_000;
        let terrain = Arc::new(crate::generate_terrain(&params, &|| false).expect("terrain"));
        let fine = FineTerrain::new(Arc::clone(&terrain), FineScale::Four, &|| false)
            .expect("fine terrain");
        assert!(fine
            .sample_surface([1.0, 0.0, 0.0])
            .expect("sample")
            .bed_elevation_m
            .is_finite());
    }

    #[test]
    fn surface_sampler_located_surface_matches_cold_query_bit_for_bit() {
        let mut params = crate::TerrainParams {
            seed: 42,
            ..Default::default()
        };
        params.shape.cells = 12_000;
        let terrain = Arc::new(crate::generate_terrain(&params, &|| false).expect("terrain"));
        let fine = FineTerrain::new(Arc::clone(&terrain), FineScale::Four, &|| false)
            .expect("fine terrain");
        let mut sampler = fine.surface_sampler();
        let mut probe_dirs: Vec<[f64; 3]> = vec![
            [0.0, 0.0, 1.0],
            [0.0, 0.0, -1.0],
            [-1.0, 0.0, 0.0],
            [1.0, 0.0, 0.0],
        ];
        // Include lake sites (residual-active), face centroids, and boundary vertices.
        for prior in fine.lake_priors() {
            probe_dirs.push(prior.direction);
        }
        for tri in terrain.site_triangles().chunks_exact(3).step_by(29) {
            let mut sum = [0.0; 3];
            for &s in tri {
                for axis in 0..3 {
                    sum[axis] += f64::from(terrain.mesh.xyz[3 * s + axis]);
                }
            }
            probe_dirs.push(sum);
        }
        for dir in probe_dirs {
            let warm = sampler.located_surface(dir).expect("warm located");
            let cold = fine.sample_located_surface(dir).expect("cold located");
            assert_eq!(
                warm.bed_elevation_m.to_bits(),
                cold.bed_elevation_m.to_bits()
            );
            assert_eq!(warm.source_face, cold.source_face);
            for k in 0..3 {
                assert_eq!(warm.weights[k].to_bits(), cold.weights[k].to_bits());
            }
            let bed_only = sampler.bed_elevation_m(dir).expect("warm bed");
            assert_eq!(bed_only.to_bits(), cold.bed_elevation_m.to_bits());
            let (submerged, maybe_bed) = sampler
                .probe_submerged_with_bed(dir)
                .expect("warm probe submerged");
            assert_eq!(submerged, cold.bed_elevation_m < 0.0);
            if let Some(bed) = maybe_bed {
                assert_eq!(bed.to_bits(), cold.bed_elevation_m.to_bits());
            }
            assert_eq!(
                sampler.is_submerged(dir).expect("warm submerged"),
                cold.bed_elevation_m < 0.0
            );
        }
    }
}
