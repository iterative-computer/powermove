//! Text laid out once and drawn without fonts (`docs/engine/text-lines.md`)
//! is the picture drawn with them, to the bit.
//!
//! Every case is drawn three times: planned with fonts and recorded, drawn
//! with fonts, and drawn by a renderer whose only text service is the bytes
//! that were recorded. Runs without the harness (CoreText needs the main
//! thread). `PM_TEXT_ONLY` limits the cases by prefix; `PM_LINES_SHOTS=<dir>`
//! writes each frame for looking at.
//!
//! `PM_TEXT_ONLY=corpus` draws the private corpus the same way instead: every
//! sample of its projects, whole and reduced to their text.

mod support;

#[cfg(target_os = "macos")]
mod mac {
    use std::collections::HashSet;
    use std::sync::{Arc, Mutex};

    use pm_eval::text_geom::{MeasuredLine, TextMeasure};
    use pm_model::Document;
    use pm_protocol::{color::Precision, common::Size, frame::MotionBlurKind};
    use pm_render::motion::MotionBlur;
    use pm_render::text::TextFonts;
    use pm_render::text::lines::{SentFonts, Tape};
    use pm_render::{MapResolver, RenderRequest, Renderer};
    use pm_text::compat::{GlyphLayout, GlyphRun, LineRuns, TextContent};
    use pm_text::font::{FaceId, FaceInfo, FontBytes};
    use pm_text::level2::{Run, StyleSpan};
    use pm_vector::render::svg::SvgDocument;
    use serde_json::{Value, json};

    use crate::support::doc::{
        asset, ch, composition, keys, layer, load, project, set, solid_fill,
    };
    use crate::support::ticks;

    const SIZE: (u32, u32) = (1280, 720);
    const ROOT: &str = "Ptest-root";

    fn fonts() -> Box<dyn TextFonts> {
        use pm_render::text::served::{FixedSeeds, ServedFonts};
        let server = Arc::new(pm_text::served::DirectServer::new(
            pm_text::registry::CoreTextRegistry::new(),
            |r| r.generation(),
        ));
        Box::new(ServedFonts::new(server, Arc::new(FixedSeeds(vec![]))))
    }

    /// Every font file that text was laid out with, by its postscript name.
    type Seen = Arc<Mutex<Vec<(String, FontBytes)>>>;
    struct Watched(Box<dyn TextFonts>, Seen);
    impl TextMeasure for Watched {
        fn level2(
            &mut self,
            d: &TextContent,
            spans: &[StyleSpan],
        ) -> Result<pm_eval::text_level2::Shaped, String> {
            let shaped = self.0.measure().level2(d, spans)?;
            let faces = shaped.faces.values().cloned().map(|f| (String::new(), f));
            self.1.lock().unwrap().extend(faces);
            Ok(shaped)
        }
        fn level2_ink(&mut self, data: &FontBytes, run: &Run, glyph: u32) -> Option<[f64; 4]> {
            self.0.measure().level2_ink(data, run, glyph)
        }
        fn measure_lines(&mut self, d: &TextContent) -> Vec<MeasuredLine> {
            self.0.measure().measure_lines(d)
        }
        fn plain_width(&mut self, d: &TextContent, text: &str) -> f64 {
            self.0.measure().plain_width(d, text)
        }
        fn glyph_layout(&mut self, d: &TextContent) -> GlyphLayout {
            self.0.measure().glyph_layout(d)
        }
        fn spaced_width(&mut self, d: &TextContent, text: &str) -> f64 {
            self.0.measure().spaced_width(d, text)
        }
    }
    impl TextFonts for Watched {
        fn measure(&mut self) -> &mut dyn TextMeasure {
            self
        }
        fn line_runs(&mut self, d: &TextContent) -> Vec<LineRuns> {
            self.0.line_runs(d)
        }
        fn text_runs(&mut self, d: &TextContent, text: &str, tracking: f64) -> Vec<GlyphRun> {
            self.0.text_runs(d, text, tracking)
        }
        fn face(&mut self, id: FaceId) -> &FaceInfo {
            let info = self.0.face(id);
            let mut seen = self.1.lock().unwrap();
            seen.push((info.postscript_name.clone(), info.data.clone()));
            info
        }
        fn em_advance(&mut self, face: FaceId, size: f32) -> Option<f32> {
            self.0.em_advance(face, size)
        }
        fn sync(&mut self) {
            self.0.sync();
        }
        fn measurer(&mut self) -> Option<u64> {
            self.0.measurer()
        }
        fn take_failures(&mut self) -> Vec<String> {
            self.0.take_failures()
        }
    }

