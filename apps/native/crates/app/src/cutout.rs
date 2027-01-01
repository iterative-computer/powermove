//! Cut Out Subject: the people in the selected video and image clips, or what
//! stands out in them, each on a layer of its own right above its clip, with
//! everything else transparent. The clip stays as it is, so what goes between
//! the two is behind the subject. Found on this Mac (`pm_export::mac::cutout`)
//! off main, as a Background Tasks row with Cancel; the agent's
//! `pm.media.cutout` cuts with the same engine.
use crate::{
    captions_generate::{Target, clip_timing, open_comp, originals},
    session::Controller,
};
use gpui::Context;
use pm_builtins::media_import::{CutoutOf, ImportRequest};
use pm_export::mac::cutout::{Subject, cut_out, cut_out_still, reason};
use pm_kernel::Published;
use serde_json::Value;
use std::{
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

/// Media seconds cut out on either side of what the clip shows, as the agent's.
const MARGIN: f64 = 0.1;
/// How long a still's turn counts for beside a video's seconds.
const STILL: f64 = 1.;
const SWITCHED: &str = "The project changed before the cutout was ready.";

/// The cutout being made; dropped with its window, it stops.
pub struct Running(Arc<AtomicBool>);
impl Running {
    pub fn cancel(&self) {
        self.0.store(true, Ordering::Release);
    }
}
impl Drop for Running {
    fn drop(&mut self) {
        self.cancel();
    }
}

/// One clip to cut out.
#[derive(Clone, Debug, PartialEq)]
struct Clip {
    layer: String,
    name: String,
    asset: String,
    /// The asset's record.
    record: Value,
    /// Which seconds of the media it shows; a still has none.
    shown: Option<(f64, f64)>,
}

/// The unlocked video and image clips among `ids`, in the order they stack.
fn clips(published: &Published, ids: &[String]) -> Result<Vec<Clip>, String> {
    let Some((_, comp)) = open_comp(published) else {
        return Ok(vec![]);
    };
    let locked: std::collections::HashSet<String> = published
        .snapshot
        .layers(None)
        .iter()
        .filter(|l| l.effectively_locked)
        .map(|l| l.id.clone())
        .collect();
    let mut out = vec![];
    for layer in comp["layers"].as_array().into_iter().flatten() {
        let (Some(id), Some(asset)) = (layer["id"].as_str(), layer["d"]["asset"].as_str()) else {
            continue;
        };
        if asset.is_empty() || !ids.iter().any(|i| i == id) || locked.contains(id) {
            continue;
        }
        let video = match layer["type"].as_str() {
            Some("video") => true,
            Some("image") => false,
            _ => continue,
        };
        let record = published
            .snapshot
            .root()
            .and_then(|r| r.get("assets")?.get(asset))
            .and_then(|a| serde_json::from_str(&pm_model::json::to_canonical_string(&a.to_value())).ok())
            .unwrap_or(Value::Null);
        let name = layer["name"].as_str().unwrap_or("Clip").to_owned();
        if record["imageSequence"].is_object() {
            return Err(format!("“{name}” is an image sequence, which can’t be cut out yet."));
        }
        let shown = if !video {
            None
        } else if !record["interpret"]["frameRate"].is_null() {
            // Played at another rate than the file's, its times are not the file's.
            Some((0., f64::INFINITY))
        } else {
            let target: Vec<Target> = crate::captions_generate::targets(&comp, &[id.to_owned()]);
            let target = target.first().ok_or("That clip has no media.")?;
            let [from, to] = clip_timing(published, target).map_err(|e| e.to_string())?.visible_source_range();
            Some((from, to))
        };
        out.push(Clip { layer: id.into(), name, asset: asset.into(), record, shown });
    }
    Ok(out)
}

/// Whether `now` shows nothing but what was cut out of `cut`.
fn covered(cut: &Clip, now: &Clip) -> bool {
    cut.asset == now.asset
        && match (cut.shown, now.shown) {
            (Some(cut), Some(now)) => now.0 >= cut.0 - MARGIN && now.1 <= cut.1 + MARGIN,
            (None, None) => true,
            _ => false,
        }
}

fn seconds(clip: &Clip) -> f64 {
    let Some((from, to)) = clip.shown else {
        return STILL;
    };
    let whole = clip.record["dur"].as_f64().unwrap_or(f64::INFINITY);
    let span = to.min(whole) - from;
    if span.is_finite() { span.max(0.1) } else { STILL }
}

enum Failure {
    Cancelled,
    Said(String),
}

/// Cuts every clip out into `folder`, `progress` hearing the share done.
fn cut(
    clips: &[Clip],
    files: &std::collections::BTreeMap<String, PathBuf>,
    folder: &Path,
    progress: &dyn Fn(f64),
    stop: &dyn Fn() -> bool,
) -> Result<Vec<PathBuf>, Failure> {
    let total: f64 = clips.iter().map(seconds).sum();
    let mut done = 0.;
    let mut made = vec![];
    for (n, clip) in clips.iter().enumerate() {
        let failed = |why: String| Failure::Said(format!("Couldn’t cut out “{}”. {why}", clip.name));
        let source = files.get(&clip.asset).ok_or_else(|| {
            failed("Its media is offline. Relink it first.".into())
        })?;
        let file = clip.record["name"].as_str().unwrap_or(&clip.name);
        let stem = Path::new(file).file_stem().map_or(file.into(), |s| s.to_string_lossy());
        // Two clips of one file have cutouts of one name.
        let folder = folder.join(n.to_string());
        std::fs::create_dir(&folder).map_err(|e| failed(e.to_string()))?;
        let out = |kind: &str| folder.join(format!("{} cutout.{kind}", stem.replace(['/', ':'], "-")));
        let share = seconds(clip);
        let result = match clip.shown {
            Some((from, to)) => {
                let range = ((from - MARGIN).max(0.), to + MARGIN);
                let progress = |p: f64| progress((done + share * p) / total);
                cut_out(source, &out("mov"), range, Subject::Auto, &progress, stop)
            }
            None => cut_out_still(source, &out("png"), Subject::Auto, rendition(&clip.record), stop),
        };
        made.push(result.map_err(|e| match e {
            pm_export::Error::Cancelled => Failure::Cancelled,
            e => failed(reason(&e)),
        })?.path);
        done += share;
        progress(done / total);
    }
    Ok(made)
}

/// The picture of a still with a gain map that the project shows.
pub(crate) fn rendition(record: &Value) -> pm_media::image::Rendition {
    serde_json::from_value(record["interpret"]["gainMap"].clone()).unwrap_or_default()
}

fn status(name: &str, done: f64) -> pm_shell::TaskStatus {
    pm_shell::TaskStatus {
        title: "Cutting Out Subject".into(),
        detail: name.into(),
        progress: Some(done as f32),
        finished: false,
        cancel: Some(("Cancel Cut Out".into(), "cancelCutout".into())),
    }
}

impl Controller {
    /// Cut Out Subject on the selected clips.
    pub fn cut_out_subject(&mut self, cx: &mut Context<Self>) {
        let Some(published) = self.published.clone() else {
            return;
        };
        if self.cutting.is_some() {
            return self.note("A subject is already being cut out.".into(), cx);
        }
        let ids = published.selection.layers().to_vec();
        let clips = match clips(&published, &ids) {
            Ok(clips) if clips.is_empty() => {
                return self.note("Select an unlocked video or image clip to cut its subject out.".into(), cx);
            }
            Ok(clips) => clips,
            Err(why) => return self.note(why, cx),
        };
        let folder = match tempfile::Builder::new().prefix("powermove-cutout-").tempdir() {
            Ok(folder) => folder,
            Err(e) => return self.note(format!("Couldn’t cut out the subject. {e}"), cx),
        };
        let title = match clips.as_slice() {
            [one] => one.name.clone(),
            _ => format!("{} clips", clips.len()),
        };
        let total = clips.iter().map(seconds).sum::<f64>().ceil().max(1.) as u64;
        let task = match crate::export_coordinator::AgentExport::begin(
            pm_promedia::tasks::TaskSpec {
                title: title.clone(),
                kind: pm_promedia::tasks::TaskKind::Cutout,
                unit: pm_promedia::tasks::ProgressUnit::Seconds,
                priority: 0,
                total,
            },
            &published.project,
        ) {
            Ok(task) => Arc::new(task),
            Err(e) => return self.note(e, cx),
        };
        let cancel = task.cancel.clone();
        self.cutting = Some(Running(cancel.clone()));
        // The share done, in thousandths.
        let share = Arc::new(std::sync::atomic::AtomicU32::new(0));
        self.show_cutout(title, share.clone(), cancel.clone(), cx);
        let (profile, doc) = (self.profile.clone(), published.snapshot.doc_id);
        let (row, at) = (task.clone(), folder.path().to_owned());
        let asked = clips.clone();
        let job = cx.background_executor().spawn(async move {
            let files = originals(&published, &profile);
            let progress = |p: f64| {
                share.store((p * 1000.) as u32, Ordering::Release);
                row.progress((p * total as f64) as u64, total);
            };
            cut(&asked, &files, &at, &progress, &|| cancel.load(Ordering::Acquire))
        });
        cx.spawn(async move |this, cx| {
            let result = job.await;
            let task = Arc::try_unwrap(task).ok();
            let _ = this.update(cx, |v, cx| {
                v.cutting = None;
                v.host.borrow_mut().set_task(None);
                let result = result.and_then(|files| v.still_covered(doc, &clips).map(|()| files));
                if let Some(task) = task {
                    task.finish(match &result {
                        Ok(_) => Ok(()),
                        Err(Failure::Cancelled) => Err("cancelled".into()),
                        Err(Failure::Said(why)) => Err(why.clone()),
                    });
                }
                match result {
                    Ok(paths) => {
                        let note = match clips.as_slice() {
                            [one] => format!("Cut out the subject of “{}”", one.name),
                            _ => format!("Cut out the subjects of {} clips", clips.len()),
                        };
                        v.import(
                            ImportRequest {
                                paths,
                                // Beside the media it was cut out of.
                                folder: clips[0].record["folder"].as_str().map(str::to_owned),
                                staged: Some(folder),
                                note: Some(note),
                                cutouts: clips
                                    .into_iter()
                                    .map(|c| CutoutOf { layer: c.layer, source: c.record })
                                    .collect(),
                                ..Default::default()
                            },
                            cx,
                        );
                    }
                    Err(Failure::Cancelled) => v.note("Cut Out Subject was cancelled.".into(), cx),
                    Err(Failure::Said(why)) => {
                        v.errors.borrow_mut().push("Cut Out Subject", &why);
                        v.message = why;
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    /// The clips may have been edited while their subjects were found: each
    /// has to still show only what was cut out.
    fn still_covered(&self, doc: u64, cut: &[Clip]) -> Result<(), Failure> {
        let said = |why: &str| Failure::Said(why.to_owned());
        let published = self.published.as_ref().filter(|p| p.snapshot.doc_id == doc).ok_or(said(SWITCHED))?;
        let ids: Vec<String> = cut.iter().map(|c| c.layer.clone()).collect();
        let now = clips(published, &ids).map_err(Failure::Said)?;
        for clip in cut {
            if !now.iter().any(|n| n.layer == clip.layer && covered(clip, n)) {
                return Err(Failure::Said(format!(
                    "“{}” was changed while its subject was being cut out. Cut it out again.",
                    clip.name
                )));
            }
        }
        Ok(())
    }

    /// The toolbar's pill while a cutout runs; an import's own comes first.
    fn show_cutout(
        &mut self,
        name: String,
        share: Arc<std::sync::atomic::AtomicU32>,
        cancel: Arc<AtomicBool>,
        cx: &mut Context<Self>,
    ) {
        cx.spawn(async move |this, cx| {
            while this
                .update(cx, |v, _| {
                    let running = v.cutting.as_ref().is_some_and(|r| Arc::ptr_eq(&r.0, &cancel));
                    if running && v.importing.is_none() {
                        let done = f64::from(share.load(Ordering::Acquire)) / 1000.;
                        v.host.borrow_mut().set_task(Some(status(&name, done)));
                    }
                    running
                })
                .unwrap_or(false)
            {
                cx.background_executor().timer(Duration::from_millis(200)).await;
            }
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn clip(asset: &str, shown: Option<(f64, f64)>) -> Clip {
        Clip { layer: "a".into(), name: "Talk".into(), asset: asset.into(), record: json!({"dur": 20}), shown }
    }

    #[test]
    fn a_clip_trimmed_shorter_keeps_its_cutout_and_one_trimmed_longer_does_not() {
        let cut = clip("talk", Some((4., 8.)));
        assert!(covered(&cut, &clip("talk", Some((5., 7.)))));
        assert!(covered(&cut, &clip("talk", Some((4., 8.05)))));
        assert!(!covered(&cut, &clip("talk", Some((3., 8.)))));
        assert!(!covered(&cut, &clip("talk", Some((4., 9.)))));
        assert!(!covered(&cut, &clip("other", Some((4., 8.)))));
        assert!(covered(&clip("photo", None), &clip("photo", None)));
    }

    #[test]
    fn the_unlocked_pictures_among_the_selected_are_cut_out() {
        let layer = |id: &str, kind: &str, asset: &str, more: Value| {
            let mut d = json!({"asset":asset,"trim":1.5,"speed":2});
            d.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
            json!({"id":id,"name":id,"type":kind,"from":1,"dur":4,"p":{},"d":d})
        };
        let mut locked = layer("locked", "video", "talk", json!({}));
        locked["lock"] = json!(true);
        let mut project = crate::parity_tests::project(vec![
            layer("photo", "image", "photo", json!({})),
            layer("talk", "video", "talk", json!({})),
            locked,
            layer("slow", "video", "slow", json!({})),
            layer("sound", "audio", "talk", json!({})),
            layer("frames", "video", "frames", json!({})),
        ]);
        project["assets"] = json!({
            "photo":{"id":"photo","name":"photo.heic","kind":"image"},
            "talk":{"id":"talk","name":"talk.mov","kind":"video","dur":20},
            "slow":{"id":"slow","name":"slow.mov","kind":"video","dur":20,"interpret":{"frameRate":24}},
            "frames":{"id":"frames","name":"frames","kind":"video","imageSequence":{"fps":24}},
        });
        let desk = crate::parity_tests::Desk::new(project);
        let ids = |ids: &[&str]| ids.iter().map(|i| (*i).to_owned()).collect::<Vec<_>>();
        let found = clips(&desk.published(), &ids(&["talk", "photo", "locked", "slow", "sound"])).unwrap();
        let shown: Vec<_> = found.iter().map(|c| (c.layer.as_str(), c.shown)).collect();
        // Double speed from 1.5 s in; an interpreted rate takes the whole file.
        assert_eq!(
            shown,
            [("photo", None), ("talk", Some((1.5, 9.5))), ("slow", Some((0., f64::INFINITY)))]
        );
        assert_eq!(clips(&desk.published(), &ids(&["locked", "sound"])), Ok(vec![]));
        assert!(clips(&desk.published(), &ids(&["frames"])).unwrap_err().contains("image sequence"));
    }

    #[test]
    fn a_whole_file_counts_for_its_length() {
        assert_eq!(seconds(&clip("talk", Some((4., 8.)))), 4.);
        assert_eq!(seconds(&clip("talk", Some((0., f64::INFINITY)))), 20.);
        assert_eq!(seconds(&clip("photo", None)), STILL);
    }
}
