//! Pure presentation compositor for Imhof-style cartographic hillshade,
//! multi-selected semi-transparent data overlays, and Voronoi-edge isolines.
//!
//! Emits two RGBA slots per Voronoi cell — `[cell * 2 + 0]` (fine-LOD dry land)
//! and `[cell * 2 + 1]` (fine-LOD water) — so coastal peninsulas, islands, and
//! bays follow the amplified LOD subdivision shoreline with 100% coverage and
//! zero cross-coastline bleed.

use crate::app::PublishedSphericalPresentation;
use crate::view::{
    built_in_palette, category_color, sample_palette, CompositeOverlayLayer, PaletteId,
    ARIDITY_INDEX_DISPLAY_MAX, BUDYKO_RUNOFF_DISPLAY_MAX_MM_YR, EADY_STORM_DISPLAY_MAX_PER_DAY,
    MONSOON_REVERSAL_DISPLAY_MAX_M_S, PRECIPITATION_DISPLAY_MAX_MM_YR,
    PRESSURE_HEIGHT_DISPLAY_RADIUS_M, SSH_ANOMALY_DISPLAY_RADIUS_M, SST_ANOMALY_DISPLAY_RADIUS_C,
    TEMPERATURE_DISPLAY_MAX_C, TEMPERATURE_DISPLAY_MIN_C, TERRAIN_SLOPE_DISPLAY_MAX_DEG,
    WATER_BALANCE_DISPLAY_RADIUS_MM_YR,
};
use crate::world::natural::{
    circulation_annual_orographic_precipitation_mm_field_id,
    circulation_annual_precipitation_mm_field_id, circulation_aridity_index_field_id,
    circulation_budyko_runoff_mm_field_id, circulation_eady_storm_activity_per_day_field_id,
    circulation_july_pressure_height_m_field_id, circulation_koppen_climate_field_id,
    circulation_mean_air_temperature_c_field_id, circulation_mean_relative_humidity_pct_field_id,
    circulation_monsoon_reversal_m_s_field_id, circulation_sea_surface_height_anomaly_m_field_id,
    circulation_sst_zonal_anomaly_c_field_id, circulation_water_balance_mm_field_id,
    classify_koppen_peel_2007, potential_biome_field_id, saturation_specific_humidity_kg_kg,
    surface_elevation_m_field_id, surface_terrain_slope_deg_field_id, surface_water_kind_field_id,
    SurfaceWaterKind, CLIMATE_MONTH_COUNT,
};
use crate::world::spatial::{canonical_east_north_basis, SphericalSurfaceSnapshot};

/// Swiss-atlas directional illumination (azimuth 315° NW, altitude 40°) with
/// Imhof aerial-perspective warm highlights and cool slate-indigo shadows.
const HILLSHADE_SUN_ELEV_RAD: f64 = 40.0 * std::f64::consts::PI / 180.0;
const HILLSHADE_VERTICAL_EXAGGERATION: f64 = 20.0;
const HILLSHADE_HIGHLIGHT_RGB: [f32; 3] = [0.95, 0.92, 0.84];
const HILLSHADE_SHADOW_RGB: [f32; 3] = [0.04, 0.06, 0.11];
const OCEAN_HILLSHADE_SCALE: f32 = 0.32;

/// Sea-ice freezing point of standard seawater (°C) for seasonal ice cover mask.
const SEA_ICE_FREEZING_C: f32 = -1.8;
const SNOW_COVER_RGB: [f32; 3] = [0.82, 0.85, 0.87];
const SEA_ICE_RGB: [f32; 3] = [0.72, 0.80, 0.86];

/// Muted glacial-ice 0 °C isotherm color and subtle warm-sepia elevation contour color.
const FROST_ISOLINE_COLOR: [f32; 4] = [0.74, 0.84, 0.90, 0.86];
const FROST_ISOLINE_WIDTH_PX: f32 = 1.75;
const ELEVATION_CONTOUR_COLOR: [f32; 4] = [0.16, 0.13, 0.10, 0.46];
const ELEVATION_CONTOUR_WIDTH_PX: f32 = 1.05;
const ELEVATION_CONTOUR_LEVELS_M: [f32; 2] = [1_500.0, 3_000.0];