    struct Case {
        name: &'static str,
        doc: Value,
        times: Vec<f64>,
        /// Whether the picture is ordinary glyphs: outlines, masks.
        blur: bool,
    }

    fn text(id: &str, d: Value) -> Value {
        layer(id, "text", d, 640.0, 360.0, 4.0)
    }

    fn one(name: &'static str, layers: Vec<Value>, times: &[f64]) -> Case {
        Case {
            name,
            doc: project(SIZE.0, SIZE.1, 4.0, solid_fill("#203040"), layers),
            times: times.to_vec(),
            blur: false,
        }
    }

    fn cases() -> Vec<Case> {
        let grow = |from: f64, to: f64| keys(json!(from), &[(0., json!(from)), (2., json!(to))]);
        let every = |step: f64| {
            (0..)
                .map(move |n| f64::from(n) * step)
                .take_while(|t| *t < 3.0)
        };
        let mut cases = vec![];

        let mut title = text(
            "t",
            json!({ "text": "Growing title", "font": "Helvetica Neue", "weight": 700, "size": 60,
                "color": "#FFD27F", "align": "center", "strokeColor": "#401020",
                "stroke": keys(json!(0), &[(0., json!(0)), (2.2, json!(0)), (2.8, json!(3))]) }),
        );
        set(&mut title, "scale.x", grow(40., 400.));
        set(&mut title, "scale.y", grow(40., 400.));
        let turn = [(0., json!(0)), (1.6, json!(0)), (2.6, json!(25))];
        set(&mut title, "rotation", keys(json!(0), &turn));
        let times: Vec<f64> = every(0.1).collect();
        cases.push(one(
            "title grows, turns, gets a stroke",
            vec![title],
            &times,
        ));

        let mut count = json!({ "text": ch(json!("0")), "font": "SF Pro Display", "weight": 600,
            "size": 90, "color": "#FFFFFF", "align": "center" });
        count["text"]["expr"] = json!("'Frame ' + Math.floor(time * 30)");
        cases.push(one(
            "text from an expression",
            vec![text("t", count)],
            &times,
        ));

        let axis = json!({ "text": "Heavier", "font": "Skia", "size": grow(60., 140.), "color": "#FFFFFF",
            "fontAxis.wght": grow(0.5, 3.0), "align": "center" });
        let mut weight = text(
            "w",
            json!({ "text": "Weight 100 to 900", "font": "SF Pro Display", "color": "#9FE0C0",
                "size": 64, "weight": grow(100., 900.), "align": "center" }),
        );
        set(&mut weight, "position.y", ch(json!(600)));
        cases.push(one(
            "weight and size animate",
            vec![text("t", axis), weight],
            &times,
        ));

        let world = "Hello 你好 สวัสดี مرحبا हिन्दी Привет 한국어";
        let still = |text: &str, font: &str, more: Value| {
            let mut d = json!({ "text": text, "font": font, "weight": 500, "size": 52,
                "color": "#FFFFFF", "align": "center" });
            for (k, v) in more.as_object().unwrap() {
                d[k] = v.clone();
            }
            d
        };
        let mut second = text("t2", still(world, "SF Pro Display", json!({})));
        second["compat"] = json!(2);
        set(&mut second, "position.y", ch(json!(560)));
        let first = text("t1", still(world, "Helvetica", json!({})));
        cases.push(one("scripts the font lacks", vec![first, second], &[0.0]));

        let party = "Hi 👋🏽 party 🎉 👩‍👩‍👧‍👦 ❤️ 1️⃣";
        let mut small = text("t1", still(party, "Helvetica", json!({ "size": 14 })));
        set(&mut small, "position.y", ch(json!(120)));
        let mut second = text("t2", still(party, "Helvetica", json!({})));
        second["compat"] = json!(2);
        set(&mut second, "position.y", ch(json!(560)));
        let mut first = text("t3", still(party, "Helvetica", json!({})));
        set(&mut first, "scale.x", grow(100., 160.));
        set(&mut first, "scale.y", grow(100., 160.));
        cases.push(one(
            "emoji",
            vec![small, second, first],
            &[0.0, 0.5, 1.0, 1.5],
        ));

        // Styles the font has no face for, drawn from its own contours.
        let styled = json!({ "weight": 800, "italic": true, "size": 70 });
        let mut large = text("t2", still("Made bold", "Papyrus", styled.clone()));
        set(&mut large, "position.y", ch(json!(560)));
        set(&mut large, "scale.x", ch(json!(260)));
        set(&mut large, "scale.y", ch(json!(260)));
        let small = text("t1", still("Made bold", "Papyrus", styled));
        cases.push(one("made-up bold and italic", vec![small, large], &[0.0]));

        let stagger = |p: Value| {
            let mut a = json!({ "id": "a", "name": "in", "enabled": true, "mode": "stagger",
                "unit": "characters", "order": "forward", "direction": "in", "easing": "linear",
                "p": { "amount": ch(json!(100)), "delay": ch(json!(0)), "duration": ch(json!(1)),
                    "stagger": ch(json!(0.1)), "opacity": ch(json!(0)) } });
            for (k, v) in p.as_object().unwrap() {
                a["p"][k] = ch(v.clone());
            }
            a
        };
        let moves = json!({ "y": 40, "rotation": 30, "scale": 60, "blur": 6 });
        let animated = json!({ "animators": [stagger(moves)], "styles": [
            { "id": "s", "start": 0, "end": 4, "p": { "color": ch(json!("#FF6060")), "size": ch(json!(80)) } }] });
        let first = text(
            "t1",
            still("Letter by letter", "Avenir Next", animated.clone()),
        );
        let mut second = text("t2", still("Letter by letter", "Avenir Next", animated));
        second["compat"] = json!(2);
        set(&mut second, "position.y", ch(json!(560)));
        cases.push(one("letters animate", vec![first, second], &times));

        let captions = json!({
            "cues": [{ "id": "c1", "text": "Captions light up word by word 🎬", "start": 0, "end": 3 }],
            "style": { "preset": "pop", "font": "SF Pro Display", "weight": 900, "italic": false,
                "size": 64, "tracking": 0, "leading": 1.05, "fill": "#FFFFFF", "stroke": 6,
                "strokeColor": "#101010", "box": true, "boxColor": "#202020", "boxOpacity": 80,
                "boxPadding": 14, "boxRadius": 10, "placement": "middle", "align": "center",
                "offsetX": 0, "offsetY": 0, "safeMargin": 8, "maxWidth": 76, "maxLines": 2,
                "textCase": "none", "highlight": true, "highlightColor": "#FFD43B",
                "highlightScale": 115, "wordAnimation": "pop", "shadow": 40 }
        });
        let captions = layer("c", "captions", captions, 640.0, 360.0, 4.0);
        cases.push(one("captions", vec![captions], &times));

        let mut fast = text("t1", still("Motion blur", "Georgia", json!({ "size": 80 })));
        set(
            &mut fast,
            "position.x",
            keys(json!(200), &[(0., json!(200)), (2., json!(1100))]),
        );
        set(&mut fast, "scale.x", grow(100., 220.));
        set(&mut fast, "scale.y", grow(100., 220.));
        fast["mblur"] = json!(true);
        let mut case = one("motion blur", vec![fast], &every(0.3).collect::<Vec<_>>());
        case.blur = true;
        cases.push(case);

        let mut inner = text("t1", still("Inside a composition", "Futura", json!({})));
        set(
            &mut inner,
            "position.x",
            keys(json!(300), &[(0., json!(300)), (2., json!(420))]),
        );
        inner["mblur"] = json!(true);
        let mut nested = layer(
            "n",
            "precomp",
            json!({ "comp": "N", "w": 800, "h": 400 }),
            640.,
            360.,
            4.,
        );
        set(&mut nested, "rotation", grow(0., 20.));
        nested["mblur"] = json!(true);
        let mut plane = layer(
            "p",
            "precomp",
            json!({ "comp": "N", "w": 800, "h": 400 }),
            640.,
            560.,
            4.,
        );
        plane["threeD"] = json!(true);
        set(&mut plane, "rotation.y", grow(0., 50.));
        let mut case = one(
            "nested compositions",
            vec![nested, plane],
            &every(0.4).collect::<Vec<_>>(),
        );
        composition(&mut case.doc, "N", 800, 400, 4.0, vec![inner]);
        case.blur = true;
        cases.push(case);
        cases
    }

