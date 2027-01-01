//! Which lamp to ask for light, decided ahead for each block of space.
//!
//! The light tree finds a lamp that matters at a point in a dozen reads, and
//! the odds of a lamp that was met by chance in a dozen more. An export asks at
//! every bounce of every path. So the space around the lamps is cut into a few
//! hundred blocks, and each has an alias table over all lamps: one read to pick
//! a lamp, one for its odds. The odds only steer the paths. Whatever they are,
//! the light comes out the same on average.

use crate::environment::light_power;
use crate::math::{v3, Vec3};
use crate::scene::GpuLight;

/// Two rows ahead of the tables: a corner of the blocks and their number along
/// each side, then how many blocks a unit of length holds.
const HEADER: usize = 2;
/// Entries of all tables together, 16 bytes each.
const MOST_ENTRIES: usize = 1 << 16;
const MOST_ALONG: usize = 8;
const LEAST_ALONG: usize = 3;
/// The share of the draws that falls on every lamp in reach alike.
const EVEN: f32 = 0.02;
/// Past the last block along a side its outer half goes on and on.
const FAR: f32 = 1e7;

/// Blocks along each side for so many lamps, or 0 without tables.
/// `LAMP_TABLE_MOST` in trace.wgsl is the most lamps that have them.
fn along(lamps: usize) -> usize {
    if lamps <= 8 {
        return 0;
    }
    (LEAST_ALONG..=MOST_ALONG).rev().find(|k| k * k * k * lamps <= MOST_ENTRIES).unwrap_or(0)
}

/// The rows that [`append`] adds. They depend on the number of lamps alone.
pub(crate) fn rows(lamps: usize) -> usize {
    match along(lamps) {
        0 => 0,
        k => HEADER + k * k * k * lamps,
    }
}

struct Lamp {
    middle: Vec3,
    half: Vec3,
    /// The way a panel shines. Zero for a lamp that shines all around.
    normal: Vec3,
    power: f32,
    /// A sun reaches every block alike.
    everywhere: bool,
}

impl Lamp {
    fn new(l: &GpuLight) -> Lamp {
        let (u, v) = (v3(l.u[0], l.u[1], l.u[2]), v3(l.v[0], l.v[1], l.v[2]));
        let panel = l.pos[3] == 0.;
        let half = if panel {
            v3(u.x.abs() + v.x.abs(), u.y.abs() + v.y.abs(), u.z.abs() + v.z.abs())
        } else {
            Vec3::splat(l.u[0].abs())
        };
        let across = u.cross(v);
        let area = across.length();
        Lamp {
            middle: v3(l.pos[0], l.pos[1], l.pos[2]),
            half,
            normal: if panel && area > 1e-30 { across / area } else { Vec3::ZERO },
            power: light_power(l).max(1e-12) as f32,
            everywhere: l.pos[3] == 3.,
        }
    }

    /// Roughly how much of its light arrives in a block, or 0 where a panel has
    /// all of the block behind it.
    fn reach(&self, block: &Block) -> f32 {
        if self.everywhere {
            return self.power;
        }
        let to = block.middle - self.middle;
        let mut facing = 1.;
        if self.normal != Vec3::ZERO {
            let (n, lo, hi) = (self.normal, block.lo - self.middle, block.hi - self.middle);
            let furthest = (n.x * lo.x).max(n.x * hi.x) + (n.y * lo.y).max(n.y * hi.y) + (n.z * lo.z).max(n.z * hi.z);
            if furthest < -1e-3 * block.radius {
                return 0.;
            }
            facing = ((n.dot(to) + block.radius) / (to.length() + block.radius)).clamp(0.05, 1.);
        }
        let away = |d: f32, half: f32| (d.abs() - half).max(0.);
        let gap = v3(away(to.x, self.half.x), away(to.y, self.half.y), away(to.z, self.half.z));
        let soft = self.half.dot(self.half) + block.radius * block.radius;
        self.power * facing / (gap.dot(gap) + soft).max(1e-6)
    }
}

struct Block {
    middle: Vec3,
    radius: f32,
    /// What a point in this block can be, the outer ones without an end.
    lo: Vec3,
    hi: Vec3,
}

