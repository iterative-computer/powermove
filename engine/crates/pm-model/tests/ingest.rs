//! `v1_ingest` (docs/rust-engine.md, section 5, "At the document boundary").

use pm_model::ingest::{FRAME_TOLERANCE, IngestRate};
use pm_time::{Rate, RateSource, SUPPORTED_RATES, TICKS_PER_SECOND, TimeError, seconds_from_ticks};
use proptest::prelude::*;

/// The float rates documents store for NTSC, with the exact rate each means.
const NTSC_FLOATS: [(f64, Rate); 4] = [
    (29.97, Rate::FPS_29_97),
    (23.976, Rate::FPS_23_976),
    (59.94, Rate::FPS_59_94),
    (29.97002997, Rate::FPS_29_97),
];

fn rate(fps: f64) -> IngestRate {
    IngestRate::from_document(None, Some(fps)).unwrap()
}

/// Ways a frame-aligned time reaches a document from JavaScript: `n / fps`,
/// `n × (1 / fps)`, and a step from the previous frame.
fn legacy_times(n: i64, fps: f64) -> [f64; 3] {
    let nf = n as f64;
    [nf / fps, nf * (1.0 / fps), (nf - 1.0) / fps + 1.0 / fps]
}

#[test]
fn ntsc_floats_ingest_on_their_frames_at_one_million() {
    for (fps, exact) in NTSC_FLOATS {
        let r = rate(fps);
        assert_eq!(r.rate, exact, "{fps}");
        assert_eq!(r.source, RateSource::Ntsc, "{fps}");
        assert_eq!(
            r.fps.to_bits(),
            fps.to_bits(),
            "{fps}: rule 1 uses the stored float"
        );
        for base in [1_000_000i64, -1_000_000] {
            for n in base - 50..=base + 50 {
                for t in legacy_times(n, fps) {
                    let time = r.time(t).unwrap();
                    assert_eq!(time.frame, Some(n), "{fps} n={n} t={t}");
                    assert_eq!(time.ticks, exact.frame_start(n).unwrap(), "{fps} n={n}");
                    assert_eq!(exact.frame_of(time.ticks), n);
                    assert_eq!(time.original.to_bits(), t.to_bits());
                }
            }
        }
    }
}

#[test]
fn the_one_million_vectors() {
    // Frame 10^6 at 30000/1001 starts at 10^6 × 23,543,520 ticks
    // (33,366.666… s); at 24000/1001, 10^6 × 29,429,400; at 60000/1001,
    // 10^6 × 11,771,760.
    let cases = [
        (29.97, 23_543_520_000_000i64),
        (29.97002997, 23_543_520_000_000),
        (23.976, 29_429_400_000_000),
        (59.94, 11_771_760_000_000),
    ];
    for (fps, ticks) in cases {
        let time = rate(fps).time(1_000_000.0 / fps).unwrap();
        assert_eq!(time.ticks, ticks, "{fps}");
        // The float time itself is off the exact grid by about one frame
        // (29.97 is 1e-6 slower than 30000/1001); ingest puts it on frame 10^6.
        let nearest = pm_time::ticks_from_seconds(1_000_000.0 / fps).unwrap();
        if fps != 29.97002997 {
            assert!((nearest - ticks).abs() > TICKS_PER_SECOND / 100, "{fps}");
        }
    }
}

