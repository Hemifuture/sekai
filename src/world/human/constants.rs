//! Single-source-of-truth constants for the M1 human-geography base layer.
//!
//! Every constant cites its academic/industrial source or empirical measurement
//! in `docs/superpowers/measurements/2026-12-02-human-geography-baseline.md`
//! and `docs/superpowers/specs/2026-12-02-cities-and-roads-m1-m2-design.md`.

/// Identity version for the M1 `HabitatStage` artifact and fingerprint.
///
/// Bump whenever M1 habitability, static land-route costs, or pass detection
/// changes published output (`AGENTS.md` artifact versioning rule).
pub const HUMAN_HABITAT_MODEL_VERSION: u32 = 1;

/// Minimum dry-land fraction required for a cell to be habitable or traversable.
///
/// Cells below this threshold are overwhelmingly covered by fine-bed lakes or
/// marine embayments and receive `HabitabilityVeto::InsufficientDryLand`.
pub const HABITABILITY_MIN_DRY_FRACTION: f32 = 0.05;

/// Köppen–Geiger class index for polar ice cap (`EF`) in
/// `crate::world::natural::classify_koppen_peel_2007`
/// (Peel, Finlayson & McMahon 2007, *HESS* 11, 1633–1644, Table 1).
pub const KOPPEN_ICE_CAP_CLASS: u32 = 14;

/// Annual precipitation split (mm/yr) separating cold desert from temperate
/// grassland inside Whittaker's combined `temperate_grassland_desert` polygon
/// (author prior calibrated to semi-arid climate scale; spec §3.1 & §8.4).
pub const COLD_DESERT_ANNUAL_PRECIP_MM: f64 = 250.0;

/// Annual precipitation split (mm/yr) separating tropical seasonal forest from
/// savanna inside Whittaker's combined `tropical_seasonal_forest_savanna`
/// polygon (spec §3.1).
pub const TROPICAL_MONSOON_ANNUAL_PRECIP_MM: f64 = 1_000.0;

/// Agricultural base habitability for tundra (Civ Atlas `biomes.ts`, Azgaar scale).
pub const HABITABILITY_BIOME_TUNDRA: f32 = 4.0;
/// Agricultural base habitability for boreal forest (Civ Atlas `biomes.ts`).
pub const HABITABILITY_BIOME_BOREAL_FOREST: f32 = 12.0;
/// Agricultural base habitability for cold desert (Civ Atlas `biomes.ts`).
pub const HABITABILITY_BIOME_COLD_DESERT: f32 = 10.0;
/// Agricultural base habitability for temperate grassland (Civ Atlas `biomes.ts`).
pub const HABITABILITY_BIOME_TEMPERATE_GRASSLAND: f32 = 35.0;
/// Agricultural base habitability for woodland/shrubland (Mediterranean prior; spec §3.1).
pub const HABITABILITY_BIOME_WOODLAND_SHRUBLAND: f32 = 65.0;
/// Agricultural base habitability for temperate seasonal forest (Civ Atlas `biomes.ts`, benchmark 100).
pub const HABITABILITY_BIOME_TEMPERATE_SEASONAL_FOREST: f32 = 100.0;
/// Agricultural base habitability for temperate rain forest (Civ Atlas `biomes.ts`).
pub const HABITABILITY_BIOME_TEMPERATE_RAIN_FOREST: f32 = 60.0;
/// Agricultural base habitability for tropical rain forest
/// (Civ Atlas `biomes.ts`, reduced relative to Azgaar for leached tropical soils and disease burden).
pub const HABITABILITY_BIOME_TROPICAL_RAIN_FOREST: f32 = 35.0;
/// Agricultural base habitability for tropical seasonal/monsoon forest (Civ Atlas `biomes.ts`).
pub const HABITABILITY_BIOME_TROPICAL_MONSOON: f32 = 75.0;
/// Agricultural base habitability for savanna (Civ Atlas `biomes.ts`).
pub const HABITABILITY_BIOME_SAVANNA: f32 = 30.0;
/// Agricultural base habitability for subtropical desert (Civ Atlas `biomes.ts`).
pub const HABITABILITY_BIOME_SUBTROPICAL_DESERT: f32 = 4.0;

