//! Marine reachability on the source sphere. Compartments share passages,
//! including all subsegments of a coarse/fine edge. Only the exact fixed bed
//! sets water depth; a compartment boundary cannot stop a resolved submerged passage.
mod basins;
mod ports;
mod refinement;
mod support;

use std::collections::VecDeque;

use civ_atlas_terrain::{FineSurfaceSampler, FineTerrain};
#[cfg(any(not(target_arch = "wasm32"), target_feature = "atomics"))]
use rayon::prelude::*;
use rustc_hash::FxHashMap;

use self::support::{Mesh, Passage, Support};
use super::{check_cancelled, AtlasGenerationError};
use crate::engine::BuildCancellation;
use crate::world::natural::atlas_terrain::{coast::CoastMap, AtlasCoastProfile, AtlasSiteBody};
use crate::world::spatial::UnitVector3;

/// Reconstruct the ocean footprints before any inventory or climate forcing is built.
pub(super) fn build(
    fine: &FineTerrain,
    sites: &[Option<AtlasSiteBody>],
    profile: AtlasCoastProfile,
    cancel: &BuildCancellation,
) -> Result<CoastMap, AtlasGenerationError> {
    Ok(build_with_mesh(fine, sites, profile, cancel)?.0)
}

fn build_with_mesh(
    fine: &FineTerrain,
    sites: &[Option<AtlasSiteBody>],
    profile: AtlasCoastProfile,
    cancel: &BuildCancellation,
) -> Result<(CoastMap, Mesh), AtlasGenerationError> {
    let timer = crate::engine::StageTimer::now();
    let terrain = fine.coarse_terrain();
    let mut mesh = Mesh::new(terrain)?;
    let mut bed = vertex_beds(fine, &mesh.directions, cancel)?;
    let region = potentially_marine(fine, &mesh, sites, &bed, cancel)?;
    let footprint_ms = timer.elapsed().as_millis();
    let is_source = |i: usize| sites[i] == Some(AtlasSiteBody::Ocean);
    let coastal: Vec<_> = (0..sites.len())
        .map(|i| {
            super::geometry::site_neighbors(terrain, i)
                .iter()
                .any(|&j| is_source(i) != is_source(j) || (bed[i] < 0.0) != (bed[j] < 0.0))
        })
        .collect();
    let mut assessed = Vec::with_capacity(region.len());
    let mut pending = Vec::new();
    for (face, ids) in terrain.site_triangles().chunks_exact(3).enumerate() {
        let needed =
            region[face] && (ids.iter().any(|&i| coastal[i]) || ids.iter().all(|&i| !is_source(i)));
        assessed.push(needed);
        if needed {
            pending.push(face as u32);
        }
    }
    refinement::adapt(fine, &mut mesh, &mut bed, pending, profile, cancel)?;
    log::debug!(
        "Atlas coastal footprint_ms={footprint_ms} local_refinement_ms={}",
        timer.elapsed().as_millis() - footprint_ms
    );
    let leaf_step =
        fine.canonical_angular_step_radians() * f64::from(profile.min_leaf_native_multiple.max(1));
    let cos_leaf_sq = leaf_step.cos().powi(2);
    let mut readings = PassageReadings::default();
    loop {
        let pass_timer = crate::engine::StageTimer::now();
        let (map, support) = mesh.assemble(cancel)?;
        let assemble_ms = pass_timer.elapsed().as_millis();
        let field = WorkingBed {
            mesh: &mesh,
            support: &support,
            bed: &bed,
        };
        let (finished, mut split) =
            resolve((fine, sites), &field, map, profile, &mut readings, cancel)?;
        log::debug!(
            "Atlas coastal pass assemble_ms={assemble_ms} resolve_ms={}",
            pass_timer.elapsed().as_millis() - assemble_ms
        );
        let mut inland = Vec::new();
        for (cell, &node) in support.leaf_nodes.iter().enumerate() {
            let face = mesh.source_face(node);
            if node as usize != face || assessed[face] || !finished.cell_is_marine(cell) {
                continue;
            }
            assessed[face] = true;
            if terrain.site_triangles()[3 * face..3 * face + 3]
                .iter()
                .all(|&i| !is_source(i))
            {
                inland.push(node);
            }
        }
        drop(support);
        if split.is_empty() && inland.is_empty() {
            log::debug!(
                "Atlas coastal connectivity total_ms={}",
                timer.elapsed().as_millis()
            );
            return Ok((finished, mesh));
        }
        log::debug!(
            "Atlas local coast refinement: {} multi-port leaves, {} newly reached source faces",
            split.len(),
            inland.len()
        );
        // Split just the affected leaves. Already sampled vertices and all other patches survive.
        // A previously measured disconnection merits explicit support at the tier's leaf spacing.
        while let Some(node) = split.pop() {
            check_cancelled(cancel)?;
            if leaf_diameter_exceeds(&mesh, node, cos_leaf_sq) {
                split.extend(mesh.split(node)?);
            }
        }
        bed.extend(vertex_beds(fine, &mesh.directions[bed.len()..], cancel)?);
        if !inland.is_empty() {
            refinement::adapt(fine, &mut mesh, &mut bed, inland, profile, cancel)?;
        }
    }
}

/// Returns whether the maximum central angle between any two corners of `node` strictly
/// exceeds `theta` (given `cos_theta_sq = cos(theta)^2` for `0 <= theta < pi / 2`),
/// avoiding `sqrt` and inverse trigonometric calls on raw unnormalized directions.
#[inline]
fn leaf_diameter_exceeds(mesh: &Mesh, node: u32, cos_theta_sq: f64) -> bool {
    let [a, b, c] = mesh
        .node_vertices(node)
        .map(|id| mesh.directions[id as usize]);
    let na = a[0] * a[0] + a[1] * a[1] + a[2] * a[2];
    let nb = b[0] * b[0] + b[1] * b[1] + b[2] * b[2];
    let nc = c[0] * c[0] + c[1] * c[1] + c[2] * c[2];
    let exceeds = |u: [f64; 3], v: [f64; 3], nu: f64, nv: f64| {
        let dot = u[0] * v[0] + u[1] * v[1] + u[2] * v[2];
        dot <= 0.0 || dot * dot < cos_theta_sq * nu * nv
    };
    exceeds(a, b, na, nb) || exceeds(b, c, nb, nc) || exceeds(c, a, nc, na)
}