#[test]
fn integer_and_exact_rates_ingest_on_their_frames() {
    for (fps, exact) in [
        (24.0, Rate::FPS_24),
        (25.0, Rate::FPS_25),
        (30.0, Rate::FPS_30),
        (60.0, Rate::FPS_60),
        (120.0, Rate::FPS_120),
        (30000.0 / 1001.0, Rate::FPS_29_97),
        (24000.0 / 1001.0, Rate::FPS_23_976),
        (120000.0 / 1001.0, Rate::FPS_119_88),
        (240000.0 / 1001.0, Rate::FPS_239_76),
    ] {
        let r = rate(fps);
        assert_eq!(r.rate, exact);
        for n in [
            0i64,
            1,
            2,
            7,
            1799,
            1800,
            17982,
            1_000_000,
            -1,
            -1_000_000,
            100_000_000,
        ] {
            let time = r.time(n as f64 / fps).unwrap();
            assert_eq!(time.ticks, exact.frame_start(n).unwrap(), "{fps} {n}");
        }
    }
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 20_000, ..ProptestConfig::default() })]

    #[test]
    fn frame_aligned_floats_land_on_their_frames(which in 0usize..4, n in -100_000_000i64..=100_000_000) {
        let (fps, exact) = NTSC_FLOATS[which];
        let r = rate(fps);
        for t in legacy_times(n, fps) {
            let time = r.time(t).unwrap();
            prop_assert_eq!(time.frame, Some(n));
            prop_assert_eq!(time.ticks, exact.frame_start(n).unwrap());
        }
    }

    #[test]
    fn seconds_of_round_trips_frame_starts(which in 0usize..4, n in -100_000_000i64..=100_000_000) {
        let (fps, exact) = NTSC_FLOATS[which];
        let r = rate(fps);
        let ticks = exact.frame_start(n).unwrap();
        let seconds = r.seconds_of(ticks);
        prop_assert_eq!(seconds.to_bits(), (n as f64 / fps).to_bits());
        prop_assert_eq!(r.time(seconds).unwrap().ticks, ticks);
    }

    #[test]
    fn seconds_of_round_trips_frame_starts_at_every_rate(which in 0usize..SUPPORTED_RATES.len(), n in -100_000_000i64..=100_000_000) {
        // Amendment 1: created frame-aligned times are n / fps_f64, which
        // re-ingests to the same frame at every n, for every supported rate
        // stored as its nearest float.
        let exact = SUPPORTED_RATES[which];
        let r = IngestRate::from_document(None, Some(exact.to_f64())).unwrap();
        prop_assert_eq!(r.rate, exact);
        let ticks = exact.frame_start(n).unwrap();
        prop_assert_eq!(r.time(r.seconds_of(ticks)).unwrap().ticks, ticks);
    }

    #[test]
    fn seconds_of_round_trips_mid_frame_ticks(which in 0usize..4, n in -199_999i64..=199_999, eighths in 2i64..=6) {
        // Ticks at least a quarter frame from a frame start are written as
        // ticks / TICKS. The float grid of a 29.97 document drifts 1e-6 × n
        // frames from the exact one and the tolerance adds 1e-9 × |n|; below
        // 200,000 frames the two stay under a quarter frame.
        let (fps, exact) = NTSC_FLOATS[which];
        let r = rate(fps);
        let ticks = exact.frame_start(n).unwrap() + exact.exact_frame_ticks().unwrap() * eighths / 8;
        let seconds = r.seconds_of(ticks);
        prop_assert_eq!(seconds.to_bits(), seconds_from_ticks(ticks).to_bits());
        prop_assert_eq!(r.time(seconds).unwrap().ticks, ticks);
    }

    #[test]
    fn off_grid_ticks_round_trip_with_exact_floats(which in 0usize..SUPPORTED_RATES.len(), n in -100_000_000i64..=100_000_000, eighths in 1i64..=7) {
        // With the exact rate stored (fpsRational, or a float that is the
        // exact rate), the float grid is the exact grid; off-grid ticks an
        // eighth of a frame or more from a frame start round-trip to ±10⁸.
        let exact = SUPPORTED_RATES[which];
        let r = IngestRate::from_document(Some([exact.num(), exact.den()]), Some(exact.to_f64())).unwrap();
        let ticks = exact.frame_start(n).unwrap() + exact.exact_frame_ticks().unwrap() * eighths / 8;
        let seconds = r.seconds_of(ticks);
        prop_assert_eq!(seconds.to_bits(), seconds_from_ticks(ticks).to_bits());
        let back = r.time(seconds).unwrap();
        prop_assert_eq!(back.ticks, ticks);
        prop_assert_eq!(back.frame, None);
    }

    #[test]
    fn off_grid_floats_keep_their_offset_to_1e8(which in 0usize..4, n in -100_000_000i64..=100_000_000, fraction in 0.2f64..0.8) {
        // Amendment 1: a time a fifth of a frame or more from the document's
        // float grid is never pulled onto a frame, however far from zero
        // (with section 5's 1e-6 this failed beyond 500,000 frames).
        let (fps, _) = NTSC_FLOATS[which];
        let t = (n as f64 + fraction) / fps;
        let time = rate(fps).time(t).unwrap();
        prop_assert_eq!(time.frame, None);
        prop_assert_eq!(time.ticks, pm_time::ticks_from_seconds(t).unwrap());
    }
}