    fn request(blur: bool) -> RenderRequest {
        let mut request = RenderRequest::sized(Size::new(SIZE.0, SIZE.1), Precision::Float32);
        request.export = true;
        if blur {
            request.motion_blur = MotionBlur::Kind(MotionBlurKind::Export);
        }
        request
    }

    fn draw(
        renderer: &mut Renderer,
        doc: &Document,
        case: &Case,
        at: f64,
    ) -> Result<Vec<f32>, String> {
        draw_with(renderer, doc, case, at, &MapResolver::default())
    }

    fn draw_with(
        renderer: &mut Renderer,
        doc: &Document,
        case: &Case,
        at: f64,
        media: &MapResolver,
    ) -> Result<Vec<f32>, String> {
        let frame = renderer
            .render(doc, ROOT, ticks(at), &request(case.blur), media)
            .map_err(|e| e.to_string())?;
        if !frame.failures.is_empty() {
            return Err(format!("{:?}", frame.failures));
        }
        Ok(renderer.read_rgba(&frame).unwrap())
    }

    fn renderer() -> Renderer {
        let mut renderer = Renderer::headless().expect("a Metal device");
        renderer
            .set_definitions(&pm_render::all_builtin_definitions())
            .expect("built-in definitions");
        renderer
    }

    fn record(
        renderer: &mut Renderer,
        doc: &Document,
        case: &Case,
        seen: &Seen,
    ) -> (Vec<u8>, String) {
        let watched = Box::new(Watched(fonts(), seen.clone()));
        let tape = Tape::default();
        let recording = tape.record(watched);
        renderer.set_text_fonts(Some(Box::new(recording)));
        let none = MapResolver::default();
        for at in &case.times {
            let (_, failures) = renderer
                .plan(doc, ROOT, ticks(*at), &request(case.blur), &none)
                .unwrap_or_else(|e| panic!("{}: {e}", case.name));
            assert!(failures.is_empty(), "{}: {failures:?}", case.name);
        }
        renderer.set_text_fonts(None);
        (tape.to_bytes(), format!("{:?}", tape.census()))
    }