/// Fixed physical reference river discharge in cubic metres per second.
///
/// Anchored to the default published river floor (`250.2 m³/s` measured on
/// seeds 42 and 27276201; baseline §3) so irrigation does not over-credit tiny streams.
pub const RIVER_DISCHARGE_REF_M3_S: f64 = 250.0;

/// Major-river discharge threshold (`6 × RIVER_DISCHARGE_REF_M3_S = 1,500 m³/s`).
///
/// Mirrors Civ Atlas's `6× threshold` ratio and sits at the Strahler 1/2
/// boundary (`p60–p65`, channel width `~190 m`) on Sekai's baseline worlds (§3).
pub const MAJOR_RIVER_DISCHARGE_M3_S: f64 = 6.0 * RIVER_DISCHARGE_REF_M3_S;

/// Logarithmic multiplier for river freshwater habitability (Civ Atlas `habitat.ts`).
pub const HABITABILITY_RIVER_LOG_SCALE: f64 = 12.0;
/// Cap on direct river freshwater habitability before arid-climate weighting (Civ Atlas `habitat.ts`).
pub const HABITABILITY_RIVER_MAX_BONUS: f32 = 40.0;
/// Spillover fraction applied when a dry land cell borders a river cell at 136 km scale (Civ Atlas `habitat.ts`).
pub const HABITABILITY_RIVER_NEIGHBOR_FACTOR: f32 = 0.75;

/// Annual precipitation (mm/yr) below which river irrigation receives full weight `1.0`
/// (Civ Atlas `habitat.ts`).
pub const IRRIGATION_ARID_PRECIP_MM: f64 = 600.0;
/// Annual precipitation (mm/yr) above which river irrigation weight bottoms out at
/// [`IRRIGATION_HUMID_WEIGHT`] (Civ Atlas `habitat.ts`).
pub const IRRIGATION_HUMID_PRECIP_MM: f64 = 2_000.0;
/// Minimum river-irrigation weight in very wet climates (Civ Atlas `habitat.ts`).
pub const IRRIGATION_HUMID_WEIGHT: f32 = 0.35;

/// Alluvial plain bonus near major lowland rivers (Civ Atlas `habitat.ts`).
pub const HABITABILITY_ALLUVIAL_BONUS: f32 = 18.0;
/// Maximum exposed elevation (m) eligible for the alluvial plain bonus (Civ Atlas `habitat.ts`).
pub const ALLUVIAL_MAX_ELEVATION_M: f32 = 250.0;
/// Maximum cell mean slope (m/km) eligible for the alluvial plain bonus (Civ Atlas `habitat.ts`).
pub const ALLUVIAL_MAX_MEAN_SLOPE_M_PER_KM: f32 = 3.0;

/// Open (outflowing freshwater) lakeside habitability bonus (Azgaar `population-generator.ts` / Civ Atlas).
pub const HABITABILITY_OPEN_LAKE_BONUS: f32 = 30.0;
/// Closed (endorheic / saline) lakeside habitability bonus (Azgaar `population-generator.ts`).
pub const HABITABILITY_CLOSED_LAKE_BONUS: f32 = 10.0;
/// Minimum cell mean annual air temperature (°C) for unfrozen lakeside habitability bonus.
pub const LAKE_UNFROZEN_MIN_MAT_C: f32 = -2.0;

/// Standard seawater freezing point (°C) at 35 PSU (UNESCO 1978 / Millero 1978),
/// shared with future M3 sea-ice navigability checks.
pub const SEAWATER_FREEZING_POINT_C: f32 = -1.8;
/// Minimum ice-free months per year on at least one adjacent ocean cell for an
/// unfrozen-coast bonus (author prior; spec §3.1 & §8.4).
pub const COAST_MIN_ICE_FREE_MONTHS: u8 = 6;

/// Base unfrozen-coast habitability bonus (Azgaar / Civ Atlas).
pub const HABITABILITY_COAST_BONUS: f32 = 5.0;
/// Natural-harbor proxy bonus when a coastal cell has exactly 1 ocean neighbor
/// (Azgaar `harbor === 1` / Civ Atlas `seaN === 1`; 30–33% coastal share at 136 km, spec §8.4).
pub const HABITABILITY_NATURAL_HARBOR_BONUS: f32 = 20.0;
/// River-mouth coastal habitability bonus (Azgaar / Civ Atlas).
pub const HABITABILITY_ESTUARY_BONUS: f32 = 15.0;