/// The coarse flood only selects where to refine. A real water path may traverse
/// more than one originally inland source face.
fn potentially_marine(
    fine: &FineTerrain,
    mesh: &Mesh,
    sites: &[Option<AtlasSiteBody>],
    beds: &[f64],
    cancel: &BuildCancellation,
) -> Result<Vec<bool>, AtlasGenerationError> {
    let (map, support) = mesh.assemble(cancel)?;
    let adjacency = Adjacency::new(&support.passages, map.cell_count(), cancel)?;
    let mut band = Inundation::new(map.cell_count());
    for (f, ids) in fine
        .coarse_terrain()
        .site_triangles()
        .chunks_exact(3)
        .enumerate()
    {
        if ids
            .iter()
            .any(|&i| sites[i] == Some(AtlasSiteBody::Ocean) && beds[i] < 0.0)
        {
            band.admit(f);
        }
    }
    // This preliminary footprint is allowed to overestimate. The verified final flood
    // can still promote any additional inland face that actually admits water.
    let step = fine.canonical_angular_step_radians();
    band.flood(
        &adjacency,
        (fine, beds),
        None,
        cancel,
        &|sampler, _, passage| {
            let ends = passage
                .vertices
                .map(|vertex| mesh.directions[vertex as usize]);
            BedArc::new(ends).has_water(sampler, step, cancel)
        },
    )?;
    Ok(band.reached)
}

struct WorkingBed<'a> {
    mesh: &'a Mesh,
    support: &'a Support<'a>,
    bed: &'a [f64],
}

/// Vertex IDs remain stable across local splits. Only identical arcs from this
/// fixed world can reuse a terrain survey; native and fine divide checks stay distinct.
#[derive(Default)]
struct PassageReadings {
    native: FxHashMap<u64, bool>,
    divides: FxHashMap<u64, Vec<[f64; 3]>>,
    native_windows: FxHashMap<u64, Vec<[f64; 3]>>,
    inland_floors: Vec<Option<bool>>,
    /// Leaf nodes already proven internally connected for a given `(openings, wet_vertices)` hash.
    verified_ports: FxHashMap<u32, u64>,
}

impl PassageReadings {
    fn inherited(&self, mesh: &Mesh) -> FxHashMap<u64, Vec<[f64; 3]>> {
        let mut result = FxHashMap::<u64, Vec<[f64; 3]>>::default();
        for (&edge_u64, points) in self.native_windows.iter().chain(&self.divides) {
            if points.is_empty() {
                continue;
            }
            let edge = [(edge_u64 >> 32) as u32, edge_u64 as u32];
            for &point in points {
                result
                    .entry(support::edge_key_u64(mesh.segment_at(edge, point)))
                    .or_default()
                    .push(point);
            }
        }
        for points in result.values_mut() {
            if points.len() > 1 {
                points.sort_unstable_by_key(|p| p.map(f64::to_bits));
                points.dedup();
            }
        }
        result
    }
}

const EDGE_UNKNOWN: u8 = 0;
const EDGE_WET: u8 = 1;
const EDGE_DRY: u8 = 2;