    fn unpacked(bytes: &[u8]) -> Vec<u8> {
        let mut body = Vec::new();
        let mut packed = flate2::read::DeflateDecoder::new(&bytes[8..]);
        std::io::Read::read_to_end(&mut packed, &mut body).unwrap();
        body
    }

    /// No table of a font is in `bytes`, whole or in part: no 32 bytes that a
    /// table holds at its start or further in, and no font's name.
    fn holds_no_font(name: &str, bytes: &[u8], seen: &Seen) {
        let body = unpacked(bytes);
        let mut windows: HashSet<[u8; 32]> = HashSet::new();
        let mut known = HashSet::new();
        for (postscript, font) in seen.lock().unwrap().iter() {
            if !known.insert(font.id()) {
                continue;
            }
            let named = !postscript.is_empty()
                && body
                    .windows(postscript.len())
                    .any(|w| w == postscript.as_bytes());
            assert!(!named, "{name}: {postscript} is named in what is sent");
            for file in read_fonts::FileRef::new(font.as_slice()).unwrap().fonts() {
                let file = file.unwrap();
                for table in file.table_directory().table_records() {
                    let data = file.table_data(table.tag()).unwrap();
                    let step = 32.max(data.len() / 4096);
                    for window in data.as_bytes().windows(32).step_by(step) {
                        // Runs of a few values are in any two files.
                        if window.iter().collect::<HashSet<_>>().len() > 8 {
                            windows.insert(window.try_into().unwrap());
                        }
                    }
                }
            }
        }
        assert!(windows.len() > 1000, "{name}: no fonts to look for");
        let found = body.windows(32).any(|w| windows.contains(w));
        assert!(!found, "{name}: a part of a font table is sent");
    }

    fn shot(case: &Case, at: f64, px: &[f32]) {
        let Ok(dir) = std::env::var("PM_LINES_SHOTS") else {
            return;
        };
        let name = case.name.replace([' ', ','], "-");
        let file = std::fs::File::create(format!("{dir}/{name}-{at:.1}.png")).unwrap();
        let mut png = png::Encoder::new(file, SIZE.0, SIZE.1);
        png.set_color(png::ColorType::Rgba);
        let px: Vec<u8> = px
            .iter()
            .map(|v| (v.clamp(0., 1.) * 255.).round() as u8)
            .collect();
        png.write_header().unwrap().write_image_data(&px).unwrap();
    }

    fn differing(a: &[f32], b: &[f32]) -> usize {
        a.iter()
            .zip(b)
            .filter(|(a, b)| a.to_bits() != b.to_bits())
            .count()
    }

