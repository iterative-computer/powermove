//! The kernel's fonts: the same registry rendering asks, measured on the
//! kernel's own thread, so a command never waits on the main thread's turn.
//! Viewer tools ask their text questions through [`query`], which keeps one
//! mirror per project and feeds its engine the fonts a question lacks.
use pm_engine_service::project_fonts::{JobFontSet, ProjectFontHost};
use pm_kernel::project_fonts::{FontNotice, Problem, SharedProjectFonts};
use pm_kernel::text_host::{SharedTextHost, TextHost};
use pm_kernel::{Published, QueryContext, QueryError, QueryMirror};
use pm_render::text::host::RenderFonts;
use pm_text::host::{BrokerResolver, FontBroker, FontsFor};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

struct RegistryText(RenderFonts);
impl TextHost for RegistryText {
    fn measure(&self) -> Box<dyn pm_eval::text_geom::TextMeasure> {
        Box::new(pm_eval::text_measure::CompatMeasure::new(
            BrokerResolver::new(self.0.broker.clone(), self.0.health.clone()),
        ))
    }
    fn take_failure(&self) -> Option<String> {
        self.0.health.take_failure()
    }
    fn for_document(&self, doc_id: u64) -> Option<SharedTextHost> {
        let mut fonts = self.0.sibling();
        fonts.use_project(doc_id);
        Some(SharedTextHost(Arc::new(RegistryText(fonts))))
    }
}
/// The registry viewer queries ask; set once with the kernel's host.
static FONTS: OnceLock<RenderFonts> = OnceLock::new();
pub(crate) fn render_fonts() -> Option<RenderFonts> {
    FONTS.get().map(RenderFonts::sibling)
}
/// What text drawn with `fonts` is of: another number once they are others.
pub(crate) fn generation(fonts: &FontsFor) -> u64 {
    (FONTS.get()).map_or(0, |app| app.broker.with(fonts).generation())
}
/// The open projects' own fonts; set once with the kernel's host.
static PROJECT_FONTS: OnceLock<Arc<ProjectFontHost>> = OnceLock::new();
pub(crate) fn project_fonts() -> Option<&'static Arc<ProjectFontHost>> {
    PROJECT_FONTS.get()
}
/// The kernel's side of the fonts projects carry.
pub fn project_font_host(fonts: &RenderFonts, profile: &std::path::Path) -> SharedProjectFonts {
    let host = ProjectFontHost::new(fonts.broker.clone(), profile);
    let _ = PROJECT_FONTS.set(host.clone());
    host.for_kernel()
}
/// The fonts `snapshot` uses now, for a job that runs later.
pub(crate) fn freeze_fonts(
    snapshot: &pm_kernel::Snapshot,
) -> Result<Option<JobFontSet>, String> {
    project_fonts().map_or(Ok(None), |host| {
        host.freeze(snapshot.doc_id, &snapshot.document)
    })
}
/// What a portable copy carries: an open project's fonts, or those its
/// queued export was frozen with.
pub(crate) fn fonts_to_carry(
    queued: bool,
    frozen: &Option<JobFontSet>,
) -> Option<SharedProjectFonts> {
    if queued {
        let fonts = frozen.clone()?;
        return Some(SharedProjectFonts(Arc::new(fonts)));
    }
    Some(project_fonts()?.for_kernel())
}
/// Check the exact snapshot selected for export, off the UI thread.
#[cfg(target_os = "linux")]
pub(crate) fn export_font_notice(snapshot: &pm_kernel::Snapshot) -> Option<String> {
    let host = project_fonts()?;
    match host.look(snapshot.doc_id, &snapshot.document) {
        Ok(report) => missing_fonts_line(&report.fonts),
        Err(why) => Some(format!("Couldn’t check the fonts for this export. {why}")),
    }
}

