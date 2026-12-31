//! A new project made from media: files dropped on Home, or a media file
//! picked with Open File…. The project is named after the first file, takes
//! its size, frame rate and length from the files, and imports them once its
//! window shows it.
use crate::{
    library_surface::form::{Format, NewProject, ProjectOutput, DEFAULT_MASTERING_PEAK},
    session::Controller,
};
use gpui::Context;
use pm_builtins::media_import;
use std::{
    cell::RefCell,
    collections::HashMap,
    path::{Path, PathBuf},
};

/// The files a new project is made from. `received` keeps files another app
/// handed over in the drop until the import has them.
pub(crate) struct Media {
    pub paths: Vec<PathBuf>,
    pub received: Option<crate::gpui_system::ReceivedDrop>,
}

thread_local! {
    /// Files waiting for the project made for them to show in a window, by
    /// project. The window that asked may not be the one that shows it (a tab
    /// of its own when this one has a project), so they wait here.
    static WAITING: RefCell<HashMap<String, Media>> = RefCell::default();
}
pub(crate) fn wait_for(project: &str, media: Media) {
    WAITING.with_borrow_mut(|w| w.insert(project.to_owned(), media));
}
pub(crate) fn waiting(project: &str) -> bool {
    WAITING.with_borrow(|w| w.contains_key(project))
}
pub(crate) fn take(project: &str) -> Option<Media> {
    WAITING.with_borrow_mut(|w| w.remove(project))
}
/// The one project with files waiting.
#[cfg(test)]
pub(crate) fn only_waiting() -> Option<String> {
    WAITING.with_borrow(|w| (w.len() == 1).then(|| w.keys().next().cloned()).flatten())
}

/// A Powermove project file, by its extension.
pub(crate) fn is_project(path: &Path) -> bool {
    path.extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("pmv") || e.eq_ignore_ascii_case("json"))
}
/// A file a project can hold: media, a 3D model or captions.
pub(crate) fn is_media(path: &Path) -> bool {
    media_import::classify(path).is_some() || crate::captions_panel::is_caption_file(path)
}

/// What the files say the project should be.
#[derive(Clone, Debug, PartialEq)]
struct Reading {
    kind: &'static str,
    size: Option<(u32, u32)>,
    fps: Option<f64>,
    duration: Option<f64>,
}
fn read(path: &Path) -> Option<Reading> {
    let (kind, _) = media_import::classify(path)?;
    if kind == "model" {
        return None;
    }
    let record = media_import::probe(path, pm_media::clip::ClipTiming::Presentation).ok()?;
    let side = |key: &str| record[key].as_f64().filter(|n| *n >= 1.).map(|n| n as u32);
    let fps = (kind == "video")
        .then(|| pm_media::probe::probe(path).ok()?.probe.video)
        .flatten()
        .and_then(|v| {
            let rate = v.nominal_rate.as_ref()?.rate.to_f64();
            Some(if v.variable_rate { nearest_rate(rate) } else { rate })
        });
    Some(Reading {
        kind,
        size: side("w").zip(side("h")),
        fps,
        duration: record["dur"].as_f64().filter(|d| *d > 0.),
    })
}
/// The usual rate nearest a variable one (a screen recording averages 58.7).
fn nearest_rate(rate: f64) -> f64 {
    [24., 25., 30., 50., 60.]
        .into_iter()
        .min_by(|a, b| (a - rate).abs().total_cmp(&(b - rate).abs()))
        .unwrap_or(30.)
}

/// The longest side a still gives a project: a 48-megapixel photo is placed
/// fitted in a frame that still plays.
const STILL_SIDE: u32 = 3840;
/// A composition's side, in pixels.
const SIDE: std::ops::RangeInclusive<u32> = 16..=8192;

