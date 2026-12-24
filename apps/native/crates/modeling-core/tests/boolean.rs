//! Booleans on many random and awkward pairs of solids, checked by volume:
//! |A| + |B| = |A + B| + |A * B| and |A - B| = |A| - |A * B|.
use pm_modeling_core::boolean::{BoolMode, combine};
use pm_modeling_core::generate as g;
use pm_modeling_core::math::{Quat, Transform, V3};
use pm_modeling_core::mesh::Mesh;

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> f64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 11) as f64 / (1u64 << 53) as f64
    }
    fn range(&mut self, a: f64, b: f64) -> f64 {
        a + (b - a) * self.next()
    }
    fn pick(&mut self, n: usize) -> usize {
        ((self.next() * n as f64) as usize).min(n - 1)
    }
}

fn shape(r: &mut Rng, grid: bool) -> Mesh {
    // On a grid, many faces, edges and corners of the two solids line up.
    let q = |v: f64| if grid { ((v * 4.0).round() / 4.0).max(0.25) } else { v };
    let (a, b, c) = (q(r.range(0.4, 2.0)), q(r.range(0.4, 2.0)), q(r.range(0.4, 2.0)));
    let segs = [6, 8, 12, 16, 24, 32][r.pick(6)];
    let mut m = match r.pick(7) {
        0 | 1 => g::sharp_box(V3::new(a, b, c)),
        2 => g::frustum(a * 0.5, a * 0.5, b, segs),
        3 => g::frustum(a * 0.5, c * 0.2, b, segs),
        4 => g::sphere(a * 0.5, segs.max(8)),
        5 => g::torus(a * 0.5, a * 0.15, segs, 8),
        _ => g::ring(a * 0.5, a * 0.3, b, segs, 0.0),
    }
    .unwrap();
    let rot = if grid {
        [0.0, 90.0, 180.0][r.pick(3)] * [0.0, 1.0][r.pick(2)]
    } else {
        r.range(-180.0, 180.0)
    };
    let turn = match r.pick(4) {
        0 => [rot, 0.0, 0.0],
        1 => [0.0, rot, 0.0],
        2 => [0.0, 0.0, rot],
        _ => [0.0; 3],
    };
    let at = |r: &mut Rng| if grid { (r.range(-0.75, 0.75) * 4.0).round() / 4.0 } else { r.range(-0.8, 0.8) };
    m.transform(Transform { pos: V3::new(at(r), at(r), at(r)), rot: Quat::from_euler_deg(turn), scale: V3::ONE });
    m
}

fn volume(r: Result<Mesh, &'static str>) -> Result<f64, &'static str> {
    match r {
        Ok(m) => {
            m.verify_manifold()?;
            let t = m.triangles()?;
            let v: f64 = t.iter().map(|t| {
                let [a, b, c] = t.map(|i| m.p[i as usize]);
                a.dot(b.cross(c)) / 6.0
            }).sum();
            if (v - m.signed_volume()).abs() > 1e-6 { return Err("triangles do not fill the faces"); }
            Ok(v)
        }
        Err("nothing is left after the boolean") | Err("empty boolean intersection") => Ok(0.0),
        Err(e) => Err(e),
    }
}

/// Runs `count` pairs and returns (failed, wrong) descriptions.
fn run(seed: u64, count: usize, grid: bool) -> (Vec<String>, Vec<String>) {
    let mut r = Rng(seed);
    let (mut failed, mut wrong) = (vec![], vec![]);
    for i in 0..count {
        let (a, b) = (shape(&mut r, grid), shape(&mut r, grid));
        let (va, vb) = (a.signed_volume(), b.signed_volume());
        let v = [BoolMode::Union, BoolMode::Intersect, BoolMode::Cut].map(|m| volume(combine(&a, &b, m)));
        match v {
            [Ok(u), Ok(x), Ok(c)] => {
                let e = (u + x - va - vb).abs().max((c + x - va).abs());
                if e > 1e-6 { wrong.push(format!("#{i}: off by {e:.2e}")); }
            }
            [u, x, c] => failed.push(format!("#{i}: union {:?} intersect {:?} cut {:?}", u.err(), x.err(), c.err())),
        }
    }
    (failed, wrong)
}

/// For longer searches: PM_FUZZ=n tries n times as many, PM_SEED=n tries others.
fn env(name: &str, or: u64) -> u64 {
    std::env::var(name).ok().and_then(|v| v.parse().ok()).unwrap_or(or)
}

fn check(seed: u64, count: usize, grid: bool) {
    let (failed, wrong) = run(seed + env("PM_SEED", 0), count * env("PM_FUZZ", 1) as usize, grid);
    let all: Vec<_> = wrong.iter().chain(&failed).take(12).cloned().collect();
    assert!(all.is_empty(), "{} failed, {} wrong\n{}", failed.len(), wrong.len(), all.join("\n"));
}

#[test]
fn random_pairs_conserve_volume() {
    check(0x5eed, 2000, false);
}

#[test]
fn lined_up_pairs_conserve_volume() {
    check(0xca11, 2000, true);
}

/// Many tools applied in a row must agree with inclusion-exclusion done by
/// cutting and intersecting with the same tool at every step.
#[test]
fn long_chains_conserve_volume() {
    let times = env("PM_FUZZ", 1) as usize;
    for (grid, seed) in [(false, 0xc4a1), (true, 0x9a1d)] {
        let mut r = Rng(seed + env("PM_SEED", 0));
        for run in 0..20 * times {
            let mut body = g::sharp_box(V3::new(2.0, 1.5, 2.0)).unwrap();
            for step in 0..30 {
                let tool = shape(&mut r, grid);
                let mut small = tool.clone();
                let at = V3::new(r.range(-1.0, 1.0), r.range(-0.75, 0.75), r.range(-1.0, 1.0));
                let at = if grid { V3::new((at.x * 8.0).round() / 8.0, (at.y * 8.0).round() / 8.0, (at.z * 8.0).round() / 8.0) } else { at };
                small.transform(Transform { pos: at, rot: Quat::IDENTITY, scale: V3::ONE * 0.25 });
                let place = format!("grid {grid} run {run} step {step}");
                let before = body.signed_volume();
                let hit = volume(combine(&body, &small, BoolMode::Intersect)).unwrap_or_else(|e| panic!("{place}: {e}"));
                let union = r.next() < 0.4;
                let next = combine(&body, &small, if union { BoolMode::Union } else { BoolMode::Cut }).unwrap_or_else(|e| panic!("{place}: {e}"));
                let want = if union { before + small.signed_volume() - hit } else { before - hit };
                let got = volume(Ok(next.clone())).unwrap_or_else(|e| panic!("{place}: {e}"));
                assert!((got - want).abs() < 1e-7, "{place}: {got} is not {want}");
                body = next;
            }
        }
    }
}
