//! Refine source faces where the sampled shoreline has separate submerged passages.

use std::collections::hash_map::Entry;

use civ_atlas_terrain::FineTerrain;
#[cfg(any(not(target_arch = "wasm32"), target_feature = "atomics"))]
use rayon::prelude::*;
use rustc_hash::FxHashMap;

use super::super::{check_cancelled, AtlasGenerationError};
use super::support::{edge_key_u64, Mesh};
use super::{leaf_diameter_exceeds, vertex_beds, BedArc};
use crate::engine::BuildCancellation;
use crate::world::natural::atlas_terrain::AtlasCoastProfile;
use crate::world::spatial::add;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Perimeter {
    Empty,
    SingleWetRun,
    SeparateWetRuns,
}

/// Classes alternate corner/midpoint around the boundary of a single subtriangle.
fn perimeter(wet: [bool; 6]) -> Perimeter {
    if !wet.contains(&true) {
        return Perimeter::Empty;
    }
    let runs = (0..6).filter(|&i| wet[i] && !wet[(i + 5) % 6]).count();
    if runs > 1 {
        Perimeter::SeparateWetRuns
    } else {
        Perimeter::SingleWetRun
    }
}

struct WetStencil {
    corners: [[f64; 3]; 3],
    wet_rim: [bool; 6],
    /// Wider leaves need wet evidence throughout their sampled stencil.
    require_wet_stencil: bool,
    /// The ordered endpoint pair names the half from its first endpoint to the midpoint.
    vertices: [u32; 3],
}

impl WetStencil {
    fn rim(&self) -> [[f64; 3]; 6] {
        let [a, b, c] = self.corners;
        [a, add(a, b), b, add(b, c), c, add(c, a)]
    }

    fn centre(&self) -> [f64; 3] {
        let [a, b, c] = self.corners;
        add(add(a, b), c)
    }

    fn rim_edge(&self, slot: usize) -> u64 {
        let [a, b, c] = self.vertices;
        let [u, v] = [[a, b], [b, a], [b, c], [c, b], [c, a], [a, c]][slot];
        (u64::from(u) << 32) | u64::from(v)
    }

    /// Connect observed wet stations only along wholly submerged great-circle segments.
    /// Reuse the short segments already tested and try only links between separate groups,
    /// short-circuiting each transect at the first dry sample.
    fn connected(
        &self,
        centre_wet: bool,
        spacing: f64,
        known: impl IntoIterator<Item = (usize, usize, bool)>,
        is_wet: &mut impl FnMut([f64; 3]) -> Result<bool, AtlasGenerationError>,
    ) -> Result<bool, AtlasGenerationError> {
        let [a, ab, b, bc, c, ca] = self.rim();
        let positions = [a, ab, b, bc, c, ca, self.centre()];
        let mut wet = [false; 7];
        wet[..6].copy_from_slice(&self.wet_rim);
        wet[6] = centre_wet;
        let mut groups = [0, 1, 2, 3, 4, 5, 6];
        let mut tested = [[false; 7]; 7];
        for (a, b, submerged) in known {
            tested[a.min(b)][a.max(b)] = true;
            if submerged {
                join(&mut groups, a, b);
            }
        }
        for start in 0..7 {
            if !wet[start] {
                continue;
            }
            for end in start + 1..7 {
                if !wet[end] || tested[start][end] || groups[start] == groups[end] {
                    continue;
                }
                // A full source side passes through its observed midpoint; a median
                // passes through the observed centre. Let their two shorter links decide.
                if end < 6 && ((start % 2 == 0 && end % 2 == 0) || end - start == 3) {
                    continue;
                }
                if arc_submerged([positions[start], positions[end]], spacing, is_wet)? {
                    join(&mut groups, start, end);
                }
            }
        }
        let mut wet_groups = groups
            .into_iter()
            .zip(wet)
            .filter_map(|(group, wet)| wet.then_some(group));
        let first = wet_groups.next();
        Ok(wet_groups.all(|group| Some(group) == first))
    }
}

