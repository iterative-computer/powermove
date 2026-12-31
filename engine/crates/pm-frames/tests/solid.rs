//! 3D is sent like the rest: a scene with letters of two kinds, a texture and
//! a composition on a screen is drawn from its folder alone, by a machine
//! without Metal and fonts. Runs without the harness (the CoreText font
//! registry needs the main thread).

#[cfg(all(target_os = "macos", feature = "oidn"))]
#[path = "../../pm-export/tests/support/doc.rs"]
mod doc;

#[cfg(all(target_os = "macos", feature = "oidn"))]
mod mac {
    use std::collections::BTreeMap;
    use std::path::{Path, PathBuf};
    use std::sync::Arc;
    use std::sync::atomic::AtomicBool;

    use pm_frames::contract::Solid;
    use pm_frames::pack::{Export, Locked, Mac};
    use pm_frames::{Frames, Sent, Stop};
    use pm_protocol::color::{OutputColor, Precision};
    use pm_protocol::common::{FrameRate, Size, TICKS_PER_SECOND, TickRange, Ticks};
    use pm_protocol::priority::{AlphaOutput, ExportFormat, ExportSettings, QualityTier};
    use pm_render::Renderer;
    use pm_render::text::TextFonts;
    use pm_studio_scene::Fonts;
    use serde_json::{Value, json};

    use crate::doc::*;

    const W: u32 = 192;
    const H: u32 = 108;

    fn fonts() -> Box<dyn TextFonts> {
        use pm_render::text::served::{FixedSeeds, ServedFonts};
        let server = Arc::new(pm_text::served::DirectServer::new(
            pm_text::registry::CoreTextRegistry::new(),
            |r| r.generation(),
        ));
        Box::new(ServedFonts::new(server, Arc::new(FixedSeeds(vec![]))))
    }

    fn solid(id: &str, role: &str, data: Value, at: [f64; 3]) -> Value {
        let d = json!({
            "definition": format!("powermove.3d.{role}"), "version": 1, "w": W, "h": H,
            "params": {}, "data": data,
        });
        let mut out = layer(id, "extension", d, at[0], at[1], 1.0);
        out["threeD"] = json!(true);
        for (name, value) in [("position.z", at[2]), ("rotation.x", 0.), ("rotation.y", 0.)] {
            out["p"][name] = json!({ "v": value, "kf": [], "expr": null });
        }
        out
    }

    fn object(id: &str, source: Value, material: Value, at: [f64; 3]) -> Value {
        solid(id, "object", json!({ "object": { "source": source, "material": material } }), at)
    }

    /// Letters with depth from a text layer, others from a model written as
    /// code, a textured box and a screen that shows a composition with text.
    fn scene() -> Value {
        let mut title = text("title", 1.0);
        title["threeD"] = json!(true);
        title["p"]["position.x"]["v"] = json!(96);
        title["p"]["position.y"]["v"] = json!(30);
        title["d"] = json!({
            "text": "Solid", "font": "Helvetica Neue", "size": 34, "color": "#E83A5E", "align": "center",
            "extrusion": { "version": 1, "enabled": true, "p": { "depth": 8 }, "surfaces": {} },
        });
        let code = r#"text("CODE", { size: .6, depth: .2, bevel: .02, font: "Helvetica" })"#;
        let light = json!({ "light": { "type": "area", "p": { "intensity": 14, "width": 3, "height": 2 } } });
        let camera = json!({
            "camera": { "p": { "fov": 35, "targetX": 0, "targetY": 0, "targetZ": 0 } },
            "environment": { "p": { "ambient": 0.6 } },
        });
        let screen = json!({ "p": { "color": "#000000" }, "screen": "Pscreen" });
        let plain = json!({ "p": { "color": "#56B8A6" } });
        let painted = json!({ "p": { "color": "#FFFFFF" }, "maps": { "color": "paint" } });
        let boxed = |w: f64, h: f64| {
            json!({ "primitive": "box", "parameters": { "width": w, "height": h, "depth": 0.6 } })
        };
        let mut out = project(W, H, 1.0, solid_fill("#203040"), vec![
            solid("camera", "camera", camera, [0., 0.4, 6.]),
            solid("key", "light", light, [-2., 3., 3.]),
            object("word", json!({ "code": code }), plain, [-1.2, -1., 0.]),
            object("box", boxed(0.9, 0.9), painted, [0.6, -0.7, 0.]),
            object("screen", boxed(1.2, 0.8), screen, [2., -0.7, 0.]),
            title,
        ]);
        out["comps"]["Ptest-root"]["studioQuality"] = json!({
            "preset": "custom", "noiseThreshold": 0.2, "minSamples": 4, "maxSamples": 4,
            "timeLimitSeconds": 1, "maxBounces": 3, "caustics": false, "denoise": true,
            "motionBlurSamples": 1,
        });
        let mut words = text("words", 1.0);
        words["p"]["position.x"]["v"] = json!(60);
        words["p"]["position.y"]["v"] = json!(40);
        words["d"]["text"] = json!("Screen");
        words["d"]["size"] = json!(28);
        composition(&mut out, "Pscreen", 120, 80, 1.0, vec![words]);
        out
    }

    fn settings() -> ExportSettings {
        ExportSettings {
            format: ExportFormat::PngSequence { sixteen_bit: true },
            alpha: AlphaOutput::None,
            quality: QualityTier::Max,
            size: Size::new(W, H),
            frame_rate: FrameRate::new(2, 1),
            range: TickRange { start: Ticks::ZERO, end: Ticks::new(TICKS_PER_SECOND).unwrap() },
            audio: false,
            audio_index_playhead: None,
            motion_blur: false,
            color: OutputColor::SrgbImage,
            precision: Precision::Float16,
            dither: false,
            draft_from_proxies: false,
            delivery: Default::default(),
        }
    }

