//! A programme's picture structure from small source frames: shots, and the
//! transitions between them (hard cuts, dissolves, fades to and from black).
//!
//! Each frame's look is a coarse luma grid plus a luma histogram (as the
//! scene scan reads it). A hard cut is a step whose change stands well over
//! the steps around it. A dissolve is a change spread over several steps
//! whose middle frame is the blend of its ends (a pan or a moving subject
//! changes as much, but its middle is no blend). A fade runs the picture to
//! or from black. Faces and text on each shot are read by the host.

/// One frame's look: a 4×4 luma grid, a 16-bin luma histogram and the mean.
#[derive(Clone, Debug, PartialEq)]
pub struct Look {
    pub grid: [f64; 16],
    pub hist: [f64; 16],
    pub luma: f64,
}

/// The look of an RGBA8 frame.
pub fn look(pixels: &[u8], w: u32, h: u32) -> Look {
    let (w, h) = (w as usize, h as usize);
    let (mut grid, mut counts, mut hist) = ([0f64; 16], [0f64; 16], [0f64; 16]);
    let mut sum = 0.;
    for y in 0..h {
        for x in 0..w {
            let at = (y * w + x) * 4;
            let Some(p) = pixels.get(at..at + 3) else { continue };
            let l = (0.2126 * p[0] as f64 + 0.7152 * p[1] as f64 + 0.0722 * p[2] as f64) / 255.;
            let cell = (y * 4 / h.max(1)) * 4 + x * 4 / w.max(1);
            grid[cell] += l;
            counts[cell] += 1.;
            hist[((l * 16.) as usize).min(15)] += 1.;
            sum += l;
        }
    }
    let n = (w * h).max(1) as f64;
    for (g, c) in grid.iter_mut().zip(counts) {
        *g /= c.max(1.);
    }
    for b in hist.iter_mut() {
        *b /= n;
    }
    Look { grid, hist, luma: sum / n }
}

/// How different two looks are, 0–1 (the mean absolute difference of their
/// grids and histograms).
pub fn distance(a: &Look, b: &Look) -> f64 {
    let g: f64 = a.grid.iter().zip(&b.grid).map(|(x, y)| (x - y).abs()).sum();
    let h: f64 = a.hist.iter().zip(&b.hist).map(|(x, y)| (x - y).abs()).sum();
    (g + h) / 32.
}

fn blend(a: &Look, b: &Look) -> Look {
    let mut m = a.clone();
    for k in 0..16 {
        m.grid[k] = (a.grid[k] + b.grid[k]) / 2.;
        m.hist[k] = (a.hist[k] + b.hist[k]) / 2.;
    }
    m.luma = (a.luma + b.luma) / 2.;
    m
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Transition {
    Cut,
    Dissolve,
    /// A short change of any other shape: a wipe, a slide, a push.
    Wipe,
    FadeOut,
    FadeIn,
}
impl Transition {
    pub fn name(self) -> &'static str {
        match self {
            Transition::Cut => "cut",
            Transition::Dissolve => "dissolve",
            Transition::Wipe => "wipe",
            Transition::FadeOut => "fadeOut",
            Transition::FadeIn => "fadeIn",
        }
    }
}

/// Where the picture changes: the transition and the source span it takes.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Boundary {
    pub kind: Transition,
    pub start: f64,
    pub end: f64,
}

/// A shot: the stretch between two boundaries, what opened and closed it,
/// how much its picture moves (mean step change), its brightness and
/// whether it is black.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Shot {
    pub start: f64,
    pub end: f64,
    pub opened: Option<Boundary>,
    pub closed: Option<Boundary>,
    pub motion: f64,
    pub luma: f64,
    pub black: bool,
}

/// A step's change at least this big can be a hard cut (on the 0–1 look
/// distance; a cut between two framings of the same room reads 0.08–0.2,
/// to a card or b-roll 0.2+).
const CUT_MIN: f64 = 0.06;
/// …and it stands this many times over the typical step around it.
const CUT_OVER: f64 = 4.;
/// A picture this dark (mean luma) is black.
const BLACK: f64 = 0.045;
/// The longest a dissolve or fade is read over, seconds.
const GRADUAL_MAX: f64 = 2.;
/// A dissolve's middle frame lies this close to the blend of its ends,
/// as a share of the change.
const BLEND_ERR: f64 = 0.3;

