//! Current runoff rates on the fixed bed, routed on the upstream source-site graph
//! using Barnes et al. (2014) Priority-Flood depression-free surfaces, O'Callaghan & Mark (1984)
//! steepest descent, Priestley & Taylor (1972) lake evaporation, Strahler (1957) stream ordering,
//! and Leopold & Maddock (1953) hydraulic channel width (`world-truth-scope` R1.2 item 5).
use super::{geometry::site_neighbors, AtlasGenerationError};
use crate::engine::BuildCancellation;
use crate::generators::natural::hydrology::upstream_to_downstream_order;
use crate::world::natural::atlas_terrain::{AtlasSiteBody, AtlasSiteWater};
use crate::world::natural::{
    budyko_fu_evaporation_fraction, formation_runoff_fraction, hydraulic_river_width_m,
    priestley_taylor_pet_mm_day, AtlasCellFields, AtlasLake, AtlasRiverSegment, AtlasRunoffBudget,
    ClimateModelProfile, GlobalCirculationSnapshot, HydroErosionSpec, CLIMATE_MONTH_COUNT,
    MEAN_SOLAR_DAY_SECONDS,
};
use crate::world::spatial::{central_angle, SphericalSurfaceSnapshot};
use crate::world::CellId;
use civ_atlas_terrain::Terrain;
use std::cmp::Ordering;
use std::collections::{BinaryHeap, VecDeque};

pub(super) fn dry_runoff_rate_m3_s(
    precipitation_mm_day: f32,
    dry_area_m2: f64,
    permeability: f32,
) -> f64 {
    f64::from(precipitation_mm_day) / 1000.0 / MEAN_SOLAR_DAY_SECONDS
        * dry_area_m2
        * formation_runoff_fraction(permeability)
}

#[inline]
fn rate_mm_day_to_m3_s(rate_mm_day: f64, area_m2: f64) -> f64 {
    (rate_mm_day.max(0.0) / 1000.0 / MEAN_SOLAR_DAY_SECONDS) * area_m2
}

#[derive(Clone, Copy)]
struct FloodEntry {
    elev: f64,
    cell: usize,
}

impl PartialEq for FloodEntry {
    fn eq(&self, other: &Self) -> bool {
        self.elev.to_bits() == other.elev.to_bits() && self.cell == other.cell
    }
}
impl Eq for FloodEntry {}
impl PartialOrd for FloodEntry {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}
impl Ord for FloodEntry {
    fn cmp(&self, other: &Self) -> Ordering {
        other
            .elev
            .total_cmp(&self.elev)
            .then_with(|| other.cell.cmp(&self.cell))
    }
}

struct CurrentRouting {
    receiver: Vec<Option<CellId>>,
    lake_root: Vec<usize>,
}

