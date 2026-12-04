use super::*;
use std::f64::consts::PI;

const RATE: u32 = 48_000;

fn values(id: &str, set: &[(&str, f64)]) -> Values {
    let mut v = Values::defaults(&defs::definition_of(id).unwrap());
    for &(k, x) in set {
        v.set(k, x);
    }
    v
}

fn sine(f: f64, amp: f64, n: usize) -> Vec<f32> {
    (0..n)
        .map(|i| (amp * (2.0 * PI * f * i as f64 / RATE as f64).sin()) as f32)
        .collect()
}

fn peak(x: &[f32]) -> f64 {
    x.iter().fold(0.0f64, |m, &v| m.max((v as f64).abs()))
}

fn db(x: f64) -> f64 {
    20.0 * x.log10()
}

fn chain(id: &str, set: &[(&str, f64)], channels: usize) -> Chain {
    let plan = ChainPlan {
        slots: vec![SlotPlan {
            id: "a1".into(),
            kind: Kind::of(id).unwrap(),
            index: 0,
            on: Some(true),
            values: values(id, set),
            animated: vec![],
            sidechain: None,
        }],
        latency: Kind::of(id).unwrap().latency(RATE as f64),
    };
    Chain::new(Arc::new(plan), channels, RATE)
}

fn run(c: &mut Chain, buf: &mut [Vec<f32>], block: usize) {
    let n = buf[0].len();
    let mut at = 0;
    while at < n {
        let len = block.min(n - at);
        let mut part: Vec<Vec<f32>> = buf.iter().map(|ch| ch[at..at + len].to_vec()).collect();
        c.process(&mut part, at as i64, len, &[], &mut |_, _, _| f64::NAN, true);
        for (ch, p) in buf.iter_mut().zip(part) {
            ch[at..at + len].copy_from_slice(&p);
        }
        at += len;
    }
}

#[test]
fn an_eq_bell_lifts_its_band_and_leaves_the_rest() {
    let v = values(defs::EQ, &[("b2On", 1.0), ("b2Freq", 1000.0), ("b2Gain", 6.0), ("b2Q", 1.0)]);
    let r = eq::response_db(&v, RATE as f64, &[100.0, 1000.0, 10_000.0]);
    assert!((r[1] - 6.0).abs() < 0.01, "{r:?}");
    assert!(r[0].abs() < 0.3 && r[2].abs() < 0.3, "{r:?}");
    let mut c = chain(defs::EQ, &[("b2On", 1.0), ("b2Freq", 1000.0), ("b2Gain", 6.0)], 1);
    let mut buf = vec![sine(1000.0, 0.25, RATE as usize / 2)];
    run(&mut c, &mut buf, 512);
    let measured = db(peak(&buf[0][RATE as usize / 4..]) / 0.25);
    assert!((measured - 6.0).abs() < 0.05, "{measured}");
}

#[test]
fn a_high_pass_slope_is_what_it_says() {
    for (slope, min_cut) in [(0.0, 22.0), (1.0, 46.0), (2.0, 94.0)] {
        let v = values(defs::EQ, &[("hpOn", 1.0), ("hpFreq", 400.0), ("hpSlope", slope)]);
        let r = eq::response_db(&v, RATE as f64, &[100.0, 400.0, 4000.0]);
        assert!(r[0] < -min_cut, "slope {slope}: {r:?}");
        assert!((r[1] + 3.01).abs() < 0.1, "−3 dB at the corner: {r:?}");
        assert!(r[2].abs() < 0.1, "{r:?}");
    }
}

#[test]
fn a_compressor_settles_on_its_curve_and_makes_up() {
    let mut c = chain(
        defs::COMPRESSOR,
        &[("threshold", -18.0), ("ratio", 3.0), ("knee", 0.0), ("attack", 5.0), ("release", 50.0), ("makeup", 2.0)],
        2,
    );
    let tone = sine(440.0, 0.5, RATE as usize);
    let mut buf = vec![tone.clone(), tone];
    run(&mut c, &mut buf, 480);
    // −6 dBFS peaks over a −18 threshold at 3:1: −14 dBFS, +2 makeup.
    let out = db(peak(&buf[0][RATE as usize / 2..]));
    assert!((out - -12.0).abs() < 0.6, "{out}");
}

#[test]
fn a_sidechain_ducks_the_bed_under_the_voice() {
    let mut c = chain(
        defs::COMPRESSOR,
        &[("threshold", -30.0), ("ratio", 8.0), ("knee", 0.0), ("attack", 2.0), ("release", 100.0)],
        1,
    );
    c.slots[0].side = Some(0);
    let n = RATE as usize / 2;
    let mut bed = vec![sine(200.0, 0.1, n)];
    let voice = vec![vec![vec![0.0f32; n / 2], sine(1000.0, 0.5, n - n / 2)].concat()];
    c.process(&mut bed, 0, n, &[voice], &mut |_, _, _| f64::NAN, true);
    let before = peak(&bed[0][n / 4..n / 2 - 100]);
    let during = peak(&bed[0][n * 3 / 4..]);
    assert!((db(before / 0.1)).abs() < 0.1, "untouched without the key: {before}");
    assert!(db(during / 0.1) < -15.0, "ducked under the key: {during}");
}