fn resolve(
    (fine, sites): (&FineTerrain, &[Option<AtlasSiteBody>]),
    field: &WorkingBed<'_>,
    mut map: CoastMap,
    profile: AtlasCoastProfile,
    readings: &mut PassageReadings,
    cancel: &BuildCancellation,
) -> Result<(CoastMap, Vec<u32>), AtlasGenerationError> {
    let timer = crate::engine::StageTimer::now();
    let native_step = fine.canonical_angular_step_radians();
    let support = field.support;
    let bed = field.bed;
    let seeded =
        |v: usize| v < sites.len() && sites[v] == Some(AtlasSiteBody::Ocean) && bed[v] < 0.0;
    let mut ocean = Inundation::new(map.cell_count());
    let mut floor = vec![false; map.cell_count()];
    let inherited = readings.inherited(field.mesh);
    let mut openings = FxHashMap::<usize, Vec<[f64; 3]>>::default();
    let mut clearance = vec![None; support.passages.len()];
    let mut edge_known = vec![EDGE_UNKNOWN; support.passages.len()];
    let has_readings =
        !inherited.is_empty() || !readings.divides.is_empty() || !readings.native.is_empty();
    if has_readings {
        let classify = |passage: &Passage| {
            let key = support::edge_key_u64(passage.vertices);
            let known_wet = inherited.contains_key(&key);
            let mut cl = None;
            let mut ek = if known_wet { EDGE_WET } else { EDGE_UNKNOWN };
            if let Some(points) = readings.divides.get(&key) {
                let wet = !points.is_empty();
                cl = Some(wet);
                ek = if wet { EDGE_WET } else { EDGE_DRY };
            } else if ek == EDGE_UNKNOWN {
                if let Some(&false) = readings.native.get(&key) {
                    ek = EDGE_DRY;
                }
            }
            (cl, ek, known_wet)
        };
        #[cfg(any(not(target_arch = "wasm32"), target_feature = "atomics"))]
        let classified: Vec<(Option<bool>, u8, bool)> =
            support.passages.par_iter().map(classify).collect();
        #[cfg(all(target_arch = "wasm32", not(target_feature = "atomics")))]
        let classified: Vec<(Option<bool>, u8, bool)> =
            support.passages.iter().map(classify).collect();
        for (i, (passage, (cl, ek, known_wet))) in
            support.passages.iter().zip(classified).enumerate()
        {
            if i % 4096 == 0 {
                check_cancelled(cancel)?;
            }
            if passage.vertices.iter().any(|&v| seeded(v as usize)) {
                for &cell in &passage.cells {
                    ocean.admit(cell as usize);
                }
            }
            clearance[i] = cl;
            edge_known[i] = ek;
            if known_wet {
                let key = support::edge_key_u64(passage.vertices);
                openings.insert(i, inherited[&key].clone());
            }
            if known_wet || passage.vertices.iter().any(|&v| bed[v as usize] < 0.0) {
                for &cell in &passage.cells {
                    floor[cell as usize] = true;
                }
            }
        }
    } else {
        for (i, passage) in support.passages.iter().enumerate() {
            if i % 4096 == 0 {
                check_cancelled(cancel)?;
            }
            if passage.vertices.iter().any(|&v| seeded(v as usize)) {
                for &cell in &passage.cells {
                    ocean.admit(cell as usize);
                }
            }
            if passage.vertices.iter().any(|&v| bed[v as usize] < 0.0) {
                for &cell in &passage.cells {
                    floor[cell as usize] = true;
                }
            }
        }
    }
    let adjacency = Adjacency::new(&support.passages, map.cell_count(), cancel)?;
    let inspect = |sampler: &mut FineSurfaceSampler<'_>, edge: &Passage| {
        let key = support::edge_key_u64(edge.vertices);
        if inherited.contains_key(&key) {
            return Ok(true);
        }
        if let Some(&wet) = readings.native.get(&key) {
            return Ok(wet);
        }
        let ends =
            support::edge_key(edge.vertices).map(|vertex| support.directions[vertex as usize]);
        BedArc::new(ends).has_water(sampler, native_step, cancel)
    };
    let mut tested = ocean.flood(
        &adjacency,
        (fine, bed),
        Some(&edge_known),
        cancel,
        &|sampler, _, edge| inspect(sampler, edge),
    )?;
    ocean.newly_reached.clear();
    mark_inland_floors(
        (fine, field),
        &ocean.reached,
        &mut floor,
        &mut readings.inland_floors,
        cancel,
    )?;
    let flood_ms = timer.elapsed().as_millis();
    let mut closed: Vec<bool> = floor
        .iter()
        .zip(&ocean.reached)
        .map(|(&has_floor, &sea)| has_floor && !sea)
        .collect();
    let forest =
        basins::MarkerForest::new(&support.passages, bed, &ocean.reached, &closed, cancel)?;
    let mut tracker = forest.tracker(&ocean.reached);
    let forest_ms = timer.elapsed().as_millis() - flood_ms;
    let mut checked = 0;
    let mut wet_divides = Vec::new();
    let mut iterations = 0;
    let mut changed_cells = Vec::new();
    loop {
        check_cancelled(cancel)?;
        iterations += 1;
        let boundary: Vec<usize> = if iterations == 1 {
            let owners = tracker.owners();
            #[cfg(any(not(target_arch = "wasm32"), target_feature = "atomics"))]
            let b: Vec<usize> = support
                .passages
                .par_iter()
                .enumerate()
                .filter_map(|(i, p)| {
                    if clearance[i].is_some() {
                        return None;
                    }
                    let [a, b] = p.cells.map(|v| v as usize);
                    (owners[a] != owners[b]).then_some(i)
                })
                .collect();
            #[cfg(all(target_arch = "wasm32", not(target_feature = "atomics")))]
            let b: Vec<usize> = support
                .passages
                .iter()
                .enumerate()
                .filter_map(|(i, p)| {
                    if clearance[i].is_some() {
                        return None;
                    }
                    let [a, b] = p.cells.map(|v| v as usize);
                    (owners[a] != owners[b]).then_some(i)
                })
                .collect();
            b
        } else {
            let (owners, flipped) =
                tracker.update(&forest, &ocean.reached, &closed, &changed_cells, cancel)?;
            let mut b = Vec::new();
            for &cell in flipped {
                for &edge_id in
                    &adjacency.edges[adjacency.offsets[cell]..adjacency.offsets[cell + 1]]
                {
                    let i = edge_id as usize;
                    if clearance[i].is_some() {
                        continue;
                    }
                    let [a, c] = support.passages[i].cells.map(|v| v as usize);
                    if owners[a] != owners[c] {
                        b.push(i);
                    }
                }
            }
            b.sort_unstable();
            b.dedup();
            b
        };
        changed_cells.clear();
        checked += boundary.len();
        let inspect_divide = |sampler: &mut FineSurfaceSampler<'_>, &index: &usize| {
            let key = support::edge_key_u64(support.passages[index].vertices);
            if let Some(points) = readings.divides.get(&key) {
                return Ok(points.clone());
            }
            let vertices = support::edge_key(support.passages[index].vertices).map(|v| v as usize);
            let arc = BedArc::new(vertices.map(|v| support.directions[v]));
            arc.divide_openings(
                sampler,
                vertices.map(|v| bed[v]),
                native_step,
                profile.clearance_subdivisions,
                cancel,
            )
        };
        #[cfg(any(not(target_arch = "wasm32"), target_feature = "atomics"))]
        let wet: Result<Vec<_>, _> = boundary
            .par_iter()
            .map_init(|| fine.surface_sampler(), inspect_divide)
            .collect();
        #[cfg(all(target_arch = "wasm32", not(target_feature = "atomics")))]
        let wet: Result<Vec<_>, _> = {
            let mut sampler = fine.surface_sampler();
            boundary
                .iter()
                .map(|index| inspect_divide(&mut sampler, index))
                .collect()
        };
        let mut new_floor = false;
        for (i, points) in boundary.into_iter().zip(wet?) {
            readings
                .divides
                .entry(support::edge_key_u64(support.passages[i].vertices))
                .or_insert_with(|| points.clone());
            let has_water = !points.is_empty();
            clearance[i] = Some(has_water);
            edge_known[i] = if has_water { EDGE_WET } else { EDGE_DRY };
            if has_water {
                let [a, b] = support.passages[i].cells.map(|v| v as usize);
                if !floor[a] {
                    floor[a] = true;
                    if !ocean.reached[a] {
                        closed[a] = true;
                        changed_cells.push(a);
                    }
                }
                if !floor[b] {
                    floor[b] = true;
                    if !ocean.reached[b] {
                        closed[b] = true;
                        changed_cells.push(b);
                    }
                }
                new_floor = true;
                if ocean.reached[a] {
                    ocean.admit(b);
                }
                if ocean.reached[b] {
                    ocean.admit(a);
                }
                wet_divides.push((i, points));
            }
        }
        if !new_floor {
            let owners = tracker.into_owners();
            for &i in openings.keys().chain(wet_divides.iter().map(|(i, _)| i)) {
                let [a, b] = support.passages[i].cells.map(|c| c as usize);
                if owners[a] != owners[b] {
                    return Err(AtlasGenerationError::Geometry(format!(
                        "submerged coast passage {i} still separates source faces {} and {}",
                        field.mesh.source_face(support.leaf_nodes[a]),
                        field.mesh.source_face(support.leaf_nodes[b])
                    )));
                }
            }
            for (i, reached) in owners.into_iter().enumerate() {
                if reached {
                    map.set_marine(i);
                }
            }
            break;
        }
        if !ocean.frontier.is_empty() {
            tested += ocean.flood(
                &adjacency,
                (fine, bed),
                Some(&edge_known),
                cancel,
                &|sampler, i, edge| match clearance[i] {
                    Some(wet) => Ok(wet),
                    None => inspect(sampler, edge),
                },
            )?;
        }
        for cell in ocean.newly_reached.drain(..) {
            closed[cell] = false;
            changed_cells.push(cell);
        }
    }
    log::debug!("Atlas coast sites={} support_vertices={} compartments={} passages={} flooded_edges={} divide_edges={} added_wet_passages={} divide_rounds={} elapsed_ms={}",
        sites.len(), bed.len(), map.cell_count(), support.passages.len(), tested,checked,wet_divides.len(),iterations,timer.elapsed().as_millis());
    log::debug!("Atlas coast initial_flood_and_markers_ms={flood_ms} forest_ms={forest_ms} divide_clearance_ms={}",
        timer.elapsed().as_millis()-flood_ms-forest_ms);
    let surveyed = MarineSurvey {
        adj: &adjacency,
        field,
    };
    let survey_timer = crate::engine::StageTimer::now();
    for (i, points) in wet_divides {
        openings.entry(i).or_default().extend(points);
    }
    let mut uncached_windows: Vec<(usize, u64, [u32; 2])> = Vec::new();
    for &(i, wet) in &ocean.tested {
        let key_pair = support::edge_key(support.passages[i].vertices);
        let key = support::edge_key_u64(key_pair);
        if inherited.contains_key(&key) || clearance[i].is_some() {
            continue;
        }
        readings.native.insert(key, wet);
        if !wet {
            continue;
        }
        if let std::collections::hash_map::Entry::Vacant(entry) = openings.entry(i) {
            if let Some(points) = readings.native_windows.get(&key) {
                entry.insert(points.clone());
            } else {
                uncached_windows.push((i, key, key_pair));
            }
        }
    }
    if !uncached_windows.is_empty() {
        let sample_window =
            |sampler: &mut FineSurfaceSampler<'_>, &(i, key, key_pair): &(usize, u64, [u32; 2])| {
                let vertices = key_pair.map(|v| v as usize);
                let arc = BedArc::new(vertices.map(|v| support.directions[v]));
                let n = arc.intervals(native_step);
                let mut stations = Vec::with_capacity(n + 1);
                stations.push((0, bed[vertices[0]]));
                if !arc.is_degenerate() {
                    for s in 1..n {
                        check_cancelled(cancel)?;
                        let h = sampler.bed_elevation_m(arc.direction(s as f64 / n as f64))?;
                        stations.push((s, h));
                    }
                }
                stations.push((n, bed[vertices[1]]));
                Ok::<_, AtlasGenerationError>((i, key, arc.wet_runs(stations, n)))
            };
        #[cfg(any(not(target_arch = "wasm32"), target_feature = "atomics"))]
        let computed: Result<Vec<_>, _> = uncached_windows
            .par_iter()
            .map_init(|| fine.surface_sampler(), sample_window)
            .collect();
        #[cfg(all(target_arch = "wasm32", not(target_feature = "atomics")))]
        let computed: Result<Vec<_>, _> = {
            let mut sampler = fine.surface_sampler();
            uncached_windows
                .iter()
                .map(|item| sample_window(&mut sampler, item))
                .collect()
        };
        for (i, key, points) in computed? {
            readings.native_windows.insert(key, points.clone());
            openings.entry(i).or_insert(points);
        }
    }
    let windows_ms = survey_timer.elapsed().as_millis();
    let split = surveyed.disconnected_faces(
        fine,
        &map,
        &openings,
        profile,
        &mut readings.verified_ports,
        cancel,
    )?;
    log::debug!(
        "Atlas coast survey windows_ms={windows_ms} ports_ms={}",
        survey_timer.elapsed().as_millis() - windows_ms
    );
    Ok((map, split))
}

