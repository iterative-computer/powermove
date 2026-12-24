//! A project's own fonts: text laid out with them is the text laid out where
//! they are installed, each project gets its own file of a family, and a
//! closed project's are forgotten. Runs without the test harness so the
//! registry lives on the main thread (AppKit's font manager).

#[cfg(all(target_os = "macos", feature = "system"))]
fn main() {
    imp::the_text_is_the_installed_fonts();
    imp::characters_other_fonts_draw_are_the_same();
    imp::two_projects_draw_their_own_file_of_one_family();
    imp::the_projects_font_wins_over_the_installed_one();
    imp::a_file_that_is_not_the_one_named_is_refused();
    imp::apples_fonts_are_told_apart();
    println!("project fonts: ok");
}

#[cfg(not(all(target_os = "macos", feature = "system")))]
fn main() {}

#[cfg(all(target_os = "macos", feature = "system"))]
mod imp {
    use pm_text::compat::{Compat, TextContent};
    use pm_text::font::{FontBytes, FontDesc, FontResolver};
    use pm_text::host::{BrokerResolver, FontBroker, FontHealth, FontService, serve};
    use pm_text::project_fonts::*;
    use pm_text::registry::CoreTextRegistry;
    use std::collections::{BTreeMap, HashMap};
    use std::sync::Arc;

    const SYSTEM: &str = "/System/Library/Fonts/Supplemental";

    fn content(font: &str, weight: f64, italic: bool, text: &str) -> TextContent {
        TextContent {
            text: text.into(),
            font: Some(font.into()),
            weight: Some(weight),
            italic: Some(italic),
            size: Some(48.),
            ..Default::default()
        }
    }

    /// What `font` resolved to, as a lock names it, answering as `name`.
    fn lock_as(
        registry: &mut CoreTextRegistry,
        font: &str,
        name: &str,
        styles: &[(f32, bool)],
        files: &mut HashMap<String, FontBytes>,
        lock: &mut FontsLock,
    ) {
        for &(weight, italic) in styles {
            let desc = FontDesc {
                weight,
                italic,
                size: 48.,
            };
            let face = registry.family(font, &desc).expect("installed");
            let info = registry.face(face).clone();
            let (family, style, mut descriptors) = Descriptors::of(&info).expect("a font");
            if let Some(LockedFace::File(known)) = lock.get(&family, &style) {
                descriptors = known.descriptors.clone();
            }
            descriptors.ask(Asked {
                family: name.into(),
                weight,
                italic,
                synthetic_bold: info.synthetic_bold,
                synthetic_italic: info.synthetic_italic,
            });
            let sha256 = sha256_hex(info.data.as_slice());
            files.insert(sha256.clone(), info.data.clone());
            let file = FileFace {
                sha256,
                face_index: info.index,
                descriptors,
            };
            lock.insert(&family, &style, LockedFace::File(file));
        }
    }

    fn set_of(lock: &FontsLock, files: &HashMap<String, FontBytes>) -> Arc<FontSet> {
        let (set, refused) = FontSet::load(lock, |hash| files.get(hash).cloned());
        assert_eq!(refused, []);
        Arc::new(set.expect("fonts"))
    }

    /// Every glyph, its place, and everything the painter reads of its face.
    fn drawn(compat: &mut Compat<CoreTextRegistry>, d: &TextContent) -> String {
        let lines = compat.line_runs(d);
        let mut out = String::new();
        for line in &lines {
            for run in &line.runs {
                let face = compat.resolver().face(run.face);
                let glyphs: Vec<_> = run.glyphs.iter().map(|g| (g.id, g.x, g.y)).collect();
                out += &format!(
                    "{} {} {:?} {:?} {} {} {glyphs:?} {:?}\n",
                    face.postscript_name,
                    face.index,
                    face.coords,
                    run.coords,
                    run.synthetic_bold,
                    run.synthetic_italic,
                    sha256_hex(face.data.as_slice()),
                );
            }
        }
        out
    }