/// Keep each missing family with its own replacement. A title can need
/// both a substitute for its primary face and one for its emoji.
#[cfg(target_os = "linux")]
pub(crate) fn missing_fonts_line(news: &[FontNotice]) -> Option<String> {
    let lines: Vec<_> = news.iter().map(|notice| {
        let (family, drawn) = (&notice.family, &notice.drawn);
        if notice.problem == Problem::Different {
            return format!("This computer has a different version of {family}. Text in it may look different.");
        }
        if family == drawn {
            return format!("The project’s copy of {family} can’t be read. The installed copy is used.");
        }
        match notice.layers.as_slice() {
            [layer] => format!("“{layer}” uses {family}, which isn’t on this computer. It’s drawn in {drawn}."),
            _ => format!("{family} isn’t on this computer. Its text is drawn in {drawn}."),
        }
    }).collect();
    (!lines.is_empty()).then(|| lines.join(" "))
}

/// Which fonts a project is missing or draws differently here, in one line.
#[cfg(not(target_os = "linux"))]
pub(crate) fn missing_fonts_line(news: &[FontNotice]) -> Option<String> {
    let (other, news): (Vec<_>, Vec<_>) = news.iter().partition(|f| f.problem == Problem::Different);
    // Drawn in its own name: the project's file can't be read, and this Mac
    // has a font of that name.
    let (own, gone): (Vec<_>, Vec<_>) = news.into_iter().partition(|f| f.drawn == f.family);
    let families = |of: &[&FontNotice]| -> Vec<String> {
        let mut names: Vec<_> = of.iter().map(|f| f.family.clone()).collect();
        names.dedup();
        names
    };
    let gone = gone.first().map(|first| match (&families(&gone)[..], &first.layers[..]) {
        ([family], [layer]) => format!(
            "“{layer}” uses {family}, which isn’t on this Mac. It’s drawn in {}.",
            first.drawn
        ),
        ([family], _) => {
            format!("{family} isn’t on this Mac. Its text is drawn in {}.", first.drawn)
        }
        (names, _) => format!(
            "{} aren’t on this Mac. Their text is drawn in {}.",
            listed(names),
            first.drawn
        ),
    });
    let own = families(&own);
    let own = (!own.is_empty()).then(|| {
        format!("The project’s copy of {} can’t be read. This Mac’s is used.", listed(&own))
    });
    let other = families(&other);
    let other = match &other[..] {
        [] => None,
        [family] => Some(format!(
            "This Mac has a different version of {family}. Text in it may look different."
        )),
        names => Some(format!(
            "This Mac has different versions of {}. Text in them may look different.",
            listed(names)
        )),
    };
    let said: Vec<String> = gone.into_iter().chain(own).chain(other).collect();
    (!said.is_empty()).then(|| said.join(" "))
}
#[cfg(not(target_os = "linux"))]
fn listed(names: &[String]) -> String {
    match names {
        [rest @ .., last] if !rest.is_empty() => format!("{} and {last}", rest.join(", ")),
        _ => names.concat(),
    }
}
/// One query mirror per project: it follows publications incrementally and
/// keeps the fonts it was given, while they are the ones the project has.
static MIRRORS: Mutex<BTreeMap<String, Mirror>> = Mutex::new(BTreeMap::new());
struct Mirror {
    queries: QueryMirror,
    fonts: Option<(FontBroker, u64)>,
}
#[cfg(debug_assertions)]
pub fn mirror_count() -> Option<usize> {
    MIRRORS.try_lock().ok().map(|mirrors| mirrors.len())
}
#[cfg(test)]
thread_local! {
    static QUERY_COUNT: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
pub(crate) fn query_count() -> usize {
    QUERY_COUNT.get()
}

/// How long one ask may wait on the registry (it answers from main).
const ASK: Duration = Duration::from_secs(2);

pub fn text_host(fonts: &RenderFonts) -> SharedTextHost {
    let _ = FONTS.set(fonts.sibling());
    SharedTextHost(Arc::new(RegistryText(fonts.sibling())))
}
/// Runs `f` against the project's mirror at `published`; a question that
/// needs fonts gets them from the registry and runs again. Off main only:
/// an ask waits for the registry.
pub fn query<T>(
    published: &Published,
    mut f: impl FnMut(&mut QueryContext) -> Result<T, QueryError>,
) -> Result<T, QueryError> {
    #[cfg(test)]
    QUERY_COUNT.set(QUERY_COUNT.get() + 1);
    let mut mirrors = MIRRORS.lock().unwrap_or_else(|e| e.into_inner());
    let broker = FONTS
        .get()
        .map(|fonts| fonts.broker.for_project(published.snapshot.doc_id));
    let fonts = broker.map(|broker| {
        let generation = broker.generation();
        (broker, generation)
    });
    let mirror = mirrors
        .entry(published.project.clone())
        .and_modify(|mirror| {
            let now = fonts.as_ref().map(|(_, generation)| *generation);
            if mirror.fonts.as_ref().map(|(_, generation)| *generation) != now {
                mirror.queries = QueryMirror::new(published);
                mirror.fonts = fonts.clone();
            }
        })
        .or_insert_with(|| Mirror {
            queries: QueryMirror::new(published),
            fonts,
        });
    mirror.queries.sync(published);
    let broker = mirror.fonts.as_ref().map(|(broker, _)| broker);
    let q = mirror.queries.queries();
    for _ in 0..6 {
        match f(q) {
            Err(QueryError::NeedsFonts) if fill(q, broker) => {}
            // Ink bounds (picking text, tight boxes) read glyph outlines.
            Err(QueryError::NeedsInk) if q.enable_font_outlines() => {}
            other => return other,
        }
    }
    f(q)
}
/// Answers what the last text question lacked; `false` when nothing can.
fn fill(q: &mut QueryContext, broker: Option<&FontBroker>) -> bool {
    let Some(broker) = broker else {
        return false;
    };
    let Ok(report) = serde_json::from_str::<serde_json::Value>(&q.font_report()) else {
        return false;
    };
    let misses: Vec<_> = serde_json::from_value(report["misses"].clone()).unwrap_or_default();
    let pending: Vec<(String, u32)> =
        serde_json::from_value(report["pending"].clone()).unwrap_or_default();
    if misses.is_empty() && pending.is_empty() {
        return false;
    }
    let Ok(reply) = broker.ask(misses, pending, ASK) else {
        return false;
    };
    let Ok(answers) = serde_json::to_vec(&reply.answers) else {
        return false;
    };
    q.add_fonts(&answers, reply.fonts).is_ok()
}

/// The faces the engine has for families the compat page's elements ask
/// for: `(family, weight, italic)` served under the family's own name, so a
/// hidden element an extension measures uses the face the engine draws that
/// family with. A family this Mac lacks is not served: the page falls back
/// to its standard font, as today's DOM did (Chromium's, Times), and an
/// extension measuring in it measures what it always measured (a
/// typewriter caret placed from such a measurement lands where it always
/// landed). Off main only: it waits on the registry.
pub fn page_faces(
    whose: &FontsFor,
    wanted: &[(String, u16, bool)],
) -> Vec<pm_compat_host::PageFace> {
    use pm_compat_host::SharedBytes;
    use pm_text::font::{FontDesc, FontResolver};
    use std::collections::HashMap;
    use std::sync::Weak;

    // Collection faces (.ttc) that must be extracted into a single-face sfnt
    // share one `Arc<[u8]>` per `(FontBytes::id, face_index)`. Single-face
    // fonts (`index == 0`) borrow `face.data.shared()` zero-copy from the
    // read-only system font mmap (0 bytes of dirty heap RAM).
    static CACHE: OnceLock<Mutex<HashMap<(u64, u32), Weak<[u8]>>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));

    let Some(fonts) = FONTS.get() else {
        return vec![];
    };
    let mut resolver = BrokerResolver::new(fonts.broker.with(whose), fonts.health.clone());
    let mut batch: HashMap<(u64, u32), SharedBytes> = HashMap::new();
    let faces = wanted
        .iter()
        .filter_map(|(family, weight, italic)| {
            let desc = FontDesc {
                weight: f32::from(*weight),
                italic: *italic,
                size: 16.,
            };
            let id = resolver.family(family, &desc)?;
            let face = resolver.face(id);
            let cache_key = (face.data.id(), face.index);
            let bytes = if let Some(shared) = batch.get(&cache_key) {
                shared.clone()
            } else if face.index == 0 && !face.data.as_slice().starts_with(b"ttcf") {
                // Single-face sfnt: zero-copy share of the read-only mmap!
                let shared = SharedBytes::from_shared(face.data.shared());
                batch.insert(cache_key, shared.clone());
                shared
            } else if let Some(shared) = cache
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&cache_key)
                .and_then(Weak::upgrade)
            {
                let sb = SharedBytes::from(shared);
                batch.insert(cache_key, sb.clone());
                sb
            } else {
                let raw = pm_text::subset::whole_face(face.data.as_slice(), face.index).ok()?;
                let shared: Arc<[u8]> = raw.into();
                let sb = SharedBytes::from(shared.clone());
                batch.insert(cache_key, sb.clone());
                let mut guard = cache.lock().unwrap_or_else(|e| e.into_inner());
                guard.retain(|_, weak| weak.strong_count() > 0);
                guard.insert(cache_key, Arc::downgrade(&shared));
                sb
            };
            Some(pm_compat_host::PageFace {
                family: family.clone(),
                weight: *weight,
                italic: *italic,
                bytes,
            })
        })
        .collect();
    faces
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(target_os = "linux")]
    #[test]
    fn each_substitution_names_the_font_that_draws_it() {
        let missing = |family: &str, drawn: &str| FontNotice {
            family: family.into(), style: "400".into(), problem: Problem::Missing,
            layers: vec!["Title".into()], drawn: drawn.into(),
        };
        let news = [missing("SF Pro Display", "Inter"), missing("Apple Color Emoji", "Noto Color Emoji")];
        assert_eq!(missing_fonts_line(&[]), None);
        assert_eq!(missing_fonts_line(&news).unwrap(),
            "“Title” uses SF Pro Display, which isn’t on this computer. It’s drawn in Inter. “Title” uses Apple Color Emoji, which isn’t on this computer. It’s drawn in Noto Color Emoji.");
    }

    #[cfg(not(target_os = "linux"))]
    #[test]
    fn a_missing_font_is_said_with_what_is_drawn() {
        let notice = |family: &str, drawn: &str| FontNotice {
            family: family.into(),
            style: "400".into(),
            problem: Problem::Missing,
            layers: vec!["Title".into()],
            drawn: drawn.into(),
        };
        let said = |news: &[FontNotice]| missing_fonts_line(news).unwrap();
        let (one, two) = (notice("Studio", "Helvetica"), notice("Harbour", "Helvetica"));
        let own = notice("Georgia", "Georgia");
        assert_eq!(missing_fonts_line(&[]), None);
        assert_eq!(
            said(std::slice::from_ref(&one)),
            "“Title” uses Studio, which isn’t on this Mac. It’s drawn in Helvetica."
        );
        assert_eq!(
            said(&[one, two, own]),
            "Studio and Harbour aren’t on this Mac. Their text is drawn in Helvetica. The project’s copy of Georgia can’t be read. This Mac’s is used."
        );
        let other = |family: &str| FontNotice { problem: Problem::Different, ..notice(family, family) };
        assert_eq!(
            said(&[other("New York")]),
            "This Mac has a different version of New York. Text in it may look different."
        );
        assert_eq!(
            said(&[other("New York"), other("Menlo")]),
            "This Mac has different versions of New York and Menlo. Text in them may look different."
        );
    }
}

/// The editor's own faces for pictures made away from a window.
#[cfg(target_os = "linux")]
pub(crate) fn interface_text_system() -> Arc<gpui_parley::ParleyTextSystem> {
    use gpui::PlatformTextSystem;
    static TEXT: std::sync::OnceLock<Arc<gpui_parley::ParleyTextSystem>> =
        std::sync::OnceLock::new();
    TEXT.get_or_init(|| {
        let text = gpui_parley::ParleyTextSystem::new(gpui_parley::SystemFonts::Load)
            .with_automatic_optical_sizing();
        let _ = text.add_fonts(
            pm_text::registry::interface_fonts()
                .map(Into::into)
                .collect(),
        );
        Arc::new(text)
    })
    .clone()
}