fn median(mut v: Vec<f64>) -> f64 {
    if v.is_empty() {
        return 0.;
    }
    v.sort_by(f64::total_cmp);
    v[v.len() / 2]
}

/// Boundaries and shots from looks at increasing `times` over [start, end].
pub fn shots(times: &[f64], looks: &[Look], start: f64, end: f64) -> (Vec<Boundary>, Vec<Shot>) {
    let kept = boundaries(times, looks);
    let shots = assemble(times, looks, &kept, start, end);
    (kept, shots)
}

/// Where the picture changes, from looks at increasing `times`.
pub fn boundaries(times: &[f64], looks: &[Look]) -> Vec<Boundary> {
    let n = times.len().min(looks.len());
    if n < 2 {
        return vec![];
    }
    let step = (times[n - 1] - times[0]) / (n - 1) as f64;
    let d: Vec<f64> = (0..n - 1).map(|i| distance(&looks[i], &looks[i + 1])).collect();
    // The typical step around each, over about 2 s either side.
    let reach = ((2. / step.max(1e-3)).round() as usize).max(2);
    let typical: Vec<f64> = (0..d.len())
        .map(|i| {
            let (a, b) = (i.saturating_sub(reach), (i + reach + 1).min(d.len()));
            median((a..b).filter(|&k| k != i).map(|k| d[k]).collect())
        })
        .collect();
    let mut found: Vec<Boundary> = vec![];
    let mut is_cut = vec![false; d.len()];
    for i in 0..d.len() {
        // An isolated spike: a dissolve or fade changes as much, but over
        // steps of a size (each under half of this one is a cut's mark).
        let beside = (if i > 0 { d[i - 1] } else { 0. }).max(if i + 1 < d.len() { d[i + 1] } else { 0. });
        let peak = d[i] >= 2. * beside;
        if peak && d[i] >= CUT_MIN && d[i] >= CUT_OVER * typical[i] + 0.01 {
            is_cut[i] = true;
            found.push(Boundary { kind: Transition::Cut, start: times[i], end: times[i + 1] });
        }
    }
    // Fades: a run of black frames, and the ramp into or out of it.
    let black: Vec<bool> = looks[..n].iter().map(|l| l.luma < BLACK).collect();
    let max_k = ((GRADUAL_MAX / step.max(1e-3)).round() as usize).max(1);
    let mut i = 0;
    while i < n {
        if !black[i] {
            i += 1;
            continue;
        }
        let a = i;
        while i < n && black[i] {
            i += 1;
        }
        let b = i - 1;
        // Ramp down into the black: luma falling steadily without a hard cut.
        if a > 0 && !is_cut[a - 1] {
            let mut k = a;
            while k > 0 && a - k < max_k && looks[k - 1].luma > looks[k].luma + 1e-3 && !is_cut[k - 1] {
                k -= 1;
            }
            if k < a && looks[k].luma >= 2. * BLACK {
                found.push(Boundary { kind: Transition::FadeOut, start: times[k], end: times[a] });
            }
        }
        if b + 1 < n && !is_cut[b] {
            let mut k = b;
            while k + 1 < n && k - b < max_k && looks[k + 1].luma > looks[k].luma + 1e-3 && !is_cut[k] {
                k += 1;
            }
            if k > b && looks[k].luma >= 2. * BLACK {
                found.push(Boundary { kind: Transition::FadeIn, start: times[b], end: times[k] });
            }
        }
    }
    // Dissolves: from about 0.4 s to GRADUAL_MAX, a change over the span as
    // big as a cut, no cut inside, and a middle that is the ends' blend.
    let min_k = ((0.2 / step.max(1e-3)).round() as usize).max(1);
    let taken = |found: &[Boundary], a: f64, b: f64| found.iter().any(|f| f.start < b + step / 2. && a < f.end + step / 2.);
    for half in min_k..=max_k / 2 {
        for m in half..n.saturating_sub(half) {
            let (a, b) = (m - half, m + half);
            if is_cut[a..b].iter().any(|c| *c) || black[a] && black[b] {
                continue;
            }
            let change = distance(&looks[a], &looks[b]);
            if change < 2. * CUT_MIN {
                continue;
            }
            let walked: f64 = d[a..b].iter().sum();
            // A dissolve walks straight from one picture to the other.
            if walked > 1.6 * change {
                continue;
            }
            if distance(&looks[m], &blend(&looks[a], &looks[b])) > BLEND_ERR * change {
                continue;
            }
            // The pictures either side hold still: it is a change between
            // two shots, not a moving shot.
            let calm = |i: usize, dir: isize| {
                let k = i as isize + dir;
                k < 0 || k as usize >= d.len() || d[k as usize] < 0.5 * change / (b - a) as f64 + typical[k as usize] + 0.01
            };
            if !calm(a, -1) || !calm(b, 0) {
                continue;
            }
            if taken(&found, times[a], times[b]) {
                continue;
            }
            found.push(Boundary { kind: Transition::Dissolve, start: times[a], end: times[b] });
        }
    }
    // Short changes of any shape (a wipe, a slide, a push over a few
    // frames): over two or three steps, from one still picture to another,
    // walking straight there; carried on while the change goes on.
    for i in 0..d.len() {
        for k in 2..=3usize {
            let b = i + k;
            if b > d.len() || is_cut[i..b].iter().any(|c| *c) || taken(&found, times[i], times[b]) {
                continue;
            }
            let change = distance(&looks[i], &looks[b]);
            let walked: f64 = d[i..b].iter().sum();
            let side = (if i > 0 { d[i - 1] } else { 0. }).max(if b < d.len() { d[b] } else { 0. });
            if change < CUT_MIN || change < CUT_OVER * typical[i] + 0.01 || walked > 1.5 * change || 3. * side > change {
                continue;
            }
            let mut z = b;
            while z < d.len() && z - i < max_k && distance(&looks[i], &looks[z + 1]) >= distance(&looks[i], &looks[z]) + 0.5 * d[z] && d[z] > typical[z] + 0.01 {
                z += 1;
            }
            let mid = (i + z) / 2;
            let kind = if distance(&looks[mid], &blend(&looks[i], &looks[z])) <= BLEND_ERR * distance(&looks[i], &looks[z]) { Transition::Dissolve } else { Transition::Wipe };
            found.push(Boundary { kind, start: times[i], end: times[z] });
            break;
        }
    }
    found.sort_by(|x, y| x.start.total_cmp(&y.start));
    // Overlaps: the first found (cuts, then fades, then dissolves) wins.
    let mut kept: Vec<Boundary> = vec![];
    for f in found {
        if kept.last().is_some_and(|k| f.start < k.end - 1e-6) {
            continue;
        }
        kept.push(f);
    }
    kept
}

