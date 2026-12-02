//! Verify connections between observed wet openings inside one convex coastal compartment.

use civ_atlas_terrain::FineSurfaceSampler;

use super::super::{check_cancelled, AtlasGenerationError};
use super::BedArc;
use crate::engine::BuildCancellation;
use crate::world::spatial::{add, UnitVector3};

/// Test whether all previously sampled wet `points` share a submerged route inside their
/// compartment, reusing a caller-owned `FineSurfaceSampler` with per-arc short-circuiting.
/// Every candidate arc includes its midpoint and has sample gaps at most `spacing` radians.
/// An unproved connection returns false so the caller can refine the compartment.
pub(super) fn connected_with_sampler(
    sampler: &mut FineSurfaceSampler<'_>,
    points: &[[f64; 3]],
    spacing: f64,
    cancel: &BuildCancellation,
) -> Result<bool, AtlasGenerationError> {
    sampled_connection(points, spacing, cancel, |dir| {
        check_cancelled(cancel)?;
        Ok(sampler.bed_elevation_m(dir)?)
    })
}

fn unit([x, y, z]: [f64; 3]) -> Result<[f64; 3], AtlasGenerationError> {
    UnitVector3::new(x, y, z)
        .map(|point| point.components())
        .map_err(|e| AtlasGenerationError::Geometry(e.to_string()))
}

fn test_star(
    origin: [f64; 3],
    targets: &[[f64; 3]],
    spacing: f64,
    cancel: &BuildCancellation,
    sample_point: &mut impl FnMut([f64; 3]) -> Result<f64, AtlasGenerationError>,
) -> Result<Vec<bool>, AtlasGenerationError> {
    let mut results = Vec::with_capacity(targets.len());
    for &target in targets {
        check_cancelled(cancel)?;
        let arc = BedArc::new([origin, target]);
        if arc.is_degenerate() {
            results.push(true);
            continue;
        }
        let intervals = arc.intervals(spacing);
        let mut submerged = true;
        for station in 1..intervals {
            if sample_point(arc.direction(station as f64 / intervals as f64))? >= 0.0 {
                submerged = false;
                break;
            }
        }
        results.push(submerged);
    }
    Ok(results)
}

fn sampled_connection(
    points: &[[f64; 3]],
    spacing: f64,
    cancel: &BuildCancellation,
    mut sample_point: impl FnMut([f64; 3]) -> Result<f64, AtlasGenerationError>,
) -> Result<bool, AtlasGenerationError> {
    check_cancelled(cancel)?;
    if !spacing.is_finite() || spacing <= 0.0 {
        return Err(AtlasGenerationError::Geometry(
            "coastal path sampling requires a positive finite spacing".into(),
        ));
    }
    let mut ports = points
        .iter()
        .copied()
        .map(unit)
        .collect::<Result<Vec<_>, _>>()?;
    ports.sort_unstable_by(|a, b| a.partial_cmp(b).expect("normalized ports are finite"));
    ports.dedup();
    if ports.len() < 2 {
        return Ok(true);
    }

    let first_star = test_star(ports[0], &ports[1..], spacing, cancel, &mut sample_point)?;
    if !first_star.contains(&false) {
        return Ok(true);
    }
    if ports.len() == 2 {
        return Ok(false);
    }
    let mut reached = Vec::with_capacity(ports.len() + 1);
    reached.push(ports[0]);
    let mut pending = Vec::new();
    for (&port, wet) in ports[1..].iter().zip(first_star) {
        if wet {
            reached.push(port);
        } else {
            pending.push(port);
        }
    }
    let mut from = 1;
    let mut try_centre = true;
    while !pending.is_empty() {
        if from == reached.len() {
            if !try_centre {
                return Ok(false);
            }
            try_centre = false;
            // The normalized mean stays in the same convex spherical compartment. It can
            // provide a bend between entrances only if the bed and an access arc are wet.
            let centre = unit(ports.iter().copied().fold([0.0; 3], add))?;
            if ports.contains(&centre) {
                return Ok(false);
            }
            let wet = sample_point(centre)? < 0.0;
            if !wet
                || !test_star(centre, &reached, spacing, cancel, &mut sample_point)?.contains(&true)
            {
                return Ok(false);
            }
            reached.push(centre);
        }
        let mut paths =
            test_star(reached[from], &pending, spacing, cancel, &mut sample_point)?.into_iter();
        from += 1;
        pending.retain(|port| {
            let wet = paths.next().expect("each pending port has one tested path");
            if wet {
                reached.push(*port);
            }
            !wet
        });
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entrances_between_dry_edge_stations_require_a_submerged_transect() {
        // In this gnomonic chart P lies a quarter of the way along AB, Q along BC.
        // No coarse corner, edge midpoint or cell centre lies within their narrow channel.
        let ports = [[1., -0.5, 0.], [1., 0.75, 0.5]];
        let stencil = [
            [-1., 0.],
            [0., 0.],
            [1., 0.],
            [0.5, 1.],
            [0., 2.],
            [-0.5, 1.],
            [0., 2. / 3.],
        ];
        for (ridge_m, connected) in [(2.0, false), (0.0, false), (-1.0, true)] {
            let bed = |[radial, east, north]: [f64; 3]| {
                let (x, y) = (east / radial, north / radial);
                if (y - 0.4 * (x + 0.5)).abs() > 0.03 || !(-0.55..=0.8).contains(&x) {
                    2.0
                } else if (-0.2..=0.2).contains(&x) {
                    ridge_m
                } else {
                    -1.0
                }
            };
            assert!(stencil.iter().all(|&[x, y]| bed([1., x, y]) > 0.0));
            assert!(ports.iter().copied().all(|p| bed(p) < 0.0));
            for spacing in [0.05, std::f64::consts::PI] {
                // Even an arc shorter than one prescribed interval must check its interior.
                let found =
                    sampled_connection(&ports, spacing, &BuildCancellation::new(), |p| Ok(bed(p)))
                        .unwrap();
                assert_eq!(found, connected);
            }
        }
    }

    #[test]
    fn a_wet_interior_junction_can_join_three_ports_with_dry_direct_routes() {
        // Unit-length gnomonic offsets are equally spaced around the junction at (0, 0).
        let y = 3.0_f64.sqrt() / 2.0;
        let ports = [[1., 1., 0.], [1., -0.5, y], [1., -0.5, -y]];
        for (junction_m, connected) in [(1., false), (-1., true)] {
            let bed = |[radial, east, north]: [f64; 3]| {
                let (x, y) = (east / radial, north / radial);
                if x.hypot(y) < 0.12 {
                    return junction_m;
                }
                let on_arm = ports
                    .iter()
                    .any(|&[_, dx, dy]| x * dx + y * dy > 0.0 && (x * dy - y * dx).abs() < 0.05);
                if on_arm {
                    -1.0
                } else {
                    1.0
                }
            };
            let mut directions = [ports[2], ports[0], ports[1], ports[0].map(|x| 2.0 * x)];
            for _ in 0..2 {
                let found = sampled_connection(&directions, 0.04, &BuildCancellation::new(), |p| {
                    Ok(bed(p))
                })
                .unwrap();
                assert_eq!(found, connected);
                directions.reverse();
            }
        }
    }
}