fn arc_submerged(
    ends: [[f64; 3]; 2],
    spacing: f64,
    is_wet: &mut impl FnMut([f64; 3]) -> Result<bool, AtlasGenerationError>,
) -> Result<bool, AtlasGenerationError> {
    let arc = BedArc::new(ends);
    if arc.is_degenerate() {
        return Ok(true);
    }
    let intervals = arc.intervals(spacing);
    for station in 1..intervals {
        if !is_wet(arc.direction(station as f64 / intervals as f64))? {
            return Ok(false);
        }
    }
    Ok(true)
}

fn join(groups: &mut [usize; 7], start: usize, end: usize) {
    let (from, to) = (groups[end], groups[start]);
    for label in groups {
        if *label == from {
            *label = to;
        }
    }
}

fn separate_water(
    stencils: &[WetStencil],
    spacing: f64,
    mut is_wet: impl FnMut([f64; 3]) -> Result<bool, AtlasGenerationError>,
) -> Result<Vec<bool>, AtlasGenerationError> {
    let mut separate = vec![false; stencils.len()];
    if stencils.is_empty() {
        return Ok(separate);
    }
    let mut shared_rim = FxHashMap::<u64, bool>::default();
    let mut known = Vec::with_capacity(7);
    for (idx, stencil) in stencils.iter().enumerate() {
        if stencil.require_wet_stencil && stencil.wet_rim.contains(&false) {
            separate[idx] = true;
            continue;
        }
        let wet_centre = is_wet(stencil.centre())?;
        if stencil.require_wet_stencil && !wet_centre {
            separate[idx] = true;
            continue;
        }
        match perimeter(stencil.wet_rim) {
            // Refining a submerged interior surrounded by dry samples preserves
            // the bowl as its own potential inland floor.
            Perimeter::Empty => separate[idx] = wet_centre,
            Perimeter::SeparateWetRuns => {
                separate[idx] = !stencil.connected(wet_centre, spacing, [], &mut is_wet)?;
            }
            Perimeter::SingleWetRun => {
                let rim = stencil.rim();
                known.clear();
                let mut any_dry = false;
                // Five short links suffice for an entirely wet ring. A partial run may
                // cross the last-to-first link, so certify every consecutive wet pair.
                let end = if stencil.wet_rim.contains(&false) {
                    6
                } else {
                    5
                };
                for i in 0..end {
                    let j = (i + 1) % 6;
                    if !stencil.wet_rim[i] || !stencil.wet_rim[j] {
                        continue;
                    }
                    let key = stencil.rim_edge(i);
                    let wet = if let Some(&cached) = shared_rim.get(&key) {
                        cached
                    } else {
                        let w = arc_submerged([rim[i], rim[j]], spacing, &mut is_wet)?;
                        shared_rim.insert(key, w);
                        w
                    };
                    known.push((i, j, wet));
                    if !wet {
                        any_dry = true;
                        if stencil.require_wet_stencil {
                            break;
                        }
                    }
                }
                if !(any_dry && stencil.require_wet_stencil) && wet_centre {
                    let port = [1, 3, 5, 0, 2, 4]
                        .into_iter()
                        .find(|&i| stencil.wet_rim[i])
                        .expect("a wet run contains a wet rim station");
                    let wet = arc_submerged([rim[port], stencil.centre()], spacing, &mut is_wet)?;
                    known.push((port, 6, wet));
                    if !wet {
                        any_dry = true;
                    }
                }
                if any_dry
                    && (stencil.require_wet_stencil
                        || !stencil.connected(
                            wet_centre,
                            spacing,
                            known.iter().copied(),
                            &mut is_wet,
                        )?)
                {
                    separate[idx] = true;
                }
            }
        }
    }
    Ok(separate)
}

/// Reference trial sign (and optional exact bed when full evaluation ran anyway) for
/// real or prospective edge midpoints in one adaptation wave.
struct MidpointBeds {
    slots: FxHashMap<u64, usize>,
    wet: Vec<bool>,
    exact: Vec<Option<f64>>,
}