/// The shots between `kept` boundaries over [start, end], each read from
/// the looks inside it.
pub fn assemble(times: &[f64], looks: &[Look], kept: &[Boundary], start: f64, end: f64) -> Vec<Shot> {
    let n = times.len().min(looks.len());
    let d: Vec<f64> = (0..n.saturating_sub(1)).map(|i| distance(&looks[i], &looks[i + 1])).collect();
    let black: Vec<bool> = looks[..n].iter().map(|l| l.luma < BLACK).collect();
    let mut out = vec![];
    let mut from = start;
    let mut opened = None;
    for k in kept.iter().cloned().map(Some).chain(std::iter::once(None)) {
        let to = k.as_ref().map_or(end, |b| b.start);
        if to > from + 1e-6 {
            let inside: Vec<usize> = (0..n).filter(|&i| times[i] >= from - 1e-6 && times[i] <= to + 1e-6).collect();
            let luma0 = looks.first().map_or(0., |l| l.luma);
            let steps: Vec<f64> = inside.windows(2).map(|w| d[w[0]]).collect();
            let luma = if inside.is_empty() { luma0 } else { inside.iter().map(|&i| looks[i].luma).sum::<f64>() / inside.len() as f64 };
            out.push(Shot {
                start: from,
                end: to,
                opened: opened.clone(),
                closed: k.clone(),
                motion: steps.iter().sum::<f64>() / steps.len().max(1) as f64,
                luma,
                black: !inside.is_empty() && inside.iter().all(|&i| black[i]),
            });
        }
        if let Some(b) = k {
            from = b.end;
            opened = Some(b);
        }
    }
    out
}

