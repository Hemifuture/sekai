// SPDX-License-Identifier: AGPL-3.0-only
// Civ Atlas gully.ts: author-initialization erosion noise.
use std::{f64::consts::TAU, sync::LazyLock};
const LUT_N: usize = 1024;
const MAX_OCT: usize = 7;
// Squared support radius of the original Civ Atlas gully kernel.
const SUPPORT_RADIUS_SQUARED: f64 = 3.;
static LUT: LazyLock<[[f32; 2]; LUT_N + 1]> = LazyLock::new(|| {
    std::array::from_fn(|i| {
        let a = i as f64 / LUT_N as f64 * TAU;
        [a.cos() as f32, a.sin() as f32]
    })
});
fn hash3(seed: u32, p: [i32; 3]) -> u32 {
    let mut h = seed ^ (p[0] as u32).wrapping_mul(0x9e3779b1);
    h = (h ^ (h >> 16)).wrapping_mul(0x85ebca6b);
    h ^= (p[1] as u32).wrapping_mul(0x85ebca77);
    h = (h ^ (h >> 13)).wrapping_mul(0xc2b2ae35);
    h ^= (p[2] as u32).wrapping_mul(0xc2b2ae3d);
    h = (h ^ (h >> 16)).wrapping_mul(0x27d4eb2f);
    h ^ (h >> 15)
}
#[derive(Debug)]
struct Layer {
    seed: u32,
    cell: Option<[i32; 3]>,
    // Jittered neighbours within kernel reach of the current unit cell, in source order.
    points: Vec<[f64; 3]>,
}
impl Layer {
    fn rebuild_points(&mut self, cell: [i32; 3]) {
        self.cell = Some(cell);
        self.points.clear();
        for ix in -2..=2 {
            for iy in -2..=2 {
                for iz in -2..=2 {
                    let offset = [ix, iy, iz];
                    let bits = hash3(
                        self.seed,
                        std::array::from_fn(|axis| cell[axis] + offset[axis]),
                    );
                    let point = std::array::from_fn(|axis| {
                        f64::from(offset[axis]) + f64::from((bits >> (10 * axis)) & 1023) / 1024.
                    });
                    // The squared distance to the closed unit cube is a lower bound
                    // for every sample in this cell. All jitter coordinates are dyadic.
                    let gap = point.map(|v| v - v.clamp(0., 1.));
                    if gap[0] * gap[0] + gap[1] * gap[1] + gap[2] * gap[2] < SUPPORT_RADIUS_SQUARED
                    {
                        self.points.push(point);
                    }
                }
            }
        }
    }

    fn at(&mut self, p: [f64; 3], d: [f64; 3]) -> [f64; 4] {
        let cell = p.map(|v| v.floor() as i32);
        if self.cell != Some(cell) {
            self.rebuild_points(cell);
        }
        let f: [f64; 3] = std::array::from_fn(|i| p[i] - cell[i] as f64);
        let (mut wt, mut h, mut g) = (0., 0., 0.);
        let lut = &*LUT;
        for &point in &self.points {
            let [vx, vy, vz]: [f64; 3] = std::array::from_fn(|i| f[i] - point[i]);
            let d2 = vx * vx + vy * vy + vz * vz;
            if d2 >= SUPPORT_RADIUS_SQUARED {
                continue;
            }
            let t = 1. - d2 / SUPPORT_RADIUS_SQUARED;
            let w = t * t * t;
            wt += w;
            let mut m = vx * d[0] + vy * d[1] + vz * d[2];
            m -= m.floor();
            let f = m * LUT_N as f64;
            let i0 = f as usize;
            let a = f - i0 as f64;
            let c = lut[i0].map(f64::from);
            let n = lut[i0 + 1].map(f64::from);
            h += (c[0] + (n[0] - c[0]) * a) * w;
            g -= (c[1] + (n[1] - c[1]) * a) * w;
        }
        let inv = if wt > 0. { 1. / wt } else { 0. };
        let s = g * inv * TAU;
        [h * inv, s * d[0], s * d[1], s * d[2]]
    }
}
/// Mutable locality cache belongs to the caller's sampling workspace, never terrain identity.
#[derive(Debug)]
pub(crate) struct Gullies {
    layers: [Layer; MAX_OCT],
}
impl Gullies {
    pub(crate) fn new(seed: u32) -> Self {
        Self {
            layers: std::array::from_fn(|i| Layer {
                seed: seed.wrapping_add((i as u32 + 1).wrapping_mul(0x632be5ab)),
                cell: None,
                points: Vec::new(),
            }),
        }
    }
    pub(crate) fn height(&mut self, input: [f64; 11], scale: f64) -> f64 {
        let [x, y, z, ex, ey, nx, ny, nz, mut ge, mut gn, mut a] = input;
        let (mut out, mut cs) = (0., 5.);
        for layer in &mut self.layers {
            if cs * scale < 2. || a <= 1.5 {
                break;
            }
            let m = (ge * ge + gn * gn).sqrt();
            if m < 1e-6 {
                break;
            }
            let pe = -gn / m;
            let pn = ge / m;
            let b = layer.at(
                [x / cs, y / cs, z / cs],
                [pe * ex + pn * nx, pe * ey + pn * ny, pn * nz],
            );
            out += a * b[0];
            let sx = b[1] * a / cs;
            let sy = b[2] * a / cs;
            let sz = b[3] * a / cs;
            ge += sx * ex + sy * ey;
            gn += sx * nx + sy * ny + sz * nz;
            a *= 0.45;
            cs *= 0.5;
        }
        out
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn erosion_noise_matches_original_zoom_octaves() {
        let exact = crate::geometry_reference::trig_matches();
        let mut sampler = Gullies::new(42);
        for &(input, scale, expected) in crate::fine_reference::GULLY {
            let value = sampler.height(input, scale);
            assert_eq!(
                value.to_bits(),
                Gullies::new(42).height(input, scale).to_bits()
            );
            assert!(value.is_finite());
            if exact {
                assert_eq!(value.to_bits(), expected);
            }
        }
        if !exact {
            eprintln!("host trig differs: skip exact gully fixture");
        }
    }
}
