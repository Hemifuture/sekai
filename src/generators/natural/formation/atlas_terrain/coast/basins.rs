//! Extend verified water-component labels across higher ground using the marker-rooted
//! minimum spanning forest of Cousty et al. (2009, doi:10.1109/TPAMI.2008.173).

#[cfg(any(not(target_arch = "wasm32"), target_feature = "atomics"))]
use rayon::prelude::*;

use super::super::{check_cancelled, AtlasGenerationError};
use super::support::Passage;
use crate::engine::BuildCancellation;

/// Maximum graph entries between cooperative cancellation polls.
const POLL_INTERVAL: usize = 1024;

/// Accepted Kruskal edges, in canonical order, for the initially fixed markers.
pub(super) struct MarkerForest {
    #[cfg(test)]
    edges: Vec<[u32; 2]>,
    initially_fixed: Vec<bool>,
    /// Final root of each cell in the initial Kruskal forest.
    initial_root: Vec<u32>,
    /// Maps an initial root cell to its dense non-trivial component ID (`u32::MAX` if singleton).
    root_to_comp: Vec<u32>,
    comp_edge_offsets: Vec<usize>,
    comp_edges: Vec<[u32; 2]>,
    comp_node_offsets: Vec<usize>,
    comp_nodes: Vec<u32>,
}

/// Incremental catchment tracker over a fixed `MarkerForest`.
///
/// Replays Kruskal edges only inside components touched by newly fixed cells and
/// reports the exact set of cells whose marine ownership flipped since the previous round.
pub(super) struct CatchmentTracker {
    owners: Vec<bool>,
    ever_split: Vec<bool>,
    parent: Vec<u32>,
    rank: Vec<u8>,
    fixed: Vec<bool>,
    comp_queued: Vec<bool>,
    dirty_comps: Vec<usize>,
    flipped: Vec<usize>,
}

impl CatchmentTracker {
    pub(super) fn owners(&self) -> &[bool] {
        &self.owners
    }

    pub(super) fn into_owners(self) -> Vec<bool> {
        self.owners
    }

