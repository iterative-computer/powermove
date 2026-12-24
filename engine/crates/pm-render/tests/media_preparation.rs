#[path = "support/doc.rs"]
mod doc;

use pm_protocol::{color::Precision, common::Size};
use pm_render::{MapResolver, OutputKind, RenderRequest, Renderer};
use serde_json::json;
use std::sync::{Mutex, OnceLock};

fn serial_preparation() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(())).lock().unwrap()
}

#[test]
fn planned_video_preparation_reuses_exact_source_and_decoder_on_first_render() {
    let _serial = serial_preparation();
    let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/video/h264-709-limited.mp4");
    let (w, h) = (256, 144);
    let mut project = doc::project(
        w,
        h,
        2.0,
        doc::no_fill(),
        vec![doc::layer(
            "v",
            "video",
            json!({"asset":"clip","fit":"stretch","w":w,"h":h,"trim":0,"speed":1}),
            f64::from(w) / 2.0,
            f64::from(h) / 2.0,
            2.0,
        )],
    );
    doc::asset(&mut project, "clip", "video", "mp4", w, h, 2.0);
    let document = doc::load(&project);
    let mut assets = MapResolver::default();
    assets.paths.insert("clip".into(), path);
    let request = RenderRequest {
        export: true,
        output_kind: OutputKind::Final,
        ..RenderRequest::at_scale(Size::new(w, h), 1.0, Precision::Float32)
    };
    let time = pm_protocol::common::Ticks::new(pm_time::TICKS_PER_SECOND / 2).unwrap();
    let mut renderer = Renderer::headless().unwrap();

    let prepared = renderer
        .prepare_media(&document, "Ptest-root", time, &request, &assets)
        .unwrap();
    let completed = renderer.finish_media_preparation();
    assert!(prepared.failures.is_empty(), "{:?}", prepared.failures);
    assert!(completed.is_empty(), "{completed:?}");
    assert_eq!(prepared.queued_videos, 1);
    let before = renderer.media_usage();
    assert_eq!(before.sessions, 1);

    let frame = renderer
        .render(&document, "Ptest-root", time, &request, &assets)
        .unwrap();
    renderer.wait_idle();
    assert!(frame.failures.is_empty(), "{:?}", frame.failures);
    // The prepared decoder and its decoded frame serve the first render:
    // one cache hit, no decode, no second session.
    let after = renderer.media_usage();
    assert_eq!(after.cache.hits, before.cache.hits + 1);
    assert_eq!(after.cache.misses, before.cache.misses);
    assert_eq!(after.sessions, 1);

    // The first renderer stays alive and idle. Two more renderers must still
    // be able to prepare; idle workers do not monopolize the global cap.
    let mut idle_renderers = Vec::new();
    for _ in 0..2 {
        let mut next = Renderer::headless().unwrap();
        let queued = next
            .prepare_media(&document, "Ptest-root", time, &request, &assets)
            .unwrap();
        assert_eq!(queued.queued_videos, 1);
        assert!(next.finish_media_preparation().is_empty());
        idle_renderers.push(next);
    }
}