    fn lock(document: &Value, media: &BTreeMap<String, PathBuf>) -> Locked {
        let export = Export {
            document: &load(document),
            composition: "Ptest-root".into(),
            settings: settings(),
            solid: Solid { quality: None, scale: 0.75 },
            definitions: vec![],
            media,
            without_offline: false,
        };
        Locked::new(export).unwrap_or_else(|stop| panic!("{stop}"))
    }

    pub fn main() {
        // SAFETY: nothing else runs yet.
        unsafe { std::env::set_var("PM_FRAMES_3D", "1") };
        let dir = std::env::temp_dir().join(format!("pm-solid-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (folder, work) = (dir.join("folder"), dir.join("work"));
        std::fs::create_dir_all(&work).unwrap();
        let paint = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/still-red.png");
        let mut document = scene();
        asset(&mut document, "paint", "image", "png", 96, 54, 1.0);
        let media = BTreeMap::from([("paint".to_owned(), paint)]);
        let cancel = AtomicBool::new(false);
        let mac = Mac { fonts: Fonts::new(fonts), layers: None, cancel: &cancel };
        let mut locked = lock(&document, &media);
        let packed = locked.pack(&folder, &mac).unwrap_or_else(|stop| panic!("{stop}"));
        packed.complete(&cancel).unwrap();

        let job = locked.job().unwrap();
        let gpu = pm_gpu::Gpu::new("mac").unwrap();
        let mut here = Renderer::new(gpu.device, gpu.queue);
        here.set_text_fonts(Some(fonts()));
        here.set_document_effects(&job.document, &[]).unwrap();
        pm_studio_scene::attach_frames(
            &mut here,
            job.document.clone(),
            &job.media,
            &job.composition,
            None,
            0.75,
            Some(Fonts::new(fonts)),
            pm_studio_scene::is_sequence(&job.settings),
            pm_studio_scene::frames(&job.settings),
        )
        .unwrap();
        let mut here = Frames::new(job, here).unwrap();
        let draw = |frames: &mut Frames| {
            [0., 0.5].map(|t| frames.draw(t).unwrap_or_else(|stop| panic!("{stop}")).rgba)
        };
        // Before anything is drawn from the folder: from then on the letters
        // of this process are the sent ones.
        let pixels = draw(&mut here);

        let there = || -> Result<Frames, Stop> {
            let gpu = pm_gpu::Gpu::without_msl("there").unwrap();
            let mut renderer = Renderer::new(gpu.device, gpu.queue);
            let sent = Sent::open(&folder, &work, &cancel)?;
            sent.equip(&mut renderer)?;
            Frames::new(sent.job.clone(), renderer)
        };
        let sent = draw(&mut there().unwrap_or_else(|stop| panic!("{stop}")));
        for (frame, (a, b)) in pixels.iter().zip(&sent).enumerate() {
            let far = a.iter().zip(b).map(|(a, b)| (a - b).abs()).fold(0.0, f32::max);
            println!("frame {frame}: {far} off at most");
            assert!(far < 0.004, "frame {frame} is {far} off");
        }
        let first = &pixels[0][..4];
        assert!(pixels[0].chunks(4).filter(|p| *p != first).count() > 2_000, "an empty picture");

        let refusals = |document: &Value, size: Size| {
            let mut locked = Locked::new(Export {
                document: &load(document),
                composition: "Ptest-root".into(),
                settings: ExportSettings { size, ..settings() },
                solid: Solid::default(),
                definitions: vec![],
                media: &BTreeMap::new(),
                without_offline: false,
            })
            .unwrap_or_else(|stop| panic!("{stop}"));
            locked.refusals(&dir.join("refusals"), &mac)
        };
        // An old scene keeps to a size of its own; the tracer can't draw one so large.
        let large = Size::new(7680, 4320);
        let shape = solid("o", "object", json!({ "object": { "source": { "primitive": "box" } } }), [0.; 3]);
        let mut old = project(W, H, 1.0, solid_fill("#203040"), vec![shape]);
        assert!(matches!(refusals(&old, large), Err(Stop::NoRoom(_))));
        old["render3d"] = json!("electron");
        assert_eq!(refusals(&old, large).unwrap_or_else(|stop| panic!("{stop}")), []);

        // SAFETY: the renderers above are done with their threads' work.
        unsafe { std::env::remove_var("PM_FRAMES_3D") };
        match there().err() {
            Some(Stop::CannotDraw(what)) => assert!(what[0].text.contains("3D layers"), "{what:?}"),
            other => panic!("3D is drawn unasked: {other:?}"),
        }
        // So are letters with depth where nothing else is 3D, and only those.
        let mut letters = scene();
        letters["layers"].as_array_mut().unwrap().retain(|l| l["id"] == "title");
        let refused = refusals(&letters, Size::new(W, H)).unwrap_or_else(|stop| panic!("{stop}"));
        assert!(format!("{refused:?}").contains("3D layers"), "{refused:?}");
        let title = &mut letters["layers"][0];
        title["d"]["extrusion"]["enabled"] = json!(false);
        assert_eq!(refusals(&letters, Size::new(W, H)).unwrap_or_else(|stop| panic!("{stop}")), []);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

fn main() {
    #[cfg(all(target_os = "macos", feature = "oidn"))]
    mac::main();
}