/// Rows of `[share, other lamp, own odds, odds of the other]`: a draw takes an
/// entry at random, and there the lamp of that number or the other one.
pub(crate) fn append(data: &mut Vec<[f32; 4]>, lights: &[GpuLight]) {
    let k = along(lights.len());
    if k == 0 {
        return;
    }
    let lamps: Vec<Lamp> = lights.iter().map(Lamp::new).collect();
    let (mut lo, mut hi) = (Vec3::splat(f32::MAX), Vec3::splat(f32::MIN));
    for lamp in lamps.iter().filter(|lamp| !lamp.everywhere) {
        lo = lo.min(lamp.middle - lamp.half);
        hi = hi.max(lamp.middle + lamp.half);
    }
    if lo.x > hi.x {
        (lo, hi) = (Vec3::ZERO, Vec3::ZERO);
    }
    // Lamps often hang in one plane, and what they light lies beside it.
    let size = hi - lo;
    let most = size.x.max(size.y).max(size.z).max(1e-3);
    let middle = (lo + hi) * 0.5;
    let side = |a: f32| a.max(most * 0.5) * 1.1;
    let side = v3(side(size.x), side(size.y), side(size.z));
    let lo = middle - side * 0.5;
    let step = side / k as f32;
    data.push(lo.to4(k as f32));
    data.push([1. / step.x, 1. / step.y, 1. / step.z, 0.]);

    let mut odds = vec![0f32; lamps.len()];
    let (mut small, mut large) = (Vec::new(), Vec::new());
    for z in 0..k {
        for y in 0..k {
            for x in 0..k {
                let at = |i: usize, lo: f32, step: f32| lo + i as f32 * step;
                let corner = v3(at(x, lo.x, step.x), at(y, lo.y, step.y), at(z, lo.z, step.z));
                let low = |i: usize, v: f32| if i == 0 { -FAR } else { v };
                let high = |i: usize, v: f32| if i + 1 == k { FAR } else { v };
                let end = corner + step;
                let block = Block {
                    middle: corner + step * 0.5,
                    radius: step.length() * 0.5,
                    lo: v3(low(x, corner.x), low(y, corner.y), low(z, corner.z)),
                    hi: v3(high(x, end.x), high(y, end.y), high(z, end.z)),
                };
                for (odds, lamp) in odds.iter_mut().zip(&lamps) {
                    *odds = lamp.reach(&block);
                }
                share_out(&mut odds);
                append_alias(data, &odds, &mut small, &mut large);
            }
        }
    }
}

/// Turn weights into odds that add up to one, none of them too small to trust.
fn share_out(odds: &mut [f32]) {
    let sum: f32 = odds.iter().sum();
    let reached = odds.iter().filter(|w| **w > 0.).count();
    if !(sum > 0. && sum.is_finite()) {
        odds.fill(1. / odds.len() as f32);
        return;
    }
    let even = EVEN / reached as f32;
    for w in odds.iter_mut().filter(|w| **w > 0.) {
        *w = *w / sum * (1. - EVEN) + even;
    }
}

/// Vose's alias method: every entry is as likely as the next, and holds at most
/// two lamps.
fn append_alias(data: &mut Vec<[f32; 4]>, odds: &[f32], small: &mut Vec<(usize, f32)>, large: &mut Vec<(usize, f32)>) {
    let base = data.len();
    small.clear();
    large.clear();
    for (i, &p) in odds.iter().enumerate() {
        data.push([1., i as f32, p, p]);
        let share = p * odds.len() as f32;
        if share < 1. { small.push((i, share)) } else { large.push((i, share)) }
    }
    while let (Some((i, share)), Some((other, rest))) = (small.pop(), large.pop()) {
        data[base + i] = [share, other as f32, odds[i], odds[other]];
        let rest = rest - (1. - share);
        if rest < 1. { small.push((other, rest)) } else { large.push((other, rest)) }
    }
    // Only rounding leaves a small one without a partner. A lamp that must not
    // be drawn still hands its entry to one that may.
    for &(i, _) in small.iter() {
        if odds[i] <= 0. {
            let other = (0..odds.len()).max_by(|&a, &b| odds[a].total_cmp(&odds[b])).unwrap_or(i);
            data[base + i] = [0., other as f32, 0., odds[other]];
        }
    }
}