    /// Incrementally update `owners` for cells whose `marine`/`closed` status changed
    /// since the previous round, returning the cells whose `owners` bit flipped.
    pub(super) fn update(
        &mut self,
        forest: &MarkerForest,
        marine: &[bool],
        closed: &[bool],
        changed_cells: &[usize],
        cancel: &BuildCancellation,
    ) -> Result<(&[bool], &[usize]), AtlasGenerationError> {
        check_cancelled(cancel)?;
        if marine.len() != self.owners.len() || closed.len() != self.owners.len() {
            return Err(AtlasGenerationError::Geometry(
                "coastal basin marker counts differ".into(),
            ));
        }
        self.flipped.clear();
        self.dirty_comps.clear();
        for (idx, &cell) in changed_cells.iter().enumerate() {
            if idx % POLL_INTERVAL == 0 {
                check_cancelled(cancel)?;
            }
            let ocean = marine[cell];
            let inland = closed[cell];
            if ocean && inland {
                return Err(AtlasGenerationError::Geometry(
                    "conflicting coastal basin markers".into(),
                ));
            }
            let now_fixed = ocean || inland;
            if !now_fixed && forest.initially_fixed[cell] {
                return Err(AtlasGenerationError::Geometry(
                    "initial coastal basin marker was removed".into(),
                ));
            }
            self.fixed[cell] = now_fixed;
            let r = forest.initial_root[cell] as usize;
            let comp = forest.root_to_comp[r];
            if comp == u32::MAX {
                if self.owners[cell] != ocean {
                    self.owners[cell] = ocean;
                    self.flipped.push(cell);
                }
            } else {
                let cu = comp as usize;
                if !forest.initially_fixed[cell] && now_fixed {
                    self.ever_split[cu] = true;
                }
                if !self.comp_queued[cu] {
                    self.comp_queued[cu] = true;
                    self.dirty_comps.push(cu);
                }
            }
        }
        for (idx, cu) in self.dirty_comps.drain(..).enumerate() {
            if idx % POLL_INTERVAL == 0 {
                check_cancelled(cancel)?;
            }
            self.comp_queued[cu] = false;
            let nodes =
                &forest.comp_nodes[forest.comp_node_offsets[cu]..forest.comp_node_offsets[cu + 1]];
            if !self.ever_split[cu] {
                let r = forest.initial_root[nodes[0] as usize] as usize;
                let new_owner = marine[r];
                for &u in nodes {
                    let uu = u as usize;
                    if self.owners[uu] != new_owner {
                        self.owners[uu] = new_owner;
                        self.flipped.push(uu);
                    }
                }
            } else {
                for &u in nodes {
                    let uu = u as usize;
                    self.parent[uu] = u;
                    self.rank[uu] = 0;
                    self.fixed[uu] = marine[uu] || closed[uu];
                }
                let edges = &forest.comp_edges
                    [forest.comp_edge_offsets[cu]..forest.comp_edge_offsets[cu + 1]];
                for &[a, b] in edges {
                    let ra = root(&mut self.parent, a);
                    let rb = root(&mut self.parent, b);
                    if ra == rb || (self.fixed[ra as usize] && self.fixed[rb as usize]) {
                        continue;
                    }
                    let pa = (self.fixed[ra as usize], self.rank[ra as usize]);
                    let pb = (self.fixed[rb as usize], self.rank[rb as usize]);
                    let (keep, child) = if pa >= pb { (ra, rb) } else { (rb, ra) };
                    self.parent[child as usize] = keep;
                    if pa == pb {
                        self.rank[keep as usize] += 1;
                    }
                }
                for &u in nodes {
                    let uu = u as usize;
                    let new_owner = if self.fixed[uu] {
                        marine[uu]
                    } else {
                        marine[root(&mut self.parent, u) as usize]
                    };
                    if self.owners[uu] != new_owner {
                        self.owners[uu] = new_owner;
                        self.flipped.push(uu);
                    }
                }
            }
        }
        Ok((&self.owners, &self.flipped))
    }
}