#[test]
fn display_preparation_caches_selected_frame_for_first_render() {
    let _serial = serial_preparation();
    let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/video/h264-709-limited.mp4");
    let (w, h) = (256, 144);
    let mut project = doc::project(
        w,
        h,
        2.0,
        doc::no_fill(),
        vec![doc::layer(
            "v",
            "video",
            json!({"asset":"clip","fit":"stretch","w":w,"h":h,"trim":0,"speed":1}),
            f64::from(w) / 2.0,
            f64::from(h) / 2.0,
            2.0,
        )],
    );
    doc::asset(&mut project, "clip", "video", "mp4", w, h, 2.0);
    let document = doc::load(&project);
    let mut assets = MapResolver::default();
    assets.paths.insert("clip".into(), path);
    let request = RenderRequest {
        export: false,
        output_kind: OutputKind::Final,
        ..RenderRequest::at_scale(Size::new(w, h), 1.0, Precision::Float32)
    };
    let time = pm_protocol::common::Ticks::new(pm_time::TICKS_PER_SECOND / 2).unwrap();
    let mut renderer = Renderer::headless().unwrap();

    let prepared = renderer
        .prepare_media(&document, "Ptest-root", time, &request, &assets)
        .unwrap();
    assert_eq!(prepared.queued_videos, 1);
    assert!(renderer.finish_media_preparation().is_empty());

    let viewer_before = renderer.scrub_stats();
    let frame = renderer
        .render(&document, "Ptest-root", time, &request, &assets)
        .unwrap();
    renderer.wait_idle();
    assert!(frame.failures.is_empty(), "{:?}", frame.failures);
    let viewer_after = renderer.scrub_stats();
    assert_eq!(viewer_after.cached, viewer_before.cached + 1);
    assert_eq!(viewer_after.decoded, viewer_before.decoded);

    let prepared_rgba = renderer.read_rgba(&frame).unwrap();
    let mut cold = Renderer::headless().unwrap();
    let cold_frame = cold
        .render(&document, "Ptest-root", time, &request, &assets)
        .unwrap();
    cold.wait_idle();
    assert!(cold_frame.failures.is_empty(), "{:?}", cold_frame.failures);
    assert_eq!(prepared_rgba, cold.read_rgba(&cold_frame).unwrap());

    // Playback's later planning pass must leave the decoder of a clip
    // already being displayed alone. Its display worker reads ahead itself.
    let ahead = pm_protocol::common::Ticks::new(pm_time::TICKS_PER_SECOND).unwrap();
    let prepared = renderer
        .prepare_media(&document, "Ptest-root", ahead, &request, &assets)
        .unwrap();
    assert!(prepared.failures.is_empty(), "{:?}", prepared.failures);
    assert_eq!(prepared.videos.len(), 1);
    assert_eq!(prepared.queued_videos, 0);
    assert!(renderer.finish_media_preparation().is_empty());

    // Export still explicitly prepares its own independent decoder.
    let export = RenderRequest {
        export: true,
        ..request.clone()
    };
    let prepared = renderer
        .prepare_media(&document, "Ptest-root", ahead, &export, &assets)
        .unwrap();
    assert_eq!(prepared.queued_videos, 1);
    assert!(renderer.finish_media_preparation().is_empty());
}

#[test]
fn preparation_finds_video_inside_a_nested_composition() {
    let _serial = serial_preparation();
    let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/video/h264-709-limited.mp4");
    let (w, h) = (256, 144);
    let mut project = doc::project(
        w,
        h,
        2.0,
        doc::no_fill(),
        vec![doc::layer(
            "pre",
            "precomp",
            json!({"comp":"inner","w":w,"h":h}),
            f64::from(w) / 2.0,
            f64::from(h) / 2.0,
            2.0,
        )],
    );
    doc::composition(
        &mut project,
        "inner",
        w,
        h,
        2.0,
        vec![doc::layer(
            "nested-video",
            "video",
            json!({"asset":"clip","fit":"stretch","w":w,"h":h,"trim":0,"speed":1}),
            f64::from(w) / 2.0,
            f64::from(h) / 2.0,
            2.0,
        )],
    );
    doc::asset(&mut project, "clip", "video", "mp4", w, h, 2.0);
    let document = doc::load(&project);
    let mut assets = MapResolver::default();
    assets.paths.insert("clip".into(), path);
    let request = RenderRequest {
        export: true,
        output_kind: OutputKind::Final,
        ..RenderRequest::at_scale(Size::new(w, h), 1.0, Precision::Float32)
    };
    let time = pm_protocol::common::Ticks::new(pm_time::TICKS_PER_SECOND / 2).unwrap();
    let mut renderer = Renderer::headless().unwrap();
    let prepared = renderer
        .prepare_media(&document, "Ptest-root", time, &request, &assets)
        .unwrap();
    assert!(renderer.finish_media_preparation().is_empty());
    assert!(prepared.failures.is_empty(), "{:?}", prepared.failures);
    assert_eq!(prepared.queued_videos, 1);
}

