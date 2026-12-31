//! A Mac packs an export and it is drawn from the folder alone: the same
//! picture, nothing private, and a file that changed stops. Runs without the
//! harness (the CoreText font registry needs the main thread).

#[cfg(target_os = "macos")]
#[path = "../../pm-export/tests/support/doc.rs"]
mod doc;

#[cfg(target_os = "macos")]
mod mac {
    use std::collections::BTreeMap;
    use std::path::{Path, PathBuf};
    use std::sync::Arc;
    use std::sync::atomic::AtomicBool;

    use pm_export::render::{ExportJob, plan_export_for};
    use pm_frames::contract::{Asset, MANIFEST, Manifest};
    use pm_frames::pack::{Export, Locked, Mac, Packed, Refusal};
    use pm_frames::{Frames, Sent, Stop};
    use pm_protocol::color::{OutputColor, Precision};
    use pm_protocol::common::{FrameRate, PixelRect, Size, TICKS_PER_SECOND, TickRange, Ticks};
    use pm_protocol::definitions::DefinitionSnapshot;
    use pm_protocol::priority::{AlphaOutput, Container, ExportFormat, ExportSettings, QualityTier};
    use pm_protocol::snapshot::CompatSource;
    use pm_render::Renderer;
    use pm_render::compat::{CompatAnswer, CompatFormat, CompatRaster, CompatRasters};
    use pm_render::text::TextFonts;
    use pm_studio_scene::Fonts;
    use serde_json::{Value, json};

    use crate::doc::*;

    const W: u32 = 320;
    const H: u32 = 180;

    fn fonts() -> Box<dyn TextFonts> {
        use pm_render::text::served::{FixedSeeds, ServedFonts};
        let server = Arc::new(pm_text::served::DirectServer::new(
            pm_text::registry::CoreTextRegistry::new(),
            |r| r.generation(),
        ));
        Box::new(ServedFonts::new(server, Arc::new(FixedSeeds(vec![]))))
    }

    fn settings() -> ExportSettings {
        ExportSettings {
            format: ExportFormat::PngSequence { sixteen_bit: true },
            alpha: AlphaOutput::None,
            quality: QualityTier::Max,
            size: Size::new(W, H),
            frame_rate: FrameRate::new(10, 1),
            range: TickRange {
                start: Ticks::ZERO,
                end: Ticks::new(TICKS_PER_SECOND).unwrap(),
            },
            audio: false,
            audio_index_playhead: None,
            motion_blur: true,
            color: OutputColor::SrgbImage,
            precision: Precision::Float32,
            dither: false,
            draft_from_proxies: false,
            delivery: Default::default(),
        }
    }

    /// A folder that is gone afterwards.
    struct Dir(PathBuf);

    impl Dir {
        fn new(name: &str) -> Dir {
            let dir = std::env::temp_dir().join(format!("pm-pack-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Dir(dir)
        }

        fn put(&self, name: &str, bytes: impl AsRef<[u8]>) -> PathBuf {
            let path = self.0.join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, bytes).unwrap();
            path
        }
    }

    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn fixture(name: &str) -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures").join(name)
    }

    /// A project with what it is exported with.
    struct Project {
        document: Value,
        settings: ExportSettings,
        definitions: Vec<DefinitionSnapshot>,
        media: BTreeMap<String, PathBuf>,
        layers: Option<Arc<dyn CompatRasters>>,
    }

    impl Project {
        fn new(layers: Vec<Value>) -> Project {
            let mut document = project(W, H, 1.0, solid_fill("#203040"), layers);
            document["colorDepth"] = json!(32);
            Project {
                document,
                settings: settings(),
                definitions: vec![],
                media: BTreeMap::new(),
                layers: None,
            }
        }

        fn asset(&mut self, id: &str, kind: &str, path: PathBuf) {
            let ext = path.extension().unwrap().to_str().unwrap().to_owned();
            asset(&mut self.document, id, kind, &ext, 96, 54, 1.0);
            self.document["assets"][id]["sourcePath"] = json!(path);
            self.media.insert(id.into(), path);
        }