    /// The same text with a family installed and with it only in the
    /// project, under a name nothing installed has.
    pub fn the_text_is_the_installed_fonts() {
        let mut registry = CoreTextRegistry::new();
        let styles = [(400., false), (700., false), (400., true), (800., true)];
        let text = "Affinity Wavy To. fi ffl 0123\nnon\u{2011}breaking\u{2010}hyphen";
        // Static, collection, variable by named instance, AAT shaping
        // (Hoefler's morx, Skia's), kern, one weight only.
        for font in [
            "Georgia",
            "Avenir Next",
            "Helvetica Neue",
            "Hoefler Text",
            "Skia",
            "Chalkduster",
            "STIX Two Text",
            "Geist",
        ] {
            if registry
                .family(font, &FontDesc { weight: 400., italic: false, size: 48. })
                .is_none()
            {
                continue;
            }
            let (mut files, mut lock) = (HashMap::new(), FontsLock::default());
            let name = format!("{font} Not Here");
            lock_as(&mut registry, font, &name, &styles, &mut files, &mut lock);
            // As it is stored and read again.
            let (stored, unread) = FontsLock::from_value(
                &serde_json::from_str(&serde_json::to_string(&lock.to_value()).unwrap()).unwrap(),
            );
            assert_eq!((&stored, unread), (&lock, vec![]));
            let set = set_of(&stored, &files);
            for (weight, italic) in styles {
                let mut here = Compat::new(CoreTextRegistry::new());
                let want = drawn(&mut here, &content(font, weight.into(), italic, text));
                let mut there = Compat::new(CoreTextRegistry::new());
                there.resolver_mut().use_fonts(Some(&set));
                let got = drawn(&mut there, &content(&name, weight.into(), italic, text));
                assert_eq!(got, want, "{font} {weight} {italic}");
                // Without the project's fonts the name is nothing here.
                there = Compat::new(CoreTextRegistry::new());
                let lost = drawn(&mut there, &content(&name, weight.into(), italic, text));
                assert_ne!(lost, want, "{font}");
            }
        }
        // A variable font's axes.
        let (mut files, mut lock) = (HashMap::new(), FontsLock::default());
        lock_as(&mut registry, "Skia", "Skia Not Here", &[(400., false)], &mut files, &mut lock);
        for styles in lock.fonts.values_mut() {
            for face in styles.values_mut() {
                if let LockedFace::File(f) = face {
                    f.descriptors.vary("Skia Not Here");
                }
            }
        }
        let axes = vec![("wght".to_owned(), 1.7), ("wdth".to_owned(), 0.8)];
        let mut d = content("Skia", 400., false, text);
        d.axes = axes.clone();
        let want = drawn(&mut Compat::new(CoreTextRegistry::new()), &d);
        d.font = Some("Skia Not Here".into());
        let mut there = Compat::new(CoreTextRegistry::new());
        there.resolver_mut().use_fonts(Some(&set_of(&lock, &files)));
        assert_eq!(drawn(&mut there, &d), want);
    }