/// Late-discovered openings between dry vertices must not turn two distinct
/// submerged lobes within a coarse compartment into a single through-route.
struct MarineSurvey<'a> {
    adj: &'a Adjacency<'a>,
    field: &'a WorkingBed<'a>,
}
impl MarineSurvey<'_> {
    fn disconnected_faces(
        &self,
        fine: &FineTerrain,
        map: &CoastMap,
        openings: &FxHashMap<usize, Vec<[f64; 3]>>,
        profile: AtlasCoastProfile,
        verified_ports: &mut FxHashMap<u32, u64>,
        cancel: &BuildCancellation,
    ) -> Result<Vec<u32>, AtlasGenerationError> {
        let mut cells = FxHashMap::<usize, Vec<[f64; 3]>>::default();
        for (&i, points) in openings {
            for cell in self.field.support.passages[i].cells.map(|v| v as usize) {
                if map.cell_is_marine(cell) {
                    cells.entry(cell).or_default().extend_from_slice(points);
                }
            }
        }
        let native_step = fine.canonical_angular_step_radians();
        let leaf_step = native_step * f64::from(profile.min_leaf_native_multiple.max(1));
        let cos_leaf_sq = leaf_step.cos().powi(2);
        let probe_spacing = (leaf_step / 2.0).max(native_step);
        let verified_ref: &FxHashMap<u32, u64> = verified_ports;
        let check_cell = |sampler: &mut FineSurfaceSampler<'_>,
                          (cell, mut points): (usize, Vec<[f64; 3]>)| {
            check_cancelled(cancel)?;
            let node = self.field.support.leaf_nodes[cell];
            if !leaf_diameter_exceeds(self.field.mesh, node, cos_leaf_sq) {
                return Ok(None);
            }
            let mut vertices = Vec::new();
            for &id in &self.adj.edges[self.adj.offsets[cell]..self.adj.offsets[cell + 1]] {
                vertices.extend(
                    self.field.support.passages[id as usize]
                        .vertices
                        .into_iter()
                        .map(|v| v as usize)
                        .filter(|&v| self.field.bed[v] < 0.0),
                );
            }
            vertices.sort_unstable();
            vertices.dedup();
            points.extend(vertices.into_iter().map(|v| self.field.mesh.directions[v]));
            points.sort_unstable_by_key(|p| p.map(f64::to_bits));
            points.dedup();
            let mut sig = (points.len() as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15);
            for p in &points {
                for c in p {
                    sig = sig.rotate_left(13) ^ c.to_bits();
                    sig = sig.wrapping_mul(0xbf58_476d_1ce4_e5b9);
                }
            }
            if verified_ref.get(&node) == Some(&sig) {
                return Ok(None);
            }
            // The prospective midpoints and centroid count even when a leaf stayed coarse:
            // two independently reached neighbours need never have tested their common edge.
            let [a, b, c] = self.field.mesh.node_vertices(node);
            let stencil = [
                self.field.mesh.edge_center([a, b]),
                self.field.mesh.edge_center([b, c]),
                self.field.mesh.edge_center([c, a]),
                self.field.mesh.node_center(node),
            ];
            for p in stencil {
                check_cancelled(cancel)?;
                if sampler.is_submerged(p)? {
                    points.push(p);
                }
            }
            let connected = ports::connected_with_sampler(sampler, &points, probe_spacing, cancel)?;
            Ok(Some((node, sig, connected)))
        };
        #[cfg(any(not(target_arch = "wasm32"), target_feature = "atomics"))]
        let results: Result<Vec<_>, AtlasGenerationError> = cells
            .into_par_iter()
            .map_init(|| fine.surface_sampler(), check_cell)
            .collect();
        #[cfg(all(target_arch = "wasm32", not(target_feature = "atomics")))]
        let results: Result<Vec<_>, AtlasGenerationError> = {
            let mut sampler = fine.surface_sampler();
            cells
                .into_iter()
                .map(|entry| check_cell(&mut sampler, entry))
                .collect()
        };
        let mut split = Vec::new();
        for (node, sig, connected) in results?.into_iter().flatten() {
            if connected {
                verified_ports.insert(node, sig);
            } else {
                split.push(node);
            }
        }
        split.sort_unstable();
        Ok(split)
    }
}