/// Porter-Duff source-over accumulation in premultiplied linear RGBA.
#[inline]
fn composite_over(acc: &mut [f32; 4], rgb: [f32; 3], alpha: f32) {
    let a = alpha.clamp(0.0, 1.0);
    if a <= 1e-5 {
        return;
    }
    let inv = 1.0 - a;
    acc[0] = rgb[0] * a + acc[0] * inv;
    acc[1] = rgb[1] * a + acc[1] * inv;
    acc[2] = rgb[2] * a + acc[2] * inv;
    acc[3] = a + acc[3] * inv;
}

/// Computes full-strength per-cell Imhof cartographic hillshade (`[r, g, b, alpha]`
/// straight linear RGBA) from the spherical Voronoi least-squares elevation gradient.
/// Water leaves modulate alpha by `OCEAN_HILLSHADE_SCALE` during compositing.
pub(crate) fn compute_hillshade_rgba(
    surface: &SphericalSurfaceSnapshot,
    elevation_m: &[f32],
) -> Vec<[f32; 4]> {
    let n = surface.cells().len();
    if elevation_m.len() != n {
        return vec![[0.0; 4]; n];
    }
    let radius_m = surface.radius().get();
    let (sin_el, cos_el) = HILLSHADE_SUN_ELEV_RAD.sin_cos();
    let inv_sqrt2 = std::f64::consts::FRAC_1_SQRT_2;
    let sun_e = -cos_el * inv_sqrt2;
    let sun_n = cos_el * inv_sqrt2;
    let sun_z = sin_el;

    let mut sxx = vec![0.0_f64; n];
    let mut sxy = vec![0.0_f64; n];
    let mut syy = vec![0.0_f64; n];
    let mut sxz = vec![0.0_f64; n];
    let mut syz = vec![0.0_f64; n];

    let cells = surface.cells();
    let bases: Vec<([f64; 3], [f64; 3])> = cells
        .iter()
        .map(|cell| canonical_east_north_basis(cell.centroid))
        .collect();

    for edge in surface.edges() {
        let a = edge.cells[0].raw() as usize;
        let b = edge.cells[1].raw() as usize;
        let za = f64::from(elevation_m[a]);
        let zb = f64::from(elevation_m[b]);
        if !za.is_finite() || !zb.is_finite() {
            continue;
        }
        let pa = cells[a].centroid.components();
        let pb = cells[b].centroid.components();
        let dp_ab = [pb[0] - pa[0], pb[1] - pa[1], pb[2] - pa[2]];
        let (ea, na) = bases[a];
        let dxa = (dp_ab[0] * ea[0] + dp_ab[1] * ea[1] + dp_ab[2] * ea[2]) * radius_m;
        let dya = (dp_ab[0] * na[0] + dp_ab[1] * na[1] + dp_ab[2] * na[2]) * radius_m;
        let dza = zb - za;
        sxx[a] += dxa * dxa;
        sxy[a] += dxa * dya;
        syy[a] += dya * dya;
        sxz[a] += dxa * dza;
        syz[a] += dya * dza;

        let (eb, nb) = bases[b];
        let dxb = (-dp_ab[0] * eb[0] - dp_ab[1] * eb[1] - dp_ab[2] * eb[2]) * radius_m;
        let dyb = (-dp_ab[0] * nb[0] - dp_ab[1] * nb[1] - dp_ab[2] * nb[2]) * radius_m;
        let dzb = za - zb;
        sxx[b] += dxb * dxb;
        sxy[b] += dxb * dyb;
        syy[b] += dyb * dyb;
        sxz[b] += dxb * dzb;
        syz[b] += dyb * dzb;
    }

    let mut out = vec![[0.0_f32; 4]; n];
    for idx in 0..n {
        let det = sxx[idx] * syy[idx] - sxy[idx] * sxy[idx];
        if det.abs() <= 1e-12 {
            continue;
        }
        let dz_dx = (syy[idx] * sxz[idx] - sxy[idx] * syz[idx]) / det;
        let dz_dy = (sxx[idx] * syz[idx] - sxy[idx] * sxz[idx]) / det;
        let gx = -dz_dx * HILLSHADE_VERTICAL_EXAGGERATION;
        let gy = -dz_dy * HILLSHADE_VERTICAL_EXAGGERATION;
        let inv_len = 1.0 / (gx * gx + gy * gy + 1.0).sqrt();
        let dot = (gx * sun_e + gy * sun_n + sun_z) * inv_len;
        let delta = (dot - sun_z) as f32;
        if delta > 0.0 {
            let alpha = (delta * 0.72).clamp(0.0, 0.25);
            out[idx] = [
                HILLSHADE_HIGHLIGHT_RGB[0],
                HILLSHADE_HIGHLIGHT_RGB[1],
                HILLSHADE_HIGHLIGHT_RGB[2],
                alpha,
            ];
        } else {
            let alpha = ((-delta) * 0.92).clamp(0.0, 0.42);
            out[idx] = [
                HILLSHADE_SHADOW_RGB[0],
                HILLSHADE_SHADOW_RGB[1],
                HILLSHADE_SHADOW_RGB[2],
                alpha,
            ];
        }
    }
    out
}

