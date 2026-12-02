//! Flood-connected fine-scale lake reachability (`LakeMap`) over source Delaunay faces.
//!
//! For each coarse lake basin with constant surface elevation `S`, subdivides active faces
//! around the lake to a fixed red-split lattice (`DEPTH = 3`, 64 sub-triangles per face)
//! and floods across shared sub-edges whose bed dips below `S` — including across coarse
//! Delaunay edges into adjacent dry faces up to [`MAX_OUTER_RINGS`] rings away.
//! This simultaneously prevents straight Delaunay-edge shoreline cuts and eliminates
//! disconnected floating lake puddles inside lake-adjacent triangles.

use std::collections::VecDeque;

use civ_atlas_terrain::{FineSurfaceSampler, FineTerrain};
#[cfg(any(not(target_arch = "wasm32"), target_feature = "atomics"))]
use rayon::prelude::*;
use rustc_hash::{FxHashMap, FxHashSet};

use super::{check_cancelled, AtlasGenerationError};
use crate::engine::BuildCancellation;
use crate::world::natural::atlas_terrain::coast::CoastMap;
use crate::world::natural::atlas_terrain::lakes::{LakeMap, NO_LAKE};
use crate::world::natural::atlas_terrain::AtlasSiteBody;

struct LakeBedSampler<'a> {
    xyz: &'a [f32],
    sampler: FineSurfaceSampler<'a>,
    vertex_cache: FxHashMap<LatticeKey, f64>,
    mid_cache: FxHashMap<(LatticeKey, LatticeKey), f64>,
}

impl LakeBedSampler<'_> {
    fn vertex(&mut self, key: LatticeKey) -> Result<f64, AtlasGenerationError> {
        if let Some(&b) = self.vertex_cache.get(&key) {
            return Ok(b);
        }
        let b = self
            .sampler
            .bed_elevation_m(lattice_direction(self.xyz, key))?;
        self.vertex_cache.insert(key, b);
        Ok(b)
    }

    fn edge_mid(&mut self, ka: LatticeKey, kb: LatticeKey) -> Result<f64, AtlasGenerationError> {
        let edge_key = if ka <= kb { (ka, kb) } else { (kb, ka) };
        if let Some(&b) = self.mid_cache.get(&edge_key) {
            return Ok(b);
        }
        let pa = lattice_direction(self.xyz, ka);
        let pb = lattice_direction(self.xyz, kb);
        let sum = [pa[0] + pb[0], pa[1] + pb[1], pa[2] + pb[2]];
        let inv = (sum[0] * sum[0] + sum[1] * sum[1] + sum[2] * sum[2])
            .sqrt()
            .recip();
        let b = self
            .sampler
            .bed_elevation_m([sum[0] * inv, sum[1] * inv, sum[2] * inv])?;
        self.mid_cache.insert(edge_key, b);
        Ok(b)
    }
}

/// Red-split subdivision depth for lake reachability (`2^3 = 8` intervals per coarse edge,
/// 64 sub-triangles per subdivided coarse face).
const LAKE_SUBDIV_DEPTH: usize = 3;
const LATTICE_N: u8 = 1 << LAKE_SUBDIV_DEPTH;
const LEAVES_PER_FACE: usize = 1 << (2 * LAKE_SUBDIV_DEPTH);
/// Maximum number of coarse dry-face rings beyond coarse lake sites that a connected
/// submerged basin lobe may expand into before terminating.
const MAX_OUTER_RINGS: usize = 2;

/// Canonical global key of a depth-`LAKE_SUBDIV_DEPTH` barycentric lattice vertex.
///
/// Stores up to three `(site_id, integer_weight)` pairs with `weight > 0` sorted by `site_id`,
/// padded with `(usize::MAX, 0)`. Vertices on shared coarse edges produce identical keys
/// on both incident faces with zero floating-point ambiguity.
type LatticeKey = [(usize, u8); 3];