fn fitted((w, h): (u32, u32), longest: u32) -> (u32, u32) {
    let scale = f64::from(longest) / f64::from(w.max(h));
    if scale >= 1. {
        return (w, h);
    }
    // Even sides: every export codec takes them.
    let side = |n: u32| ((f64::from(n) * scale / 2.).round() as u32 * 2).max(2);
    (side(w), side(h))
}

/// The format for `placed` (the files that land on the timeline) and
/// `foldered` (those only in the Project panel): the first video's size and
/// rate, else the first still's size; as long as the longest file, or all of
/// them in a row when the timeline lays them `end_to_end`.
fn format(
    placed: &[Reading],
    foldered: &[Reading],
    end_to_end: bool,
    default: Format,
) -> Format {
    let mut format = default;
    let first = |kind: &str| {
        placed
            .iter()
            .chain(foldered)
            .find(|r| r.kind == kind && r.size.is_some())
    };
    let video = first("video");
    let size = match video {
        Some(v) => v.size.map(|s| fitted(s, *SIDE.end())),
        None => first("image").and_then(|r| r.size).map(|s| fitted(s, STILL_SIDE)),
    };
    if let Some((w, h)) = size.filter(|(w, h)| SIDE.contains(w) && SIDE.contains(h)) {
        (format.width, format.height) = (w, h);
    }
    if let Some(fps) = video.and_then(|v| v.fps).filter(|f| (1.0..=240.).contains(f)) {
        format.fps = fps;
    }
    let lengths = placed.iter().filter_map(|r| r.duration);
    let length = if end_to_end {
        lengths.sum::<f64>()
    } else {
        lengths.fold(0., f64::max)
    };
    if length > 0. {
        format.duration = length.clamp(0.1, 3600.);
    }
    format
}

/// How many files are read for the project's format. A folder of a thousand
/// clips is imported whole; its first files say enough.
const READ: usize = 24;

/// The project for `paths`, on a worker: `None` when nothing in them can go
/// in a project.
fn plan(paths: &[PathBuf], end_to_end: bool, default: Format) -> Option<NewProject> {
    let (folders, files): (Vec<_>, Vec<_>) = paths.iter().cloned().partition(|p| p.is_dir());
    let files: Vec<_> = files.into_iter().filter(|p| is_media(p)).collect();
    let inside: Vec<_> = media_import::expand(folders.clone());
    if files.is_empty() && inside.is_empty() {
        return None;
    }
    // Named for the first thing dropped that it holds.
    let named = files.first().or(folders.first())?;
    let stem = if files.is_empty() { named.file_name() } else { named.file_stem() };
    let name = stem.map(|n| n.to_string_lossy().trim().to_owned()).unwrap_or_default();
    let read = |paths: &[PathBuf]| -> Vec<_> {
        paths.iter().take(READ).filter_map(|p| read(p)).collect()
    };
    let placed = read(&files);
    let foldered = if placed.iter().any(|r| r.size.is_some()) { vec![] } else { read(&inside) };
    Some(NewProject {
        name: if name.is_empty() { "Untitled".into() } else { name },
        format: format(&placed, &foldered, end_to_end, default),
        output: ProjectOutput::Sdr,
        mastering_peak: DEFAULT_MASTERING_PEAK,
    })
}

/// "quanta.mp3", or "quanta.mp3 and 2 more".
pub(crate) fn files_label(paths: &[PathBuf]) -> String {
    let first = paths
        .first()
        .and_then(|p| p.file_name())
        .map_or_else(|| "these files".into(), |n| n.to_string_lossy().into_owned());
    match paths.len() {
        0 | 1 => first,
        n => format!("{first} and {} more", n - 1),
    }
}

/// Why dropped files started no project.
fn refusal(paths: &[PathBuf]) -> (String, &'static str) {
    let subject = match paths {
        [only] => format!("“{}” can’t be used in a project.", files_label(std::slice::from_ref(only))),
        _ => "These files can’t be used in a project.".into(),
    };
    (
        subject,
        "Powermove opens its own projects, and makes new ones from video, audio, image, 3D model and caption files.",
    )
}