#[test]
fn display_preparation_is_bounded_across_many_layers() {
    let _serial = serial_preparation();
    let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/video/h264-709-limited.mp4");
    let (w, h) = (256, 144);
    let mut layers = Vec::new();
    for i in 0..12 {
        layers.push(doc::layer(
            &format!("v{i}"),
            "video",
            json!({"asset":"clip","fit":"stretch","w":w,"h":h,"trim":0,"speed":1}),
            f64::from(w) / 2.0,
            f64::from(h) / 2.0,
            2.0,
        ));
    }
    let mut project = doc::project(w, h, 2.0, doc::no_fill(), layers);
    doc::asset(&mut project, "clip", "video", "mp4", w, h, 2.0);
    let document = doc::load(&project);
    let mut assets = MapResolver::default();
    assets.paths.insert("clip".into(), path);
    let request = RenderRequest {
        export: false,
        output_kind: OutputKind::Final,
        ..RenderRequest::at_scale(Size::new(w, h), 1.0, Precision::Float32)
    };
    let time = pm_protocol::common::Ticks::new(pm_time::TICKS_PER_SECOND / 2).unwrap();
    let mut renderer = Renderer::headless().unwrap();
    let prepared = renderer
        .prepare_media(&document, "Ptest-root", time, &request, &assets)
        .unwrap();
    assert!(prepared.failures.is_empty(), "{:?}", prepared.failures);
    assert_eq!(prepared.queued_videos, 12);
    assert!(renderer.finish_media_preparation().is_empty());
    // Eight distinct layer instances share one source identity, then the
    // global prepared-session cap skips the remaining four.
    assert_eq!(renderer.media_usage().sessions, 8);
}

#[test]
fn a_frame_opens_its_new_video_sources_together() {
    let _serial = serial_preparation();
    let fixtures =
        std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/video");
    let (w, h) = (256, 144);
    let clips = [
        "h264-709-limited.mp4",
        "hevc10-709-limited.mp4",
        "vp9-601-limited.webm",
    ];
    let layers = clips
        .iter()
        .enumerate()
        .map(|(i, _)| {
            doc::layer(
                &format!("v{i}"),
                "video",
                json!({"asset":format!("clip{i}"),"fit":"stretch","w":w,"h":h,"trim":0,"speed":1}),
                f64::from(w) / 2.0,
                f64::from(h) / 2.0,
                2.0,
            )
        })
        .collect();
    let mut project = doc::project(w, h, 2.0, doc::no_fill(), layers);
    let mut assets = MapResolver::default();
    for (i, clip) in clips.iter().enumerate() {
        let ext = clip.rsplit('.').next().unwrap();
        doc::asset(&mut project, &format!("clip{i}"), "video", ext, w, h, 2.0);
        assets.paths.insert(format!("clip{i}"), fixtures.join(clip));
    }
    let document = doc::load(&project);
    let request = RenderRequest {
        export: false,
        output_kind: OutputKind::Final,
        ..RenderRequest::at_scale(Size::new(w, h), 1.0, Precision::Float32)
    };
    let time = pm_protocol::common::Ticks::new(pm_time::TICKS_PER_SECOND / 2).unwrap();
    let mut renderer = Renderer::headless().unwrap();
    let frame = renderer
        .render(&document, "Ptest-root", time, &request, &assets)
        .unwrap();
    renderer.wait_idle();
    assert!(frame.failures.is_empty(), "{:?}", frame.failures);
    // Every layer found its frame decoded: the sources were opened and
    // their frames decoded together before the layers drew.
    let stats = renderer.scrub_stats();
    assert_eq!((stats.cached, stats.decoded), (3, 0), "{stats:?}");
}