impl MarkerForest {
    /// Build the minimum spanning forest for the disjoint `marine` and `closed` markers.
    /// The fixed bed supplies one sampled pass height per shared passage.
    /// Inconsistent marker arrays and cancellation return an error.
    pub(super) fn new(
        passages: &[Passage],
        bed: &[f64],
        marine: &[bool],
        closed: &[bool],
        cancel: &BuildCancellation,
    ) -> Result<Self, AtlasGenerationError> {
        let n = marine.len();
        let mut sets = RootedSets::new(marine, closed, None, cancel)?;
        let mut accepted = Vec::with_capacity(sets.unmarked_trees);
        if sets.unmarked_trees != 0 {
            let fixed = &sets.fixed;
            let build_chunk =
                |batch: &[Passage]| -> Result<Vec<(u64, u32, u32)>, AtlasGenerationError> {
                    check_cancelled(cancel)?;
                    let mut local = Vec::new();
                    for edge in batch {
                        let [a, b] = edge.cells;
                        if fixed[a as usize] && fixed[b as usize] {
                            continue;
                        }
                        let [first, second] = edge.vertices.map(|v| bed[v as usize]);
                        let lower = first.min(second);
                        // The lower endpoint is the sampled pass above sea level.
                        // Nonnegative f64 bits sort by height, with both signed zeros at datum.
                        let spill = if lower > 0.0 { lower.to_bits() } else { 0 };
                        local.push((spill, a.min(b), a.max(b)));
                    }
                    Ok(local)
                };
            #[cfg(any(not(target_arch = "wasm32"), target_feature = "atomics"))]
            let chunks = passages
                .par_chunks(8192)
                .map(build_chunk)
                .collect::<Result<Vec<_>, _>>()?;
            #[cfg(all(target_arch = "wasm32", not(target_feature = "atomics")))]
            let chunks = passages
                .chunks(8192)
                .map(build_chunk)
                .collect::<Result<Vec<_>, _>>()?;
            let total_candidates: usize = chunks.iter().map(Vec::len).sum();
            let mut candidates = Vec::with_capacity(total_candidates);
            for chunk in chunks {
                candidates.extend_from_slice(&chunk);
            }
            #[cfg(any(not(target_arch = "wasm32"), target_feature = "atomics"))]
            candidates.par_sort_unstable();
            #[cfg(all(target_arch = "wasm32", not(target_feature = "atomics")))]
            candidates.sort_unstable();
            for (i, (_, a, b)) in candidates.into_iter().enumerate() {
                if i % POLL_INTERVAL == 0 {
                    check_cancelled(cancel)?;
                }
                if sets.join([a, b]) {
                    accepted.push([a, b]);
                    if sets.unmarked_trees == 0 {
                        break;
                    }
                }
            }
        }
        let mut initial_root = Vec::with_capacity(n);
        for i in 0..n {
            if i % POLL_INTERVAL == 0 {
                check_cancelled(cancel)?;
            }
            initial_root.push(root(&mut sets.parent, i as u32));
        }
        let mut root_to_comp = vec![u32::MAX; n];
        let mut edge_counts = Vec::<usize>::new();
        for &[a, _] in &accepted {
            let r = initial_root[a as usize] as usize;
            let c = root_to_comp[r];
            if c == u32::MAX {
                let id = edge_counts.len() as u32;
                root_to_comp[r] = id;
                edge_counts.push(1);
            } else {
                edge_counts[c as usize] += 1;
            }
        }
        let num_comps = edge_counts.len();
        let mut comp_edge_offsets = Vec::with_capacity(num_comps + 1);
        let mut cursor = 0usize;
        for &cnt in &edge_counts {
            comp_edge_offsets.push(cursor);
            cursor += cnt;
        }
        comp_edge_offsets.push(cursor);
        let mut comp_edges = vec![[0u32; 2]; cursor];
        let mut edge_fill = comp_edge_offsets[..num_comps].to_vec();
        for &edge in &accepted {
            let cu = root_to_comp[initial_root[edge[0] as usize] as usize] as usize;
            comp_edges[edge_fill[cu]] = edge;
            edge_fill[cu] += 1;
        }
        let mut node_counts = vec![0usize; num_comps];
        for &r in &initial_root {
            let c = root_to_comp[r as usize];
            if c != u32::MAX {
                node_counts[c as usize] += 1;
            }
        }
        let mut comp_node_offsets = Vec::with_capacity(num_comps + 1);
        let mut node_cursor = 0usize;
        for &cnt in &node_counts {
            comp_node_offsets.push(node_cursor);
            node_cursor += cnt;
        }
        comp_node_offsets.push(node_cursor);
        let mut comp_nodes = vec![0u32; node_cursor];
        let mut node_fill = comp_node_offsets[..num_comps].to_vec();
        for (i, &r) in initial_root.iter().enumerate() {
            let c = root_to_comp[r as usize];
            if c != u32::MAX {
                let cu = c as usize;
                comp_nodes[node_fill[cu]] = i as u32;
                node_fill[cu] += 1;
            }
        }
        Ok(Self {
            #[cfg(test)]
            edges: accepted,
            initially_fixed: sets.fixed,
            initial_root,
            root_to_comp,
            comp_edge_offsets,
            comp_edges,
            comp_node_offsets,
            comp_nodes,
        })
    }

    /// Start an incremental catchment tracker initialized to the exact initial forest ownership.
    pub(super) fn tracker(&self, initial_marine: &[bool]) -> CatchmentTracker {
        let n = self.initial_root.len();
        let num_comps = self.comp_edge_offsets.len().saturating_sub(1);
        let owners = if initial_marine.contains(&true) {
            self.initial_root
                .iter()
                .map(|&r| initial_marine[r as usize])
                .collect()
        } else {
            vec![false; n]
        };
        CatchmentTracker {
            owners,
            ever_split: vec![false; num_comps],
            parent: vec![0; n],
            rank: vec![0; n],
            fixed: self.initially_fixed.clone(),
            comp_queued: vec![false; num_comps],
            dirty_comps: Vec::new(),
            flipped: Vec::new(),
        }
    }