#[test]
fn ticks_over_ticks_drifts_a_frame_at_one_million_with_float_29_97() {
    // Why amendment 1 writes created frame starts with seconds_of: in a
    // document that stores fps 29.97, frame 10^6 written as ticks / TICKS
    // re-ingests as frame 999,999. `seconds_of` writes 10^6 / 29.97, which
    // holds.
    let r = rate(29.97);
    let ticks = Rate::FPS_29_97.frame_start(1_000_000).unwrap();
    let written = seconds_from_ticks(ticks);
    let back = r.time(written).unwrap();
    assert_eq!(back.frame, Some(999_999));
    assert_ne!(back.ticks, ticks);
    let seconds = r.seconds_of(ticks);
    assert_eq!(seconds.to_bits(), (1_000_000.0f64 / 29.97).to_bits());
    let back = r.time(seconds).unwrap();
    assert_eq!((back.frame, back.ticks), (Some(1_000_000), ticks));
    // With the exact float stored, ticks / TICKS lands on the frame too.
    let exact = rate(30000.0 / 1001.0);
    assert_eq!(exact.time(written).unwrap().ticks, ticks);
}

#[test]
fn the_one_million_round_trip_at_every_float_rate() {
    // n = 10^6 (about 9.3 hours at 29.97): ingest, move by whole frames,
    // write back, re-ingest.
    for (fps, exact) in NTSC_FLOATS {
        let r = rate(fps);
        let time = r.time(1_000_000.0 / fps).unwrap();
        assert_eq!(time.ticks, exact.frame_start(1_000_000).unwrap());
        for delta in [-3i64, -1, 1, 2, 1_000] {
            let moved = exact.frame_start(1_000_000 + delta).unwrap();
            let written = r.seconds_of(moved);
            assert_eq!(
                written.to_bits(),
                ((1_000_000 + delta) as f64 / fps).to_bits(),
                "{fps} {delta}"
            );
            let back = r.time(written).unwrap();
            assert_eq!(
                (back.frame, back.ticks),
                (Some(1_000_000 + delta), moved),
                "{fps} {delta}"
            );
        }
        // Moved off the grid: ticks / TICKS, and the offset survives.
        let off = time.ticks + exact.exact_frame_ticks().unwrap() / 2;
        let written = r.seconds_of(off);
        assert_eq!(written.to_bits(), seconds_from_ticks(off).to_bits());
        let back = r.time(written).unwrap();
        assert_eq!((back.frame, back.ticks), (None, off), "{fps}");
    }
}

#[test]
fn off_frame_times_take_the_nearest_tick() {
    let r = rate(29.97);
    for (n, fraction) in [
        (0i64, 0.25),
        (10, 0.5),
        (1_000, 0.01),
        (-30, 0.75),
        (100_000, 0.2),
        (1_000_000, 0.25),
        (100_000_000, 0.3),
    ] {
        let t = (n as f64 + fraction) / 29.97;
        let time = r.time(t).unwrap();
        assert_eq!(time.frame, None, "{n} {fraction}");
        assert_eq!(time.ticks, pm_time::ticks_from_seconds(t).unwrap());
    }
    // A time within the tolerance of a frame is on it.
    let near = (1_000.0 + 0.5 * FRAME_TOLERANCE * 1_000.0) / 29.97;
    assert_eq!(r.time(near).unwrap().frame, Some(1_000));
    let far = (1_000.0 + 2.0 * FRAME_TOLERANCE * 1_000.0) / 29.97;
    assert_eq!(r.time(far).unwrap().frame, None);
    // Below one frame the tolerance is absolute (1e-9 of a frame).
    let t = 0.4e-9 / 29.97;
    assert_eq!(r.time(t).unwrap().frame, Some(0));
    assert_eq!(r.time(t).unwrap().ticks, 0);
    let t = 2e-9 / 29.97;
    assert_eq!(r.time(t).unwrap().frame, None);
}