#[test]
fn sources_past_the_preparation_cap_still_open_together() {
    let _serial = serial_preparation();
    let fixture = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/video/h264-709-limited.mp4");
    let dir = std::env::temp_dir().join(format!("pm-render-prepare-cap-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    struct Clean(std::path::PathBuf);
    impl Drop for Clean {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let _clean = Clean(dir.clone());
    let (w, h) = (256, 144);
    let n = 12;
    let mut assets = MapResolver::default();
    let layers = (0..n)
        .map(|i| {
            let path = dir.join(format!("clip{i}.mp4"));
            std::os::unix::fs::symlink(&fixture, &path).unwrap();
            assets.paths.insert(format!("clip{i}"), path);
            doc::layer(
                &format!("v{i}"),
                "video",
                json!({"asset":format!("clip{i}"),"fit":"stretch","w":w,"h":h,"trim":0,"speed":1}),
                f64::from(w) / 2.0,
                f64::from(h) / 2.0,
                2.0,
            )
        })
        .collect();
    let mut project = doc::project(w, h, 2.0, doc::no_fill(), layers);
    for i in 0..n {
        doc::asset(&mut project, &format!("clip{i}"), "video", "mp4", w, h, 2.0);
    }
    let document = doc::load(&project);
    let request = RenderRequest {
        export: false,
        output_kind: OutputKind::Final,
        ..RenderRequest::at_scale(Size::new(w, h), 1.0, Precision::Float32)
    };
    let time = pm_protocol::common::Ticks::new(pm_time::TICKS_PER_SECOND / 2).unwrap();
    let mut renderer = Renderer::headless().unwrap();
    renderer
        .prepare_media(&document, "Ptest-root", time, &request, &assets)
        .unwrap();
    assert!(renderer.finish_media_preparation().is_empty());
    let frame = renderer
        .render(&document, "Ptest-root", time, &request, &assets)
        .unwrap();
    renderer.wait_idle();
    assert!(frame.failures.is_empty(), "{:?}", frame.failures);
    // Every layer's frame was decoded before drawing, prepared or not.
    let stats = renderer.scrub_stats();
    assert_eq!((stats.cached, stats.decoded), (n, 0), "{stats:?}");
}

/// A wall of clips playing together keeps every clip's decoder from frame to
/// frame, though it is more clips than stay warm while scrubbing.
#[test]
fn clips_on_screen_together_keep_their_decoders() {
    let _serial = serial_preparation();
    let fixture = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/video/h264-709-limited.mp4");
    let dir = tempfile::tempdir().unwrap();
    let (w, h) = (256, 144);
    let n = 6;
    let mut assets = MapResolver::default();
    let layers = (0..n)
        .map(|i| {
            let path = dir.path().join(format!("clip{i}.mp4"));
            std::os::unix::fs::symlink(&fixture, &path).unwrap();
            assets.paths.insert(format!("clip{i}"), path);
            doc::layer(
                &format!("v{i}"),
                "video",
                json!({"asset":format!("clip{i}"),"fit":"stretch","w":w,"h":h,"trim":0,"speed":1}),
                f64::from(w) / 2.0,
                f64::from(h) / 2.0,
                2.0,
            )
        })
        .collect();
    let mut project = doc::project(w, h, 2.0, doc::no_fill(), layers);
    for i in 0..n {
        doc::asset(&mut project, &format!("clip{i}"), "video", "mp4", w, h, 2.0);
    }
    let document = doc::load(&project);
    let request = RenderRequest {
        export: false,
        output_kind: OutputKind::Final,
        ..RenderRequest::at_scale(Size::new(w, h), 1.0, Precision::Float32)
    };
    let mut renderer = Renderer::headless().unwrap();
    let opened = || {
        pm_media::decode::diag::SESSIONS_OPENED.load(std::sync::atomic::Ordering::Relaxed)
    };
    let mut first = 0;
    for frame in 0..5 {
        let time = pm_protocol::common::Ticks::new(frame * pm_time::TICKS_PER_SECOND / 25).unwrap();
        let drawn = renderer
            .render(&document, "Ptest-root", time, &request, &assets)
            .unwrap();
        renderer.wait_idle();
        assert!(drawn.failures.is_empty(), "{:?}", drawn.failures);
        assert_eq!(renderer.media_usage().sessions, n, "after frame {frame}");
        if frame == 0 {
            first = opened();
        }
    }
    assert_eq!(opened() - first, 0, "decoders opened again after the first frame");
}

/// A layer the renderer cannot draw (here an unknown type, as a missing
/// extension's) leaves the media of every other layer prepared.
#[test]
fn media_is_prepared_beside_a_layer_the_renderer_cannot_draw() {
    let _serial = serial_preparation();
    let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/video/h264-709-limited.mp4");
    let (w, h) = (256, 144);
    let mut project = doc::project(
        w,
        h,
        2.0,
        doc::no_fill(),
        vec![
            doc::layer(
                "v",
                "video",
                json!({"asset":"clip","fit":"stretch","w":w,"h":h,"trim":0,"speed":1}),
                f64::from(w) / 2.0,
                f64::from(h) / 2.0,
                2.0,
            ),
            doc::layer("x", "not-installed", json!({}), 0.0, 0.0, 2.0),
        ],
    );
    doc::asset(&mut project, "clip", "video", "mp4", w, h, 2.0);
    let document = doc::load(&project);
    let mut assets = MapResolver::default();
    assets.paths.insert("clip".into(), path);
    let request = RenderRequest::at_scale(Size::new(w, h), 1.0, Precision::Float16);
    let time = pm_protocol::common::Ticks::new(pm_time::TICKS_PER_SECOND / 2).unwrap();
    let mut renderer = Renderer::headless().unwrap();
    let prepared = renderer
        .prepare_media(&document, "Ptest-root", time, &request, &assets)
        .unwrap();
    assert_eq!(prepared.queued_videos, 1);
    assert_eq!(
        prepared.videos,
        vec![("v".to_owned(), prepared.videos[0].1)]
    );
    assert!(renderer.finish_media_preparation().is_empty());
}

/// A viewer frame (preview media) that first draws a large ordinary still
/// decodes nothing on its own thread once the still was prepared ahead: the
/// worker read the file's facts and decoded the preview at the size the draw
/// reads. Unprepared, the same frame decodes it itself (the hitch at a cut
/// to a still), and both draw the same pixels.
#[test]
fn a_prepared_still_is_not_decoded_by_the_viewer_frame_that_first_draws_it() {
    let _serial = serial_preparation();
    let dir = tempfile::tempdir().unwrap();
    let (sw, sh) = (2048u32, 1536u32);
    let rgba: Vec<u8> = (0..sh)
        .flat_map(|y| {
            (0..sw).flat_map(move |x| [(x / 8) as u8, (y / 6) as u8, ((x + y) / 16) as u8, 255])
        })
        .collect();
    let (w, h) = (512, 384);
    let request = RenderRequest::at_scale(Size::new(w, h), 1.0, Precision::Float16);
    let time = pm_protocol::common::Ticks::new(0).unwrap();
    let mut drawn = Vec::new();
    for prepared in [false, true] {
        // A file of its own: a file's facts are read once per process.
        let path = dir.path().join(format!("large-{prepared}.png"));
        let mut encoder = png::Encoder::new(std::fs::File::create(&path).unwrap(), sw, sh);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder
            .write_header()
            .unwrap()
            .write_image_data(&rgba)
            .unwrap();
        let mut project = doc::project(
            w,
            h,
            2.0,
            doc::no_fill(),
            vec![doc::layer(
                "still",
                "image",
                json!({"asset":"pic","w":w,"h":h}),
                f64::from(w) / 2.0,
                f64::from(h) / 2.0,
                2.0,
            )],
        );
        doc::asset(&mut project, "pic", "image", "png", sw, sh, 2.0);
        let document = doc::load(&project);
        let mut assets = MapResolver::default();
        assets.paths.insert("pic".into(), path);
        let mut renderer = Renderer::headless().unwrap();
        renderer.set_preview_media(true, true);
        if prepared {
            let preparation = renderer
                .prepare_media(&document, "Ptest-root", time, &request, &assets)
                .unwrap();
            assert!(
                preparation.failures.is_empty(),
                "{:?}",
                preparation.failures
            );
            assert!(renderer.finish_media_preparation().is_empty());
        }
        let before = pm_perf::snapshot();
        let frame = renderer
            .render(&document, "Ptest-root", time, &request, &assets)
            .unwrap();
        let decodes = pm_perf::snapshot()
            .since(&before)
            .get(pm_perf::Counter::StillDecodes);
        assert!(frame.failures.is_empty(), "{:?}", frame.failures);
        if prepared {
            assert_eq!(decodes, 0, "the frame decoded a still prepared for it");
        } else {
            assert!(decodes >= 1, "an unprepared frame decodes its still");
        }
        drawn.push(renderer.read_rgba(&frame).unwrap());
    }
    assert!(drawn[0] == drawn[1], "a prepared still drew other pixels");
}