    /// Return the current marine catchment per compartment. Cells fixed at construction
    /// may change color and must stay marked. Components without a marker stay dry.
    /// The caller intersects the catchment with the original bed below sea level to
    /// obtain seawater. Inconsistent markers and cancellation return an error.
    #[cfg(test)]
    pub(super) fn owners(
        &self,
        marine: &[bool],
        closed: &[bool],
        cancel: &BuildCancellation,
    ) -> Result<Vec<bool>, AtlasGenerationError> {
        let mut sets = RootedSets::new(marine, closed, Some(&self.initially_fixed), cancel)?;
        let mut ownership = marine.to_vec();
        if sets.unmarked_trees == 0 || !marine.contains(&true) {
            return Ok(ownership);
        }
        // Joining all markers to a virtual root before Kruskal makes every edge
        // skipped in the original pass a cycle. Adding root edges preserves those
        // cycles in every sorted prefix, so only the originally accepted edges matter.
        for batch in self.edges.chunks(POLL_INTERVAL) {
            check_cancelled(cancel)?;
            for &cells in batch {
                sets.join(cells);
            }
            if sets.unmarked_trees == 0 {
                break;
            }
        }
        for (i, owner) in ownership.iter_mut().enumerate() {
            if i % POLL_INTERVAL == 0 {
                check_cancelled(cancel)?;
            }
            if !sets.fixed[i] {
                *owner = marine[root(&mut sets.parent, i as u32) as usize];
            }
        }
        Ok(ownership)
    }
}

/// A marker remains the root of its tree. Ranks balance the unmarked trees.
struct RootedSets {
    parent: Vec<u32>,
    rank: Vec<u8>,
    fixed: Vec<bool>,
    unmarked_trees: usize,
}

impl RootedSets {
    fn new(
        marine: &[bool],
        closed: &[bool],
        initially_fixed: Option<&[bool]>,
        cancel: &BuildCancellation,
    ) -> Result<Self, AtlasGenerationError> {
        check_cancelled(cancel)?;
        if marine.len() != closed.len() || initially_fixed.is_some_and(|m| m.len() != marine.len())
        {
            return Err(AtlasGenerationError::Geometry(
                "coastal basin marker counts differ".into(),
            ));
        }
        let cells = u32::try_from(marine.len())
            .map_err(|_| AtlasGenerationError::Geometry("too many coastal basin cells".into()))?;
        let mut fixed = Vec::with_capacity(marine.len());
        let mut unmarked_trees = 0;
        for (i, (&ocean, &inland)) in marine.iter().zip(closed).enumerate() {
            if i % POLL_INTERVAL == 0 {
                check_cancelled(cancel)?;
            }
            if ocean && inland {
                return Err(AtlasGenerationError::Geometry(
                    "conflicting coastal basin markers".into(),
                ));
            }
            let marked = ocean || inland;
            if !marked && initially_fixed.is_some_and(|m| m[i]) {
                return Err(AtlasGenerationError::Geometry(
                    "initial coastal basin marker was removed".into(),
                ));
            }
            fixed.push(marked);
            unmarked_trees += usize::from(!marked);
        }
        Ok(Self {
            parent: (0..cells).collect(),
            rank: vec![0; marine.len()],
            fixed,
            unmarked_trees,
        })
    }

    fn join(&mut self, [a, b]: [u32; 2]) -> bool {
        let a = root(&mut self.parent, a);
        let b = root(&mut self.parent, b);
        if a == b || (self.fixed[a as usize] && self.fixed[b as usize]) {
            return false;
        }
        let priority = |i: u32| (self.fixed[i as usize], self.rank[i as usize]);
        let (pa, pb) = (priority(a), priority(b));
        let (keep, child) = if pa >= pb { (a, b) } else { (b, a) };
        self.parent[child as usize] = keep;
        if pa == pb {
            self.rank[keep as usize] += 1;
        }
        self.unmarked_trees -= 1;
        true
    }
}

