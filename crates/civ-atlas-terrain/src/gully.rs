// SPDX-License-Identifier: AGPL-3.0-only
// Civ Atlas gully.ts: author-initialization erosion noise.
use std::{f64::consts::TAU, sync::LazyLock};
const LUT_N: usize = 1024;
const MAX_OCT: usize = 7;
// Squared support radius of the original Civ Atlas gully kernel.
const SUPPORT_RADIUS_SQUARED: f64 = 3.;
static LUT: LazyLock<[[f64; 4]; LUT_N]> = LazyLock::new(|| {
    let raw: [[f32; 2]; LUT_N + 1] = std::array::from_fn(|i| {
        let a = i as f64 / LUT_N as f64 * TAU;
        [a.cos() as f32, a.sin() as f32]
    });
    std::array::from_fn(|i| {
        let c0 = f64::from(raw[i][0]);
        let n0 = f64::from(raw[i + 1][0]);
        let c1 = f64::from(raw[i][1]);
        let n1 = f64::from(raw[i + 1][1]);
        [c0, n0 - c0, c1, n1 - c1]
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
const LAYER_CACHE_SLOTS: usize = 32;

#[derive(Debug)]
struct LayerSlot {
    cell: Option<[i32; 3]>,
    // Jittered neighbours within kernel reach of the unit cell, in source order.
    points: Vec<[f64; 3]>,
}

#[derive(Debug)]
struct Layer {
    seed: u32,
    slots: [LayerSlot; LAYER_CACHE_SLOTS],
}

impl Layer {
    fn new(seed: u32) -> Self {
        Self {
            seed,
            slots: std::array::from_fn(|_| LayerSlot {
                cell: None,
                points: Vec::new(),
            }),
        }
    }

    #[inline]
    fn slot_index(cell: [i32; 3]) -> usize {
        let h = (cell[0] as u32).wrapping_mul(73_856_093)
            ^ (cell[1] as u32).wrapping_mul(19_349_663)
            ^ (cell[2] as u32).wrapping_mul(83_492_791);
        (h as usize) & (LAYER_CACHE_SLOTS - 1)
    }

    fn rebuild_points(seed: u32, slot: &mut LayerSlot, cell: [i32; 3]) {
        slot.cell = Some(cell);
        slot.points.clear();
        if slot.points.capacity() == 0 {
            slot.points.reserve(96);
        }
        for ix in -2i32..=2 {
            for iy in -2i32..=2 {
                for iz in -2i32..=2 {
                    // Any corner with |ix| = |iy| = |iz| = 2 has distance^2 >= 1 + 1 + 1 = 3.0
                    // to the closed unit cube [0, 1]^3, so it can never pass `< 3.0`.
                    if ix.abs() == 2 && iy.abs() == 2 && iz.abs() == 2 {
                        continue;
                    }
                    let offset = [ix, iy, iz];
                    let bits = hash3(seed, std::array::from_fn(|axis| cell[axis] + offset[axis]));
                    let point = std::array::from_fn(|axis| {
                        f64::from(offset[axis]) + f64::from((bits >> (10 * axis)) & 1023) / 1024.
                    });
                    // The squared distance to the closed unit cube is a lower bound
                    // for every sample in this cell. All jitter coordinates are dyadic.
                    let gap = point.map(|v| v - v.clamp(0., 1.));
                    if gap[0] * gap[0] + gap[1] * gap[1] + gap[2] * gap[2] < SUPPORT_RADIUS_SQUARED
                    {
                        slot.points.push(point);
                    }
                }
            }
        }
    }

    fn at(&mut self, p: [f64; 3], d: [f64; 3]) -> [f64; 4] {
        let cell = p.map(|v| v.floor() as i32);
        let slot = &mut self.slots[Self::slot_index(cell)];
        if slot.cell != Some(cell) {
            Self::rebuild_points(self.seed, slot, cell);
        }
        let fx = p[0] - cell[0] as f64;
        let fy = p[1] - cell[1] as f64;
        let fz = p[2] - cell[2] as f64;
        let (mut wt, mut h, mut g) = (0., 0., 0.);
        let lut = &*LUT;
        for &[px, py, pz] in &slot.points {
            let vx = fx - px;
            let vy = fy - py;
            let vz = fz - pz;
            let d2 = vx * vx + vy * vy + vz * vz;
            if d2 >= SUPPORT_RADIUS_SQUARED {
                continue;
            }
            let t = 1. - d2 / SUPPORT_RADIUS_SQUARED;
            let w = t * t * t;
            wt += w;
            let mut m = vx * d[0] + vy * d[1] + vz * d[2];
            m -= m.floor();
            let fm = m * LUT_N as f64;
            let i0 = fm as usize;
            let a = fm - i0 as f64;
            let [c0, d0, c1, d1] = lut[i0];
            h += (c0 + d0 * a) * w;
            g -= (c1 + d1 * a) * w;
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
    pub(crate) last_tri: usize,
}
impl Gullies {
    pub(crate) fn new(seed: u32) -> Self {
        Self {
            layers: std::array::from_fn(|i| {
                Layer::new(seed.wrapping_add((i as u32 + 1).wrapping_mul(0x632be5ab)))
            }),
            last_tri: usize::MAX,
        }
    }
    pub(crate) fn height(&mut self, input: [f64; 11], scale: f64) -> f64 {
        self.height_impl::<false>(input, scale, 0.0, 0.0).0
    }

    /// Evaluates gully erosion height octave by octave, stopping early with `(sentinel, false)`
    /// as soon as the exact remaining-octave amplitude bound proves `gb + out >= 0.0` (dry)
    /// or `cw > 0.0 && gb + out < -1e-3` (submerged). Returns `(exact_height, true)` when
    /// all active octaves complete.
    pub(crate) fn height_sign_bounded(
        &mut self,
        input: [f64; 11],
        scale: f64,
        gb: f64,
        cw: f64,
    ) -> (f64, bool) {
        self.height_impl::<true>(input, scale, gb, cw)
    }

    fn height_impl<const SIGN_ONLY: bool>(
        &mut self,
        input: [f64; 11],
        scale: f64,
        gb: f64,
        cw: f64,
    ) -> (f64, bool) {
        let [x, y, z, ex, ey, nx, ny, nz, mut ge, mut gn, mut a] = input;
        let (mut out, mut cs) = (0., 5.);
        let layer_count = self.layers.len();
        for (idx, layer) in self.layers.iter_mut().enumerate() {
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
            let next_a = a * 0.45;
            let next_cs = cs * 0.5;
            if SIGN_ONLY && idx + 1 < layer_count {
                // Exact upper bound on the remaining active octaves: every layer output
                // `b[0]` is a convex combination of `cos` LUT values in `[-1, 1]`.
                let mut rem = 0.0_f64;
                let mut ra = next_a;
                let mut rcs = next_cs;
                for _ in (idx + 1)..layer_count {
                    if rcs * scale < 2. || ra <= 1.5 {
                        break;
                    }
                    rem += ra;
                    ra *= 0.45;
                    rcs *= 0.5;
                }
                if rem == 0.0 {
                    return (out, true);
                }
                let bound = rem * 1.0001;
                if gb + out - bound >= 0.0 {
                    return (1.0 - gb, false);
                }
                if cw > 0.0 && gb + out + bound < -1.0e-3 {
                    return (-1.0 - gb, false);
                }
            }
            let sx = b[1] * a / cs;
            let sy = b[2] * a / cs;
            let sz = b[3] * a / cs;
            ge += sx * ex + sy * ey;
            gn += sx * nx + sy * ny + sz * nz;
            a = next_a;
            cs = next_cs;
        }
        (out, true)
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