    pub fn main() {
        let only = std::env::var("PM_TEXT_ONLY").unwrap_or_default();
        if only == "corpus" {
            return corpus();
        }
        let (mut with, mut without) = (renderer(), renderer());
        let mut failures = Vec::new();
        for case in cases().iter().filter(|c| c.name.starts_with(&only)) {
            let doc = load(&case.doc);
            let seen = Seen::default();
            let (bytes, census) = record(&mut with, &doc, case, &seen);
            holds_no_font(case.name, &bytes, &seen);
            with.set_text_fonts(Some(fonts()));
            without.set_text_fonts(Some(Box::new(SentFonts::open(&bytes).unwrap())));
            for at in &case.times {
                let mac = draw(&mut with, &doc, case, *at).unwrap();
                shot(case, *at, &mac);
                match draw(&mut without, &doc, case, *at).map(|sent| differing(&mac, &sent)) {
                    Ok(0) => {}
                    Ok(n) => failures.push(format!("{} at {at:.2}: {n} values differ", case.name)),
                    Err(e) => failures.push(format!("{} at {at:.2}: {e}", case.name)),
                }
            }
            println!(
                "{}: {} frames, {} bytes laid out",
                case.name,
                case.times.len(),
                bytes.len()
            );
            println!("    {census}");
        }
        assert!(failures.is_empty(), "{failures:#?}");
        if "text in an SVG".starts_with(&only) {
            text_in_an_svg(&mut with, &mut without);
        }
        if "stops".starts_with(&only) {
            stops_on_what_was_not_asked(&mut with, &mut without);
        }
    }

    /// An SVG with text, drawn from the file and from its shapes.
    fn text_in_an_svg(with: &mut Renderer, without: &mut Renderer) {
        const SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="400" height="150">
            <rect width="400" height="150" rx="20" fill="#203050"/>
            <g transform="rotate(-4 200 75)"><text x="200" y="70" text-anchor="middle"
                font-family="Georgia" font-weight="700" font-size="42" fill="#FFD27F"
                stroke="#80200A" stroke-width=".8">Shapes, <tspan fill="#9CF">not text</tspan></text></g>
            <text x="200" y="120" text-anchor="middle" font-size="22" opacity=".8" fill="#fff"
                >你好 สวัสดี Привет</text></svg>"##;
        let shapes = SvgDocument::text_as_shapes(SVG.as_bytes())
            .unwrap()
            .unwrap();
        assert!(!String::from_utf8_lossy(&shapes).contains("<text"));
        let dir = tempfile::tempdir().unwrap();
        let resolver = |name: &str, bytes: &[u8]| {
            let path = dir.path().join(name);
            std::fs::write(&path, bytes).unwrap();
            let mut resolver = MapResolver::default();
            resolver.paths.insert("art".into(), path);
            resolver
        };
        let (original, sent) = (
            resolver("a.svg", SVG.as_bytes()),
            resolver("b.svg", &shapes),
        );
        let d = json!({ "asset": "art", "fit": "contain", "w": 800, "h": 300 });
        let mut art = layer("art", "image", d, 640.0, 360.0, 4.0);
        let turns = keys(json!(0), &[(0., json!(0)), (2., json!(30))]);
        set(&mut art, "rotation", turns);
        let mut doc = project(SIZE.0, SIZE.1, 4.0, solid_fill("#203040"), vec![art]);
        asset(&mut doc, "art", "image", "svg", 400, 150, 0.0);
        let case = one("text in an SVG", vec![], &[0.0, 1.0, 2.0]);
        let doc = load(&doc);
        without.set_text_fonts(None);
        for at in &case.times {
            let mac = draw_with(with, &doc, &case, *at, &original).unwrap();
            shot(&case, *at, &mac);
            let sent = draw_with(without, &doc, &case, *at, &sent).unwrap();
            assert_eq!(differing(&mac, &sent), 0, "{} at {at}", case.name);
        }
        let mut packed = flate2::write::DeflateEncoder::new(vec![], Default::default());
        std::io::Write::write_all(&mut packed, &shapes).unwrap();
        println!(
            "{}: {} frames, {} bytes of shapes for {} of SVG ({} packed)",
            case.name,
            case.times.len(),
            shapes.len(),
            SVG.len(),
            packed.finish().unwrap().len()
        );
    }