#[inline]
fn canonical_vertex_key(sites: [usize; 3], w: [u8; 3]) -> LatticeKey {
    let mut entries = [(usize::MAX, 0u8); 3];
    let mut len = 0usize;
    for k in 0..3 {
        if w[k] > 0 {
            entries[len] = (sites[k], w[k]);
            len += 1;
        }
    }
    // Insertion sort on 3 elements.
    if entries[0].0 > entries[1].0 {
        entries.swap(0, 1);
    }
    if entries[1].0 > entries[2].0 {
        entries.swap(1, 2);
    }
    if entries[0].0 > entries[1].0 {
        entries.swap(0, 1);
    }
    entries
}

#[inline]
fn lattice_direction(xyz: &[f32], key: LatticeKey) -> [f64; 3] {
    let mut p = [0.0_f64; 3];
    for (site, weight) in key {
        if weight == 0 || site == usize::MAX {
            continue;
        }
        let wf = f64::from(weight);
        let b = site * 3;
        p[0] += wf * f64::from(xyz[b]);
        p[1] += wf * f64::from(xyz[b + 1]);
        p[2] += wf * f64::from(xyz[b + 2]);
    }
    let inv = (p[0] * p[0] + p[1] * p[1] + p[2] * p[2]).sqrt().recip();
    [p[0] * inv, p[1] * inv, p[2] * inv]
}

/// Emits the 64 leaf corner barycentric weight triples of one coarse face in exact
/// red-split child order (`0 = A, 1 = B, 2 = C, 3 = center(BC, CA, AB)`).
fn red_split_leaf_weights() -> Vec<[[u8; 3]; 3]> {
    fn recurse(a: [u8; 3], b: [u8; 3], c: [u8; 3], depth: usize, out: &mut Vec<[[u8; 3]; 3]>) {
        if depth == 0 {
            out.push([a, b, c]);
            return;
        }
        let mid =
            |u: [u8; 3], v: [u8; 3]| [(u[0] + v[0]) / 2, (u[1] + v[1]) / 2, (u[2] + v[2]) / 2];
        let ab = mid(a, b);
        let bc = mid(b, c);
        let ca = mid(c, a);
        recurse(a, ab, ca, depth - 1, out);
        recurse(ab, b, bc, depth - 1, out);
        recurse(ca, bc, c, depth - 1, out);
        recurse(bc, ca, ab, depth - 1, out);
    }
    let mut out = Vec::with_capacity(LEAVES_PER_FACE);
    recurse(
        [LATTICE_N, 0, 0],
        [0, LATTICE_N, 0],
        [0, 0, LATTICE_N],
        LAKE_SUBDIV_DEPTH,
        &mut out,
    );
    out
}