#[test]
fn a_gate_drops_noise_below_its_threshold_by_its_range() {
    let mut c = chain(defs::GATE, &[("threshold", -40.0), ("range", 30.0), ("ratio", 20.0)], 1);
    let n = RATE as usize;
    let mut buf = vec![
        (0..n)
            .map(|i| if i < n / 2 { (0.003 * ((i * 7919 % 97) as f64 / 48.0 - 1.0)) as f32 } else { 0.0 })
            .chain(std::iter::empty())
            .collect::<Vec<_>>(),
    ];
    let quiet_in = peak(&buf[0][n / 4..n / 2]);
    run(&mut c, &mut buf, 256);
    let quiet_out = peak(&buf[0][n / 4..n / 2]);
    assert!((db(quiet_out / quiet_in) + 30.0).abs() < 1.0, "{quiet_in} → {quiet_out}");
    // A loud passage opens it fully.
    let mut c = chain(defs::GATE, &[("threshold", -40.0), ("range", 30.0)], 1);
    let mut loud = vec![sine(300.0, 0.3, n / 2)];
    run(&mut c, &mut loud, 256);
    assert!((peak(&loud[0][n / 4..]) - 0.3).abs() < 1e-3);
}

#[test]
fn a_limiter_holds_its_ceiling_and_is_late_by_its_latency() {
    let mut c = chain(defs::LIMITER, &[("ceiling", -6.0), ("release", 50.0)], 2);
    let latency = c.plan.latency;
    assert_eq!(latency, 72);
    let n = RATE as usize / 2;
    let mut x = sine(150.0, 0.3, n);
    for k in (2000..n).step_by(4001) {
        x[k] = 0.98;
        x[k + 1] = -0.95;
    }
    let mut buf = vec![x.clone(), x.clone()];
    run(&mut c, &mut buf, 333);
    let ceiling = 10f64.powf(-6.0 / 20.0);
    assert!(peak(&buf[0]) <= ceiling + 1e-6, "{} > {ceiling}", peak(&buf[0]));
    // Away from peaks the signal passes, late by the latency.
    let i = 1000;
    assert!((buf[0][i + latency] - x[i]).abs() < 1e-6);
}

#[test]
fn de_hum_cuts_the_mains_and_its_harmonics_only() {
    let n = RATE as usize;
    let hum: Vec<f32> = (0..n)
        .map(|i| {
            let t = i as f64 / RATE as f64;
            (0.2 * (2.0 * PI * 60.0 * t).sin() + 0.1 * (2.0 * PI * 180.0 * t).sin()) as f32
        })
        .collect();
    let mut c = chain(defs::DEHUM, &[("frequency", 60.0), ("harmonics", 4.0), ("reduction", 40.0)], 1);
    let mut buf = vec![hum];
    run(&mut c, &mut buf, 512);
    assert!(db(peak(&buf[0][n / 2..]) / 0.3) < -25.0, "{}", peak(&buf[0][n / 2..]));
    let mut c = chain(defs::DEHUM, &[("frequency", 60.0), ("reduction", 40.0)], 1);
    let mut voice = vec![sine(1000.0, 0.3, n / 2)];
    run(&mut c, &mut voice, 512);
    assert!(db(peak(&voice[0][n / 4..]) / 0.3).abs() < 0.2);
}

#[test]
fn de_click_bridges_impulses_and_leaves_a_clean_tone_alone() {
    let n = RATE as usize / 2;
    let clean = sine(300.0, 0.3, n);
    let mut clicked = clean.clone();
    let clicks: Vec<usize> = (3000..n - 500).step_by(5000).collect();
    for &k in &clicks {
        clicked[k] += 0.6;
        clicked[k + 1] -= 0.4;
    }
    let mut c = chain(defs::DECLICK, &[("sensitivity", 50.0)], 1);
    let l = c.plan.latency;
    let mut buf = vec![clicked];
    run(&mut c, &mut buf, 500);
    for &k in &clicks {
        let err = (k.saturating_sub(40)..k + 80)
            .map(|i| (buf[0][i + l] - clean[i]).abs())
            .fold(0.0f32, f32::max);
        assert!(err < 0.05, "click at {k} left {err}");
    }
    let mut c = chain(defs::DECLICK, &[("sensitivity", 50.0)], 1);
    let mut tone = vec![clean.clone()];
    run(&mut c, &mut tone, 500);
    let err = (100..n - l).map(|i| (tone[0][i + l] - clean[i]).abs()).fold(0.0f32, f32::max);
    assert!(err < 1e-6, "{err}");
}