/// A hard cut known between two sampled frames, narrowed to `precision`
/// seconds: `look_at(t)` reads the frame at t. Each side is found on its
/// own: the last frame still the old picture and the first already the
/// new one (each within a tenth of the change). A step change leaves
/// them a frame apart (a cut); a fast wipe or slide that fitted in one
/// sampled step leaves frames between, and comes back as a wipe over them,
/// so a cut beside it keeps the whole transition.
pub fn refine_cut(b: &Boundary, precision: f64, mut look_at: impl FnMut(f64) -> Option<Look>) -> Boundary {
    let (Some(a), Some(z)) = (look_at(b.start), look_at(b.end)) else { return b.clone() };
    let change = distance(&a, &z);
    let mut cache: Vec<(f64, Look)> = vec![(b.start, a.clone()), (b.end, z.clone())];
    let mut read = |t: f64| -> Option<Look> {
        if let Some((_, l)) = cache.iter().find(|(u, _)| (u - t).abs() < 1e-9) {
            return Some(l.clone());
        }
        let l = look_at(t)?;
        cache.push((t, l.clone()));
        Some(l)
    };
    // The boundary of a predicate true at the start and false at the end.
    let mut edge = |is: &dyn Fn(&Look) -> bool| -> (f64, f64) {
        let (mut lo, mut hi) = (b.start, b.end);
        while hi - lo > precision * 1.01 {
            let mid = (lo + hi) / 2.;
            let Some(m) = read(mid) else { break };
            if is(&m) { lo = mid } else { hi = mid }
        }
        (lo, hi)
    };
    let (last_old, _) = edge(&|m: &Look| distance(m, &a) < 0.1 * change);
    let (_, first_new) = edge(&|m: &Look| distance(m, &z) >= 0.1 * change);
    if first_new - last_old > 2.5 * precision {
        Boundary { kind: Transition::Wipe, start: last_old, end: first_new }
    } else {
        Boundary { kind: b.kind, start: last_old, end: first_new.max(last_old + precision * 0.5) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flat(level: f64, pattern: usize) -> Look {
        let mut grid = [level; 16];
        // A picture with its own layout: brighter cells by pattern.
        for k in 0..16 {
            if (k + pattern) % 3 == 0 {
                grid[k] = (level + 0.4).min(1.);
            }
        }
        let mut hist = [0.; 16];
        for g in grid {
            hist[((g * 16.) as usize).min(15)] += 1. / 16.;
        }
        Look { grid, hist, luma: grid.iter().sum::<f64>() / 16. }
    }
    fn mix(a: &Look, b: &Look, t: f64) -> Look {
        let mut m = a.clone();
        for k in 0..16 {
            m.grid[k] = a.grid[k] * (1. - t) + b.grid[k] * t;
            m.hist[k] = a.hist[k] * (1. - t) + b.hist[k] * t;
        }
        m.luma = a.luma * (1. - t) + b.luma * t;
        m
    }
    fn jitter(l: &Look, i: usize) -> Look {
        let mut m = l.clone();
        let e = ((i * 37) % 7) as f64 * 0.002;
        for g in m.grid.iter_mut() {
            *g = (*g + e).min(1.);
        }
        m
    }

    #[test]
    fn hard_cuts_split_shots_and_a_moving_shot_is_not_cut() {
        let (a, b) = (flat(0.3, 0), flat(0.5, 1));
        let times: Vec<f64> = (0..50).map(|i| i as f64 * 0.2).collect();
        let looks: Vec<Look> = (0..50).map(|i| jitter(if i < 25 { &a } else { &b }, i)).collect();
        let (bounds, shots) = shots(&times, &looks, 0., 10.);
        assert_eq!(bounds.len(), 1, "{bounds:?}");
        assert_eq!(bounds[0].kind, Transition::Cut);
        assert!((bounds[0].start - 4.8).abs() < 1e-6);
        assert_eq!(shots.len(), 2);
        assert!(shots[0].motion < 0.02);
    }

    #[test]
    fn a_dissolve_is_read_as_one_gradual_boundary() {
        let (a, b) = (flat(0.2, 0), flat(0.6, 2));
        let times: Vec<f64> = (0..60).map(|i| i as f64 * 0.2).collect();
        // 1 s dissolve from 5.0 to 6.0.
        let looks: Vec<Look> = times
            .iter()
            .map(|&t| if t <= 5. { a.clone() } else if t >= 6. { b.clone() } else { mix(&a, &b, (t - 5.) / 1.) })
            .collect();
        let (bounds, shots) = shots(&times, &looks, 0., 12.);
        assert_eq!(bounds.len(), 1, "{bounds:?}");
        assert_eq!(bounds[0].kind, Transition::Dissolve);
        assert!(bounds[0].start >= 4.6 && bounds[0].end <= 6.4, "{bounds:?}");
        assert_eq!(shots.len(), 2);
    }

    #[test]
    fn fades_to_and_from_black_are_found_and_the_black_is_its_own_shot() {
        let a = flat(0.5, 0);
        let k = flat(0.0, 5);
        let k = Look { grid: [0.0; 16], hist: { let mut h = [0.; 16]; h[0] = 1.; h }, luma: 0.0 + 0. * k.luma };
        let times: Vec<f64> = (0..60).map(|i| i as f64 * 0.2).collect();
        let looks: Vec<Look> = times
            .iter()
            .map(|&t| {
                if t < 4. { a.clone() } else if t < 5. { mix(&a, &k, (t - 4.) / 1.) } else if t < 7. { k.clone() } else if t < 8. { mix(&k, &a, (t - 7.) / 1.) } else { a.clone() }
            })
            .collect();
        let (bounds, shots) = shots(&times, &looks, 0., 12.);
        let kinds: Vec<_> = bounds.iter().map(|b| b.kind).collect();
        assert_eq!(kinds, vec![Transition::FadeOut, Transition::FadeIn], "{bounds:?}");
        assert!(shots.iter().any(|s| s.black && s.start >= 4.9 && s.end <= 7.1), "{shots:?}");
    }

    #[test]
    fn a_cut_is_narrowed_to_the_frame() {
        let (a, b) = (flat(0.3, 0), flat(0.6, 1));
        let at = 5.123;
        let r = refine_cut(&Boundary { kind: Transition::Cut, start: 5.0, end: 5.25 }, 1. / 30., |t| Some(if t < at { a.clone() } else { b.clone() }));
        assert!(r.start < at && r.end >= at && r.end - r.start <= 1. / 30. + 1e-9, "{r:?}");
    }

    #[test]
    fn a_fast_wipe_inside_one_step_is_found_as_a_wipe() {
        let (a, b) = (flat(0.3, 0), flat(0.6, 1));
        // 5.05 → 5.20: a slide over about five frames.
        let r = refine_cut(&Boundary { kind: Transition::Cut, start: 5.0, end: 5.25 }, 1. / 30., |t| Some(if t < 5.05 { a.clone() } else if t >= 5.2 { b.clone() } else { mix_for_tests(&a, &b, (t - 5.05) / 0.15) }));
        assert_eq!(r.kind, Transition::Wipe, "{r:?}");
        assert!(r.start <= 5.07 && r.end >= 5.18, "{r:?}");
    }
    fn mix_for_tests(a: &Look, b: &Look, t: f64) -> Look {
        mix(a, b, t)
    }

    #[test]
    fn a_steady_pan_is_no_dissolve() {
        // The layout slides: each step moves the bright cells along.
        let times: Vec<f64> = (0..40).map(|i| i as f64 * 0.2).collect();
        let looks: Vec<Look> = (0..40).map(|i| flat(0.3, i / 3)).collect();
        let (bounds, _) = shots(&times, &looks, 0., 8.);
        assert!(bounds.iter().all(|b| b.kind != Transition::Dissolve), "{bounds:?}");
    }
}
