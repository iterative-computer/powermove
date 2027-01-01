//! Live titles and the same titles from a sent folder must draw identically.
#![cfg(target_os = "linux")]
#[path = "support/doc.rs"]
mod doc;

use pm_protocol::{
    color::Precision,
    common::{Size, Ticks},
};
use pm_render::text::{
    host::EngineFonts,
    lines::{SentFonts, Tape},
};
use pm_render::{MapResolver, RenderRequest, Renderer};
use pm_text::host::{FontBroker, FontHealth, FontService, serve};
use serde_json::json;
use std::sync::Arc;

#[test]
fn linux_titles() {
    let broker = FontBroker::new();
    let (send, recv) = std::sync::mpsc::channel();
    let service = {
        let broker = broker.clone();
        std::thread::spawn(move || {
            let mut fonts = FontService::new().unwrap();
            while recv.recv() == Ok(true) {
                serve(&mut fonts, broker.take_asks());
            }
        })
    };
    let wake = send.clone();
    broker.set_wake(Arc::new(move || wake.send(true).unwrap()));
    let health = FontHealth::default();
    let gpu = pm_gpu::Gpu::new("titles").unwrap();
    println!("{} ({:?})", gpu.info.name, gpu.info.backend);
    let mut renderer = Renderer::new(gpu.device, gpu.queue);
    let (w, h) = (1200, 520);
    let request = RenderRequest::sized(Size::new(w, h), Precision::Float16);
    let mut failed = Vec::new();
    for (name, lines) in [
        (
            "scripts",
            ["東京の朝  •  서울의 밤", "नमस्ते दुनिया", "สวัสดีชาวโลก"],
        ),
        ("rtl", ["أهلاً بالعالم", "שלום עולם", "مرحبا  👋  🌎  🚀"]),
        ("variable", ["Inter  150", "Inter  500", "Inter  850"]),
        ("level2", ["夜空の下", "مساء الخير", "🚀  ✨  🌍"]),
    ] {
        let layers = lines
            .iter()
            .enumerate()
            .map(|(i, text)| {
                let mut d = json!({"text":text, "font":"Inter", "size":88, "align":"center",
                "color":(["#F6EFDC", "#72E3CE", "#FFB780"][i])});
                if name == "variable" {
                    d["fontAxis.wght"] = json!(([150, 500, 850][i]));
                }
                if name == "level2" {
                    match i {
                        0 => d["font"] = json!("SF Pro Display"),
                        1 => {
                            d.as_object_mut().unwrap().remove("font");
                        }
                        _ => {}
                    }
                }
                let mut layer = doc::layer(
                    &format!("title{i}"),
                    "text",
                    d,
                    600.,
                    108. + 152. * i as f64,
                    2.,
                );
                layer["compat"] = json!(if name == "level2" { 2 } else { 1 });
                layer
            })
            .collect();
        let doc = doc::load(&doc::project(w, h, 2., doc::solid_fill("#13223A"), layers));
        let tape = Tape::default();
        let live = || Box::new(EngineFonts::new(&broker, &health));
        renderer.set_text_fonts(Some(Box::new(tape.record(live()))));
        let media = MapResolver::default();
        let (_, failures) = renderer
            .plan(&doc, "Ptest-root", Ticks::ZERO, &request, &media)
            .unwrap();
        assert!(failures.is_empty(), "{failures:?}");
        assert_eq!(health.take_failure(), None);
        let draw = |r: &mut Renderer| {
            let frame = r
                .render(&doc, "Ptest-root", Ticks::ZERO, &request, &media)
                .unwrap();
            assert!(frame.failures.is_empty(), "{:?}", frame.failures);
            r.read_rgba(&frame).unwrap()
        };
        renderer.set_text_fonts(Some(live()));
        let pixels = draw(&mut renderer);
        assert_eq!(health.take_failure(), None);
        if let Some(dir) = std::env::var_os("PM_LINES_SHOTS") {
            let path = std::path::Path::new(&dir).join(format!("{name}.png"));
            let mut png = png::Encoder::new(std::fs::File::create(path).unwrap(), w, h);
            png.set_color(png::ColorType::Rgba);
            let rgba: Vec<_> = pixels
                .iter()
                .map(|v| (v.clamp(0., 1.) * 255.).round() as u8)
                .collect();
            png.write_header().unwrap().write_image_data(&rgba).unwrap();
        }
        // Each of the three rows must have ink. A blank replay could
        // otherwise match a blank live render.
        let ink = [108, 260, 412].map(|y: usize| {
            let row = 4 * w as usize;
            pixels[(y - 74) * row..(y + 74) * row]
                .chunks_exact(4)
                .filter(|p| p[0] > 0.5 || p[1] > 0.5)
                .count()
        });
        assert!(ink.iter().all(|&n| n > 300), "{name}: {ink:?}");
        if name == "variable" {
            assert!(ink[0] < ink[1] && ink[1] < ink[2], "{ink:?}");
        }
        let bytes = tape.to_bytes();
        println!("{name} {:?}", tape.census());
        renderer.set_text_fonts(Some(Box::new(SentFonts::open(&bytes).unwrap())));
        match renderer.render(&doc, "Ptest-root", Ticks::ZERO, &request, &media) {
            Ok(frame) => {
                let replay = renderer.read_rgba(&frame).unwrap();
                if !frame.failures.is_empty()
                    || pixels.len() != replay.len()
                    || !pixels
                        .iter()
                        .zip(replay)
                        .all(|(a, b)| a.to_bits() == b.to_bits())
                {
                    failed.push(format!("{name}: replay differs, {:?}", frame.failures));
                }
            }
            Err(e) => failed.push(format!("{name}: {:.300}", e.to_string())),
        }
    }
    send.send(false).unwrap();
    service.join().unwrap();
    assert!(failed.is_empty(), "{failed:?}");
}