#[test]
fn de_esser_takes_down_sibilance_and_not_the_voice_body() {
    let n = RATE as usize / 2;
    let mut c = chain(defs::DEESSER, &[("frequency", 5000.0), ("threshold", -30.0), ("reduction", 10.0)], 1);
    let mut ess = vec![sine(7000.0, 0.3, n)];
    run(&mut c, &mut ess, 256);
    assert!(db(peak(&ess[0][n / 2..]) / 0.3) < -6.0);
    let mut c = chain(defs::DEESSER, &[("frequency", 5000.0), ("threshold", -30.0), ("reduction", 10.0)], 1);
    let mut body = vec![sine(300.0, 0.3, n)];
    run(&mut c, &mut body, 256);
    assert!(db(peak(&body[0][n / 2..]) / 0.3).abs() < 0.3);
}

#[test]
fn a_reverb_rings_after_its_input_stops() {
    let mut c = chain(defs::REVERB, &[("mix", 100.0), ("predelay", 0.0)], 2);
    let n = RATE as usize;
    let mut buf = vec![vec![0.0f32; n], vec![0.0f32; n]];
    buf[0][0] = 1.0;
    buf[1][0] = 1.0;
    run(&mut c, &mut buf, 512);
    let early = peak(&buf[0][2000..8000]);
    let late = peak(&buf[0][n - 4000..]);
    assert!(early > 1e-3 && late < early, "{early} {late}");
}

#[test]
fn channel_tools_swap_mono_and_pick_a_side() {
    let l = vec![1.0f32; 4];
    let r = vec![0.5f32; 4];
    for (mode, want) in [(1.0, (0.75, 0.75)), (2.0, (0.5, 1.0)), (3.0, (1.0, 1.0)), (4.0, (0.5, 0.5))] {
        let mut c = chain(defs::CHANNEL, &[("mode", mode)], 2);
        let mut buf = vec![l.clone(), r.clone()];
        run(&mut c, &mut buf, 4);
        assert_eq!((buf[0][3], buf[1][3]), want, "mode {mode}");
    }
}

#[test]
fn renders_of_any_size_from_one_point_are_the_same_samples() {
    // An animated EQ gain and compressor: block size never changes a sample.
    let mut slots = Vec::new();
    for (i, (id, set)) in [
        (defs::EQ, vec![("b1On", 1.0), ("b1Gain", 6.0)]),
        (defs::COMPRESSOR, vec![("threshold", -24.0)]),
        (defs::REVERB, vec![("mix", 30.0)]),
        (defs::LIMITER, vec![("ceiling", -3.0)]),
    ]
    .into_iter()
    .enumerate()
    {
        let v = values(id, &set);
        let animated = if id == defs::EQ { vec![v.index("b1Gain").unwrap()] } else { vec![] };
        slots.push(SlotPlan {
            id: format!("a{i}"),
            kind: Kind::of(id).unwrap(),
            index: i,
            on: Some(true),
            values: v,
            animated,
            sidechain: None,
        });
    }
    let latency = slots.iter().map(|s| s.kind.latency(RATE as f64)).sum();
    let plan = Arc::new(ChainPlan { slots, latency });
    let n = RATE as usize / 2;
    let input: Vec<f32> = (0..n)
        .map(|i| (0.6 * (i as f64 * 0.031).sin() * (i as f64 * 0.0007).cos()) as f32)
        .collect();
    let render = |sizes: &[usize]| {
        let mut c = Chain::new(plan.clone(), 1, RATE);
        let mut out = Vec::new();
        let mut at = 0;
        let mut k = 0;
        while at < n {
            let len = sizes[k % sizes.len()].min(n - at);
            let mut part = vec![input[at..at + len].to_vec()];
            c.process(
                &mut part,
                at as i64,
                len,
                &[],
                &mut |_, _, t| (t * 40.0).sin() * 9.0,
                true,
            );
            out.extend(part.remove(0));
            at += len;
            k += 1;
        }
        out
    };
    let a = render(&[512]);
    let b = render(&[1, 127, 4096, 33, 1000]);
    assert!(a.iter().zip(&b).all(|(x, y)| x.to_bits() == y.to_bits()));
}

#[test]
fn bypass_and_zero_mix_pass_the_signal_through_exactly() {
    let input = sine(500.0, 0.4, 4096);
    for (on, mix) in [(false, 100.0), (true, 0.0)] {
        let mut c = chain(defs::COMPRESSOR, &[("threshold", -40.0), ("mix", mix)], 1);
        c.slots[0].wet = if on { mix as f32 / 100.0 } else { 0.0 };
        if !on {
            let mut plan = (*c.plan).clone();
            plan.slots[0].on = Some(false);
            c = Chain::new(Arc::new(plan), 1, RATE);
        }
        let mut buf = vec![input.clone()];
        run(&mut c, &mut buf, 256);
        assert_eq!(buf[0], input);
    }
}

#[test]
fn every_definition_has_a_processor_and_sane_defaults() {
    for d in defs::definitions() {
        let kind = Kind::of(&d.id).unwrap_or_else(|| panic!("{}", d.id));
        let v = Values::defaults(&d);
        let mut p = Proc::new(kind, 2, RATE as f64);
        p.configure(&v, RATE as f64);
        assert!(defs::is_audio(&d));
    }
}