/// Depression-free Priority-Flood (Barnes et al. 2014) + steepest-descent (O'Callaghan & Mark 1984)
/// routing on the upstream source-site graph.
///
/// Ocean sites are terminals at sea level. Dry-land cells route strictly downhill along the
/// Priority-Flood filled surface so shallow noise depressions and flat coastal plains never
/// truncate continental rivers mid-basin. Each lake selects its lowest-filled boundary outlet
/// (proving acyclicity) and spills when that outlet's raw potential does not exceed the lake
/// surface; topographically closed basins remain endorheic terminals.
fn current_routing(
    terrain: &Terrain,
    surface: &SphericalSurfaceSnapshot,
    water: &AtlasSiteWater,
    lakes: &[AtlasLake],
    cancellation: &BuildCancellation,
) -> Result<CurrentRouting, AtlasGenerationError> {
    let sites = &water.sites;
    let bed = terrain.bed_elevation_m();
    let n = sites.len();
    let potential = |i: usize| match sites[i] {
        Some(AtlasSiteBody::Ocean) => 0.0,
        Some(AtlasSiteBody::Lake { surface_m, .. }) => surface_m,
        None => f64::from(bed[i]),
    };
    let direction = |i: usize| surface.cells()[i].site;

    // 1. Barnes (2014) Priority-Flood from all ocean terminals.
    let mut visited = vec![false; n];
    let mut filled = vec![0.0_f64; n];
    let mut flood_parent = vec![None::<usize>; n];
    let mut heap = BinaryHeap::with_capacity(n / 4);
    for i in 0..n {
        if i % 1024 == 0 {
            super::check_cancelled(cancellation)?;
        }
        if sites[i] == Some(AtlasSiteBody::Ocean) {
            visited[i] = true;
            filled[i] = 0.0;
            if site_neighbors(terrain, i)
                .iter()
                .any(|&j| sites[j] != Some(AtlasSiteBody::Ocean))
            {
                heap.push(FloodEntry { elev: 0.0, cell: i });
            }
        }
    }
    // Fallback for all-land worlds: seed the globally lowest site.
    if heap.is_empty() && n > 0 {
        let lowest = (0..n)
            .min_by(|&a, &b| potential(a).total_cmp(&potential(b)).then(a.cmp(&b)))
            .unwrap_or(0);
        visited[lowest] = true;
        filled[lowest] = potential(lowest);
        heap.push(FloodEntry {
            elev: filled[lowest],
            cell: lowest,
        });
    }

    let mut pops = 0usize;
    while let Some(FloodEntry { elev, cell: u }) = heap.pop() {
        if pops % 1024 == 0 {
            super::check_cancelled(cancellation)?;
        }
        pops += 1;
        for &v in site_neighbors(terrain, u) {
            if visited[v] {
                continue;
            }
            visited[v] = true;
            flood_parent[v] = Some(u);
            let next_elev = potential(v).max(elev + 1.0e-4);
            filled[v] = next_elev;
            heap.push(FloodEntry {
                elev: next_elev,
                cell: v,
            });
        }
    }

    // 2. Assign dry-land receivers via steepest descent on the depression-free filled surface.
    let mut receiver = vec![None; n];
    for i in 0..n {
        if i % 512 == 0 {
            super::check_cancelled(cancellation)?;
        }
        if sites[i].is_some() {
            continue;
        }
        let fi = filled[i];
        let mut best: Option<(usize, f64, f64)> = None;
        for &j in site_neighbors(terrain, i) {
            let is_ocean = sites[j] == Some(AtlasSiteBody::Ocean);
            let fj = if is_ocean { 0.0 } else { filled[j] };
            if !is_ocean && fj >= fi {
                continue;
            }
            let drop = (fi - fj).max(0.0);
            let slope = drop / central_angle(direction(i), direction(j)).max(1.0e-9);
            let better = best.is_none_or(|(bj, bslope, bfj)| {
                slope
                    .total_cmp(&bslope)
                    .then_with(|| bfj.total_cmp(&fj))
                    .then_with(|| bj.cmp(&j))
                    .is_gt()
            });
            if better {
                best = Some((j, slope, fj));
            }
        }
        receiver[i] = best
            .map(|(j, _, _)| CellId::from_raw(j as u32))
            .or_else(|| flood_parent[i].map(|p| CellId::from_raw(p as u32)));
    }

    // 3. Route each lake to its lowest-filled valid non-lake spillway (guaranteed acyclic
    //    because `filled[outlet] < min_{u in lake} filled[u]`). Valid spillways
    //    (`potential(outlet) <= surface_elevation_m`) are filtered before minimizing `filled`
    //    so a slightly higher rim cell with fewer Priority-Flood hops never shadows a true
    //    spillway and falsely turns an exorheic lake into an endorheic sink.
    let mut lake_root = Vec::with_capacity(lakes.len());
    for (lake, record) in lakes.iter().enumerate() {
        let member =
            |i: usize| matches!(sites[i], Some(AtlasSiteBody::Lake { lake: l, .. }) if l == lake);
        let min_lake_filled = (0..n)
            .filter(|&i| member(i))
            .map(|i| filled[i])
            .fold(f64::INFINITY, f64::min);
        let shore_order = |a: &(usize, usize), b: &(usize, usize)| {
            filled[a.1]
                .total_cmp(&filled[b.1])
                .then_with(|| potential(a.1).total_cmp(&potential(b.1)))
                .then(a.cmp(b))
        };
        let valid_spillway = (0..n)
            .filter(|&i| member(i))
            .flat_map(|i| {
                site_neighbors(terrain, i)
                    .iter()
                    .filter(|&&j| {
                        !member(j)
                            && filled[j] < min_lake_filled
                            && potential(j) <= record.surface_elevation_m
                    })
                    .map(move |&j| (i, j))
            })
            .min_by(shore_order);
        let root = if let Some((root, outlet)) = valid_spillway {
            receiver[root] = Some(CellId::from_raw(outlet as u32));
            root
        } else {
            let (root, _) = (0..n)
                .filter(|&i| member(i))
                .flat_map(|i| {
                    site_neighbors(terrain, i)
                        .iter()
                        .filter(|&&j| !member(j))
                        .map(move |&j| (i, j))
                })
                .min_by(shore_order)
                .ok_or_else(|| AtlasGenerationError::Geometry("lake has no shore".into()))?;
            root
        };
        let mut queue = VecDeque::from([root]);
        while let Some(i) = queue.pop_front() {
            for &j in site_neighbors(terrain, i) {
                if j != root && member(j) && receiver[j].is_none() {
                    receiver[j] = Some(CellId::from_raw(i as u32));
                    queue.push_back(j);
                }
            }
        }
        lake_root.push(root);
    }
    Ok(CurrentRouting {
        receiver,
        lake_root,
    })
}