/// Builds the dual-slot per-cell linear RGBA composite buffer (`2 * cell_count`):
/// - `[cell * 2 + 0]` = fine-LOD dry-land composite (land + global layers + full hillshade)
/// - `[cell * 2 + 1]` = fine-LOD water composite (ocean + global layers + subtle bathymetry hillshade)
///
/// Returns `None` when neither hillshade nor any translucent layer is active.
pub(crate) fn build_composite_overlay_rgba(
    presentation: &PublishedSphericalPresentation,
    active_layers: &[CompositeOverlayLayer],
    layer_opacity: f32,
    hillshade_enabled: bool,
    selected_month: Option<usize>,
    cached_hillshade: Option<&[[f32; 4]]>,
) -> Option<Vec<[f32; 4]>> {
    if !hillshade_enabled && active_layers.is_empty() {
        return None;
    }
    let surface = presentation.document().surface_for_ui();
    let n = surface.cells().len();
    let Ok(catalog) = presentation.document().catalog_for_ui() else {
        return None;
    };
    let climate = presentation.document().climate_snapshot();

    let water_kinds = catalog
        .get(&surface_water_kind_field_id())
        .and_then(|e| e.view())
        .and_then(|v| v.category_values());
    let elevation = catalog
        .get(&surface_elevation_m_field_id())
        .and_then(|e| e.view())
        .and_then(|v| v.scalar_values());
    let is_ocean: Vec<bool> = (0..n)
        .map(|i| {
            if let Some(wk) = water_kinds {
                wk[i] == SurfaceWaterKind::Ocean as u32
            } else if let Some(el) = elevation {
                el[i] < 0.0
            } else {
                false
            }
        })
        .collect();

    let computed_hillshade;
    let hillshade: Option<&[[f32; 4]]> = if hillshade_enabled {
        if let Some(cached) = cached_hillshade.filter(|h| h.len() == n) {
            Some(cached)
        } else if let Some(el) = elevation {
            computed_hillshade = compute_hillshade_rgba(surface, el);
            Some(&computed_hillshade)
        } else {
            None
        }
    } else {
        None
    };

    let month_idx = selected_month.map(|m| m.min(CLIMATE_MONTH_COUNT - 1));
    let monthly_sst_zonal = if active_layers.contains(&CompositeOverlayLayer::SstAnomaly) {
        if let (Some(m), Some(clim)) = (month_idx, climate) {
            Some(zonal_mean_sst_for_month(surface, clim, &is_ocean, m))
        } else {
            None
        }
    } else {
        None
    };

    // Dual-slot premultiplied accumulator: [i * 2 + 0] = Land, [i * 2 + 1] = Water.
    let mut accum = vec![[0.0_f32; 4]; n * 2];
    let opacity = layer_opacity.clamp(0.10, 0.95);

    let scalar_slice = |id| {
        catalog
            .get(&id)
            .and_then(|e| e.view())
            .and_then(|v| v.scalar_values())
    };
    let category_slice = |id| {
        catalog
            .get(&id)
            .and_then(|e| e.view())
            .and_then(|v| v.category_values())
    };

    let normalize = |v: f32, lo: f32, hi: f32| -> f32 {
        if hi <= lo || !v.is_finite() {
            0.5
        } else {
            ((v - lo) / (hi - lo)).clamp(0.0, 1.0)
        }
    };

    for &layer in active_layers {
        match layer {
            CompositeOverlayLayer::Temperature => {
                let pal = built_in_palette(PaletteId::Temperature);
                if let (Some(m), Some(clim)) = (month_idx, climate) {
                    let temps = clim.fields().monthly_air_temperature_c().values();
                    for i in 0..n {
                        let c = sample_palette(
                            pal,
                            normalize(
                                temps[i][m],
                                TEMPERATURE_DISPLAY_MIN_C,
                                TEMPERATURE_DISPLAY_MAX_C,
                            ),
                        )
                        .components();
                        composite_over(&mut accum[i * 2], [c[0], c[1], c[2]], opacity);
                        composite_over(&mut accum[i * 2 + 1], [c[0], c[1], c[2]], opacity);
                    }
                } else if let Some(vals) =
                    scalar_slice(circulation_mean_air_temperature_c_field_id())
                {
                    for i in 0..n {
                        let c = sample_palette(
                            pal,
                            normalize(
                                vals[i],
                                TEMPERATURE_DISPLAY_MIN_C,
                                TEMPERATURE_DISPLAY_MAX_C,
                            ),
                        )
                        .components();
                        composite_over(&mut accum[i * 2], [c[0], c[1], c[2]], opacity);
                        composite_over(&mut accum[i * 2 + 1], [c[0], c[1], c[2]], opacity);
                    }
                }
            }
            CompositeOverlayLayer::Precipitation => {
                let pal = built_in_palette(PaletteId::Precipitation);
                if let (Some(m), Some(clim)) = (month_idx, climate) {
                    let precip = clim.fields().monthly_precipitation_mm_day().values();
                    for i in 0..n {
                        let annual_rate = (precip[i][m] * 365.0).max(0.0);
                        let c = sample_palette(
                            pal,
                            normalize(annual_rate, 0.0, PRECIPITATION_DISPLAY_MAX_MM_YR),
                        )
                        .components();
                        composite_over(&mut accum[i * 2], [c[0], c[1], c[2]], opacity);
                        composite_over(&mut accum[i * 2 + 1], [c[0], c[1], c[2]], opacity);
                    }
                } else if let Some(vals) =
                    scalar_slice(circulation_annual_precipitation_mm_field_id())
                {
                    for i in 0..n {
                        let c = sample_palette(
                            pal,
                            normalize(vals[i], 0.0, PRECIPITATION_DISPLAY_MAX_MM_YR),
                        )
                        .components();
                        composite_over(&mut accum[i * 2], [c[0], c[1], c[2]], opacity);
                        composite_over(&mut accum[i * 2 + 1], [c[0], c[1], c[2]], opacity);
                    }
                }
            }
            CompositeOverlayLayer::Koppen => {
                // Land slot ONLY — always classified as dry-land Köppen (1..=14) so
                // fine-LOD coastal peninsulas and islands never have holes.
                let pal = built_in_palette(PaletteId::Koppen);
                let cats = category_slice(circulation_koppen_climate_field_id());
                for i in 0..n {
                    let mut cat = cats.map_or(0, |slice| slice[i]);
                    if cat == 0 {
                        if let Some(clim) = climate {
                            let lat_rad = surface.cells()[i].centroid.components()[2]
                                .clamp(-1.0, 1.0)
                                .asin();
                            cat = classify_koppen_peel_2007(
                                false,
                                lat_rad,
                                &clim.fields().monthly_air_temperature_c().values()[i],
                                &clim.fields().monthly_precipitation_mm_day().values()[i],
                            );
                        }
                    }
                    if cat != 0 {
                        let c = category_color(cat, pal).components();
                        composite_over(&mut accum[i * 2], [c[0], c[1], c[2]], opacity);
                    }
                }
            }
            CompositeOverlayLayer::Biome => {
                // Land slot ONLY — PotentialVegetation is defined for every cell.
                let pal = built_in_palette(PaletteId::Biome);
                if let Some(cats) = category_slice(potential_biome_field_id()) {
                    for i in 0..n {
                        let c = category_color(cats[i], pal).components();
                        composite_over(&mut accum[i * 2], [c[0], c[1], c[2]], opacity);
                    }
                }
            }
            CompositeOverlayLayer::SnowIce => {
                // Land slot uses air temperature snow cover; Water slot uses SST sea-ice!
                if let Some(clim) = climate {
                    let temps = clim.fields().monthly_air_temperature_c().values();
                    let ssts = clim.fields().monthly_sea_surface_temperature_c().values();
                    let m = month_idx.unwrap_or(0);
                    for i in 0..n {
                        let t = if month_idx.is_some() {
                            temps[i][m]
                        } else {
                            temps[i].iter().copied().sum::<f32>() / CLIMATE_MONTH_COUNT as f32
                        };
                        if t <= 0.0 {
                            let strength = ((-t) / 10.0).clamp(0.25, 1.0);
                            composite_over(
                                &mut accum[i * 2],
                                SNOW_COVER_RGB,
                                opacity * 0.95 * strength,
                            );
                        }
                        let sst = if month_idx.is_some() {
                            ssts[i][m]
                        } else {
                            ssts[i].iter().copied().sum::<f32>() / CLIMATE_MONTH_COUNT as f32
                        };
                        if sst <= SEA_ICE_FREEZING_C {
                            let strength = ((SEA_ICE_FREEZING_C - sst) / 3.0).clamp(0.35, 1.0);
                            composite_over(
                                &mut accum[i * 2 + 1],
                                SEA_ICE_RGB,
                                opacity * 0.95 * strength,
                            );
                        }
                    }
                }
            }
            CompositeOverlayLayer::Aridity => {
                // Land slot ONLY — computed for every cell so coastal land has 100% coverage.
                let pal = built_in_palette(PaletteId::Precipitation);
                if let Some(vals) = scalar_slice(circulation_aridity_index_field_id()) {
                    for i in 0..n {
                        let c =
                            sample_palette(pal, normalize(vals[i], 0.0, ARIDITY_INDEX_DISPLAY_MAX))
                                .components();
                        composite_over(&mut accum[i * 2], [c[0], c[1], c[2]], opacity);
                    }
                }
            }
            CompositeOverlayLayer::RelativeHumidity => {
                let pal = built_in_palette(PaletteId::Precipitation);
                if let (Some(m), Some(clim)) = (month_idx, climate) {
                    let q = clim.fields().monthly_specific_humidity().values();
                    let t = clim.fields().monthly_air_temperature_c().values();
                    for i in 0..n {
                        let q_sat = saturation_specific_humidity_kg_kg(f64::from(t[i][m]));
                        let rh = if q_sat > 1e-9 {
                            (f64::from(q[i][m]) / q_sat * 100.0).clamp(0.0, 100.0) as f32
                        } else {
                            0.0
                        };
                        let c = sample_palette(pal, normalize(rh, 0.0, 100.0)).components();
                        composite_over(&mut accum[i * 2], [c[0], c[1], c[2]], opacity);
                        composite_over(&mut accum[i * 2 + 1], [c[0], c[1], c[2]], opacity);
                    }
                } else if let Some(vals) =
                    scalar_slice(circulation_mean_relative_humidity_pct_field_id())
                {
                    for i in 0..n {
                        let c = sample_palette(pal, normalize(vals[i], 0.0, 100.0)).components();
                        composite_over(&mut accum[i * 2], [c[0], c[1], c[2]], opacity);
                        composite_over(&mut accum[i * 2 + 1], [c[0], c[1], c[2]], opacity);
                    }
                }
            }
            CompositeOverlayLayer::WaterBalance => {
                let pal = built_in_palette(PaletteId::Anomaly);
                if let Some(vals) = scalar_slice(circulation_water_balance_mm_field_id()) {
                    for i in 0..n {
                        let c = sample_palette(
                            pal,
                            normalize(
                                vals[i],
                                -WATER_BALANCE_DISPLAY_RADIUS_MM_YR,
                                WATER_BALANCE_DISPLAY_RADIUS_MM_YR,
                            ),
                        )
                        .components();
                        composite_over(&mut accum[i * 2], [c[0], c[1], c[2]], opacity);
                        composite_over(&mut accum[i * 2 + 1], [c[0], c[1], c[2]], opacity);
                    }
                }
            }
            CompositeOverlayLayer::Runoff => {
                // Land slot ONLY — potential Budyko runoff defined for every cell.
                let pal = built_in_palette(PaletteId::Precipitation);
                if let Some(vals) = scalar_slice(circulation_budyko_runoff_mm_field_id()) {
                    for i in 0..n {
                        let c = sample_palette(
                            pal,
                            normalize(vals[i], 0.0, BUDYKO_RUNOFF_DISPLAY_MAX_MM_YR),
                        )
                        .components();
                        composite_over(&mut accum[i * 2], [c[0], c[1], c[2]], opacity);
                    }
                }
            }
            CompositeOverlayLayer::OrographicRain => {
                // Land slot ONLY.
                let pal = built_in_palette(PaletteId::Precipitation);
                if let Some(vals) =
                    scalar_slice(circulation_annual_orographic_precipitation_mm_field_id())
                {
                    for i in 0..n {
                        let c = sample_palette(
                            pal,
                            normalize(vals[i], 0.0, PRECIPITATION_DISPLAY_MAX_MM_YR),
                        )
                        .components();
                        composite_over(&mut accum[i * 2], [c[0], c[1], c[2]], opacity);
                    }
                }
            }
            CompositeOverlayLayer::MonsoonReversal => {
                let pal = built_in_palette(PaletteId::Sequential);
                if let Some(vals) = scalar_slice(circulation_monsoon_reversal_m_s_field_id()) {
                    for i in 0..n {
                        let c = sample_palette(
                            pal,
                            normalize(vals[i], 0.0, MONSOON_REVERSAL_DISPLAY_MAX_M_S),
                        )
                        .components();
                        composite_over(&mut accum[i * 2], [c[0], c[1], c[2]], opacity);
                        composite_over(&mut accum[i * 2 + 1], [c[0], c[1], c[2]], opacity);
                    }
                }
            }
            CompositeOverlayLayer::PressureHeight => {
                let pal = built_in_palette(PaletteId::Anomaly);
                if let (Some(m), Some(clim)) = (month_idx, climate) {
                    let h = clim
                        .fields()
                        .monthly_lower_atmosphere_height_anomaly_m()
                        .values();
                    for i in 0..n {
                        let c = sample_palette(
                            pal,
                            normalize(
                                h[i][m],
                                -PRESSURE_HEIGHT_DISPLAY_RADIUS_M,
                                PRESSURE_HEIGHT_DISPLAY_RADIUS_M,
                            ),
                        )
                        .components();
                        composite_over(&mut accum[i * 2], [c[0], c[1], c[2]], opacity);
                        composite_over(&mut accum[i * 2 + 1], [c[0], c[1], c[2]], opacity);
                    }
                } else if let Some(vals) =
                    scalar_slice(circulation_july_pressure_height_m_field_id())
                {
                    for i in 0..n {
                        let c = sample_palette(
                            pal,
                            normalize(
                                vals[i],
                                -PRESSURE_HEIGHT_DISPLAY_RADIUS_M,
                                PRESSURE_HEIGHT_DISPLAY_RADIUS_M,
                            ),
                        )
                        .components();
                        composite_over(&mut accum[i * 2], [c[0], c[1], c[2]], opacity);
                        composite_over(&mut accum[i * 2 + 1], [c[0], c[1], c[2]], opacity);
                    }
                }
            }
            CompositeOverlayLayer::StormTrack => {
                let pal = built_in_palette(PaletteId::Sequential);
                if let Some(vals) = scalar_slice(circulation_eady_storm_activity_per_day_field_id())
                {
                    for i in 0..n {
                        let c = sample_palette(
                            pal,
                            normalize(vals[i], 0.0, EADY_STORM_DISPLAY_MAX_PER_DAY),
                        )
                        .components();
                        composite_over(&mut accum[i * 2], [c[0], c[1], c[2]], opacity);
                        composite_over(&mut accum[i * 2 + 1], [c[0], c[1], c[2]], opacity);
                    }
                }
            }
            CompositeOverlayLayer::SstAnomaly => {
                // Water slot ONLY — coastal bays inside coarse-land cells inherit coastal SST!
                let pal = built_in_palette(PaletteId::Anomaly);
                if let (Some(m), Some(clim), Some(zonal)) = (month_idx, climate, &monthly_sst_zonal)
                {
                    let ssts = clim.fields().monthly_sea_surface_temperature_c().values();
                    for i in 0..n {
                        let band = latitude_band(surface.cells()[i].centroid.components()[2]);
                        let anom = ssts[i][m] - zonal[band];
                        let c = sample_palette(
                            pal,
                            normalize(
                                anom,
                                -SST_ANOMALY_DISPLAY_RADIUS_C,
                                SST_ANOMALY_DISPLAY_RADIUS_C,
                            ),
                        )
                        .components();
                        composite_over(&mut accum[i * 2 + 1], [c[0], c[1], c[2]], opacity);
                    }
                } else if let Some(vals) = scalar_slice(circulation_sst_zonal_anomaly_c_field_id())
                {
                    for i in 0..n {
                        let c = sample_palette(
                            pal,
                            normalize(
                                vals[i],
                                -SST_ANOMALY_DISPLAY_RADIUS_C,
                                SST_ANOMALY_DISPLAY_RADIUS_C,
                            ),
                        )
                        .components();
                        composite_over(&mut accum[i * 2 + 1], [c[0], c[1], c[2]], opacity);
                    }
                }
            }
            CompositeOverlayLayer::SshAnomaly => {
                // Water slot ONLY.
                let pal = built_in_palette(PaletteId::Anomaly);
                if let Some(vals) =
                    scalar_slice(circulation_sea_surface_height_anomaly_m_field_id())
                {
                    for i in 0..n {
                        let c = sample_palette(
                            pal,
                            normalize(
                                vals[i],
                                -SSH_ANOMALY_DISPLAY_RADIUS_M,
                                SSH_ANOMALY_DISPLAY_RADIUS_M,
                            ),
                        )
                        .components();
                        composite_over(&mut accum[i * 2 + 1], [c[0], c[1], c[2]], opacity);
                    }
                }
            }
            CompositeOverlayLayer::TerrainSlope => {
                // Land slot ONLY.
                let pal = built_in_palette(PaletteId::Sequential);
                if let Some(vals) = scalar_slice(surface_terrain_slope_deg_field_id()) {
                    for i in 0..n {
                        let c = sample_palette(
                            pal,
                            normalize(vals[i], 0.0, TERRAIN_SLOPE_DISPLAY_MAX_DEG),
                        )
                        .components();
                        composite_over(&mut accum[i * 2], [c[0], c[1], c[2]], opacity);
                    }
                }
            }
        }
    }

    if let Some(hs) = hillshade {
        for i in 0..n {
            let h = hs[i];
            composite_over(&mut accum[i * 2], [h[0], h[1], h[2]], h[3]);
            composite_over(
                &mut accum[i * 2 + 1],
                [h[0], h[1], h[2]],
                h[3] * OCEAN_HILLSHADE_SCALE,
            );
        }
    }

    // Unpremultiply for straight-alpha GPU blend state.
    for acc in &mut accum {
        let a = acc[3];
        if a > 1e-5 {
            acc[0] = (acc[0] / a).clamp(0.0, 1.0);
            acc[1] = (acc[1] / a).clamp(0.0, 1.0);
            acc[2] = (acc[2] / a).clamp(0.0, 1.0);
        } else {
            *acc = [0.0; 4];
        }
    }
    Some(accum)
}