    /// A font made from its file asks CoreText for the same substitutes as
    /// the installed one, and a character the project's own font drew is
    /// drawn with it.
    pub fn characters_other_fonts_draw_are_the_same() {
        let mut registry = CoreTextRegistry::new();
        for font in ["Georgia", "Chalkduster", "Avenir Next", "Geist"] {
            let desc = FontDesc { weight: 400., italic: false, size: 48. };
            let Some(installed) = registry.family(font, &desc) else {
                continue;
            };
            let (mut files, mut lock) = (HashMap::new(), FontsLock::default());
            lock_as(&mut registry, font, "Not Here", &[(400., false)], &mut files, &mut lock);
            let set = set_of(&lock, &files);
            registry.use_fonts(Some(&set));
            let carried = registry.family("Not Here", &desc).unwrap();
            assert_ne!(carried, installed);
            for ch in "漢あ한ب한✓→∑😀🇫🇷नกЖΩ⌘𠀀ﬁ".chars() {
                let mut name = |primary| {
                    let face = registry.fallback_for_char(&desc, ch as u32, primary, false);
                    face.map(|f| registry.face(f).postscript_name.clone())
                };
                assert_eq!(name(carried), name(installed), "{font} {ch}");
            }
            // The project's own fallback.
            let mut own = lock.clone();
            lock_as(&mut registry, "Hoefler Text", "", &[(400., false)], &mut files, &mut own);
            let of = registry.face(carried).postscript_name.clone();
            for (_, _, face) in own.fonts.iter_mut().flat_map(|(f, s)| {
                s.iter_mut().map(move |(style, face)| (f, style, face))
            }) {
                if let LockedFace::File(f) = face
                    && f.descriptors.postscript_name.starts_with("Hoefler")
                {
                    f.descriptors.fall_back(Fallback {
                        of: of.clone(),
                        weight: 400.,
                        italic: false,
                        characters: "漢".into(),
                        synthetic_bold: false,
                        synthetic_italic: false,
                    });
                }
            }
            let own = set_of(&own, &files);
            registry.use_fonts(Some(&own));
            let carried = registry.family("Not Here", &desc).unwrap();
            let drawn = registry
                .fallback_for_char(&desc, '漢' as u32, carried, false)
                .unwrap();
            assert!(registry.face(drawn).postscript_name.starts_with("Hoefler"));
        }
    }