impl Controller {
    /// Files dropped on Home: a project opens, media starts a new one.
    pub(crate) fn drop_on_home(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        match paths.iter().find(|p| is_project(p)) {
            Some(project) => self.open_file(project.clone(), cx),
            None => self.new_project_from(paths, cx),
        }
    }
    /// A new project holding `paths`, opened the way New Project opens one.
    pub(crate) fn new_project_from(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        if paths.is_empty() {
            return;
        }
        let Some(library) = self.library(cx) else {
            return;
        };
        let label = files_label(&paths);
        let reading = format!("Making a project from {label}…");
        self.message = reading.clone();
        library.update(cx, |v, cx| v.say(Some(reading), cx));
        cx.notify();
        let received = crate::gpui_system::ReceivedDrop::for_paths(&paths);
        let end_to_end = self.lays_imports_end_to_end(cx);
        let worker = cx.background_executor().clone();
        cx.spawn(async move |this, cx| {
            let files = paths.clone();
            let planned = worker
                .spawn(async move {
                    // Files in a folder macOS guards: its question is
                    // answered before anything is read (`access`).
                    for file in &files {
                        let access = crate::access::wait_for_read(
                            file,
                            crate::access::ANSWER,
                            crate::access::read_start,
                        );
                        if access == crate::access::Access::Refused {
                            return Err((
                                crate::access::refused_title(&files_label(std::slice::from_ref(file))),
                                crate::access::REFUSED_DETAIL,
                            ));
                        }
                    }
                    plan(&files, end_to_end, crate::project_library::default_format())
                        .ok_or_else(|| refusal(&files))
                })
                .await;
            let _ = this.update(cx, |v, cx| {
                v.message.clear();
                match planned {
                    Ok(project) => library.update(cx, |library, cx| {
                        library.create_from(project, Media { paths, received }, cx);
                    }),
                    Err((title, detail)) => {
                        library.update(cx, |library, cx| library.say(None, cx));
                        v.errors.borrow_mut().push("Open", &title);
                        let ok = crate::alert::Button::new("OK", ()).default().cancel();
                        let alert = crate::alert::Alert::new(title, detail, vec![ok]).notice();
                        let window = v.host.borrow().window.clone();
                        drop(alert.background_sheet(&window, cx));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }
    /// The project made for dropped files shows here: they import into it as
    /// a drop on its window would, from its start.
    pub(crate) fn import_new_project_media(&mut self, cx: &mut Context<Self>) {
        let Some(media) = self.session.as_ref().and_then(|s| take(&s.project)) else {
            return;
        };
        self.import_dropped(media.paths, cx);
        drop(media.received);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn default() -> Format {
        crate::project_library::default_format()
    }
    fn reading(kind: &'static str, size: (u32, u32), fps: f64, duration: f64) -> Reading {
        Reading {
            kind,
            size: (size.0 > 0).then_some(size),
            fps: (fps > 0.).then_some(fps),
            duration: (duration > 0.).then_some(duration),
        }
    }

    #[test]
    fn audio_keeps_the_default_frame_and_sets_the_length() {
        let made = format(&[reading("audio", (0, 0), 0., 143.5)], &[], false, default());
        assert_eq!(made, Format { duration: 143.5, ..default() });
    }

    #[test]
    fn the_first_video_sets_size_and_rate_over_a_still_before_it() {
        let files = [
            reading("image", (4000, 3000), 0., 0.),
            reading("video", (1080, 1920), 24000. / 1001., 8.),
            reading("video", (3840, 2160), 60., 12.),
        ];
        let made = format(&files, &[], false, default());
        assert_eq!((made.width, made.height), (1080, 1920));
        assert_eq!((made.fps, made.duration), (24000. / 1001., 12.));
        // The Tracks timeline plays them one after another.
        assert_eq!(format(&files, &[], true, default()).duration, 20.);
    }

    #[test]
    fn a_large_photo_is_scaled_to_a_frame_that_plays_and_a_tiny_one_is_not_a_frame() {
        let made = format(&[reading("image", (8064, 6048), 0., 0.)], &[], false, default());
        assert_eq!((made.width, made.height, made.duration), (3840, 2880, 10.));
        let made = format(&[reading("image", (8, 8), 0., 0.)], &[], false, default());
        assert_eq!((made.width, made.height), (1920, 1080));
        // Too thin to be a frame once it fits.
        let made = format(&[reading("image", (20000, 40), 0., 0.)], &[], false, default());
        assert_eq!((made.width, made.height), (1920, 1080));
    }

    #[test]
    fn a_format_always_passes_what_creating_a_project_checks() {
        let odd = reading("video", (12000, 9000), 1000., 90_000.);
        let values = NewProject {
            name: "Odd".into(),
            format: format(&[odd], &[], false, default()),
            output: ProjectOutput::Sdr,
            mastering_peak: DEFAULT_MASTERING_PEAK,
        };
        assert!(crate::library_surface::kernel::project_value("P", &values).is_ok());
        assert_eq!((values.format.width, values.format.height), (8192, 6144));
    }

    #[test]
    fn variable_rates_become_the_usual_one_nearest() {
        assert_eq!(nearest_rate(58.7), 60.);
        assert_eq!(nearest_rate(29.2), 30.);
        assert_eq!(nearest_rate(120.), 60.);
    }

    #[test]
    fn projects_are_told_from_media_whatever_their_case() {
        assert!(is_project(Path::new("/a/Film.PMV")) && is_project(Path::new("/a/old.json")));
        assert!(!is_project(Path::new("/a/quanta.mp3")));
        for media in ["quanta.mp3", "Clip.MOV", "a.png", "talk.srt", "chair.glb"] {
            assert!(is_media(Path::new(media)), "{media}");
        }
        assert!(!is_media(Path::new("notes.txt")));
    }

    #[test]
    fn a_real_clip_names_and_shapes_its_project() {
        let clip = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../../engine/fixtures/h264-aac.mp4");
        let facts = media_import::probe(&clip, pm_media::clip::ClipTiming::Presentation).unwrap();
        let notes = PathBuf::from("/nowhere/notes.txt");
        let made = plan(&[notes.clone(), clip], false, default()).unwrap();
        assert_eq!(made.name, "h264-aac");
        assert_eq!(f64::from(made.format.width), facts["w"].as_f64().unwrap());
        assert_eq!(f64::from(made.format.height), facts["h"].as_f64().unwrap());
        assert!((made.format.duration - facts["dur"].as_f64().unwrap()).abs() < 1e-6);
        assert_eq!(plan(&[notes.clone()], false, default()), None);
        assert_eq!(refusal(&[notes]).0, "“notes.txt” can’t be used in a project.");
    }

    #[test]
    fn a_folder_names_the_project_and_one_without_media_makes_none() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("Shoot 4");
        std::fs::create_dir(&folder).unwrap();
        std::fs::write(folder.join("notes.txt"), "x").unwrap();
        assert_eq!(plan(&[folder.clone()], false, default()), None);
        // Unreadable media still makes the project: its import says why.
        std::fs::write(folder.join("broken.mp3"), "x").unwrap();
        let made = plan(&[folder], false, default()).unwrap();
        assert_eq!((made.name.as_str(), made.format), ("Shoot 4", default()));
    }

    #[test]
    fn files_wait_for_their_own_project_only() {
        let media = Media { paths: vec!["/a/quanta.mp3".into()], received: None };
        wait_for("P1", media);
        assert!(waiting("P1") && !waiting("P2"));
        assert!(take("P2").is_none());
        assert_eq!(take("P1").unwrap().paths.len(), 1);
        assert!(!waiting("P1"));
    }
}