/// Builds the connected fine-scale [`LakeMap`] for all coarse lakes in `sites`.
pub(super) fn build_lake_map(
    fine: &FineTerrain,
    sites: &[Option<AtlasSiteBody>],
    coast: &CoastMap,
    lake_surfaces: &[f64],
    cancel: &BuildCancellation,
) -> Result<LakeMap, AtlasGenerationError> {
    let terrain = fine.coarse_terrain();
    let tris = terrain.site_triangles();
    let face_count = tris.len() / 3;
    if lake_surfaces.is_empty() || face_count == 0 {
        return Ok(LakeMap::empty(face_count));
    }

    let xyz = terrain.site_xyz();
    let coarse_bed = terrain.bed_elevation_m();
    let mut lake_faces: Vec<Vec<usize>> = vec![Vec::new(); lake_surfaces.len()];

    // Mark sites within `MAX_OUTER_RINGS + 1` graph hops of any coarse lake site so
    // coarse face adjacency only indexes the small neighborhood around lakes instead
    // of every triangle on the sphere.
    let mut near_lake_site = vec![false; sites.len()];
    let mut site_queue = VecDeque::new();
    for (site, body) in sites.iter().enumerate() {
        if matches!(body, Some(AtlasSiteBody::Lake { .. })) {
            near_lake_site[site] = true;
            site_queue.push_back((site, 0usize));
        }
    }
    while let Some((site, dist)) = site_queue.pop_front() {
        if dist > MAX_OUTER_RINGS {
            continue;
        }
        for &nb in super::geometry::site_neighbors(terrain, site) {
            if !near_lake_site[nb] {
                near_lake_site[nb] = true;
                site_queue.push_back((nb, dist + 1));
            }
        }
    }

    let mut edge_to_faces: FxHashMap<(usize, usize), [Option<usize>; 2]> = FxHashMap::default();
    for (face, corners) in tris.chunks_exact(3).enumerate() {
        if face % 4096 == 0 {
            check_cancelled(cancel)?;
        }
        if !corners.iter().any(|&s| near_lake_site[s]) {
            continue;
        }
        for &site in corners {
            if let Some(AtlasSiteBody::Lake { lake, .. }) = sites[site] {
                if !lake_faces[lake].last().is_some_and(|&f| f == face) {
                    lake_faces[lake].push(face);
                }
            }
        }
        let edges = [
            (corners[0].min(corners[1]), corners[0].max(corners[1])),
            (corners[1].min(corners[2]), corners[1].max(corners[2])),
            (corners[2].min(corners[0]), corners[2].max(corners[0])),
        ];
        for key in edges {
            let slot = edge_to_faces.entry(key).or_insert([None, None]);
            if slot[0].is_none() {
                slot[0] = Some(face);
            } else {
                slot[1] = Some(face);
            }
        }
    }

    // Order lakes from highest surface elevation downward (deterministic tie-break by id),
    // matching the authoritative higher-surface priority rule when two lakes abut.
    let mut lake_order: Vec<usize> = (0..lake_surfaces.len()).collect();
    lake_order.sort_by(|&a, &b| {
        lake_surfaces[b]
            .total_cmp(&lake_surfaces[a])
            .then_with(|| a.cmp(&b))
    });

    type LakeReachedFaces = Vec<(usize, [bool; LEAVES_PER_FACE])>;
    let leaf_weights = red_split_leaf_weights();
    let solve_lake = |bed_sampler: &mut LakeBedSampler<'_>,
                      lake: usize|
     -> Result<(usize, LakeReachedFaces), AtlasGenerationError> {
        check_cancelled(cancel)?;
        let surface_m = lake_surfaces[lake];
        let seed_faces = &lake_faces[lake];
        if seed_faces.is_empty() {
            return Ok((lake, Vec::new()));
        }

        let is_this_lake =
            |s: usize| matches!(sites[s], Some(AtlasSiteBody::Lake { lake: l, .. }) if l == lake);
        let is_downstream_or_ocean = |s: usize| match sites[s] {
            Some(AtlasSiteBody::Ocean) => true,
            Some(AtlasSiteBody::Lake { lake: l, .. }) => l != lake,
            None => f64::from(coarse_bed[s]) < surface_m,
        };

        // Collect ring-0 faces touching lake sites plus outer uphill dry-rim faces (up to
        // MAX_OUTER_RINGS) reachable across wet edges. Never expand into faces touching ocean
        // or lower downstream valley sites (`bed < surface_m`) so lakes cannot spill down
        // outflow river valleys or low coastal plains and hit an artificial ring-cutoff wall.
        let mut active_set: FxHashSet<usize> = FxHashSet::default();
        let mut active_faces: Vec<usize> = Vec::with_capacity(seed_faces.len() * 2);
        let mut ring_frontier: Vec<(usize, usize)> = Vec::new();
        for &f in seed_faces {
            if active_set.insert(f) {
                active_faces.push(f);
                ring_frontier.push((f, 0));
            }
        }
        let mut head = 0usize;
        while head < ring_frontier.len() {
            let (face, ring) = ring_frontier[head];
            head += 1;
            if ring >= MAX_OUTER_RINGS {
                continue;
            }
            let c = [tris[3 * face], tris[3 * face + 1], tris[3 * face + 2]];
            for (u, v) in [(c[0], c[1]), (c[1], c[2]), (c[2], c[0])] {
                let Some(&pair) = edge_to_faces.get(&(u.min(v), u.max(v))) else {
                    continue;
                };
                let other = match pair {
                    [Some(a), Some(b)] if a == face => b,
                    [Some(a), Some(b)] if b == face => a,
                    _ => continue,
                };
                if active_set.contains(&other) {
                    continue;
                }
                let oc = [tris[3 * other], tris[3 * other + 1], tris[3 * other + 2]];
                if oc.into_iter().any(is_downstream_or_ocean) {
                    continue;
                }
                // Only expand into an outer uphill rim face if the shared coarse edge shows water.
                let ku = canonical_vertex_key([u, v, u], [LATTICE_N, 0, 0]);
                let kv = canonical_vertex_key([u, v, v], [0, LATTICE_N, 0]);
                let mut wet_edge =
                    bed_sampler.vertex(ku)? < surface_m || bed_sampler.vertex(kv)? < surface_m;
                if !wet_edge {
                    for step in 1..LATTICE_N {
                        let km = canonical_vertex_key([u, v, u], [LATTICE_N - step, step, 0]);
                        if bed_sampler.vertex(km)? < surface_m {
                            wet_edge = true;
                            break;
                        }
                    }
                }
                if wet_edge && active_set.insert(other) {
                    active_faces.push(other);
                    ring_frontier.push((other, ring + 1));
                }
            }
        }
        active_faces.sort_unstable();

        // Build sub-triangle list, shared sub-edge adjacency, and shared sub-vertex adjacency.
        // Vertex connectivity guarantees that if any lattice vertex dips below `surface_m`,
        // every incident sub-triangle is marked so straight sub-triangle edges never slice
        // through continuous lake water.
        let total_sub = active_faces.len() * LEAVES_PER_FACE;
        let mut sub_corners: Vec<[LatticeKey; 3]> = Vec::with_capacity(total_sub);
        let mut sub_marine: Vec<bool> = Vec::with_capacity(total_sub);
        let mut sub_blocked: Vec<bool> = Vec::with_capacity(total_sub);
        let mut sub_edge_map: FxHashMap<(LatticeKey, LatticeKey), [Option<usize>; 2]> =
            FxHashMap::default();
        let mut sub_vertex_map: FxHashMap<LatticeKey, Vec<usize>> = FxHashMap::default();
        let mut queue = VecDeque::new();
        let mut reached = vec![false; total_sub];
        let mut fallback_seed: Option<(f64, usize)> = None;
        let inv_3n = 1.0 / (3.0 * f64::from(LATTICE_N));

        for (local_fi, &face) in active_faces.iter().enumerate() {
            check_cancelled(cancel)?;
            let corners = [tris[3 * face], tris[3 * face + 1], tris[3 * face + 2]];
            let corner_is_lake = corners.map(is_this_lake);
            let corner_is_downstream = corners.map(is_downstream_or_ocean);
            let inv_n = 1.0 / f64::from(LATTICE_N);
            for (leaf_i, w_tri) in leaf_weights.iter().enumerate() {
                let sub_id = local_fi * LEAVES_PER_FACE + leaf_i;
                let k0 = canonical_vertex_key(corners, w_tri[0]);
                let k1 = canonical_vertex_key(corners, w_tri[1]);
                let k2 = canonical_vertex_key(corners, w_tri[2]);
                sub_corners.push([k0, k1, k2]);
                let centroid_w = [
                    f64::from(w_tri[0][0] + w_tri[1][0] + w_tri[2][0]) * inv_3n,
                    f64::from(w_tri[0][1] + w_tri[1][1] + w_tri[2][1]) * inv_3n,
                    f64::from(w_tri[0][2] + w_tri[1][2] + w_tri[2][2]) * inv_3n,
                ];
                // Check marine reachability at centroid and all 3 sub-triangle corners so
                // coastal lakes never bridge narrow marine inlets whose centroid sits dry.
                let is_marine = coast.is_marine(face, centroid_w)
                    || w_tri.iter().any(|w| {
                        coast.is_marine(
                            face,
                            [
                                f64::from(w[0]) * inv_n,
                                f64::from(w[1]) * inv_n,
                                f64::from(w[2]) * inv_n,
                            ],
                        )
                    });
                // On ring-0 faces touching a lower downstream valley or ocean corner, stop
                // lake propagation past the Voronoi bisector (`w_downstream > w_lake`) so
                // lakes terminate at their spillway sill rather than hitting the back Delaunay edge.
                let lake_weight: f64 = (0..3)
                    .filter(|&c_idx| corner_is_lake[c_idx])
                    .map(|c_idx| centroid_w[c_idx])
                    .sum();
                let downstream_weight: f64 = (0..3)
                    .filter(|&c_idx| corner_is_downstream[c_idx])
                    .map(|c_idx| centroid_w[c_idx])
                    .sum();
                let blocked_downstream = downstream_weight > 0.0 && downstream_weight > lake_weight;
                sub_marine.push(is_marine);
                sub_blocked.push(blocked_downstream);

                let b0 = bed_sampler.vertex(k0)?;
                let b1 = bed_sampler.vertex(k1)?;
                let b2 = bed_sampler.vertex(k2)?;
                let lake_wet =
                    |bed: f64| bed < surface_m && !blocked_downstream && !(is_marine && bed < 0.0);
                let any_wet = lake_wet(b0) || lake_wet(b1) || lake_wet(b2);

                // Seed BFS at sub-triangles directly touching a coarse lake site of this lake.
                let touches_seed_site = (0..3).any(|c_idx| {
                    corner_is_lake[c_idx]
                        && (w_tri[0][c_idx] == LATTICE_N
                            || w_tri[1][c_idx] == LATTICE_N
                            || w_tri[2][c_idx] == LATTICE_N)
                });
                if touches_seed_site && any_wet {
                    reached[sub_id] = true;
                    queue.push_back(sub_id);
                } else if any_wet && lake_weight >= 0.25 {
                    // Fallback seed when domain warping shifts a small basin off its coarse site.
                    let min_b = b0.min(b1).min(b2);
                    if fallback_seed.is_none_or(|(best_b, _)| min_b < best_b) {
                        fallback_seed = Some((min_b, sub_id));
                    }
                }

                for k in [k0, k1, k2] {
                    sub_vertex_map.entry(k).or_default().push(sub_id);
                }
                for (ea, eb) in [(k0, k1), (k1, k2), (k2, k0)] {
                    let ekey = if ea <= eb { (ea, eb) } else { (eb, ea) };
                    let slot = sub_edge_map.entry(ekey).or_insert([None, None]);
                    if slot[0].is_none() {
                        slot[0] = Some(sub_id);
                    } else {
                        slot[1] = Some(sub_id);
                    }
                }
            }
        }
        if queue.is_empty() {
            if let Some((_, seed_sub)) = fallback_seed {
                reached[seed_sub] = true;
                queue.push_back(seed_sub);
            }
        }

        // Flood connected sub-triangles across wet vertices and wet edge midpoints,
        // blocking propagation across marine ocean water so coastal lakes never jump straits.
        while let Some(u) = queue.pop_front() {
            let [k0, k1, k2] = sub_corners[u];
            for k in [k0, k1, k2] {
                let bk = bed_sampler.vertex(k)?;
                if bk < surface_m && !(sub_marine[u] && bk < 0.0) {
                    if let Some(neighbors) = sub_vertex_map.get(&k) {
                        for &v in neighbors {
                            if !reached[v] && !sub_blocked[v] && !(sub_marine[v] && bk < 0.0) {
                                reached[v] = true;
                                queue.push_back(v);
                            }
                        }
                    }
                }
            }
            for (ea, eb) in [(k0, k1), (k1, k2), (k2, k0)] {
                let ekey = if ea <= eb { (ea, eb) } else { (eb, ea) };
                let Some(&pair) = sub_edge_map.get(&ekey) else {
                    continue;
                };
                let v = match pair {
                    [Some(a), Some(b)] if a == u => b,
                    [Some(a), Some(b)] if b == u => a,
                    _ => continue,
                };
                if reached[v] || sub_blocked[v] {
                    continue;
                }
                let marine_edge = sub_marine[u] || sub_marine[v];
                let bm = bed_sampler.edge_mid(ea, eb)?;
                if bm < surface_m && !(marine_edge && bm < 0.0) {
                    reached[v] = true;
                    queue.push_back(v);
                }
            }
        }

        let mut lake_reached = Vec::new();
        for (local_fi, &face) in active_faces.iter().enumerate() {
            let base = local_fi * LEAVES_PER_FACE;
            if (0..LEAVES_PER_FACE).any(|li| reached[base + li]) {
                let mut mask = [false; LEAVES_PER_FACE];
                mask.copy_from_slice(&reached[base..base + LEAVES_PER_FACE]);
                lake_reached.push((face, mask));
            }
        }
        Ok((lake, lake_reached))
    };

    let make_sampler = || LakeBedSampler {
        xyz,
        sampler: fine.surface_sampler(),
        vertex_cache: FxHashMap::default(),
        mid_cache: FxHashMap::default(),
    };
    #[cfg(any(not(target_arch = "wasm32"), target_feature = "atomics"))]
    let per_lake: Vec<(usize, LakeReachedFaces)> = lake_order
        .par_iter()
        .map_init(make_sampler, |bed_sampler, &lake| {
            solve_lake(bed_sampler, lake)
        })
        .collect::<Result<Vec<_>, _>>()?;
    #[cfg(all(target_arch = "wasm32", not(target_feature = "atomics")))]
    let per_lake: Vec<(usize, LakeReachedFaces)> = {
        let mut bed_sampler = make_sampler();
        lake_order
            .iter()
            .map(|&lake| solve_lake(&mut bed_sampler, lake))
            .collect::<Result<Vec<_>, _>>()?
    };

    // Merge per-lake masks sequentially in `lake_order` (higher surface elevation wins).
    let mut face_leaf_labels: FxHashMap<usize, [u32; LEAVES_PER_FACE]> = FxHashMap::default();
    for (lake, lake_reached) in per_lake {
        for (face, mask) in lake_reached {
            let entry = face_leaf_labels
                .entry(face)
                .or_insert([NO_LAKE; LEAVES_PER_FACE]);
            for li in 0..LEAVES_PER_FACE {
                if mask[li] && entry[li] == NO_LAKE {
                    entry[li] = lake as u32;
                }
            }
        }
    }

    // Compress per-face 64-leaf arrays into the compact 4-ary LakeMap forest.
    let mut face_roots = vec![NO_LAKE; face_count];
    let mut nodes = Vec::new();
    let mut touched_faces: Vec<usize> = face_leaf_labels.keys().copied().collect();
    touched_faces.sort_unstable();
    for face in touched_faces {
        let leaves = &face_leaf_labels[&face];
        face_roots[face] = compress_subtree(leaves, 0, LEAVES_PER_FACE, &mut nodes);
    }
    Ok(LakeMap::from_parts(face_roots, nodes))
}

fn compress_subtree(
    leaves: &[u32; LEAVES_PER_FACE],
    start: usize,
    len: usize,
    nodes: &mut Vec<u32>,
) -> u32 {
    if len == 1 {
        let v = leaves[start];
        return if v == NO_LAKE {
            NO_LAKE
        } else {
            LakeMap::pack_leaf(Some(v as usize))
        };
    }
    let first = leaves[start];
    if leaves[start..start + len].iter().all(|&v| v == first) {
        return if first == NO_LAKE {
            NO_LAKE
        } else {
            LakeMap::pack_leaf(Some(first as usize))
        };
    }
    let q = len / 4;
    let c0 = compress_subtree(leaves, start, q, nodes);
    let c1 = compress_subtree(leaves, start + q, q, nodes);
    let c2 = compress_subtree(leaves, start + 2 * q, q, nodes);
    let c3 = compress_subtree(leaves, start + 3 * q, q, nodes);
    let idx = nodes.len() as u32;
    nodes.extend_from_slice(&[c0, c1, c2, c3]);
    idx
}