    /// Answers a layout thread's questions from this one, the main thread.
    fn with_service<T: Send + 'static>(
        service: &mut FontService,
        broker: &FontBroker,
        layout: impl FnOnce() -> T + Send + 'static,
    ) -> T {
        broker.set_wake(Arc::new(|| {}));
        broker.set_generation(0);
        let thread = std::thread::spawn(layout);
        while !thread.is_finished() {
            serve(service, broker.take_asks());
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        serve(service, broker.take_asks());
        thread.join().unwrap()
    }

    /// The first glyph run's font in `project`.
    fn font_of(service: &mut FontService, broker: &FontBroker, d: &TextContent) -> (String, u64) {
        let (asking, d) = (broker.clone(), d.clone());
        with_service(service, broker, move || {
            let health = FontHealth::default();
            let resolver = BrokerResolver::new(asking.clone(), health.clone());
            assert_eq!(resolver.generation(), asking.generation());
            let mut compat = Compat::new(resolver);
            let run = compat.line_runs(&d)[0].runs[0].clone();
            assert_eq!(health.take_failure(), None);
            let face = compat.resolver().face(run.face);
            (sha256_hex(face.data.as_slice()), asking.generation())
        })
    }

    fn one_file(path: &str, asked: &str) -> (FontsLock, HashMap<String, FontBytes>) {
        let data = std::fs::read(path).unwrap();
        let sha256 = sha256_hex(&data);
        let mut descriptors = Descriptors {
            postscript_name: "Shared-Regular".into(),
            weight: 400.,
            ..Default::default()
        };
        descriptors.ask(Asked {
            family: asked.into(),
            weight: 400.,
            italic: false,
            synthetic_bold: false,
            synthetic_italic: false,
        });
        let mut lock = FontsLock::default();
        let file = FileFace {
            sha256: sha256.clone(),
            face_index: 0,
            descriptors,
        };
        lock.insert(asked, "Regular", LockedFace::File(file));
        (lock, HashMap::from([(sha256, FontBytes::new(data))]))
    }

    pub fn two_projects_draw_their_own_file_of_one_family() {
        let mut service = FontService::new().unwrap();
        let broker = FontBroker::new();
        let (georgia, chalk) = (
            one_file(&format!("{SYSTEM}/Georgia.ttf"), "Studio Sans"),
            one_file(&format!("{SYSTEM}/Chalkduster.ttf"), "Studio Sans"),
        );
        let (one, two) = (broker.for_project(1), broker.for_project(2));
        assert!(broker.set_project_fonts(1, Some(set_of(&georgia.0, &georgia.1))));
        assert!(broker.set_project_fonts(2, Some(set_of(&chalk.0, &chalk.1))));
        // The same fonts again are no change.
        assert!(!broker.set_project_fonts(2, Some(set_of(&chalk.0, &chalk.1))));
        assert_ne!(one.generation(), two.generation());
        assert_eq!(broker.for_project(3).generation(), broker.generation());
        let d = content("Studio Sans", 400., false, "Shared");
        // Turn about, as two windows playing do.
        for _ in 0..2 {
            let (a, _) = font_of(&mut service, &one, &d);
            let (b, _) = font_of(&mut service, &two, &d);
            assert!(georgia.1.contains_key(&a) && chalk.1.contains_key(&b));
        }
        let elsewhere = font_of(&mut service, &broker.for_project(3), &d).0;
        assert!(!georgia.1.contains_key(&elsewhere) && !chalk.1.contains_key(&elsewhere));
        assert_eq!(service.memory_usage().project_faces, 2);

        // Closing one forgets its fonts, and only its.
        let faces = service.memory_usage().faces;
        assert!(broker.set_project_fonts(1, None));
        serve(&mut service, broker.take_asks());
        let left = service.memory_usage();
        assert_eq!(left.project_faces, 1);
        assert_eq!(left.faces, faces - 1);
        assert_eq!(one.generation(), broker.generation());
        assert!(chalk.1.contains_key(&font_of(&mut service, &two, &d).0));
        assert_eq!(font_of(&mut service, &one, &d).0, elsewhere);

        // A layout under way keeps the fonts it began with.
        let asking = two.clone();
        let held = broker.clone();
        let hash = with_service(&mut service, &broker, move || {
            let mut compat = Compat::new(BrokerResolver::new(asking, FontHealth::default()));
            compat.line_runs(&content("Studio Sans", 400., false, "Sha"));
            held.set_project_fonts(2, None);
            let run = compat.line_runs(&content("Studio Sans", 400., false, "red"))[0].runs[0].clone();
            sha256_hex(compat.resolver().face(run.face).data.as_slice())
        });
        assert!(chalk.1.contains_key(&hash));
        serve(&mut service, Vec::new());
        broker.set_project_fonts(4, Some(set_of(&georgia.0, &georgia.1)));
        broker.set_project_fonts(4, None);
        serve(&mut service, broker.take_asks());
        assert_eq!(service.memory_usage().project_faces, 0);
    }

    pub fn the_projects_font_wins_over_the_installed_one() {
        let mut registry = CoreTextRegistry::new();
        let desc = FontDesc { weight: 400., italic: false, size: 48. };
        let bold = FontDesc { weight: 700., ..desc };
        let (lock, files) = one_file(&format!("{SYSTEM}/Chalkduster.ttf"), "Georgia");
        let set = set_of(&lock, &files);
        registry.use_fonts(Some(&set));
        let ours = registry.family("Georgia", &desc).unwrap();
        assert!(files.contains_key(&sha256_hex(registry.face(ours).data.as_slice())));
        // A bold it never used is the installed bold, not a smeared regular.
        let theirs = registry.family("Georgia", &bold).unwrap();
        assert_eq!(registry.face(theirs).postscript_name, "Georgia-Bold");
        assert!(!registry.face(theirs).synthetic_bold);
        // With none installed it is the project's, made bold.
        let (lock, files) = one_file(&format!("{SYSTEM}/Chalkduster.ttf"), "Not Here");
        let set = set_of(&lock, &files);
        registry.use_fonts(Some(&set));
        let made = registry.family("Not Here", &bold).unwrap();
        assert!(registry.face(made).synthetic_bold);
        // And nowhere else.
        registry.use_fonts(None);
        assert!(registry.family("Not Here", &desc).is_none());
        let installed = registry.family("Georgia", &desc).unwrap();
        assert_eq!(registry.face(installed).postscript_name, "Georgia");
    }

    pub fn a_file_that_is_not_the_one_named_is_refused() {
        let (lock, files) = one_file(&format!("{SYSTEM}/Georgia.ttf"), "Studio Sans");
        let refused = |lock: &FontsLock, bytes: Option<Vec<u8>>| {
            let (set, refused) = FontSet::load(lock, |_| bytes.clone().map(FontBytes::new));
            assert!(set.is_none());
            refused[0].why
        };
        let good = files.values().next().unwrap().as_slice().to_vec();
        assert_eq!(refused(&lock, None), Refusal::Absent);
        let mut changed = good.clone();
        changed[200] ^= 1;
        assert_eq!(refused(&lock, Some(changed)), Refusal::Changed);
        assert_eq!(
            refused(&lock, Some(vec![0; MAX_FONT_BYTES + 1])),
            Refusal::TooLarge
        );
        // Named by its own hash, so only the gate stands between it and the
        // text: not a font, cut short, and a face the file does not have.
        let named = |bytes: &[u8], index: u32| {
            let mut lock = lock.clone();
            let face = lock.fonts.get_mut("Studio Sans").unwrap();
            if let Some(LockedFace::File(f)) = face.get_mut("Regular") {
                f.sha256 = sha256_hex(bytes);
                f.face_index = index;
            }
            lock
        };
        for (bytes, index) in [
            (b"not a font".to_vec(), 0),
            (Vec::new(), 0),
            (good[..good.len() / 3].to_vec(), 0),
            (good.clone(), 7),
        ] {
            let lock = named(&bytes, index);
            assert_eq!(refused(&lock, Some(bytes)), Refusal::Unreadable);
        }
        let bad = serde_json::json!({ "fonts": { "A": { "Regular": { "sha256": "../../x", "faceIndex": 0, "descriptors": {} } } } });
        let (read, unread) = FontsLock::from_value(&bad);
        assert!(read.is_empty() && unread == [("A".into(), "Regular".into())]);
    }

    /// Apple's own are known by what they say of themselves, in any folder;
    /// what a person installed is not taken for Apple's.
    pub fn apples_fonts_are_told_apart() {
        let read = |path: &str| std::fs::read(path).ok();
        let mut seen = BTreeMap::new();
        for path in [
            "/System/Library/Fonts/SFNS.ttf",
            "/System/Library/Fonts/SFNSMono.ttf",
            "/System/Library/Fonts/NewYork.ttf",
            "/System/Library/Fonts/Menlo.ttc",
            "/System/Library/Fonts/Apple Color Emoji.ttc",
            "/System/Library/Fonts/Avenir Next.ttc",
            "/System/Library/Fonts/HelveticaNeue.ttc",
            "/Library/Fonts/SF-Pro.ttf",
            "/Library/Fonts/SF-Pro-Display-Regular.otf",
        ] {
            let Some(data) = read(path) else { continue };
            assert!(is_apples(&data, 0), "{path}");
            let system = system_font(&data, 0).unwrap();
            assert!(!system.version.is_empty() && system.fingerprint.len() == 32);
            assert!(seen.insert(system.fingerprint, path).is_none(), "{path}");
        }
        for name in ["Arial.ttf", "Georgia.ttf", "Courier New.ttf"] {
            let data = read(&format!("{SYSTEM}/{name}")).unwrap();
            assert!(!is_apples(&data, 0), "{name}");
        }
        let geist = include_bytes!("fixtures/Geist-Variable.ttf");
        assert!(!is_apples(geist, 0));
        // Where a file lives settles the rest: Georgia here is macOS's.
        let mut registry = CoreTextRegistry::new();
        let desc = FontDesc { weight: 400., italic: false, size: 48. };
        let face = registry.family("Georgia", &desc).unwrap();
        let blob = registry.face(face).blob.clone();
        assert!(registry.origin(&blob).system);
        let face = registry.variable_face("Skia").unwrap();
        let origin = registry.origin(&registry.face(face).blob.clone());
        let file = origin.file.expect("the file the sanitized copy is of");
        assert!(origin.system && file.as_slice() == read(&format!("{SYSTEM}/Skia.ttf")).unwrap());
    }
}