impl MidpointBeds {
    fn sample(
        fine: &FineTerrain,
        mesh: &Mesh,
        nodes: &[(u32, bool)],
        cancel: &BuildCancellation,
    ) -> Result<Self, AtlasGenerationError> {
        let mut slots = FxHashMap::with_capacity_and_hasher(nodes.len() * 2, Default::default());
        let mut directions = Vec::with_capacity(nodes.len() * 2);
        for &(node, _) in nodes {
            check_cancelled(cancel)?;
            for edge in edges(mesh.node_vertices(node)) {
                if mesh.existing_midpoint(edge).is_none() {
                    if let Entry::Vacant(entry) = slots.entry(edge_key_u64(edge)) {
                        entry.insert(directions.len());
                        directions.push(mesh.edge_center(edge));
                    }
                }
            }
        }
        type ProbedBed = (bool, Option<f64>);
        const BATCH: usize = 256;
        let mut probed: Vec<ProbedBed> = vec![(false, None); directions.len()];
        let sample_chunk =
            |sampler: &mut civ_atlas_terrain::FineSurfaceSampler<'_>,
             (out, chunk): (&mut [ProbedBed], &[[f64; 3]])| {
                for (slot, &dir) in out.iter_mut().zip(chunk) {
                    check_cancelled(cancel)?;
                    *slot = sampler.probe_submerged_with_bed(dir)?;
                }
                Ok::<_, AtlasGenerationError>(())
            };
        #[cfg(any(not(target_arch = "wasm32"), target_feature = "atomics"))]
        probed
            .par_chunks_mut(BATCH)
            .zip(directions.par_chunks(BATCH))
            .try_for_each_init(|| fine.surface_sampler(), sample_chunk)?;
        #[cfg(all(target_arch = "wasm32", not(target_feature = "atomics")))]
        {
            let mut sampler = fine.surface_sampler();
            for pair in probed.chunks_mut(BATCH).zip(directions.chunks(BATCH)) {
                sample_chunk(&mut sampler, pair)?;
            }
        }
        let mut wet = Vec::with_capacity(probed.len());
        let mut exact = Vec::with_capacity(probed.len());
        for (is_wet, bed) in probed {
            wet.push(is_wet);
            exact.push(bed);
        }
        Ok(Self { slots, wet, exact })
    }

    fn is_wet_on_edge(&self, mesh: &Mesh, beds: &[f64], edge: [u32; 2]) -> bool {
        match mesh.existing_midpoint(edge) {
            Some(vertex) => beds[vertex as usize] < 0.0,
            None => self.wet[self.slots[&edge_key_u64(edge)]],
        }
    }

    fn exact_on_edge(&self, mesh: &Mesh, beds: &[f64], edge: [u32; 2]) -> Option<f64> {
        match mesh.existing_midpoint(edge) {
            Some(vertex) => Some(beds[vertex as usize]),
            None => self.exact[self.slots[&edge_key_u64(edge)]],
        }
    }

    fn stencil(
        &self,
        mesh: &Mesh,
        beds: &[f64],
        (node, require_wet_stencil): (u32, bool),
    ) -> WetStencil {
        let vertices = mesh.node_vertices(node);
        let [a, b, c] = vertices.map(|v| beds[v as usize] < 0.0);
        let [ab, bc, ca] = edges(vertices).map(|edge| self.is_wet_on_edge(mesh, beds, edge));
        WetStencil {
            corners: vertices.map(|v| mesh.directions[v as usize]),
            wet_rim: [a, ab, b, bc, c, ca],
            require_wet_stencil,
            vertices,
        }
    }

    /// Install exact midpoint beds already computed during probing, queuing any
    /// sign-only short-circuited midpoints in `missing_exact` for a single batched fill.
    fn split(
        &self,
        mesh: &mut Mesh,
        beds: &mut Vec<f64>,
        node: u32,
        missing_exact: &mut Vec<u32>,
    ) -> Result<[u32; 4], AtlasGenerationError> {
        let [ab_bed, bc_bed, ca_bed] =
            edges(mesh.node_vertices(node)).map(|edge| self.exact_on_edge(mesh, beds, edge));
        let prev_len = mesh.directions.len();
        let children = mesh.split(node)?;
        let [bc, ca, ab] = mesh.node_vertices(children[3]);
        beds.resize(mesh.directions.len(), f64::NAN);
        for (vertex, value) in [(ab, ab_bed), (bc, bc_bed), (ca, ca_bed)] {
            if vertex as usize >= prev_len {
                match value {
                    Some(bed) => beds[vertex as usize] = bed,
                    None => missing_exact.push(vertex),
                }
            }
        }
        Ok(children)
    }
}

