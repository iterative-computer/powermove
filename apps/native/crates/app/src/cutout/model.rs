//! What finds the subject off the Mac: a model that is downloaded, kept and
//! removed as the speech models are, and runs on the runtime they use.
use crate::{captions_generate::Download, session::Controller, transcription};
use gpui::Context;
use pm_engine_service::memory::{Pressure, simulate_pressure};
use pm_export::cutout::{Found, Look, set_finder};
use pm_transcribe::{store, subject::Subject};
use std::{any::Any, path::Path};

/// Why nothing can be cut out yet.
const MISSING: &str = "Cut Out Subject needs a model first. Download Subject Finder in Settings › Transcription.";

/// Once in a process.
pub(crate) fn install() {
    set_finder(|| open(&transcription::store().and_then(|store| store.subject_file()).ok_or(MISSING)?));
}

fn open(file: &Path) -> Result<Look, String> {
    let runtime = transcription::runtime().map_err(|_| "Its runtime is missing. Reinstall Powermove.")?;
    let mut subject = Subject::new(runtime, file, Box::new(make_room));
    Ok(Box::new(move |picture, step| {
        Ok(subject.look(picture, step)?.map(|found| Found { mask: found.mask, slow: found.slow }))
    }))
}

/// The viewers' caches and the speech models give their memory back, as they
/// do when the system runs short or they rest; the caches stay small until
/// this is dropped.
fn make_room() -> Box<dyn Any> {
    struct Short;
    impl Drop for Short {
        fn drop(&mut self) {
            simulate_pressure(Pressure::Normal);
        }
    }
    transcription::retire_models();
    simulate_pressure(Pressure::Critical);
    Box::new(Short)
}

impl Controller {
    /// Offers the model, and cuts `ids` out once it is there, if they are
    /// still selected in the composition `of`.
    pub(super) fn subject_model_sheet(&mut self, ids: Vec<String>, of: Option<String>, cx: &mut Context<Self>) {
        let model = store::subject();
        self.download_sheet(
            Download {
                title: "Download Subject Finder",
                reason: "Cut Out Subject needs a model that finds what stands out in a picture.",
                label: "Model",
                about: "Runs on this computer. Your pictures are never uploaded.".into(),
                offered: vec![(model.id.clone(), format!("{} — {}", model.name, store::format_bytes(model.size())))],
            },
            move |v, cx| {
                let same = v.published.as_ref().is_some_and(|p| {
                    p.selection.layers() == ids.as_slice() && p.snapshot.open_comp() == of
                });
                if same {
                    v.cut_out_subject(cx);
                } else {
                    v.note("Subject Finder is ready. Select a clip to cut its subject out.".into(), cx);
                }
            },
            cx,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pm_export::cutout::{Subject, Watch, cut_out, cut_out_still};
    use std::{cell::Cell, path::PathBuf, time::Instant};

    /// Cut out a real video or picture as the app does: `PM_CUTOUT_IN=clip.mp4
    /// PM_CUTOUT_OUT=new.webm` (or `.png`) with the model `PM_SUBJECT_MODEL` and the
    /// runtime `PM_TRANSCRIBE_RUNTIME`, and seconds in `PM_CUTOUT_RANGE=2,4`.
    /// `PM_CUTOUT_STOP=0.5` cancels it halfway.
    #[test]
    #[ignore = "needs a video and the model"]
    fn cuts_out() {
        let path = |name| PathBuf::from(std::env::var_os(name).unwrap_or_else(|| panic!("set {name}")));
        let numbers = |name| -> Vec<f64> {
            std::env::var(name).map_or(vec![], |v| v.split(',').map(|n| n.parse().unwrap()).collect())
        };
        let model = path("PM_SUBJECT_MODEL");
        set_finder(move || open(&model));
        let (from, to) = (path("PM_CUTOUT_IN"), path("PM_CUTOUT_OUT"));
        let range = numbers("PM_CUTOUT_RANGE").first_chunk().map_or((0., f64::INFINITY), |&[a, b]| (a, b));
        let halt = numbers("PM_CUTOUT_STOP").first().copied().unwrap_or(f64::INFINITY);
        let (since, done, halted) = (Instant::now(), Cell::new(0.), Cell::new(None));
        let watch = Watch {
            progress: &|p| done.set(p),
            stop: &|| {
                if done.get() >= halt && halted.get().is_none() {
                    halted.set(Some(Instant::now()));
                }
                halted.get().is_some()
            },
            slow: &|left| {
                println!("the processor: {} ({left:?}) after {:?}", crate::cutout::about(left), since.elapsed());
                true
            },
        };
        let interp = Default::default();
        let made = if to.extension().is_some_and(|e| e == "png") {
            cut_out_still(&from, &to, Subject::Auto, &interp, &watch)
        } else {
            cut_out(&from, &to, range, Subject::Auto, &interp, &watch)
        };
        println!("{made:?} in {:?}", since.elapsed());
        if let Some(at) = halted.get() {
            println!("stopped within {:?}", at.elapsed());
            assert!(matches!(made, Err(pm_export::Error::Cancelled)) && !to.exists());
        } else {
            made.unwrap();
        }
    }
}