/// Iterative path halving keeps large support graphs off the call stack.
fn root(parent: &mut [u32], mut cell: u32) -> u32 {
    while parent[cell as usize] != cell {
        let next = parent[cell as usize];
        parent[cell as usize] = parent[next as usize];
        cell = parent[cell as usize];
    }
    cell
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fresh_owners(
        passages: &[Passage],
        bed: &[f64],
        marine: &[bool],
        closed: &[bool],
    ) -> Vec<bool> {
        let cancel = BuildCancellation::new();
        MarkerForest::new(passages, bed, marine, closed, &cancel)
            .unwrap()
            .owners(marine, closed, &cancel)
            .unwrap()
    }

    #[test]
    fn positive_rim_separates_a_closed_low_from_the_ocean_catchment() {
        // Seven incident triangles meet at the high central vertex. Each radial
        // passage has one lower endpoint. The ocean is in cell 0 and the low in 5.
        let bed = [18., 2., 3., 4., 6., 1., 2., 9.];
        let passages: Vec<_> = (0..7)
            .map(|i| Passage {
                cells: [i, (i + 1) % 7],
                vertices: [0, i + 1],
            })
            .collect();
        let mut marine = [false; 7];
        marine[0] = true;
        let mut closed = [false; 7];
        closed[5] = true;

        // Cell 3 reaches the ocean over passes of 2, 3 and 4. Its shortest
        // route to the closed low crosses 6. Only the highest pass counts.
        let map = fresh_owners(&passages, &bed, &marine, &closed);
        assert_eq!(map, [true, true, true, true, false, false, false]);
    }

    #[test]
    fn equal_spills_use_canonical_cells_and_a_markerless_component_stays_dry() {
        let bed = [3., 1.];
        let marine = [true, false, false, false, false];
        let closed = [false, false, true, false, false];
        let mut passages = [[2, 1], [3, 4], [0, 1]].map(|cells| Passage {
            cells,
            vertices: [0, 1],
        });
        for _ in 0..2 {
            let map = fresh_owners(&passages, &bed, &marine, &closed);
            assert_eq!(map, [true, true, false, false, false]);
            passages.reverse();
            for edge in &mut passages {
                edge.cells.reverse();
            }
        }
    }

    #[test]
    fn adding_and_recoloring_markers_matches_a_fresh_forest_with_tied_alternate_routes() {
        let bed = [8., 1., 2., 3., 4.];
        let passages = [
            ([0, 1], 2),
            ([1, 2], 3),
            ([2, 3], 1),
            ([3, 4], 3),
            ([4, 5], 2),
            ([5, 0], 4),
            ([1, 4], 3),
            ([2, 5], 3),
        ]
        .map(|(cells, level)| Passage {
            cells,
            vertices: [0, level],
        });
        let mut marine = [false; 6];
        let mut closed = [false; 6];
        closed[5] = true;
        let cancel = BuildCancellation::new();
        let forest = MarkerForest::new(&passages, &bed, &marine, &closed, &cancel).unwrap();
        let mut tracker = forest.tracker(&marine);
        let mut verify =
            |marine: &[bool], closed: &[bool], changed: &[usize], expected: [bool; 6]| {
                let reused = forest.owners(marine, closed, &cancel).unwrap();
                let fresh = fresh_owners(&passages, &bed, marine, closed);
                if !changed.is_empty() {
                    tracker
                        .update(&forest, marine, closed, changed, &cancel)
                        .unwrap();
                }
                assert_eq!(reused, expected);
                assert_eq!(reused, fresh);
                assert_eq!(tracker.owners(), expected);
            };
        verify(&marine, &closed, &[], [false; 6]);
        marine[0] = true;
        verify(
            &marine,
            &closed,
            &[0],
            [true, true, true, true, false, false],
        );
        closed[3] = true;
        closed[5] = false;
        marine[5] = true;
        verify(
            &marine,
            &closed,
            &[3, 5],
            [true, true, false, false, true, true],
        );
        marine[2] = true;
        verify(
            &marine,
            &closed,
            &[2],
            [true, true, true, false, true, true],
        );
    }
}
