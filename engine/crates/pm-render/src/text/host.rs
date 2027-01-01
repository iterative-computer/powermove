//! The renderer's view of the font host (plan section 12; Phase 3c "full
//! render fonts on the render and job threads"; RFC 16).
//!
//! A rendering thread lays text out with [`EngineFonts`] over a
//! [`BrokerResolver`]: the registry's answers replayed over the full font
//! files, asking the main thread's [`pm_text::host::FontService`] through the
//! broker for what it lacks. [`RenderFonts`] keeps a renderer's fonts in step
//! with the registry's generation and carries the font-health boundary.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use pm_text::font::{FaceId, FaceInfo};
use pm_text::host::{BrokerResolver, FontBroker, FontHealth, FontsFor};

/// The fonts a renderer lays text out with, over a broker (the interactive
/// engine's render thread and the job engine's lanes).
pub struct EngineFonts {
    measure: pm_eval::text_measure::CompatMeasure<BrokerResolver>,
    generation: u64,
    /// The broker `measure` asks ([`crate::text::TextFonts::measurer`]).
    broker: FontBroker,
}

impl EngineFonts {
    /// Fonts at the broker's current generation.
    pub fn new(broker: &FontBroker, health: &FontHealth) -> Self {
        let resolver = BrokerResolver::new(broker.clone(), health.clone());
        EngineFonts {
            generation: resolver.generation(),
            measure: pm_eval::text_measure::CompatMeasure::new(resolver),
            broker: broker.clone(),
        }
    }
}

impl crate::text::TextFonts for EngineFonts {
    fn measure(&mut self) -> &mut dyn pm_eval::text_geom::TextMeasure {
        &mut self.measure
    }
    fn line_runs(&mut self, d: &pm_text::compat::TextContent) -> Vec<pm_text::compat::LineRuns> {
        self.measure.compat().line_runs(d)
    }
    fn text_runs(
        &mut self,
        d: &pm_text::compat::TextContent,
        text: &str,
        tracking: f64,
    ) -> Vec<pm_text::compat::GlyphRun> {
        self.measure.compat().text_runs(d, text, tracking).0
    }
    fn face(&mut self, id: FaceId) -> &FaceInfo {
        use pm_text::font::FontResolver;
        self.measure.compat().resolver().face(id)
    }
    fn em_advance(&mut self, face: FaceId, size: f32) -> Option<f32> {
        use pm_text::font::FontResolver;
        self.measure.compat().resolver_mut().em_advance(face, size)
    }
    #[cfg(target_os = "linux")]
    fn svg_fonts(&mut self) -> Option<Arc<pm_text::project_fonts::FontSet>> {
        self.measure.compat().resolver().project_fonts()
    }
    fn generation(&self) -> u64 {
        self.generation
    }
    /// `sync` never replaces this measurer (new fonts are new
    /// `EngineFonts`, which `TextContext::set_fonts` keys apart), and its
    /// answers change only when it asks the broker: every ask on the broker
    /// (any renderer's, so possibly more often than needed) moves this value.
    fn measurer(&mut self) -> Option<u64> {
        Some(self.broker.counts().0)
    }
}

/// A renderer's fonts and their state, as a rendering thread keeps them.
#[derive(Clone)]
pub struct RenderFonts {
    pub broker: FontBroker,
    pub health: FontHealth,
    /// Set after a render met a failure: the next use installs fonts afresh.
    reinstall: Arc<AtomicBool>,
}

impl std::fmt::Debug for RenderFonts {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RenderFonts")
            .field("broker", &self.broker)
            .field("health", &self.health)
            .finish()
    }
}

impl RenderFonts {
    pub fn new(broker: FontBroker) -> Self {
        #[cfg(target_os = "linux")]
        install_svg_fonts();
        RenderFonts {
            broker,
            health: FontHealth::default(),
            reinstall: Arc::new(AtomicBool::new(false)),
        }
    }

    /// The same fonts for a renderer on another thread: the same broker,
    /// with its own health, so a failure one thread met is reported by that
    /// thread's render only.
    pub fn sibling(&self) -> Self {
        Self {
            broker: self.broker.clone(),
            health: FontHealth::default(),
            reinstall: Arc::new(AtomicBool::new(false)),
        }
    }

    /// The next frames are of `project` ([`FontBroker::for_project`]).
    pub fn use_project(&mut self, project: u64) {
        if self.broker.project() != Some(project) {
            self.broker = self.broker.for_project(project);
        }
    }

    /// The next frames are drawn with `fonts`.
    pub fn use_fonts(&mut self, fonts: &FontsFor) {
        self.broker = self.broker.with(fonts);
    }

    /// The next frames are of no open project.
    pub fn leave_project(&mut self) {
        self.broker = self.broker.for_none();
    }

    /// Resolve SVG images outside a render pass with this project's fonts.
    #[cfg(target_os = "linux")]
    pub fn with_svg_fonts<T>(&self, read: impl FnOnce() -> T) -> T {
        let _scope = svg_fonts::enter(self.broker.project_fonts());
        read()
    }

    /// The registry generation (includes the project's own fonts).
    pub fn generation(&self) -> u64 {
        self.broker.generation()
    }