fn edges([a, b, c]: [u32; 3]) -> [[u32; 2]; 3] {
    [[a, b], [b, c], [c, a]]
}

fn extend_beds(
    fine: &FineTerrain,
    mesh: &Mesh,
    beds: &mut Vec<f64>,
    cancel: &BuildCancellation,
) -> Result<(), AtlasGenerationError> {
    let missing = mesh.directions.get(beds.len()..).ok_or_else(|| {
        AtlasGenerationError::Geometry("more coastal beds than mesh vertices".into())
    })?;
    if !missing.is_empty() {
        beds.extend(vertex_beds(fine, missing, cancel)?);
    }
    Ok(())
}

/// Adapt only the supplied candidate leaves. First reach the coast working scale, then split
/// individual compartments with unresolved wet components until the tier's declared leaf spacing.
/// The caller owns mesh vertex beds in the same order. A cancelled or failed private build
/// propagates its error before publication.
pub(super) fn adapt(
    fine: &FineTerrain,
    mesh: &mut Mesh,
    beds: &mut Vec<f64>,
    mut pending: Vec<u32>,
    profile: AtlasCoastProfile,
    cancel: &BuildCancellation,
) -> Result<(), AtlasGenerationError> {
    check_cancelled(cancel)?;
    let native = fine.canonical_angular_step_radians();
    let leaf_step = native * f64::from(profile.min_leaf_native_multiple.max(1));
    let parent_step = native
        * f64::from(fine.scale().pixels_per_unit())
        * f64::from(profile.parent_raster_intervals);
    // One finer dyadic level protects dry rims and submerged bowls near land.
    let near_land_step = (parent_step / 2.0).max(leaf_step);
    let cos_parent_sq = parent_step.cos().powi(2);
    let cos_near_sq = near_land_step.cos().powi(2);
    let cos_leaf_sq = leaf_step.cos().powi(2);
    let probe_spacing = (leaf_step / 2.0).max(native);
    let mut extend_ms = 0u128;
    let mut mid_sample_ms = 0u128;
    let mut sep_ms = 0u128;
    let mut fill_ms = 0u128;
    let mut waves = 0u32;
    let mut inspected_total = 0usize;
    let mut midpoints_total = 0usize;
    let mut missing_total = 0usize;
    let t0 = crate::engine::StageTimer::now();
    extend_beds(fine, mesh, beds, cancel)?;
    extend_ms += t0.elapsed().as_millis();
    while !pending.is_empty() {
        waves += 1;
        let mut inspect = Vec::new();
        let mut next = Vec::new();
        for node in pending.drain(..) {
            check_cancelled(cancel)?;
            if leaf_diameter_exceeds(mesh, node, cos_parent_sq) {
                next.extend(mesh.split(node)?);
                continue;
            }
            let wide = leaf_diameter_exceeds(mesh, node, cos_near_sq);
            let dry_corner = wide
                && mesh
                    .node_vertices(node)
                    .iter()
                    .any(|&v| beds[v as usize] >= 0.0);
            if dry_corner {
                next.extend(mesh.split(node)?);
            } else if leaf_diameter_exceeds(mesh, node, cos_leaf_sq) {
                inspect.push((node, wide));
            }
        }
        let t = crate::engine::StageTimer::now();
        extend_beds(fine, mesh, beds, cancel)?;
        extend_ms += t.elapsed().as_millis();
        if !inspect.is_empty() {
            inspected_total += inspect.len();
            let t = crate::engine::StageTimer::now();
            let midpoints = MidpointBeds::sample(fine, mesh, &inspect, cancel)?;
            midpoints_total += midpoints.wet.len();
            mid_sample_ms += t.elapsed().as_millis();
            // A group shares one fine-terrain workspace per Rayon worker and certificates for
            // adjacent half edges. Its size affects scheduling only.
            const GROUP: usize = 512;
            let eval_group = |sampler: &mut civ_atlas_terrain::FineSurfaceSampler<'_>,
                              nodes: &[(u32, bool)]| {
                check_cancelled(cancel)?;
                let stencils = nodes
                    .iter()
                    .map(|&n| midpoints.stencil(mesh, beds, n))
                    .collect::<Vec<_>>();
                let separate = separate_water(&stencils, probe_spacing, |direction| {
                    check_cancelled(cancel)?;
                    Ok(sampler.is_submerged(direction)?)
                })?;
                Ok::<_, AtlasGenerationError>(
                    nodes
                        .iter()
                        .zip(separate)
                        .filter_map(|(&(node, _), split)| split.then_some(node))
                        .collect::<Vec<_>>(),
                )
            };
            let t = crate::engine::StageTimer::now();
            #[cfg(any(not(target_arch = "wasm32"), target_feature = "atomics"))]
            let unresolved = inspect
                .par_chunks(GROUP)
                .map_init(|| fine.surface_sampler(), eval_group)
                .collect::<Result<Vec<_>, AtlasGenerationError>>()?;
            #[cfg(all(target_arch = "wasm32", not(target_feature = "atomics")))]
            let unresolved = {
                let mut sampler = fine.surface_sampler();
                inspect
                    .chunks(GROUP)
                    .map(|nodes| eval_group(&mut sampler, nodes))
                    .collect::<Result<Vec<_>, AtlasGenerationError>>()?
            };
            sep_ms += t.elapsed().as_millis();
            let mut missing_exact = Vec::new();
            for node in unresolved.into_iter().flatten() {
                check_cancelled(cancel)?;
                next.extend(midpoints.split(mesh, beds, node, &mut missing_exact)?);
            }
            if !missing_exact.is_empty() {
                missing_total += missing_exact.len();
                let t = crate::engine::StageTimer::now();
                let dirs: Vec<[f64; 3]> = missing_exact
                    .iter()
                    .map(|&v| mesh.directions[v as usize])
                    .collect();
                let filled = vertex_beds(fine, &dirs, cancel)?;
                for (vertex, value) in missing_exact.into_iter().zip(filled) {
                    beds[vertex as usize] = value;
                }
                fill_ms += t.elapsed().as_millis();
            }
        }
        pending = next;
    }
    log::debug!(
        "Atlas coast adapt waves={waves} inspected={inspected_total} midpoints={midpoints_total} missing_exact={missing_total} extend_ms={extend_ms} mid_sample_ms={mid_sample_ms} sep_ms={sep_ms} fill_ms={fill_ms}"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn distinguishes_separate_wet_lobes_from_one_straight_shore() {
        let stencil = [[0, 0], [1, 0], [2, 0], [1, 1], [0, 2], [0, 1]];
        let straight = stencil.map(|[x, _]| x - 1 < 0);
        assert_eq!(perimeter(straight), Perimeter::SingleWetRun);
        assert_eq!(
            perimeter([true, false, true, false, false, false]),
            Perimeter::SeparateWetRuns
        );
        // A single wet corner beside two sea-level midpoints still requires a centre check.
        let touching = stencil.map(|[x, y]| x + y - 1 < 0);
        assert_eq!(perimeter(touching), Perimeter::SingleWetRun);
    }

    #[test]
    fn a_sampled_ridge_separates_bays_until_the_channel_is_submerged() {
        // Gnomonic (east, north) coordinates form two straight arms from (-1, 0)
        // and (1, 0) to the wet centre (0, 1). Their common boundary midpoint is dry.
        for east_bay in [false, true] {
            let stencil = WetStencil {
                corners: [[1., -1., 0.], [1., 1., 0.], [1., 0., 3.]],
                wet_rim: [true, false, east_bay, false, false, false],
                require_wet_stencil: false,
                vertices: [0, 1, 2],
            };
            let connected = |ridge_m: f64| {
                let bed = |[radial, east, north]: [f64; 3]| {
                    let (x, y) = (east / radial, north / radial);
                    if (!east_bay && x > 0.0) || (y - (1.0 - x.abs())).abs() > 0.1 {
                        1.0
                    } else if (0.25..=0.75).contains(&x.abs()) {
                        ridge_m
                    } else {
                        -1.0
                    }
                };
                assert!(bed(stencil.centre()) < 0.0);
                // Even when a whole arm is shorter than the sample spacing, its
                // midpoint must expose the intervening ridge.
                stencil
                    .connected(true, std::f64::consts::PI, [], &mut |p| Ok(bed(p) < 0.0))
                    .unwrap()
            };
            assert!(!connected(1.0));
            assert!(!connected(0.0));
            assert!(connected(-1.0));
        }
    }

    #[test]
    fn a_bowl_behind_a_single_wet_coast_requires_an_opening_through_its_rim() {
        let corners = [[1., -1., 0.], [1., 1., 0.], [1., 0., 3.]];
        for flooded_surroundings in [false, true] {
            for channel_open in [false, true] {
                let bed = |[radial, east, north]: [f64; 3]| {
                    let (x, y) = (east / radial, north / radial);
                    let distance = x.hypot(y - 1.0);
                    let wet = distance < 0.2
                        || y < 0.2
                        || (flooded_surroundings && distance > 0.6)
                        || (channel_open && x.abs() < 0.1 && y < 1.1);
                    if wet {
                        -1.0
                    } else {
                        1.0
                    }
                };
                let mut stencil = WetStencil {
                    corners,
                    wet_rim: [false; 6],
                    require_wet_stencil: false,
                    vertices: [0, 1, 2],
                };
                stencil.wet_rim = stencil.rim().map(|p| bed(p) < 0.0);
                assert_eq!(
                    stencil.wet_rim,
                    if flooded_surroundings {
                        [true; 6]
                    } else {
                        [true, true, true, false, false, false]
                    }
                );
                assert!(bed(stencil.centre()) < 0.0);
                let separate = separate_water(&[stencil], 0.1, |p| Ok(bed(p) < 0.0)).unwrap();
                assert_eq!(separate, [!channel_open]);
            }
        }
        // Below-sea interior with a wholly dry perimeter must keep its own closed floor.
        let bowl = WetStencil {
            corners,
            wet_rim: [false; 6],
            require_wet_stencil: false,
            vertices: [0, 1, 2],
        };
        assert_eq!(separate_water(&[bowl], 0.1, |_| Ok(true)).unwrap(), [true]);
    }

    #[test]
    fn adjacent_wet_rim_stations_require_a_submerged_path_when_the_centre_is_dry() {
        for barrier_m in [1.0, 0.0, -1.0] {
            let mut stencil = WetStencil {
                corners: [[1., -1., 0.], [1., 1., 0.], [1., 0., 3.]],
                wet_rim: [false; 6],
                require_wet_stencil: false,
                vertices: [0, 1, 2],
            };
            let bed = |[radial, east, north]: [f64; 3]| {
                let (x, y) = (east / radial, north / radial);
                if y.abs() > 0.1 || x > 0.1 {
                    1.0
                } else if (-0.75..=-0.25).contains(&x) {
                    barrier_m
                } else {
                    -1.0
                }
            };
            stencil.wet_rim = stencil.rim().map(|point| bed(point) < 0.0);
            assert_eq!(stencil.wet_rim, [true, true, false, false, false, false]);
            assert!(bed(stencil.centre()) > 0.0);
            let neighbour = WetStencil {
                corners: [stencil.corners[1], [1., 2., 3.], stencil.corners[2]],
                vertices: [1, 3, 2],
                wet_rim: [false; 6],
                require_wet_stencil: false,
            };
            let separate =
                separate_water(&[stencil, neighbour], 0.1, |p| Ok(bed(p) < 0.0)).unwrap();
            assert_eq!(separate, [barrier_m >= 0.0, false]);
        }
    }
}