pub(super) fn build_current_runoff(
    terrain: &Terrain,
    surface: &SphericalSurfaceSnapshot,
    water: &AtlasSiteWater,
    fields: &AtlasCellFields,
    lake_cells: &[(usize, usize, f64)],
    lakes: &mut [AtlasLake],
    climate: &GlobalCirculationSnapshot,
    spec: &HydroErosionSpec,
    cancellation: &BuildCancellation,
) -> Result<(Vec<AtlasRiverSegment>, AtlasRunoffBudget), AtlasGenerationError> {
    let CurrentRouting {
        receiver,
        lake_root,
    } = current_routing(terrain, surface, water, lakes, cancellation)?;
    let n = receiver.len();
    let order = upstream_to_downstream_order(&receiver, Some(cancellation))?;
    let mut lake_of_root = vec![None::<usize>; n];
    for (lake, &root) in lake_root.iter().enumerate() {
        lake_of_root[root] = Some(lake);
    }

    let precipitation = climate.fields().monthly_precipitation_mm_day().values();
    let air_temp = climate.fields().monthly_air_temperature_c().values();
    let asr = climate.fields().monthly_absorbed_shortwave_w_m2().values();
    let use_budyko_fu = climate.profile() == ClimateModelProfile::DiagnosticSeasonalV1;

    // Accumulate upstream catchment areas once (static across months).
    let mut drainage_area_km2: Vec<f64> = surface
        .cells()
        .iter()
        .map(|cell| cell.area.get() / 1_000_000.0)
        .collect();
    for &cell in &order {
        let i = cell.raw() as usize;
        if let Some(downstream) = receiver[i] {
            drainage_area_km2[downstream.raw() as usize] += drainage_area_km2[i];
        }
    }

    let mut discharge = vec![0.0_f64; n];
    let mut annual_outflow_sum = vec![0.0_f64; n];
    let mut lake_evap_demand = vec![0.0_f64; lakes.len()];
    let mut budget = AtlasRunoffBudget {
        monthly_runoff_m3_s: [0.0; CLIMATE_MONTH_COUNT],
        monthly_direct_lake_precipitation_m3_s: [0.0; CLIMATE_MONTH_COUNT],
        monthly_ocean_delivery_m3_s: [0.0; CLIMATE_MONTH_COUNT],
        monthly_lake_evaporation_m3_s: [0.0; CLIMATE_MONTH_COUNT],
        monthly_lake_retention_m3_s: [0.0; CLIMATE_MONTH_COUNT],
        monthly_dry_depression_retention_m3_s: [0.0; CLIMATE_MONTH_COUNT],
        monthly_routing_residual_m3_s: [0.0; CLIMATE_MONTH_COUNT],
    };

    for m in 0..CLIMATE_MONTH_COUNT {
        super::check_cancelled(cancellation)?;
        lake_evap_demand.fill(0.0);
        for (cell, slot) in discharge.iter_mut().enumerate() {
            let dry_area = surface.cells()[cell].area.get() * f64::from(fields.dry_fraction[cell]);
            let runoff = if use_budyko_fu {
                let p_mm = f64::from(precipitation[cell][m]);
                let pet_mm = priestley_taylor_pet_mm_day(
                    f64::from(air_temp[cell][m]),
                    f64::from(asr[cell][m]),
                );
                let runoff_fraction = (1.0 - budyko_fu_evaporation_fraction(pet_mm, p_mm)).max(0.0);
                rate_mm_day_to_m3_s(p_mm * runoff_fraction, dry_area)
            } else {
                dry_runoff_rate_m3_s(
                    precipitation[cell][m],
                    dry_area,
                    fields.relative_permeability[cell],
                )
            };
            budget.monthly_runoff_m3_s[m] += runoff;
            *slot = runoff;
        }
        for &(cell, lake, area) in lake_cells {
            let rain = rate_mm_day_to_m3_s(f64::from(precipitation[cell][m]), area);
            lakes[lake].direct_monthly_precipitation_m3_s[m] += rain;
            budget.monthly_direct_lake_precipitation_m3_s[m] += rain;
            discharge[lake_root[lake]] += rain;

            // Priestley & Taylor (1972) open-water evaporation demand on the lake surface.
            let pet_mm =
                priestley_taylor_pet_mm_day(f64::from(air_temp[cell][m]), f64::from(asr[cell][m]));
            lake_evap_demand[lake] += rate_mm_day_to_m3_s(pet_mm, area);
        }

        // Route upstream-to-downstream so lake evaporation reduces outflow before downstream delivery.
        for (pos, &cell) in order.iter().enumerate() {
            if pos % 1024 == 0 {
                super::check_cancelled(cancellation)?;
            }
            let i = cell.raw() as usize;
            let mut outgoing = discharge[i];
            if let Some(lake) = lake_of_root[i] {
                let record = &mut lakes[lake];
                let direct_rain = record.direct_monthly_precipitation_m3_s[m];
                record.resolved_monthly_inflow_m3_s[m] = (outgoing - direct_rain).max(0.0);
                let evap = lake_evap_demand[lake].min(outgoing).max(0.0);
                record.resolved_monthly_evaporation_m3_s[m] = evap;
                budget.monthly_lake_evaporation_m3_s[m] += evap;
                outgoing = (outgoing - evap).max(0.0);
                if receiver[i].is_some() {
                    record.resolved_monthly_outflow_m3_s[m] = outgoing;
                }
            }
            annual_outflow_sum[i] += outgoing;
            if let Some(downstream) = receiver[i] {
                discharge[downstream.raw() as usize] += outgoing;
            } else {
                let terminal = match water.sites[i] {
                    Some(AtlasSiteBody::Ocean) => &mut budget.monthly_ocean_delivery_m3_s,
                    Some(AtlasSiteBody::Lake { .. }) => &mut budget.monthly_lake_retention_m3_s,
                    None => &mut budget.monthly_dry_depression_retention_m3_s,
                };
                terminal[m] += outgoing;
            }
        }
        budget.monthly_routing_residual_m3_s[m] = budget.routing_residual_m3_s(m);
    }

    let is_lake = |i: usize| matches!(water.sites[i], Some(AtlasSiteBody::Lake { .. }));
    // Peel, Finlayson & McMahon (2007) Köppen EF ice-cap criterion: where even the
    // warmest month stays at or below 0 °C, net precipitation discharges as glacial ice
    // (preserving global water balance above) rather than liquid surface rivers.
    let is_perennial_ice = |i: usize| {
        air_temp[i]
            .iter()
            .copied()
            .fold(f32::NEG_INFINITY, f32::max)
            <= 0.0
    };
    let threshold = f64::from(spec.river_discharge_threshold_m3_s());
    let mut published = vec![false; n];
    for i in 0..n {
        if receiver[i].is_some() {
            let mean = annual_outflow_sum[i] / CLIMATE_MONTH_COUNT as f64;
            if mean >= threshold
                && (!is_lake(i) || lake_of_root[i].is_some())
                && !is_perennial_ice(i)
            {
                published[i] = true;
            }
        }
    }

    // Strahler (1957) stream ordering over the published river DAG, propagating orders
    // through intermediate lake cells so lake outflows inherit tributary hierarchy.
    let mut max_in_order = vec![0u8; n];
    let mut max_in_count = vec![0u16; n];
    let mut strahler_order = vec![0u8; n];
    for &cell in &order {
        let i = cell.raw() as usize;
        let ord = if published[i] {
            let o = if max_in_count[i] == 0 {
                1
            } else if max_in_count[i] >= 2 {
                max_in_order[i].saturating_add(1)
            } else {
                max_in_order[i]
            };
            strahler_order[i] = o;
            o
        } else if is_lake(i) && max_in_count[i] > 0 {
            if max_in_count[i] >= 2 {
                max_in_order[i].saturating_add(1)
            } else {
                max_in_order[i]
            }
        } else {
            0
        };
        if ord > 0 {
            if let Some(downstream) = receiver[i] {
                let d = downstream.raw() as usize;
                if ord > max_in_order[d] {
                    max_in_order[d] = ord;
                    max_in_count[d] = 1;
                } else if ord == max_in_order[d] {
                    max_in_count[d] = max_in_count[d].saturating_add(1);
                }
            }
        }
    }

    let mut rivers = Vec::new();
    for i in 0..n {
        if published[i] {
            let downstream = receiver[i].expect("published reach has a receiver");
            let mean = annual_outflow_sum[i] / CLIMATE_MONTH_COUNT as f64;
            rivers.push(AtlasRiverSegment {
                from_cell: i as u32,
                to_cell: downstream.raw(),
                endpoints: [
                    surface.cells()[i].site.components(),
                    surface.cells()[downstream.raw() as usize].site.components(),
                ],
                mean_discharge_m3_s: mean,
                drainage_area_km2: drainage_area_km2[i] as f32,
                strahler_order: strahler_order[i].max(1),
                width_m: hydraulic_river_width_m(mean) as f32,
            });
        }
    }
    Ok((rivers, budget))
}