        fn lock(&self) -> Result<Locked, Stop> {
            Locked::new(Export {
                document: &load(&self.document),
                composition: "Ptest-root".into(),
                settings: self.settings.clone(),
                solid: Default::default(),
                definitions: self.definitions.clone(),
                media: &self.media,
                without_offline: false,
            })
        }

        fn mac<'a>(&self, cancel: &'a AtomicBool) -> Mac<'a> {
            Mac {
                fonts: Fonts::new(fonts),
                layers: self.layers.clone(),
                cancel,
            }
        }

        fn pack(&self, folder: &Path) -> Packed {
            let cancel = AtomicBool::new(false);
            let packed = self.lock().unwrap().pack(folder, &self.mac(&cancel));
            packed.unwrap_or_else(|stop| panic!("{stop}"))
        }

        fn refusals(&self, folder: &Path) -> Vec<Refusal> {
            let cancel = AtomicBool::new(false);
            self.lock().unwrap().refusals(folder, &self.mac(&cancel)).unwrap()
        }

        /// Frames of the project itself, as this Mac exports it.
        fn here(&self) -> Frames {
            let gpu = pm_gpu::Gpu::new("mac").unwrap();
            let mut renderer = Renderer::new(gpu.device, gpu.queue);
            renderer.set_text_fonts(Some(fonts()));
            renderer.set_compat_rasters(self.layers.clone());
            let mut job: ExportJob = self.lock().unwrap().job().unwrap();
            job.document = Arc::new(load(&self.document));
            renderer.set_document_effects(&job.document, &self.definitions).unwrap();
            Frames::new(job, renderer).unwrap()
        }

        /// Both machines' pictures are the same, to the bit.
        fn draws_the_same(&self, folder: &Path) {
            let work = Dir::new("work");
            let mut there = there(folder, &work.0).unwrap();
            let mut here = self.here();
            for time in [0.0, 0.5, 0.9] {
                let (a, b) = (here.draw(time).unwrap(), there.draw(time).unwrap());
                let far = a.rgba.iter().zip(&b.rgba).map(|(a, b)| (a - b).abs());
                assert!(a.rgba == b.rgba, "{time} s is {} off", far.fold(0.0, f32::max));
                let first = &a.rgba[..4];
                assert!(a.rgba.chunks(4).any(|p| p != first), "an empty picture");
            }
        }
    }

    /// Frames from the folder, as a machine without Metal and fonts draws.
    fn there(folder: &Path, work: &Path) -> Result<Frames, Stop> {
        let gpu = pm_gpu::Gpu::without_msl("there").unwrap();
        let mut renderer = Renderer::new(gpu.device, gpu.queue);
        let sent = Sent::open(folder, work, &AtomicBool::new(false))?;
        sent.equip(&mut renderer)?;
        plan_export_for(&sent.job, &renderer)?;
        Frames::new(sent.job.clone(), renderer)
    }

    fn picture(id: &str, x: f64, y: f64) -> Value {
        layer(id, "image", json!({ "asset": id, "fit": "contain", "w": 96, "h": 54 }), x, y, 1.0)
    }

    fn title(words: &str, font: &str, y: f64) -> Value {
        let d = json!({ "text": words, "font": font, "size": 24, "color": "#FFFFFF" });
        layer(words, "text", d, 160.0, y, 1.0)
    }

    /// 96 × 54, three 8-bit channels of their own.
    fn psd() -> Vec<u8> {
        let mut out = b"8BPS\0\x01\0\0\0\0\0\0\0\x03\0\0\0\x36\0\0\0\x60\0\x08\0\x03".to_vec();
        out.extend([0; 14]);
        for c in 0..3 {
            out.extend((0..96 * 54).map(|i: u32| (i * (c + 2) / 9 % 256) as u8));
        }
        out
    }

    const SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="96" height="54">
        <rect width="96" height="54" fill="#E83A5E"/>
        <text x="8" y="36" font-family="Helvetica Neue" font-size="28">Sent</text></svg>"##;

    /// Every kind of picture, text, a sequence, and things that
    /// are nobody else's.
    fn everything(dir: &Dir) -> Project {
        let cmyk = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../pm-render/tests/fixtures/stills2/cmyk-noicc.jpg");
        let pictures = [
            ("heic", fixture("still.heic")),
            ("psd", dir.put("art.psd", psd())),
            ("cmyk", cmyk),
            ("icc", fixture("still-avif-icc-adobe-alpha.avif")),
            ("png", fixture("still-alpha.png")),
            ("svg", dir.put("art.svg", SVG)),
        ];
        let mut layers = vec![
            title("Sent whole", "Helvetica Neue", 150.0),
            title("System", "-apple-system", 170.0),
            layer(
                "frames",
                "video",
                json!({ "asset": "frames", "fit": "contain", "w": 60, "h": 30, "trim": 0 }),
                280.0,
                160.0,
                1.0,
            ),
        ];
        for (n, (id, _)) in pictures.iter().enumerate() {
            let (x, y) = (55.0 + 105.0 * (n % 3) as f64, 35.0 + 60.0 * (n / 3) as f64);
            layers.push(picture(id, x, y));
        }
        let mut out = Project::new(layers);
        for (id, path) in pictures {
            out.asset(id, "image", path);
        }
        let frame = std::fs::read(fixture("still-red.png")).unwrap();
        let other = std::fs::read(fixture("still-alpha.png")).unwrap();
        for (n, bytes) in [(3, &frame), (4, &other), (5, &frame)] {
            dir.put(&format!("shots/s_{n:03}.png"), bytes);
        }
        let numbers = pm_media::image::sequence::Manifest {
            powermove_image_sequence: 1,
            dir: dir.0.join("shots"),
            prefix: "s_".into(),
            suffix: ".png".into(),
            padding: 3,
            first: 3,
            last: 5,
            rate: [4, 1],
        };
        out.asset("frames", "video", dir.put("frames.pmseq", numbers.to_bytes()));
        out.document["assets"]["frames"]["w"] = json!(160);
        out.document["assets"]["frames"]["h"] = json!(90);
        for private in pm_model::shared_tree::fields::PRIVATE {
            out.document[private] = json!({ "SECRET": [{ "text": "SECRET" }] });
        }
        for own in ["notes", "memory", "edits", "comments"] {
            out.document[own] = json!([{ "id": "n", "text": "SECRET" }]);
        }
        composition(&mut out.document, "unused", 9, 9, 1.0, vec![title("SECRET", "Arial", 1.0)]);
        out
    }

    fn files(folder: &Path) -> BTreeMap<String, Vec<u8>> {
        let read = |path: &Path| std::fs::read(path).unwrap();
        let mut out = BTreeMap::from([(MANIFEST.to_owned(), read(&folder.join(MANIFEST)))]);
        for file in std::fs::read_dir(folder.join("files")).unwrap() {
            let file = file.unwrap();
            out.insert(file.file_name().into_string().unwrap(), read(&file.path()));
        }
        out
    }

    fn a_folder_is_all_it_takes() {
        let (dir, out) = (Dir::new("all"), Dir::new("all-out"));
        let project = everything(&dir);
        let cancel = AtomicBool::new(false);
        let (one, two) = (out.0.join("one"), out.0.join("two"));
        let packed = project.pack(&one);
        packed.complete(&cancel).unwrap();
        project.draws_the_same(&one);

        // Packed again, from the start, it is byte for byte the same.
        project.pack(&two).complete(&cancel).unwrap();
        let sent = files(&one);
        assert!(sent == files(&two), "two packs differ");
        assert_eq!(sent.len(), packed.manifest.files.len() + 1);

        stays_home(&dir, &sent);

        // Another title: the media is there already.
        let mut later = everything(&dir);
        later.document["layers"][0]["d"]["text"] = json!("Sent again");
        let again = later.pack(&one);
        assert_eq!(again.complete(&cancel).unwrap(), []);
        later.draws_the_same(&one);
        let (was, is) = (&packed.manifest, &again.manifest);
        let new: Vec<_> = is.files.keys().filter(|f| !was.files.contains_key(*f)).collect();
        let mut expected = vec![&is.project, &is.text];
        expected.sort();
        assert_eq!(new, expected);
        println!("ok   a folder is all it takes");
    }

    /// Nothing in the folder says where this Mac keeps its files, or is a
    /// font, or what the person kept to themselves.
    fn stays_home(dir: &Dir, sent: &BTreeMap<String, Vec<u8>>) {
        let home = std::env::var("HOME").unwrap();
        let temp = std::env::temp_dir();
        let here = [
            &home,
            dir.0.to_str().unwrap(),
            temp.to_str().unwrap(),
            env!("CARGO_MANIFEST_DIR"),
            "/Users/",
            "/System/Library",
            "SECRET",
            "sourcePath",
            "s_003",
            "art.psd",
        ];
        for (name, bytes) in sent {
            for text in here {
                let found = bytes.windows(text.len()).any(|w| w == text.as_bytes());
                assert!(!found, "{text} is in {name}");
            }
            for font in [&b"\0\x01\0\0"[..], b"OTTO", b"ttcf", b"true", b"wOFF", b"wOF2"] {
                assert!(!bytes.starts_with(font), "{name} is a font");
            }
        }
    }

    fn a_changed_file_stops() {
        let dir = Dir::new("changed");
        let red = std::fs::read(fixture("still-red.png")).unwrap();
        let path = dir.put("photo.png", &red);
        let mut project = Project::new(vec![picture("photo", 160.0, 90.0)]);
        project.asset("photo", "image", path.clone());
        let cancel = AtomicBool::new(false);
        let mac = project.mac(&cancel);
        let folder = dir.0.join("out");
        let changed = |name: &str, stop: Option<Stop>| match stop {
            Some(Stop::Changed(file)) => assert_eq!(file, name),
            Some(other) => panic!("{other}"),
            None => panic!("{name} was taken"),
        };
        // The same length, and its times put back, a restart later.
        let times = std::fs::metadata(&path).unwrap().modified().unwrap();
        let saved = dir.0.join("export");
        project.lock().unwrap().save(&saved).unwrap();
        let mut other = red.clone();
        *other.last_mut().unwrap() ^= 1;
        std::fs::write(&path, &other).unwrap();
        std::fs::File::open(&path).unwrap().set_modified(times).unwrap();
        changed("photo.png", Locked::load(&saved).unwrap().pack(&folder, &mac).err());
        assert!(!folder.join(MANIFEST).exists());

        // After it was packed and before it was sent.
        std::fs::write(&path, &red).unwrap();
        let packed = project.pack(&folder);
        let Asset::File { file, .. } = &packed.manifest.assets["photo"] else { panic!() };
        let mut to = vec![];
        packed.send(file, &cancel, &mut to).unwrap();
        assert_eq!(to, red);
        std::fs::write(&path, &red).unwrap();
        changed("photo.png", packed.send(file, &cancel, &mut to).err());

        // One picture of a sequence.
        let mut project = everything(&dir);
        project.media.remove("photo");
        let mut locked = project.lock().unwrap();
        dir.put("shots/s_004.png", &red);
        changed("s_004.png", locked.pack(&folder, &project.mac(&cancel)).err());
        // Gone.
        let mut locked = project.lock().unwrap();
        std::fs::remove_file(dir.0.join("shots/s_005.png")).unwrap();
        changed("s_005.png", locked.pack(&folder, &project.mac(&cancel)).err());
        println!("ok   a changed file stops");
    }

    /// Media is found from where this runs, and a frame is a picture and no
    /// list of others.
    fn media_is_found_and_leads_nowhere() {
        let dir = Dir::new("found");
        dir.put("photo.png", std::fs::read(fixture("still-red.png")).unwrap());
        let mut project = Project::new(vec![picture("photo", 160.0, 90.0)]);
        project.asset("photo", "image", "photo.png".into());
        let before = std::env::current_dir().unwrap();
        std::env::set_current_dir(&dir.0).unwrap();
        let refused = project.refusals(&dir.0.join("out"));
        std::env::set_current_dir(before).unwrap();
        assert_eq!(refused, []);

        let project = everything(&dir);
        std::fs::copy(dir.0.join("frames.pmseq"), dir.0.join("shots/s_004.png")).unwrap();
        let refused = project.refusals(&dir.0.join("out"));
        let said: Vec<_> = refused.iter().map(ToString::to_string).collect();
        assert_eq!(said, ["s_004.png: it leads to other files"]);
        println!("ok   media is found and leads nowhere");
    }

    fn effect(id: &str, body: &str) -> DefinitionSnapshot {
        let source = format!(
            "#version 300 es\nprecision highp float;\nin vec2 v_st;\nuniform sampler2D u_tex;\nout vec4 o;\n{body}"
        );
        serde_json::from_value(json!({
            "id": id, "kind": "effect", "version": 0, "origin": "local", "renderer": null,
            "glsl": { "source": source, "bodyLineOffset": 0,
                "bodyUtf16Len": source.encode_utf16().count(), "bodyUtf8Len": source.len() },
            "params": [],
            "flags": { "passes": 1, "keepOrig": false, "backdrop": false, "rawShader": true,
                "viewportSafe": false, "viewportPadding": [], "clamp": false }
        }))
        .unwrap()
    }

    fn all_refusals_at_once() {
        let dir = Dir::new("refused");
        let ball = json!({ "definition": "powermove.3d.object", "w": 64, "h": 64 });
        let ball = layer("Ball", "extension", ball, 90.0, 90.0, 1.0);
        let mut wavy = picture("photo", 160.0, 90.0);
        wavy["fx"] = json!([
            { "id": "f", "type": "acme.wobble", "on": true, "p": {} },
            { "id": "g", "type": "acme.speck", "on": true, "p": {} }
        ]);
        let mut project = Project::new(vec![ball, wavy, picture("svg", 60.0, 60.0)]);
        project.asset("photo", "image", fixture("still-red.png"));
        let svg = SVG.replace("<text", "<style>text{opacity:.4}</style><text");
        project.asset("svg", "image", dir.put("logo.svg", svg));
        let noise = "float n(vec2 p){ return fract(sin(dot(p, vec2(12.9898, 78.233))) * 43758.5453); }\n";
        project.definitions = vec![
            effect("acme.wobble", &format!("{noise}void main(){{ o = texture(u_tex, v_st + n(v_st) * .1); }}")),
            effect("acme.speck", &format!("{noise}void main(){{ o = texture(u_tex, v_st) + n(v_st) * .1; }}")),
            effect("acme.unused", "void main(){ o = vec4(1); }"),
        ];
        project.settings.format = ExportFormat::Hevc { container: Container::Mov, ten_bit: false };
        project.settings.alpha = AlphaOutput::Straight;
        project.settings.color = OutputColor::Rec709Broadcast;
        let folder = dir.0.join("out");
        let refused = project.refusals(&folder);
        let said: Vec<_> = refused.iter().map(ToString::to_string).collect();
        assert_eq!(said.len(), 4, "{said:#?}");
        assert_eq!(said[0], "HEVC with transparency is made on a Mac");
        assert_eq!(said[1], "acme.wobble on photo draws by noise that no two graphics cards share");
        assert!(said[2].starts_with("logo.svg: "), "{}", said[2]);
        assert_eq!(said[3], "3D layers (Ball)");
        let cancel = AtomicBool::new(false);
        match project.lock().unwrap().pack(&folder, &project.mac(&cancel)).err() {
            Some(Stop::CannotDraw(all)) => {
                let all: Vec<_> = all.into_iter().map(|p| p.text).collect();
                assert_eq!(all, said);
            }
            other => panic!("{other:?}"),
        }
        assert!(!folder.join(MANIFEST).exists());

        // Without them it goes, with the effect it uses and no other.
        project.settings = settings();
        let layers = project.document["layers"].as_array_mut().unwrap();
        layers.retain(|l| l["id"] == "photo");
        layers[0]["fx"].as_array_mut().unwrap().remove(0);
        project.pack(&folder).complete(&cancel).unwrap();
        project.draws_the_same(&folder);
        let manifest = Manifest::read(&std::fs::read(folder.join(MANIFEST)).unwrap()).unwrap();
        let list = std::fs::read(manifest.definitions.unwrap().path(&folder)).unwrap();
        let list: Vec<DefinitionSnapshot> = serde_json::from_slice(&list).unwrap();
        assert_eq!(list.iter().map(|d| d.id.as_str()).collect::<Vec<_>>(), ["acme.speck"]);
        println!("ok   all refusals at once");
    }

    /// Stands for the app's extensions: draws one layer by its time, and
    /// leaves the others to the engine.
    struct Extension {
        fails: bool,
    }

    impl CompatRasters for Extension {
        fn producing(&self, source: CompatSource) -> bool {
            source == CompatSource::RasterOverride
        }

        fn answer(
            &self,
            _: &str,
            layer: &str,
            time: f64,
            scale: f64,
            _: CompatSource,
            _: Option<PixelRect>,
        ) -> CompatAnswer {
            if layer != "drawn" {
                return CompatAnswer::Native;
            }
            if self.fails {
                return CompatAnswer::Failed("it broke".into());
            }
            let (w, h) = ((40.0 * scale) as u32, (20.0 * scale) as u32);
            let color = [(time * 200.0) as u8, 90, 200, 255];
            CompatAnswer::Raster(Arc::new(CompatRaster {
                width: w,
                height: h,
                format: CompatFormat::Rgba8Premultiplied,
                anchor: [20.0, 10.0],
                size: [40.0, 20.0],
                uv: [0.0, 0.0, 1.0, 1.0],
                data: Arc::new(color.repeat((w * h) as usize)),
                window: None,
            }))
        }
    }

    fn layers_of_extensions() {
        let dir = Dir::new("layers");
        let shape = |id: &str, x: f64| {
            let d = json!({ "shape": "rect", "w": 100, "h": 60, "color": "#FFFFFF", "stroke": 0 });
            layer(id, "shape", d, x, 90.0, 1.0)
        };
        let mut project = Project::new(vec![shape("drawn", 80.0), shape("left", 240.0)]);
        project.settings.delivery.compat = vec![CompatSource::RasterOverride];
        project.layers = Some(Arc::new(Extension { fails: false }));
        let cancel = AtomicBool::new(false);
        let folder = dir.0.join("out");
        project.pack(&folder).complete(&cancel).unwrap();
        project.draws_the_same(&folder);

        project.layers = Some(Arc::new(Extension { fails: true }));
        let stop = project.lock().unwrap().pack(&folder, &project.mac(&cancel)).err().unwrap();
        assert!(stop.to_string().contains("it broke"), "{stop}");
        println!("ok   layers of extensions");
    }

    pub fn main() {
        a_folder_is_all_it_takes();
        a_changed_file_stops();
        media_is_found_and_leads_nowhere();
        all_refusals_at_once();
        layers_of_extensions();
    }
}

fn main() {
    #[cfg(target_os = "macos")]
    mac::main();
}