    fn corpus() {
        use crate::support::{load_project, newest_capture, projects};
        let captures = ["v1-", "text-iso-"].map(newest_capture);
        let Some(captures) = crate::support::gate_captures(
            "laid-out text",
            captures.into_iter().flatten().collect(),
        ) else {
            return;
        };
        let (mut with, mut without) = (renderer(), renderer());
        let mut failures = Vec::new();
        for capture in captures {
            let (mut same, mut refused, mut most, mut total) = (0, 0, 0, 0);
            for dir in projects(&capture) {
                let p = load_project(&capture, &dir);
                let frames: Vec<_> = p
                    .samples
                    .iter()
                    .map(|s| {
                        let size = Size::new(s.width, s.height);
                        let mut request = RenderRequest::sized(size, Precision::Float32);
                        request.export = true;
                        request.motion_blur = MotionBlur::Kind(MotionBlurKind::Export);
                        (ticks(s.time), request)
                    })
                    .collect();
                let tape = Tape::default();
                let recording = tape.record(fonts());
                with.set_text_fonts(Some(Box::new(recording)));
                for (at, request) in &frames {
                    // What the engine cannot draw at all fails here and below.
                    let _ = with.plan(&p.document, &p.composition, *at, request, &p.resolver);
                }
                let bytes = tape.to_bytes();
                if tape.census() == Default::default() {
                    continue;
                }
                with.set_text_fonts(Some(fonts()));
                without.set_text_fonts(Some(Box::new(SentFonts::open(&bytes).unwrap())));
                for (at, request) in &frames {
                    let draw = |renderer: &mut Renderer| {
                        renderer
                            .render(&p.document, &p.composition, *at, request, &p.resolver)
                            .map_err(|e| e.to_string())
                            .map(|frame| {
                                let failed = format!("{:?}", frame.failures);
                                (renderer.read_rgba(&frame).unwrap(), failed)
                            })
                    };
                    match (draw(&mut with), draw(&mut without)) {
                        (Ok(mac), Ok(sent))
                            if differing(&mac.0, &sent.0) == 0 && mac.1 == sent.1 =>
                        {
                            same += 1
                        }
                        (Err(mac), Err(sent)) if mac == sent => refused += 1,
                        (mac, sent) => failures.push(format!(
                            "{} at {at:?}: {:?} against {:?}",
                            p.name,
                            mac.map(|m| m.1),
                            sent.map(|s| s.1)
                        )),
                    }
                }
                most = most.max(bytes.len());
                total += bytes.len();
            }
            println!(
                "{}: {same} frames the same, {refused} the engine draws neither way; \
                 {total} bytes laid out, at most {most} for a project",
                capture.file_name().unwrap().to_string_lossy()
            );
            assert!(same > 0, "nothing was compared");
        }
        assert!(failures.is_empty(), "{failures:#?}");
    }

    /// Another time, another text, no fonts: each an error that names the text.
    fn stops_on_what_was_not_asked(with: &mut Renderer, without: &mut Renderer) {
        let seen = Seen::default();
        let of = |words: &str, size: u32| {
            let d = json!({ "text": words, "font": "Helvetica", "size": size, "color": "#FFFFFF" });
            one("stops", vec![text("title", d)], &[0.0])
        };
        let case = of("Recorded", 50);
        let (bytes, _) = record(with, &load(&case.doc), &case, &seen);
        let mut sent = |bytes: &[u8], case: &Case| {
            without.set_text_fonts(Some(Box::new(SentFonts::open(bytes).unwrap())));
            draw(without, &load(&case.doc), case, 0.0)
        };
        assert_eq!(sent(&bytes, &case).err(), None);
        let why = sent(&bytes, &of("Not recorded", 50)).unwrap_err();
        assert!(
            why.contains("“Not recorded” is not in the laid-out text"),
            "{why}"
        );
        let why = sent(&bytes, &of("Recorded", 51)).unwrap_err();
        assert!(
            why.contains("“Recorded” is not in the laid-out text"),
            "{why}"
        );
        // The same layout, drawn larger than it was: its glyphs are missing.
        let mut larger = of("Recorded", 50);
        set(&mut larger.doc["layers"][0], "scale.x", ch(json!(110)));
        set(&mut larger.doc["layers"][0], "scale.y", ch(json!(110)));
        let why = sent(&bytes, &larger).unwrap_err();
        assert!(
            why.contains("is not in the laid-out text") && why.contains("title"),
            "{why}"
        );
    }
}

#[cfg(target_os = "macos")]
fn main() {
    mac::main();
}

#[cfg(not(target_os = "macos"))]
fn main() {}