/// Extracts discrete Voronoi-edge cartographic isolines:
/// - 0 °C freezing isotherm (dynamic with `selected_month`)
/// - 1,500 m & 3,000 m highland contours on dry land.
pub(crate) fn build_isoline_edge_styles(
    presentation: &PublishedSphericalPresentation,
    selected_month: Option<usize>,
) -> Vec<Option<([f32; 4], f32)>> {
    let surface = presentation.document().surface_for_ui();
    let edge_count = surface.edges().len();
    let mut styles = vec![None; edge_count];
    let Ok(catalog) = presentation.document().catalog_for_ui() else {
        return styles;
    };
    let climate = presentation.document().climate_snapshot();
    let water_kinds = catalog
        .get(&surface_water_kind_field_id())
        .and_then(|e| e.view())
        .and_then(|v| v.category_values());
    let elevation = catalog
        .get(&surface_elevation_m_field_id())
        .and_then(|e| e.view())
        .and_then(|v| v.scalar_values());
    let annual_temp = catalog
        .get(&circulation_mean_air_temperature_c_field_id())
        .and_then(|e| e.view())
        .and_then(|v| v.scalar_values());
    let month_idx = selected_month.map(|m| m.min(CLIMATE_MONTH_COUNT - 1));
    let monthly_temp = climate.map(|c| c.fields().monthly_air_temperature_c().values());

    let temp_at = |cell: usize| -> Option<f32> {
        if let (Some(m), Some(mt)) = (month_idx, monthly_temp) {
            mt.get(cell).map(|row| row[m])
        } else {
            annual_temp.and_then(|t| t.get(cell).copied())
        }
    };

    for (edge_idx, edge) in surface.edges().iter().enumerate() {
        let [a, b] = edge.cells;
        let ia = a.raw() as usize;
        let ib = b.raw() as usize;
        if let (Some(ta), Some(tb)) = (temp_at(ia), temp_at(ib)) {
            if (ta < 0.0) != (tb < 0.0) {
                styles[edge_idx] = Some((FROST_ISOLINE_COLOR, FROST_ISOLINE_WIDTH_PX));
                continue;
            }
        }
        if let Some(el) = elevation {
            let dry_a = water_kinds.map_or(el[ia] >= 0.0, |wk| {
                wk[ia] == SurfaceWaterKind::DryLand as u32
            });
            let dry_b = water_kinds.map_or(el[ib] >= 0.0, |wk| {
                wk[ib] == SurfaceWaterKind::DryLand as u32
            });
            if dry_a && dry_b {
                let ea = el[ia];
                let eb = el[ib];
                if ELEVATION_CONTOUR_LEVELS_M
                    .iter()
                    .any(|&lvl| (ea < lvl) != (eb < lvl))
                {
                    styles[edge_idx] = Some((ELEVATION_CONTOUR_COLOR, ELEVATION_CONTOUR_WIDTH_PX));
                }
            }
        }
    }
    styles
}

