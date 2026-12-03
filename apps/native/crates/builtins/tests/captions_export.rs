//! w243: an agent's export of a captioned reel draws the frame the viewer
//! draws. With the options an agent gets when it names none, the export
//! plan's frame shows the captions on the viewer's rows; `captionsBurn: false`
//! still leaves them out. Runs on the main thread (CoreText's registry).

#[cfg(target_os = "macos")]
fn main() {
    use pm_protocol::color::Precision;
    use pm_protocol::common::{Size, Ticks};
    use pm_render::{MapResolver, RenderRequest, Renderer};
    use serde_json::{Value, json};
    use std::sync::Arc;

    // Round 9's reel at a quarter of 1080×1920: one band pinned by
    // position.y with a negative offsetY (at 56% of the height), pop words
    // with the spoken word highlighted, over a dark backdrop.
    let (w, h) = (270u32, 480u32);
    let channel = |v: f64| json!({"v": v, "kf": [], "expr": null});
    let layer = |id: &str, ty: &str, d: Value, x: f64, y: f64| {
        let mut p = serde_json::Map::new();
        for (k, v) in [
            ("anchor.x", 0.),
            ("anchor.y", 0.),
            ("anchor.z", 0.),
            ("position.x", x),
            ("position.y", y),
            ("position.z", 0.),
            ("scale.x", 100.),
            ("scale.y", 100.),
            ("scale.z", 100.),
            ("rotation", 0.),
            ("rotation.x", 0.),
            ("rotation.y", 0.),
            ("orientation.x", 0.),
            ("orientation.y", 0.),
            ("orientation.z", 0.),
            ("opacity", 100.),
            ("skew", 0.),
            ("perspective", 50.),
        ] {
            p.insert(k.into(), channel(v));
        }
        json!({"id": id, "type": ty, "name": id, "from": 0, "dur": 3, "on": true,
            "lock": false, "shy": false, "collapsed": true, "threeD": false,
            "solo": false, "color": "#4C8DFF", "blend": "normal", "mblur": false,
            "parent": null, "group": null, "matteSource": null, "p": p, "fx": [],
            "transitionIn": null, "transitionOut": null, "masks": [], "d": d,
            "locked_intent": {}})
    };
    let word = |text: &str, start: f64, end: f64| json!({"text": text, "start": start, "end": end});
    let captions = json!({
        "cues": [{"id": "c1", "start": 0.1, "end": 2.0, "text": "I got rich",
            "words": [word("I", 0.1, 0.3), word("got", 0.35, 0.6), word("rich", 0.7, 1.4)]}],
        "style": {"align": "center", "box": false, "boxColor": "#000000", "boxOpacity": 72,
            "boxPadding": 6.2, "boxRadius": 3.6, "fill": "#FFFFFF", "font": "SF Pro Display",
            "highlight": true, "highlightColor": "#FFD43B", "highlightScale": 116,
            "italic": false, "leading": 1.05, "maxLines": 2, "maxWidth": 76,
            "offsetX": 0, "offsetY": -149.75, "placement": "middle", "preset": "custom",
            "safeMargin": 8, "size": 20.74, "stroke": 3.11, "strokeColor": "#000000",
            "textCase": "upper", "tracking": 0, "weight": 900, "wordAnimation": "pop"}
    });
    let backdrop = layer(
        "bg",
        "solid",
        json!({"color": "#202830", "w": w, "h": h}),
        f64::from(w) / 2.,
        f64::from(h) / 2.,
    );
    let caps = layer("caps", "captions", captions, f64::from(w) / 2., 419.75);
    let text = json!({"id": "Preel", "name": "Reel", "w": w, "h": h, "fps": 30, "dur": 3,
        "bg": "#000000", "markers": [], "work": [0, 3], "params": {}, "shutter": 0.5,
        "layers": [caps, backdrop], "assets": {}, "comps": {}})
    .to_string();
    let snapshot =
        pm_kernel::DocumentStore::new_untitled(pm_model::json::parse(&text).unwrap()).snapshot();
    let composition = snapshot.render_comp();
    // What an agent's export_video asks for when it names nothing else.
    let exported = |extra: Value, renderer: &Renderer| {
        let mut asked = json!({"format": "mp4", "width": w, "height": h, "fps": 30,
            "range": "all", "mblur": false, "audio": false, "alpha": false});
        for (k, v) in extra.as_object().unwrap() {
            asked[k] = v.clone();
        }
        let options = pm_builtins::delivery::agent_options(asked.as_object().unwrap()).unwrap();
        let planned = pm_builtins::delivery::plan(&snapshot, &options, 0.).unwrap();
        let job = pm_export::render::ExportJob {
            document: snapshot.document.clone(),
            composition: composition.clone(),
            settings: planned.settings.unwrap(),
            media: Default::default(),
            destination: std::env::temp_dir().join("w243-unused.mp4"),
            overwrite: pm_export::Overwrite::Fail,
            mode: None,
            seed: 0,
        };
        pm_export::render::plan_export_for(&job, renderer).unwrap()
    };

    let mut renderer = Renderer::headless().unwrap();
    let server = Arc::new(pm_text::served::DirectServer::new(
        pm_text::registry::CoreTextRegistry::new(),
        |r| r.generation(),
    ));
    renderer.set_text_fonts(Some(Box::new(pm_render::text::served::ServedFonts::new(
        server,
        Arc::new(pm_render::text::served::NoSeeds),
    ))));
    let burned = exported(json!({}), &renderer);
    let unburned = exported(json!({"captionsBurn": false}), &renderer);
    let at = Ticks::new(pm_time::TICKS_PER_SECOND).unwrap();
    let mut draw = |document: &pm_model::Document, request: &RenderRequest| {
        let frame = renderer
            .render(document, &composition, at, request, &MapResolver::default())
            .unwrap();
        assert!(frame.failures.is_empty(), "{:?}", frame.failures);
        renderer.read_rgba(&frame).unwrap()
    };
    // Caption ink: white or highlight-yellow pixels (the backdrop is dark),
    // and the rows it covers.
    let ink = |rgba: &[f32]| {
        let rows: Vec<u32> = rgba
            .chunks_exact(4)
            .enumerate()
            .filter(|(_, p)| p[0] > 0.7 && p[1] > 0.7)
            .map(|(i, _)| i as u32 / w)
            .collect();
        (
            rows.len(),
            rows.iter().min().copied(),
            rows.iter().max().copied(),
        )
    };

    let viewer = draw(
        &snapshot.document,
        &RenderRequest::at_scale(Size::new(w, h), 1.0, Precision::Float32),
    );
    let (viewer_ink, top, bottom) = ink(&viewer);
    assert!(
        viewer_ink > 200,
        "the viewer draws the caption: {viewer_ink}"
    );
    let middle = f64::from(top.unwrap() + bottom.unwrap()) / 2. / f64::from(h);
    assert!(
        (0.5..0.62).contains(&middle),
        "band at {middle} of the height"
    );

    let (export_ink, export_top, export_bottom) = ink(&draw(&burned.document, &burned.request));
    assert_eq!(
        (export_top, export_bottom),
        (top, bottom),
        "the export draws the caption on the viewer's rows"
    );
    assert!(
        export_ink.abs_diff(viewer_ink) * 20 <= viewer_ink,
        "export ink {export_ink} vs viewer {viewer_ink}"
    );

    assert_eq!(ink(&draw(&unburned.document, &unburned.request)).0, 0);
    println!(
        "captions_export: viewer and export draw the caption on rows {}–{} ({viewer_ink} vs {export_ink} px); captionsBurn false draws none",
        top.unwrap(),
        bottom.unwrap()
    );
}

#[cfg(not(target_os = "macos"))]
fn main() {}