    /// Installs fonts at the broker's generation into `renderer` when it has
    /// none or others; true when they were made anew, false when they are
    /// the ones it has or had for another project.
    pub fn sync(&self, renderer: &mut crate::Renderer, installed: &mut Option<u64>) -> bool {
        let generation = self.generation();
        let reinstall = self.reinstall.swap(false, Ordering::AcqRel);
        if *installed == Some(generation) && !reinstall {
            return false;
        }
        let make = || -> Box<dyn crate::text::TextFonts> {
            Box::new(EngineFonts::new(&self.broker, &self.health))
        };
        *installed = Some(generation);
        if reinstall {
            renderer.set_text_fonts(Some(make()));
            return true;
        }
        renderer.switch_text_fonts(generation, |g| self.broker.is_current(g), make)
    }

    /// After a render: the font failure it met, if any. The renderer's fonts
    /// are installed afresh before the next render (their caches may hold
    /// answers the failure left empty).
    pub fn after_render(&self) -> Option<String> {
        let failure = self.health.take_failure();
        if failure.is_some() {
            self.reinstall.store(true, Ordering::Release);
        }
        failure
    }
}

/// Desktop SVG imports can precede the first renderer (including in MCP).
/// A replay-only worker has no bundled fonts and must require outlines.
#[cfg(target_os = "linux")]
pub fn install_svg_fonts() {
    if !pm_text::registry::BUNDLED_FONTS.is_empty() {
        pm_media::image::svg::set_desktop_fonts(svg_fonts::selector);
        pm_vector::render::svg::set_desktop_fonts(svg_fonts::selector);
    }
}

#[cfg(target_os = "linux")]
impl crate::text::TextContext {
    pub(crate) fn svg_scope(&mut self) -> impl Drop + use<> {
        svg_fonts::enter(self.fonts.as_mut().and_then(|fonts| fonts.svg_fonts()))
    }
}

#[cfg(target_os = "linux")]
pub(crate) mod svg_fonts {
    use pm_text::project_fonts::FontSet;
    use std::cell::RefCell;
    use pm_media::image::svg::usvg::{self, fontdb};
    use pm_text::system_fonts;
    use std::sync::{Arc, Mutex, OnceLock};

    // Render and export threads can be drawing different projects. Capture
    // their faces before either SVG reader moves the parse to a larger stack.
    thread_local! {
        static PROJECT: RefCell<Option<Arc<FontSet>>> = const { RefCell::new(None) };
    }

    pub(crate) fn enter(project: Option<Arc<FontSet>>) -> impl Drop {
        struct Restore(Option<Arc<FontSet>>);
        impl Drop for Restore {
            fn drop(&mut self) {
                PROJECT.set(self.0.take());
            }
        }
        Restore(PROJECT.replace(project))
    }

    pub(crate) fn version() -> (u64, u64) {
        let project = PROJECT.with_borrow(|p| p.as_deref().map_or(0, FontSet::version));
        (system_fonts::epoch(), project)
    }

    fn defaults(db: &mut fontdb::Database) {
        db.set_sans_serif_family("Inter");
        db.set_serif_family("Inter");
        db.set_monospace_family("JetBrains Mono");
    }

    fn database() -> Arc<fontdb::Database> {
        static DB: Mutex<Option<(u64, Arc<fontdb::Database>)>> = Mutex::new(None);
        let epoch = system_fonts::epoch();
        let mut cache = DB.lock().unwrap();
        if let Some((version, db)) = cache.as_ref()
            && *version == epoch
        {
            return db.clone();
        }
        let mut db = fontdb::Database::new();
        for &file in pm_text::registry::BUNDLED_FONTS {
            db.load_font_source(fontdb::Source::Binary(Arc::new(file)));
        }
        for path in system_fonts::available_files() {
            if let Ok(data) = std::fs::read(&path)
                && !pm_text::project_fonts::apple_file(&data)
            {
                // Keep paths, not every installed font in memory.
                let _ = db.load_font_file(path);
            }
        }
        defaults(&mut db);
        let db = Arc::new(db);
        *cache = Some((epoch, db.clone()));
        db
    }

    fn for_project(project: Option<&FontSet>) -> Arc<fontdb::Database> {
        let base = database();
        let Some(project) = project else { return base };
        // Only the locked face of a collection belongs to this project.
        // Use its project name, ahead of any local family of the same name.
        let mut db = fontdb::Database::new();
        for face in project.faces() {
            let mut file = fontdb::Database::new();
            file.load_font_source(fontdb::Source::Binary(face.data.shared()));
            if let Some(info) = file.faces().find(|f| f.index == face.file.face_index) {
                let mut info = info.clone();
                for (family, _) in &mut info.families {
                    family.clone_from(&face.family);
                }
                db.push_face_info(info);
            }
        }
        for info in base.faces() {
            db.push_face_info(info.clone());
        }
        defaults(&mut db);
        Arc::new(db)
    }

    pub(super) fn selector(failed: Arc<OnceLock<String>>) -> usvg::FontSelectionFn<'static> {
        let project = PROJECT.with_borrow(Clone::clone);
        let select = usvg::FontResolver::default_font_selector();
        Box::new(move |font, db| {
            if db.is_empty() {
                *db = for_project(project.as_deref());
            }
            // usvg silently adds a serif fallback after the authored list.
            // Respect explicit CSS alternatives, but fail a missing list.
            if !font.families().iter().any(|family| match family {
                usvg::FontFamily::Named(name) => db.faces().any(|face| {
                    face.families.iter().any(|(family, _)| family == name)
                }),
                _ => true,
            }) {
                let names = font.families().iter().map(ToString::to_string).collect::<Vec<_>>();
                let _ = failed.set(format!("Unavailable SVG font: {}", names.join(", ")));
                return None;
            }
            select(font, db)
        })
    }
}