const SST_LAT_BANDS: usize = 36;

fn latitude_band(z: f64) -> usize {
    let lat_deg = z.clamp(-1.0, 1.0).asin().to_degrees();
    (((lat_deg + 90.0) / 180.0 * SST_LAT_BANDS as f64).floor() as isize)
        .clamp(0, SST_LAT_BANDS as isize - 1) as usize
}

fn zonal_mean_sst_for_month(
    surface: &SphericalSurfaceSnapshot,
    climate: &crate::world::natural::GlobalCirculationSnapshot,
    is_ocean: &[bool],
    month: usize,
) -> [f32; SST_LAT_BANDS] {
    let ssts = climate
        .fields()
        .monthly_sea_surface_temperature_c()
        .values();
    let mut sum = [0.0_f64; SST_LAT_BANDS];
    let mut weight = [0.0_f64; SST_LAT_BANDS];
    for (i, cell) in surface.cells().iter().enumerate() {
        if !is_ocean[i] {
            continue;
        }
        let b = latitude_band(cell.centroid.components()[2]);
        let w = cell.area.get();
        sum[b] += f64::from(ssts[i][month]) * w;
        weight[b] += w;
    }
    let mut mean = [0.0_f32; SST_LAT_BANDS];
    for b in 0..SST_LAT_BANDS {
        if weight[b] > 0.0 {
            mean[b] = (sum[b] / weight[b]) as f32;
        }
    }
    mean
}