/// Check rows from outside. `rows` is what [`rows`] promises for `lamps`.
pub(crate) fn validate(rows: &[[f32; 4]], lamps: usize) -> Result<(), String> {
    let k = along(lamps);
    if k == 0 {
        return Ok(());
    }
    let bad = || Err("invalid lamp table".to_string());
    if rows[0][3] != k as f32 || rows[1][..3].iter().any(|v| *v <= 0.) {
        return bad();
    }
    for row in &rows[HEADER..] {
        let odds = 0. ..=1.;
        if !odds.contains(&row[0]) || !odds.contains(&row[2]) || !odds.contains(&row[3])
            || row[1] < 0. || row[1].fract() != 0. || row[1] >= lamps as f32
        {
            return bad();
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn panel(x: f32, down: bool, power: f32) -> GpuLight {
        let v = if down { 0.2 } else { -0.2 };
        GpuLight { pos: [x, 3., 0., 0.], u: [0.2, 0., 0., 0.16], v: [0., 0., v, 0.], radiance: [power, power, power, 0.] }
    }

    fn table(lights: &[GpuLight]) -> Vec<[f32; 4]> {
        let mut data = Vec::new();
        append(&mut data, lights);
        assert_eq!(data.len(), rows(lights.len()));
        validate(&data, lights.len()).unwrap();
        data
    }

    #[test]
    fn every_block_draws_each_lamp_as_often_as_it_says() {
        let lights: Vec<_> = (0..40).map(|i| panel(i as f32, i % 5 != 0, 0.1 + (i * 7 % 13) as f32)).collect();
        let data = table(&lights);
        for block in data[HEADER..].chunks(lights.len()) {
            let mut drawn = vec![0f64; lights.len()];
            for (i, row) in block.iter().enumerate() {
                drawn[i] += f64::from(row[0]);
                drawn[row[1] as usize] += 1. - f64::from(row[0]);
                assert_eq!(row[3], block[row[1] as usize][2]);
            }
            for (i, row) in block.iter().enumerate() {
                let share = drawn[i] / lights.len() as f64;
                assert!((share - f64::from(row[2])).abs() < 1e-5, "lamp {i}: {share} for {}", row[2]);
                assert_eq!(share == 0., row[2] == 0.);
            }
        }
    }

    #[test]
    fn a_lamp_is_left_out_only_where_it_cannot_shine() {
        let lights: Vec<_> = (0..12).map(|i| panel(i as f32, i % 2 == 0, 1.)).collect();
        let data = table(&lights);
        let (corner, scale, k) = (data[0], data[1], data[0][3]);
        let across = |l: &GpuLight| v3(l.u[0], l.u[1], l.u[2]).cross(v3(l.v[0], l.v[1], l.v[2]));
        for i in 0..4000u32 {
            let at = |m: u32, r: f32| (i.wrapping_mul(m) >> 12) as f32 / (1u32 << 20) as f32 * 2. * r - r;
            let p = [at(2654435761, 30.), at(1597334677, 9.), at(3812015801, 9.)];
            let cell = |a: usize| ((p[a] - corner[a]) * scale[a]).floor().clamp(0., k - 1.) as usize;
            let block = cell(0) + k as usize * (cell(1) + k as usize * cell(2));
            for (j, l) in lights.iter().enumerate() {
                let to = v3(p[0], p[1], p[2]) - v3(l.pos[0], l.pos[1], l.pos[2]);
                if data[HEADER + block * lights.len() + j][2] == 0. {
                    assert!(to.dot(across(l)) <= 1e-4, "lamp {j} lights {p:?}");
                }
            }
        }
    }

    #[test]
    fn few_or_too_many_lamps_have_no_table() {
        assert_eq!((rows(0), rows(8)), (0, 0));
        assert!(rows(9) > 0 && rows(2427) > 0);
        assert_eq!(rows(2428), 0);
        assert!((9..5000).all(|n| rows(n) <= HEADER + MOST_ENTRIES));
        // Room is kept for up to 32 lamps beside a sky: see reserve_lights.
        assert!((0..32).all(|n| rows(n) <= rows(n + 1)));
    }
}