fn vertex_beds(
    fine: &FineTerrain,
    directions: &[[f64; 3]],
    cancel: &BuildCancellation,
) -> Result<Vec<f64>, AtlasGenerationError> {
    // Each worker owns one evaluator scratch and never crosses threads.
    const BATCH: usize = 256;
    let mut bed = vec![0.0; directions.len()];
    let sample_chunk = |sampler: &mut FineSurfaceSampler<'_>,
                        (values, chunk): (&mut [f64], &[[f64; 3]])| {
        for (value, &dir) in values.iter_mut().zip(chunk) {
            check_cancelled(cancel)?;
            *value = sampler.bed_elevation_m(dir)?;
        }
        Ok::<_, AtlasGenerationError>(())
    };
    #[cfg(any(not(target_arch = "wasm32"), target_feature = "atomics"))]
    bed.par_chunks_mut(BATCH)
        .zip(directions.par_chunks(BATCH))
        .try_for_each_init(|| fine.surface_sampler(), sample_chunk)?;
    #[cfg(all(target_arch = "wasm32", not(target_feature = "atomics")))]
    {
        let mut sampler = fine.surface_sampler();
        for pair in bed.chunks_mut(BATCH).zip(directions.chunks(BATCH)) {
            sample_chunk(&mut sampler, pair)?;
        }
    }
    Ok(bed)
}