/// Elevation penalty divisor in metres per habitability point (Civ Atlas `habitat.ts`).
pub const HABITABILITY_ELEVATION_PENALTY_DIVISOR_M: f32 = 150.0;
/// Mean-slope penalty multiplier in habitability points per (m/km) (Civ Atlas `habitat.ts`).
pub const HABITABILITY_SLOPE_PENALTY_PER_M_PER_KM: f32 = 1.6;
/// Maximum slope penalty deducted from habitability (Civ Atlas `habitat.ts`).
pub const HABITABILITY_SLOPE_PENALTY_MAX: f32 = 30.0;

/// Exact theoretical upper bound of `evaluate_cell_habitability`, computed as
/// the sum of every positive component cap so field validation never rejects a
/// physically valid cell (`100 + 40 + 18 + 30 + 5 + 20 + 15 = 228.0`).
pub const HABITABILITY_THEORETICAL_MAX: f32 = HABITABILITY_BIOME_TEMPERATE_SEASONAL_FOREST
    + HABITABILITY_RIVER_MAX_BONUS
    + HABITABILITY_ALLUVIAL_BONUS
    + HABITABILITY_OPEN_LAKE_BONUS
    + HABITABILITY_COAST_BONUS
    + HABITABILITY_NATURAL_HARBOR_BONUS
    + HABITABILITY_ESTUARY_BONUS;

/// Default sequential palette upper bound for displaying habitability
/// (`~p99` on baseline seeds 42 and 27276201 is `143–149`; baseline §4).
pub const HABITABILITY_DISPLAY_MAX: f32 = 150.0;

/// Macro-grid reference slope `s_c` (m/km) for the Herzog (2013, 2014)
/// quadratic slope factor `1 + (s / s_c)^2`.
///
/// Calibrated to `~p82` of land-land edge slopes on the 136 km spherical
/// Voronoi mesh (seeds 42 & 27276201: `p50=0.57–0.62`, `p75=1.62–1.76`,
/// `p90=4.03–4.07 m/km`; baseline §2; matches Civ Atlas `SLOPE_REF = 2.5`).
pub const LAND_SLOPE_REF_M_PER_KM: f64 = 2.5;
/// Maximum multiplier from the quadratic slope factor (Civ Atlas `routes.ts`).
pub const LAND_SLOPE_FACTOR_MAX: f64 = 40.0;
/// High-altitude hypoxia/cold impedance scale in metres (`1 + max(0, z_mean) / 3000`;
/// Civ Atlas `routes.ts`, author prior per spec §8.4).
pub const LAND_ALTITUDE_SCALE_M: f64 = 3_000.0;

/// Biome road-building / movement impedance multiplier (`1.0..=1.5`, Civ Atlas `routes.ts`).
pub const LAND_BIOME_IMPEDANCE_OPEN: f64 = 1.0;
/// Biome impedance for tropical seasonal forest and savanna.
pub const LAND_BIOME_IMPEDANCE_MONSOON: f64 = 1.1;
/// Biome impedance for boreal forest and temperate rain forest.
pub const LAND_BIOME_IMPEDANCE_CONIFER: f64 = 1.2;
/// Biome impedance for desert and tundra.
pub const LAND_BIOME_IMPEDANCE_ARID_TUNDRA: f64 = 1.35;
/// Biome impedance for dense tropical rain forest.
pub const LAND_BIOME_IMPEDANCE_TROPICAL_RAINFOREST: f64 = 1.5;

/// Minimum exposed elevation (m) for a cell to qualify as a mountain pass
/// (Maxwell 1870 / Peucker & Douglas 1975 4-arm topological saddle; baseline §5–§6).
pub const PASS_MIN_ELEVATION_M: f32 = 600.0;
/// Minimum flanking ridge prominence (m) on both strong high arms (baseline §6).
pub const PASS_MIN_RIDGE_PROMINENCE_M: f32 = 150.0;
/// Minimum flanking valley drop (m) on both strong low arms (baseline §6).
pub const PASS_MIN_VALLEY_DROP_M: f32 = 120.0;