#[test]
fn tolerance_is_relative_and_amended() {
    // Amendment 1: 1e-9 × |n|. A quarter frame off the grid at 10^6 frames
    // keeps its offset; with section 5's 1e-6 it landed on frame 10^6.
    assert_eq!(FRAME_TOLERANCE, 1e-9);
    let r = rate(29.97);
    let t = (1_000_000.0 + 0.25) / 29.97;
    let time = r.time(t).unwrap();
    assert_eq!(time.frame, None);
    // At 10^8 frames the tolerance is a tenth of a frame.
    let t = (100_000_000.0 + 0.05) / 29.97;
    assert_eq!(r.time(t).unwrap().frame, Some(100_000_000));
    let t = (100_000_000.0 + 0.15) / 29.97;
    assert_eq!(r.time(t).unwrap().frame, None);
}

#[test]
fn seconds_of_formats_grid_and_off_grid_times() {
    let r = rate(24.0);
    let time = r.time(0.1).unwrap();
    // Moved by a frame from an off-grid time: still off the grid.
    let moved = time.ticks + Rate::FPS_24.exact_frame_ticks().unwrap();
    assert_eq!(r.seconds_of(moved), seconds_from_ticks(moved));
    // Moved onto a frame start: n / fps.
    let frame = Rate::FPS_24.frame_start(7).unwrap();
    assert_eq!(r.seconds_of(frame).to_bits(), (7.0f64 / 24.0).to_bits());
    assert_eq!(r.seconds_of(TICKS_PER_SECOND / 2), 0.5);
}

#[test]
fn rates_follow_fps_rational_then_the_float() {
    let r = IngestRate::from_document(Some([30000, 1001]), Some(29.97)).unwrap();
    assert_eq!(
        (r.rate, r.source, r.fps),
        (Rate::FPS_29_97, RateSource::Exact, 29.97)
    );
    // An fps that disagrees with fpsRational is not used for rule 1.
    let r = IngestRate::from_document(Some([30000, 1001]), Some(30.0)).unwrap();
    assert_eq!(r.rate, Rate::FPS_29_97);
    assert_eq!(r.fps, 30000.0 / 1001.0);
    let r = IngestRate::from_document(Some([25, 1]), None).unwrap();
    assert_eq!((r.rate, r.fps), (Rate::FPS_25, 25.0));
    // An invalid fpsRational falls back to the float.
    let r = IngestRate::from_document(Some([0, 1]), Some(59.94)).unwrap();
    assert_eq!((r.rate, r.source), (Rate::FPS_59_94, RateSource::Ntsc));
    // Unusual rates keep working through the ceil and Euclidean math.
    let r = IngestRate::from_document(None, Some(12.5)).unwrap();
    assert_eq!(r.rate, Rate::new(25, 2).unwrap());
    assert_eq!(
        r.time(1.0 / 12.5 * 3.0).unwrap().ticks,
        3 * TICKS_PER_SECOND * 2 / 25
    );
    assert_eq!(
        IngestRate::from_document(None, None),
        Err(TimeError::InvalidFloatRate)
    );
    assert_eq!(
        IngestRate::from_document(None, Some(0.0)),
        Err(TimeError::InvalidFloatRate)
    );
}

#[test]
fn invalid_times_are_errors() {
    let r = rate(30.0);
    assert_eq!(r.time(f64::NAN), Err(TimeError::NonFiniteSeconds));
    assert_eq!(r.time(f64::INFINITY), Err(TimeError::NonFiniteSeconds));
    assert_eq!(r.time(1e300), Err(TimeError::Overflow));
    assert_eq!(r.time(1e13), Err(TimeError::Overflow));
    // About ±414 years fit.
    assert!(r.time(1e10).is_ok());
}
