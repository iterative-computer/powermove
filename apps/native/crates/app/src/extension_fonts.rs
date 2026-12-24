//! The fonts a project's extensions draw and measure text in: its own, as the
//! engine draws with. An export's have its job's.
use pm_compat_host::PageFace;
use pm_text::host::{BrokerResolver, FontsFor};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

/// A family, its weight, and whether it is italic.
pub(crate) type Face = (String, u16, bool);

/// Canvas text for an extension realm, from the fonts `broker` knows: a
/// window's host and a pageless one measure and draw text alike.
pub(crate) fn canvas_text(
    broker: pm_text::host::FontBroker,
    kernel: pm_kernel::KernelHandle,
    project: String,
) -> Box<dyn Fn(Option<&FontsFor>) -> pm_compat_runner::CanvasText + Send> {
    Box::new(move |job| {
        let broker = job.map_or_else(|| broker.for_none(), |fonts| broker.with(fonts));
        Box::new(CanvasFonts {
            generation: None,
            engine: pm_recorder::TextEngine::new(BrokerResolver::new(
                broker.clone(),
                Default::default(),
            )),
            broker,
            job: job.is_some(),
            document: None,
            kernel: kernel.clone(),
            project: project.clone(),
        })
    })
}
/// A canvas's text in the fonts of the project it draws for, or of the job it
/// draws in. The fonts it has met are dropped when the project's change; what
/// an extension draws with is told to the project, whose document does not
/// name it.
struct CanvasFonts {
    broker: pm_text::host::FontBroker,
    generation: Option<u64>,
    engine: pm_recorder::TextEngine<BrokerResolver>,
    job: bool,
    /// The project's document once it has opened: extensions start with the
    /// open.
    document: Option<u64>,
    kernel: pm_kernel::KernelHandle,
    project: String,
}
impl CanvasFonts {
    fn follow(&mut self) {
        if self.document.is_none() {
            self.document = (self.kernel.published(&self.project)).map(|p| p.snapshot.doc_id);
            if let (Some(doc_id), false) = (self.document, self.job) {
                self.broker = self.broker.for_project(doc_id);
            }
        }
        if self.generation != Some(self.broker.generation()) {
            let resolver = BrokerResolver::new(self.broker.clone(), Default::default());
            self.generation = Some(resolver.generation());
            self.engine = pm_recorder::TextEngine::new(resolver);
        }
    }
}
impl pm_recorder::TextProvider for CanvasFonts {
    fn layout_expanded(
        &mut self,
        font: &pm_recorder::Font,
        text: &[u16],
        direction: pm_recorder::Direction,
        expand: (f64, f64),
    ) -> pm_recorder::Result<pm_recorder::TextLayout> {
        self.follow();
        if let (Some(host), Some(doc_id)) = (crate::text_host::project_fonts(), self.document)
            && let Some(family) = font.families.iter().find_map(|f| match f {
                pm_text::blink::measure::Family::Named(name) => Some(name),
                _ => None,
            })
        {
            host.drew(doc_id, family, &font.desc, &String::from_utf16_lossy(text));
        }
        self.engine.layout_expanded(font, text, direction, expand)
    }
}
/// The faces web pages lay text out in: the ones the engine draws each family
/// with, so an element an extension measures is as wide as the text drawn.
/// The window's pages take new ones when the project's fonts change.
pub(crate) struct PageFonts {
    fonts: FontsFor,
    /// What [`Self::faces`] are of, or are being resolved again for.
    generation: u64,
    /// Every face asked for, once.
    wanted: BTreeSet<Face>,
    pub(crate) faces: BTreeMap<String, PageFace>,
    /// Those no font here answers to.
    unavailable: BTreeSet<String>,
}

/// What the registry answered ([`Ask::resolve`]).
pub(crate) struct Resolved {
    generation: u64,
    keys: Vec<String>,
    faces: Vec<PageFace>,
    again: bool,
}

/// Faces to resolve, off the main thread.
pub(crate) struct Ask {
    fonts: FontsFor,
    wanted: Vec<Face>,
    again: bool,
}

fn key((family, weight, italic): &Face) -> String {
    format!("{family}|{weight}|{}", u8::from(*italic))
}

impl Ask {
    pub(crate) fn resolve(self) -> Resolved {
        Resolved {
            // Taken first: a change while they resolve is met again.
            generation: crate::text_host::generation(&self.fonts),
            keys: self.wanted.iter().map(key).collect(),
            faces: crate::text_host::page_faces(&self.fonts, &self.wanted),
            again: self.again,
        }
    }
}

impl PageFonts {
    pub(crate) fn new(fonts: FontsFor) -> Self {
        Self {
            generation: crate::text_host::generation(&fonts),
            fonts,
            wanted: BTreeSet::new(),
            faces: BTreeMap::new(),
            unavailable: BTreeSet::new(),
        }
    }

    /// A realm's request for `faces`: true when it names any not asked for
    /// before.
    pub(crate) fn want(&mut self, faces: &Value) -> bool {
        let before = self.wanted.len();
        let new: Vec<Face> = (faces.as_array().into_iter().flatten())
            .filter_map(|face| {
                let family = face["family"].as_str()?.trim();
                let weight = face["weight"].as_f64().unwrap_or(400.).clamp(1., 1000.) as u16;
                (!family.is_empty() && family.len() <= 256)
                    .then(|| (family.to_owned(), weight, face["italic"] == true))
            })
            .filter(|face| !self.wanted.contains(face))
            .take(256)
            .collect();
        self.wanted.extend(new);
        self.wanted.len() != before
    }

    /// The faces asked for and not answered.
    pub(crate) fn missing(&self) -> Option<Ask> {
        let wanted: Vec<Face> = (self.wanted.iter())
            .filter(|face| {
                let key = key(face);
                !self.faces.contains_key(&key) && !self.unavailable.contains(&key)
            })
            .cloned()
            .collect();
        (!wanted.is_empty()).then(|| self.ask(wanted, false))
    }

    /// Every face again, once the fonts they came from have changed.
    pub(crate) fn changed(&mut self) -> Option<Ask> {
        let now = crate::text_host::generation(&self.fonts);
        let changed = std::mem::replace(&mut self.generation, now) != now;
        changed.then(|| self.ask(self.wanted.iter().cloned().collect(), true))
    }

    fn ask(&self, wanted: Vec<Face>, again: bool) -> Ask {
        Ask {
            fonts: self.fonts.clone(),
            wanted,
            again,
        }
    }

    /// Takes up an answer, and what to tell the pages' realm is settled now:
    /// faces no page will load, so whoever waits for one stops waiting. After
    /// a change of fonts the realm is told in any case: what it drew with the
    /// earlier ones is out of date.
    pub(crate) fn take(&mut self, resolved: Resolved) -> Option<Value> {
        if resolved.generation != self.generation {
            // Overtaken: `changed` has asked for all of them again.
            return None;
        }
        for key in &resolved.keys {
            self.faces.remove(key);
            self.unavailable.remove(key);
        }
        self.faces.extend(resolved.faces.into_iter().map(|f| (f.key(), f)));
        let unavailable: Vec<String> = (resolved.keys.into_iter())
            .filter(|key| !self.faces.contains_key(key))
            .collect();
        self.unavailable.extend(unavailable.iter().cloned());
        (resolved.again || !unavailable.is_empty()).then(|| unavailable.into())
    }

    /// The faces a page opening now will never load.
    pub(crate) fn unavailable(&self) -> Value {
        self.unavailable.iter().cloned().collect::<Vec<_>>().into()
    }
}