/// A low with no marine path remains a dry marker even when its three support
/// vertices are positive. Outside the coastal working area the source-land
/// background supplies the dry boundary condition.
fn mark_inland_floors(
    (fine, field): (&FineTerrain, &WorkingBed<'_>),
    open: &[bool],
    floor: &mut [bool],
    readings: &mut Vec<Option<bool>>,
    cancel: &BuildCancellation,
) -> Result<(), AtlasGenerationError> {
    const BATCH: usize = 256;
    let nodes = &field.support.leaf_nodes;
    readings.resize(nodes.last().map_or(0, |&node| node as usize + 1), None);
    let mut pending = Vec::new();
    for (cell, &node) in nodes.iter().enumerate() {
        if cell % 4096 == 0 {
            check_cancelled(cancel)?;
        }
        if open[cell] || floor[cell] {
            continue;
        }
        if node as usize == field.mesh.source_face(node) {
            floor[cell] = true;
        } else if let Some(wet) = readings[node as usize] {
            floor[cell] = wet;
        } else {
            pending.push((cell, node, false));
        }
    }
    let sample_batch = |sampler: &mut FineSurfaceSampler<'_>, batch: &mut [(usize, u32, bool)]| {
        for (_, node, wet) in batch {
            check_cancelled(cancel)?;
            *wet = sampler.is_submerged(field.mesh.node_center(*node))?;
        }
        Ok::<(), AtlasGenerationError>(())
    };
    #[cfg(any(not(target_arch = "wasm32"), target_feature = "atomics"))]
    pending
        .par_chunks_mut(BATCH)
        .try_for_each_init(|| fine.surface_sampler(), sample_batch)?;
    #[cfg(all(target_arch = "wasm32", not(target_feature = "atomics")))]
    {
        let mut sampler = fine.surface_sampler();
        pending
            .chunks_mut(BATCH)
            .try_for_each(|batch| sample_batch(&mut sampler, batch))?;
    }
    for (cell, node, wet) in pending {
        floor[cell] = wet;
        readings[node as usize] = Some(wet);
    }
    Ok(())
}

struct Adjacency<'a> {
    passages: &'a [Passage],
    offsets: Vec<usize>,
    edges: Vec<u32>,
}
impl<'a> Adjacency<'a> {
    fn new(
        passages: &'a [Passage],
        count: usize,
        cancel: &BuildCancellation,
    ) -> Result<Self, AtlasGenerationError> {
        let mut offsets = vec![0usize; count + 1];
        for (index, edge) in passages.iter().enumerate() {
            if index % 4096 == 0 {
                check_cancelled(cancel)?;
            }
            for &cell in &edge.cells {
                offsets[cell as usize + 1] += 1;
            }
        }
        for i in 1..offsets.len() {
            offsets[i] += offsets[i - 1];
        }
        let mut cursor = offsets[..count].to_vec();
        let mut adjacency = vec![0_u32; offsets[count]];
        for (index, edge) in passages.iter().enumerate() {
            if index % 4096 == 0 {
                check_cancelled(cancel)?;
            }
            let index = u32::try_from(index)
                .map_err(|_| AtlasGenerationError::Geometry("too many coastal passages".into()))?;
            for &cell in &edge.cells {
                let pos = &mut cursor[cell as usize];
                adjacency[*pos] = index;
                *pos += 1;
            }
        }
        Ok(Self {
            passages,
            offsets,
            edges: adjacency,
        })
    }
}

struct Inundation {
    reached: Vec<bool>,
    frontier: VecDeque<usize>,
    /// Cells admitted since the caller last drained this buffer.
    newly_reached: Vec<usize>,
    /// Completed passage observations, including successful openings between dry vertices.
    tested: Vec<(usize, bool)>,
}
impl Inundation {
    fn new(count: usize) -> Self {
        Self {
            reached: vec![false; count],
            frontier: VecDeque::new(),
            newly_reached: Vec::new(),
            tested: Vec::new(),
        }
    }
    fn admit(&mut self, cell: usize) {
        if !self.reached[cell] {
            self.reached[cell] = true;
            self.frontier.push_back(cell);
            self.newly_reached.push(cell);
        }
    }
    /// Drain the endpoint-connected frontier first, then check the actual interior
    /// bed of the remaining passages. A newly discovered submerged divide resumes
    /// this queue; each compartment enters it at most once in the entire build.
    fn flood(
        &mut self,
        adjacency: &Adjacency<'_>,
        source: (&FineTerrain, &[f64]),
        edge_known: Option<&[u8]>,
        cancel: &BuildCancellation,
        inspect: &(impl Fn(&mut FineSurfaceSampler<'_>, usize, &Passage) -> Result<bool, AtlasGenerationError>
              + Sync),
    ) -> Result<usize, AtlasGenerationError> {
        let (fine, bed) = source;
        let mut inspected = 0;
        let mut fringe = Vec::new();
        let mut known_wet = Vec::new();
        while !self.frontier.is_empty() {
            fringe.clear();
            known_wet.clear();
            while let Some(i) = self.frontier.pop_front() {
                check_cancelled(cancel)?;
                for &k in &adjacency.edges[adjacency.offsets[i]..adjacency.offsets[i + 1]] {
                    let edge = &adjacency.passages[k as usize];
                    let [left, right] = edge.cells.map(|cell| cell as usize);
                    let j = if left == i { right } else { left };
                    if self.reached[j] {
                        continue;
                    }
                    if edge.vertices.iter().any(|&v| bed[v as usize] < 0.0) {
                        self.admit(j);
                    } else if let Some(known) = edge_known {
                        match known[k as usize] {
                            EDGE_WET => known_wet.push(j),
                            EDGE_DRY => {}
                            _ => fringe.push((k, j)),
                        }
                    } else {
                        fringe.push((k, j));
                    }
                }
            }
            fringe.retain(|&(_, j)| !self.reached[j]);
            if !fringe.is_empty() {
                inspected += fringe.len();
                let check = |sampler: &mut FineSurfaceSampler<'_>, &(edge, _): &(u32, usize)| {
                    inspect(sampler, edge as usize, &adjacency.passages[edge as usize])
                };
                #[cfg(any(not(target_arch = "wasm32"), target_feature = "atomics"))]
                let crossings: Result<Vec<_>, _> = fringe
                    .par_iter()
                    .map_init(|| fine.surface_sampler(), check)
                    .collect();
                #[cfg(all(target_arch = "wasm32", not(target_feature = "atomics")))]
                let crossings: Result<Vec<_>, _> = {
                    let mut sampler = fine.surface_sampler();
                    fringe
                        .iter()
                        .map(|edge| check(&mut sampler, edge))
                        .collect()
                };
                for ((k, j), wet) in fringe.iter().copied().zip(crossings?) {
                    self.tested.push((k as usize, wet));
                    if wet {
                        self.admit(j);
                    }
                }
            }
            for &j in &known_wet {
                self.admit(j);
            }
        }
        Ok(inspected)
    }
}

struct BedArc(super::MinorArc);

impl BedArc {
    fn new(directions: [[f64; 3]; 2]) -> Self {
        let ends = directions
            .map(|[x, y, z]| UnitVector3::new(x, y, z).expect("finite coastal support vertex"));
        Self(super::MinorArc::new(ends))
    }

    fn direction(&self, t: f64) -> [f64; 3] {
        self.0.direction(t)
    }

    fn is_degenerate(&self) -> bool {
        self.0.angle == 0.0
    }

    fn intervals(&self, spacing: f64) -> usize {
        // Nest all coarser samples even when two callers request different resolutions.
        ((self.0.angle / spacing).ceil() as usize)
            .max(2)
            .next_power_of_two()
    }

    fn has_water(
        &self,
        sampler: &mut FineSurfaceSampler<'_>,
        spacing: f64,
        cancel: &BuildCancellation,
    ) -> Result<bool, AtlasGenerationError> {
        check_cancelled(cancel)?;
        if self.is_degenerate() {
            return Ok(false);
        }
        let intervals = self.intervals(spacing);
        for station in 1..intervals {
            check_cancelled(cancel)?;
            let direction = self.direction(station as f64 / intervals as f64);
            if sampler.is_submerged(direction)? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    #[cfg(test)]
    fn interior(
        &self,
        fine: &FineTerrain,
        n: usize,
        cancel: &BuildCancellation,
    ) -> Result<Vec<civ_atlas_terrain::SurfaceSample>, AtlasGenerationError> {
        if self.is_degenerate() {
            return Ok(Vec::new());
        }
        let directions: Vec<_> = (1..n)
            .map(|i| self.direction(i as f64 / n as f64))
            .collect();
        Ok(fine.sample_surface_batch(&directions, &|| cancel.is_cancelled())?)
    }

    /// One actual submerged station per distinct measured wet interval, in arc order.
    fn wet_runs(
        &self,
        stations: impl IntoIterator<Item = (usize, f64)>,
        denominator: usize,
    ) -> Vec<[f64; 3]> {
        let mut result = Vec::new();
        let mut minimum: Option<(usize, f64)> = None;
        for (i, z) in stations {
            if z < 0.0 {
                if minimum.is_none_or(|(_, low)| z < low) {
                    minimum = Some((i, z));
                }
            } else if let Some((wet, _)) = minimum.take() {
                result.push(self.direction(wet as f64 / denominator as f64));
            }
        }
        if let Some((wet, _)) = minimum {
            result.push(self.direction(wet as f64 / denominator as f64));
        }
        result
    }

    fn divide_openings(
        &self,
        sampler: &mut FineSurfaceSampler<'_>,
        end_beds: [f64; 2],
        native_step: f64,
        clearance_subdivisions: u16,
        cancel: &BuildCancellation,
    ) -> Result<Vec<[f64; 3]>, AtlasGenerationError> {
        if self.is_degenerate() {
            return Ok(Vec::new());
        }
        let factor = usize::from(clearance_subdivisions.max(1));
        let n_coarse = self.intervals(native_step);
        let n = if factor == 1 {
            n_coarse
        } else {
            self.intervals(native_step / factor as f64)
        };
        let stride = (n / n_coarse).max(1);
        let mut sample = |station: usize, denominator: usize| {
            check_cancelled(cancel)?;
            let direction = self.direction(station as f64 / denominator as f64);
            Ok::<_, AtlasGenerationError>(sampler.bed_elevation_m(direction)?)
        };

        // Stage 1: sample at the native raster step first (`n_coarse >= 2`, every `stride`
        // stations of `0..=n`). High inland ridges far above sea level relative to their
        // measured slope skip sub-pixel scanning; all near-shore/steep divides reuse these
        // exact stations without re-sampling.
        let mut coarse_samples = Vec::new();
        if n_coarse >= 2 && stride > 1 {
            coarse_samples.reserve(n_coarse - 1);
            let mut min_coarse = end_beds[0].min(end_beds[1]);
            let mut max_coarse_jump = 0.0_f64;
            let mut prev_h = end_beds[0];
            for c in 1..n_coarse {
                let h = sample(c * stride, n)?;
                min_coarse = min_coarse.min(h);
                max_coarse_jump = max_coarse_jump.max((h - prev_h).abs());
                prev_h = h;
                coarse_samples.push(h);
            }
            max_coarse_jump = max_coarse_jump.max((end_beds[1] - prev_h).abs());
            if min_coarse > 200.0 && min_coarse > 8.0 * max_coarse_jump {
                return Ok(Vec::new());
            }
        }

        // Stage 2: when `n >= 16` and `stride >= 4`, check the 4x intermediate grid before
        // paying for all 16x sub-pixel stations, reusing Stage 1 stations verbatim.
        let mid_stride = if n >= 16 && stride >= 4 {
            (stride / 4).max(1)
        } else {
            1
        };
        let mut mid_samples = Vec::new();
        if mid_stride > 1 {
            let n_mid = n / mid_stride;
            let mid_per_coarse = stride / mid_stride;
            mid_samples.reserve(n_mid - 1);
            let mut min_mid = end_beds[0].min(end_beds[1]);
            let mut max_mid_jump = 0.0_f64;
            let mut prev_h = end_beds[0];
            for m in 1..n_mid {
                let h = if !coarse_samples.is_empty() && m % mid_per_coarse == 0 {
                    coarse_samples[m / mid_per_coarse - 1]
                } else {
                    sample(m * mid_stride, n)?
                };
                min_mid = min_mid.min(h);
                max_mid_jump = max_mid_jump.max((h - prev_h).abs());
                prev_h = h;
                mid_samples.push(h);
            }
            max_mid_jump = max_mid_jump.max((end_beds[1] - prev_h).abs());
            if min_mid > 80.0 && min_mid > 6.0 * max_mid_jump {
                return Ok(Vec::new());
            }
        }

        let mut samples = Vec::with_capacity(n.saturating_sub(1));
        for station in 1..n {
            if !mid_samples.is_empty() && station % mid_stride == 0 {
                samples.push(mid_samples[station / mid_stride - 1]);
            } else if !coarse_samples.is_empty() && stride > 1 && station % stride == 0 {
                samples.push(coarse_samples[station / stride - 1]);
            } else {
                samples.push(sample(station, n)?);
            }
        }
        // Extra samples bracket measured lows on separating ridges. The same exact
        // bed supplies these probes, so a narrow channel can reopen a candidate divide.
        let height = |i: usize| {
            if i == 0 {
                end_beds[0]
            } else if i == n {
                end_beds[1]
            } else {
                samples[i - 1]
            }
        };
        let is_low = |i: usize| {
            let z = height(i);
            let left = height(i.saturating_sub(1));
            let right = height((i + 1).min(n));
            z <= left && z <= right && (z < left || z < right)
        };
        let mut extra = Vec::new();
        if factor > 1 {
            // With an arcwise slope L, the two endpoint cones can reach zero only if
            // their heights sum to at most L times the interval width. The measured
            // steepest secant is an extra sampling indicator, not a global derivative bound.
            let largest_step = (0..n)
                .map(|i| (height(i + 1) - height(i)).abs())
                .fold(0.0, f64::max);
            let low_ceiling = (4.0 * largest_step).max(10.0);
            for i in 0..n {
                let hi = height(i);
                let hj = height(i + 1);
                if (hi >= 0.0 && hi <= low_ceiling && is_low(i))
                    || (hj >= 0.0 && hj <= low_ceiling && is_low(i + 1))
                    || (hi >= 0.0 && hj >= 0.0 && hi + hj <= largest_step)
                {
                    extra.extend((1..factor).map(|j| i * factor + j));
                }
            }
        }
        let total = n * factor;
        let values = extra
            .iter()
            .map(|&station| sample(station, total))
            .collect::<Result<Vec<_>, _>>()?;
        if samples.iter().all(|&height| height >= 0.0)
            && values.iter().all(|&height| height >= 0.0)
            && end_beds.iter().all(|&b| b >= 0.0)
        {
            return Ok(Vec::new());
        }
        let mut stations: Vec<_> = (0..=n).map(|i| (i * factor, height(i))).collect();
        stations.extend(extra.into_iter().zip(values));
        stations.sort_unstable_by_key(|&(i, _)| i);
        Ok(self.wet_runs(stations, total))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::world::natural::ATLAS_FINE_SCALE;
    use civ_atlas_terrain::TerrainParams;

    #[test]
    #[ignore = "inspect seawater catchment boundaries on the reported coast world; Release only"]
    fn marine_boundary_clearance_probe() {
        let cancel = BuildCancellation::new();
        let params = TerrainParams {
            seed: 27_276_201,
            ..Default::default()
        };
        let (fine, _) = super::super::prepare_source(&params, ATLAS_FINE_SCALE, &cancel).unwrap();
        let (sites, _) = super::super::geometry::site_water(fine.coarse_terrain());
        let high_profile = crate::world::natural::atlas_terrain::atlas_coast_profile(
            crate::world::natural::NaturalQualityProfile::High,
        );
        let (map, mesh) = build_with_mesh(&fine, &sites, high_profile, &cancel).unwrap();
        let (_, support) = mesh.assemble(&cancel).unwrap();
        let cuts: Vec<_> = support
            .passages
            .iter()
            .filter(|edge| {
                map.cell_is_marine(edge.cells[0] as usize)
                    != map.cell_is_marine(edge.cells[1] as usize)
            })
            .collect();
        // Compare the nominal author scale with the denser sampling of the original
        // 55.5 km witness. This measures aliasing of the new support, independently of
        // whether the old 183 pairs pass.
        for divisor in [1.0, 16.0, 64.0, 256.0] {
            let step = fine.canonical_angular_step_radians() / divisor;
            #[cfg(any(not(target_arch = "wasm32"), target_feature = "atomics"))]
            let edges = cuts.par_iter();
            #[cfg(all(target_arch = "wasm32", not(target_feature = "atomics")))]
            let edges = cuts.iter();
            let hits: Vec<_> = edges
                .filter(|edge| {
                    let [a, b] = edge.vertices.map(|v| support.directions[v as usize]);
                    BedArc::new([a, b])
                        .has_water(&mut fine.surface_sampler(), step, &cancel)
                        .unwrap()
                })
                .collect();
            let count = hits.len();
            eprintln!("coast_boundary_audit cuts={} native_step_divisor={divisor} submerged_cut_edges={count}",cuts.len());
            for edge in hits.iter().take(3) {
                let [a, b] = edge.vertices.map(|v| support.directions[v as usize]);
                let arc = BedArc::new([a, b]);
                let samples = arc.interior(&fine, arc.intervals(step), &cancel).unwrap();
                let low = samples
                    .iter()
                    .map(|s| s.bed_elevation_m)
                    .fold(f64::INFINITY, f64::min);
                eprintln!(
                    "unresolved divide cells={:?} ends={:?} minimum_m={low}",
                    edge.cells,
                    [a, b]
                );
            }
            assert_eq!(count, 0);
        }
    }
}
