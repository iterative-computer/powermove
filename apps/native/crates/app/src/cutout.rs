//! Cut Out Subject: the people in the selected video and image clips, or what
//! stands out in them, each on a layer of its own right above its clip, with
//! everything else transparent. The clip stays as it is, so what goes between
//! the two is behind the subject. Found on this computer (`pm_export::cutout`)
//! off main, as a Background Tasks row with Cancel; the agent's
//! `pm.media.cutout` cuts with the same engine.
use crate::{
    captions_generate::{Target, clip_timing},
    session::Controller,
};
use gpui::Context;
use pm_builtins::media_import::{CutoutOf, ImportRequest};
use pm_export::cutout::{ABSENT, KIND, Reading, Subject, Watch, cut_out, cut_out_still, reason};
use pm_kernel::Published;
use serde_json::{Value, json};
use std::{
    cell::Cell,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

#[cfg(not(target_os = "macos"))]
pub(crate) mod model;

/// Media seconds cut out on either side of what the clip shows, as the agent's.
const MARGIN: f64 = 0.1;
/// How long a still's turn counts for beside a video's seconds.
const STILL: f64 = 1.;
/// A cutout that takes longer than this is asked about first.
pub(crate) const LONG: Duration = Duration::from_secs(600);

/// The cutout being made; dropped with its window, it stops.
pub struct Running(Arc<AtomicBool>);
impl Running {
    pub fn cancel(&self) {
        self.0.store(true, Ordering::Release);
    }
    /// Its work is over: letting go of it cancels nothing.
    fn finished(mut self) {
        self.0 = Arc::default();
    }
}
impl Drop for Running {
    fn drop(&mut self) {
        self.cancel();
    }
}

/// The cutout `cancel` stops is over, and no longer the one `running`; false
/// when another is by now.
fn over(running: &mut Option<Running>, cancel: &Arc<AtomicBool>) -> bool {
    running.take_if(|r| Arc::ptr_eq(&r.0, cancel)).map(Running::finished).is_some()
}

/// One clip to cut out.
#[derive(Clone, Debug)]
struct Clip {
    layer: String,
    name: String,
    asset: String,
    /// The asset's record.
    record: Value,
    /// How the layer times it: the same, and it shows the same.
    timing: Value,
    /// Which seconds of the media it shows; a still has none.
    shown: Option<(f64, f64)>,
    /// A clip whose speed varies: what it shows takes seconds to read, off
    /// main ([`Clip::read_timing`]).
    unread: Option<Target>,
}
impl Clip {
    /// Nothing changes when it can't be read.
    fn read_timing(&mut self, published: &Published) {
        if let Some(target) = self.unread.take() {
            match clip_timing(published, &target) {
                Ok(timing) => self.shown = Some(timing.visible_source_range().into()),
                Err(_) => self.unread = Some(target),
            }
        }
    }
}

/// The unlocked video and image clips among `ids` in the composition `of`
/// (`Snapshot::open_comp`, which another may have taken over since), in the
/// order they stack.
fn clips(published: &Published, of: Option<&str>, ids: &[String]) -> Vec<Clip> {
    let root = published.snapshot.root();
    let Some(comp) = root.and_then(|r| pm_kernel::model::comp_node(r, of)).and_then(|comp| {
        serde_json::from_str::<Value>(&pm_model::json::to_canonical_string(&comp.to_value())).ok()
    }) else {
        return vec![];
    };
    let locked: std::collections::HashSet<String> = published
        .snapshot
        .layers(of)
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
        let name = layer["name"].as_str().filter(|n| !n.trim().is_empty()).unwrap_or("Clip").to_owned();
        let d = &layer["d"];
        let timing = json!([layer["from"], layer["dur"], d["trim"], d["speed"], d["timeRemap"], d["sourceTime"]]);
        let unread = video
            .then(|| crate::captions_generate::targets(&comp, &[id.to_owned()]).into_iter().next())
            .flatten()
            .map(|target| Target { comp: of.map(str::to_owned), ..target });
        let constant = unread.as_ref().is_some_and(|t| t.linear.is_some());
        let mut clip = Clip { layer: id.into(), name, asset: asset.into(), record, timing, shown: None, unread };
        if constant {
            clip.read_timing(published);
        }
        out.push(clip);
    }
    out
}

/// The clips `cut` as they are now, each timed as one of `read` is already showing
/// what that one does.
fn now(published: &Published, comp: Option<&str>, cut: &[Clip], read: &[Clip]) -> Vec<Clip> {
    let ids: Vec<String> = cut.iter().map(|c| c.layer.clone()).collect();
    let mut now = clips(published, comp, &ids);
    for now in &mut now {
        if let Some(read) = read.iter().find(|r| same_timing(r, now)) {
            (now.shown, now.unread) = (read.shown, read.unread.clone());
        }
    }
    now
}

fn same_timing(a: &Clip, b: &Clip) -> bool {
    a.layer == b.layer && a.asset == b.asset && a.timing == b.timing
}

/// Those of `now` timed another way than when they were cut out, whose timing is
/// still to be read. One that couldn't be read isn't tried again.
fn retimed(cut: &[Clip], read: &[Clip], now: Vec<Clip>) -> Vec<Clip> {
    now.into_iter()
        .filter(|now| now.unread.is_some() && !cut.iter().chain(read).any(|known| same_timing(known, now)))
        .collect()
}

/// Whether `now` shows nothing but what was cut out of `cut`: the same file,
/// read the same way, and no more of it.
fn covered(cut: &Clip, now: &Clip) -> bool {
    let media = |clip: &Clip| ["fingerprint", "interpret"].map(|key| clip.record[key].clone());
    cut.asset == now.asset
        && media(cut) == media(now)
        && (cut.timing == now.timing || match (cut.shown, now.shown) {
            (Some(cut), Some(now)) => now.0 >= cut.0 - MARGIN && now.1 <= cut.1 + MARGIN,
            // A still shows the same whenever it is.
            (None, None) => cut.unread.is_none() && now.unread.is_none(),
            _ => false,
        })
}

fn seconds(clip: &Clip) -> f64 {
    if let Some(target) = &clip.unread {
        return target.dur.max(0.1);
    }
    let Some((from, to)) = clip.shown else {
        return STILL;
    };
    let whole = clip.record["dur"].as_f64().unwrap_or(f64::INFINITY);
    let span = to.min(whole) - from;
    if span.is_finite() { span.max(0.1) } else { STILL }
}

/// A time to wait, as one says it.
pub(crate) fn about(time: Duration) -> String {
    let count = |n: u64, unit: &str| if n == 1 { format!("1 {unit}") } else { format!("{n} {unit}s") };
    match (time.as_secs() + 30) / 60 {
        0 | 1 => "about a minute".into(),
        // To the nearest five from a quarter of an hour on: it is a guess.
        minutes @ ..15 => format!("about {minutes} minutes"),
        minutes => match ((minutes + 2) / 5 * 5 / 60, (minutes + 2) / 5 * 5 % 60) {
            (0, minutes) => format!("about {minutes} minutes"),
            (hours, 0) => format!("about {}", count(hours, "hour")),
            (hours, minutes) => format!("about {} {minutes} minutes", count(hours, "hour")),
        },
    }
}

/// What the person sees of a cutout as it runs.
#[derive(Default)]
struct Shown {
    /// The share done.
    done: f64,
    /// How long it takes from a share on, by its first picture, and since when it has been at that.
    left: Option<(Duration, f64, Instant)>,
    /// Whether to go on is to be asked, and where the answer goes.
    ask: Option<mpsc::Sender<bool>>,
}
impl Shown {
    fn left(&self) -> Option<Duration> {
        let (left, from, since) = self.left?;
        let (gone, rest, took) = (self.done - from, (1. - self.done).max(0.), since.elapsed());
        // From a minute on by how fast it really is.
        Some(if gone > 0. && took > Duration::from_secs(60) {
            took.mul_f64(rest / gone)
        } else {
            left.mul_f64((rest / (1. - from).max(1e-3)).min(1.))
        })
    }
}

/// Whether a cutout that still takes so long is to go on, asking the person
/// when that is [`LONG`]. They may have it stop meanwhile.
fn goes_on(shown: &Mutex<Shown>, left: Duration, stop: &dyn Fn() -> bool) -> bool {
    let (tell, told) = mpsc::channel();
    {
        let mut shown = shown.lock().unwrap();
        shown.left = Some((left, shown.done, Instant::now()));
        if left <= LONG {
            return true;
        }
        shown.ask = Some(tell);
    }
    loop {
        match told.recv_timeout(Duration::from_millis(100)) {
            Ok(yes) => {
                if let Some((_, _, since)) = &mut shown.lock().unwrap().left {
                    *since = Instant::now();
                }
                return yes;
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => return false,
            Err(mpsc::RecvTimeoutError::Timeout) if stop() => return false,
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
    }
}

/// The question before a long one. True: go on.
fn long_alert(left: Duration) -> crate::alert::Alert<bool> {
    use crate::alert::{Alert, Button};
    Alert::new(
        format!("Cutting this out takes {}. Go on?", about(left)),
        "The graphics card can’t do it here or is too full, so the processor does. You can go on working meanwhile, and cancel at any time.",
        vec![Button::new("Cut Out", true).default(), Button::new("Cancel", false).cancel()],
    )
}

enum Failure {
    Cancelled,
    Said(String),
}

/// A clip's cutout, and the record its file is read by.
struct Made {
    path: PathBuf,
    source: Value,
}

/// Cuts every clip out into `folder`, `progress` hearing the share done and
/// `slow` how long the rest takes, when that is long ([`Watch::slow`]). One
/// that can't be cut out doesn't cost the others.
fn cut(
    clips: &[Clip],
    files: &std::collections::BTreeMap<String, PathBuf>,
    folder: &Path,
    &Watch { progress, stop, slow }: &Watch<'_>,
) -> Result<Vec<Result<Made, String>>, Failure> {
    let long = Cell::new(false);
    let total: f64 = clips.iter().map(seconds).sum();
    let mut done = 0.;
    let mut made = vec![];
    for (n, clip) in clips.iter().enumerate() {
        let share = seconds(clip);
        let progress_in = |p: f64| progress((done + share * p) / total);
        // The videos after this one take as long for each second.
        let after: f64 = clips[n + 1..].iter().filter(|c| c.shown.is_some()).map(seconds).sum();
        let slow_in = |left: Duration| long.replace(true) || slow(left.mul_f64(1. + after / share));
        let watch = Watch { progress: &progress_in, stop, slow: &slow_in };
        made.push(match cut_one(clip, files, &folder.join(n.to_string()), &watch) {
            Err(Failure::Cancelled) => return Err(Failure::Cancelled),
            Err(Failure::Said(why)) => Err(format!("Couldn’t cut out “{}”. {why}", clip.name)),
            Ok(made) => Ok(made),
        });
        done += share;
        progress(done / total);
    }
    Ok(made)
}

/// Two clips of one file have cutouts of one name, so each has a folder.
fn cut_one(
    clip: &Clip,
    files: &std::collections::BTreeMap<String, PathBuf>,
    folder: &Path,
    watch: &Watch<'_>,
) -> Result<Made, Failure> {
    if clip.record["imageSequence"].is_object() {
        return Err(Failure::Said("Image sequences can’t be cut out yet.".into()));
    }
    if clip.unread.is_some() {
        return Err(Failure::Said("How it is timed couldn’t be read.".into()));
    }
    let source = files
        .get(&clip.asset)
        .ok_or_else(|| Failure::Said("Its media is offline. Relink it first.".into()))?;
    let file = clip.record["name"].as_str().unwrap_or(&clip.name);
    let stem = Path::new(file).file_stem().map_or(file.into(), |s| s.to_string_lossy());
    std::fs::create_dir(folder).map_err(|e| Failure::Said(e.to_string()))?;
    let out = |kind: &str| folder.join(format!("{} cutout.{kind}", stem.replace(['/', ':'], "-")));
    let interp = interpretation(&clip.record);
    let made = match clip.shown {
        Some((from, to)) => {
            let range = ((from - MARGIN).max(0.), to + MARGIN);
            cut_out(source, &out(KIND), range, Subject::Auto, &interp, watch)
        }
        None => cut_out_still(source, &out("png"), Subject::Auto, &interp, watch),
    }
    .map_err(|e| match e {
        pm_export::Error::Cancelled => Failure::Cancelled,
        e => Failure::Said(reason(&e)),
    })?;
    Ok(Made { path: made.path, source: source_record(&clip.record, &made.reading) })
}

/// How the project reads the media of an asset `record`.
pub(crate) fn interpretation(record: &Value) -> pm_media::interpret::Interpretation {
    pm_model::json::parse(&record.to_string())
        .ok()
        .and_then(|value| pm_render::footage::interpretation(&pm_model::Node::from_value(value, 0)))
        .unwrap_or_default()
}

/// The source's `record` as its cutout is read by it
/// (`pm_builtins::media_import::read_as_source`).
pub(crate) fn source_record(record: &Value, reading: &Reading) -> Value {
    let mut source = record.clone();
    if let Some(interpret) = source.get_mut("interpret").and_then(Value::as_object_mut) {
        interpret.retain(|key, _| !reading.dropped.contains(&key.as_str()));
    }
    // The cutout's file can't say its fields are woven.
    if let Some(order) = reading.field_order
        && source["interpret"]["fieldOrder"].as_str().is_none_or(|o| o == "auto")
    {
        source["interpret"]["fieldOrder"] = json!(order);
    }
    source
}

/// What was done, and what wasn't, in a sentence or two.
fn summary(done: &[&str], failed: &[String]) -> String {
    let did = match done {
        [one] => format!("Cut out the subject of “{one}”"),
        _ => format!("Cut out the subjects of {} clips", done.len()),
    };
    if failed.is_empty() { did } else { format!("{did}. {}", failed.join(" ")) }
}

fn status(name: &str, shown: &Shown) -> pm_shell::TaskStatus {
    pm_shell::TaskStatus {
        title: "Cutting Out Subject".into(),
        detail: match shown.left() {
            Some(left) => format!("{name} · {} left", about(left)),
            None => name.into(),
        },
        progress: Some(shown.done as f32),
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
        if let Some(why) = ABSENT {
            return self.note(why.into(), cx);
        }
        if self.cutting.is_some() {
            return self.note("A subject is already being cut out.".into(), cx);
        }
        let ids = published.selection.layers().to_vec();
        let comp = published.snapshot.open_comp();
        let mut clips = clips(&published, comp.as_deref(), &ids);
        if clips.is_empty() {
            return self.note("Select an unlocked video or image clip to cut its subject out.".into(), cx);
        }
        #[cfg(not(target_os = "macos"))]
        if crate::transcription::store().is_some_and(|store| store.subject_file().is_none()) {
            return self.subject_model_sheet(ids, comp, cx);
        }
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
        let shown = Arc::new(Mutex::new(Shown::default()));
        self.show_cutout(title, shown.clone(), cancel.clone(), cx);
        let (profile, doc) = (self.profile.clone(), published.snapshot.doc_id);
        let (row, at) = (task.clone(), folder.path().to_owned());
        let stop = cancel.clone();
        let job = cx.background_executor().spawn(async move {
            clips.iter_mut().for_each(|clip| clip.read_timing(&published));
            // Originals only: a cutout of a proxy would stay that small.
            let files = crate::media::for_session(
                &published.snapshot,
                &published.media,
                published.path.as_deref(),
                &crate::media::cache_root(&profile),
            )
            .map(|found| found.catalog.originals.into_iter().collect())
            .unwrap_or_default();
            let progress = |p: f64| {
                shown.lock().unwrap().done = p;
                row.progress((p * total as f64) as u64, total);
            };
            let stop = || stop.load(Ordering::Acquire);
            let slow = |left| goes_on(&shown, left, &stop);
            let made = cut(&clips, &files, &at, &Watch { progress: &progress, stop: &stop, slow: &slow });
            (clips, made)
        });
        cx.spawn(async move |this, cx| {
            let (clips, result) = job.await;
            let since = std::time::Instant::now();
            // The clips retimed meanwhile, as they are timed now.
            let mut read: Vec<Clip> = vec![];
            while result.is_ok() {
                // An agent's call or another import may have the project. Waiting
                // here, it can still be cancelled, and what changes is noticed.
                let wait = this.update(cx, |v, cx| {
                    let wait = !cancel.load(Ordering::Acquire) && !v.can_import();
                    if wait {
                        v.ask_for_turn(since.elapsed());
                        const WAITING: &str = "Waiting to add the cutout…";
                        if v.message != WAITING {
                            v.message = WAITING.into();
                            cx.notify();
                        }
                    }
                    wait
                });
                if wait.unwrap_or(false) {
                    cx.background_executor().timer(crate::media_import::IMPORT_LOOK).await;
                    continue;
                }
                let retimed = this.update(cx, |v, _| {
                    let published = v.published.clone().filter(|p| p.snapshot.doc_id == doc)?;
                    let retimed = retimed(&clips, &read, now(&published, comp.as_deref(), &clips, &read));
                    (!retimed.is_empty() && !cancel.load(Ordering::Acquire)).then_some((published, retimed))
                });
                let Ok(Some((published, mut retimed))) = retimed else { break };
                let timed = cx.background_executor().spawn(async move {
                    retimed.iter_mut().for_each(|clip| clip.read_timing(&published));
                    retimed
                });
                read.extend(timed.await);
            }
            // Dropped with its window, the row says it was cancelled.
            let task = Arc::try_unwrap(task).ok();
            let _ = this.update(cx, |v, cx| {
                // Another project's cutout may be running by now.
                if over(&mut v.cutting, &cancel) {
                    v.host.borrow_mut().set_task(None);
                }
                let gone = v.published.as_ref().is_none_or(|p| p.snapshot.doc_id != doc);
                let result = match result {
                    // Pressed as the last file was being written.
                    _ if cancel.load(Ordering::Acquire) || gone => Err(Failure::Cancelled),
                    result => result.and_then(|made| v.still_covered(comp.as_deref(), &clips, &read, made)),
                };
                if let Some(task) = task {
                    task.finish(match &result {
                        Ok(_) => Ok(()),
                        Err(Failure::Cancelled) => Err("cancelled".into()),
                        Err(Failure::Said(why)) => Err(why.clone()),
                    });
                }
                match result {
                    Ok((made, failed)) => {
                        let names: Vec<&str> = made.iter().map(|(clip, _)| clip.name.as_str()).collect();
                        let note = summary(&names, &failed);
                        for why in &failed {
                            v.errors.borrow_mut().push("Cut Out Subject", why);
                        }
                        v.import(
                            ImportRequest {
                                paths: made.iter().map(|(_, made)| made.path.clone()).collect(),
                                staged: Some(folder),
                                note: Some(note),
                                cutouts: made
                                    .into_iter()
                                    .map(|(clip, made)| CutoutOf { layer: clip.layer, source: made.source })
                                    .collect(),
                                ..Default::default()
                            },
                            cx,
                        );
                    }
                    Err(Failure::Cancelled) if gone => {}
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

    /// Stops the cutout being made, if one is: its project is closing.
    pub(crate) fn stop_cutting(&mut self) {
        if self.cutting.take().is_some() {
            self.host.borrow_mut().set_task(None);
        }
    }

    /// The cutouts to add, each with its clip, and why the rest aren't. A clip
    /// may have been edited while its subject was found: it has to still show
    /// only what was cut out. `read` are those whose new timing was read off main.
    fn still_covered(
        &self,
        comp: Option<&str>,
        cut: &[Clip],
        read: &[Clip],
        made: Vec<Result<Made, String>>,
    ) -> Result<(Vec<(Clip, Made)>, Vec<String>), Failure> {
        let Some(published) = &self.published else { return Err(Failure::Cancelled) };
        keep(cut, &now(published, comp, cut, read), made)
    }

    /// The toolbar's pill while a cutout runs; an import's own comes first.
    fn show_cutout(
        &mut self,
        name: String,
        shown: Arc<Mutex<Shown>>,
        cancel: Arc<AtomicBool>,
        cx: &mut Context<Self>,
    ) {
        cx.spawn(async move |this, cx| {
            while this
                .update(cx, |v, cx| {
                    let running = v.cutting.as_ref().is_some_and(|r| Arc::ptr_eq(&r.0, &cancel));
                    let mut shown = shown.lock().unwrap();
                    if running && v.importing.is_none() {
                        v.host.borrow_mut().set_task(Some(status(&name, &shown)));
                    }
                    if running && let (Some(tell), Some(left)) = (shown.ask.take(), shown.left()) {
                        let answer = long_alert(left).background_sheet(&v.host.borrow().window, cx);
                        cx.spawn(async move |_, _| {
                            let _ = tell.send(answer.recv().await == Ok(Some(true)));
                        })
                        .detach();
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

/// [`Controller::still_covered`], with the clips as they are `now`. Nothing to
/// add is a failure that says why.
fn keep(
    cut: &[Clip],
    now: &[Clip],
    made: Vec<Result<Made, String>>,
) -> Result<(Vec<(Clip, Made)>, Vec<String>), Failure> {
    let (mut kept, mut failed) = (vec![], vec![]);
    for (clip, made) in cut.iter().zip(made) {
        match made {
            Ok(made) => match now.iter().find(|n| n.layer == clip.layer) {
                Some(now) if covered(clip, now) => kept.push((clip.clone(), made)),
                Some(_) => failed.push(format!(
                    "“{}” was changed while its subject was being cut out. Cut it out again.",
                    clip.name
                )),
                None => failed.push(format!(
                    "“{}” is locked or no longer in its composition, so its cutout wasn’t added.",
                    clip.name
                )),
            },
            Err(why) => failed.push(why),
        }
    }
    if kept.is_empty() { Err(Failure::Said(failed.join(" "))) } else { Ok((kept, failed)) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn clip(asset: &str, shown: Option<(f64, f64)>) -> Clip {
        Clip {
            layer: "a".into(),
            name: "Talk".into(),
            asset: asset.into(),
            record: json!({"dur": 20}),
            timing: json!(shown.map(|(from, to)| [from, to])),
            shown,
            unread: None,
        }
    }

    fn in_open(published: &Published, ids: &[String]) -> Vec<Clip> {
        clips(published, published.snapshot.open_comp().as_deref(), ids)
    }

    #[test]
    fn a_cutout_is_cancelled_when_dropped_but_not_when_it_is_done() {
        let (cancel, other) = (Arc::new(AtomicBool::default()), Arc::new(AtomicBool::default()));
        let mut running = Some(Running(cancel.clone()));
        assert!(!over(&mut running, &other) && running.is_some(), "another's");
        assert!(over(&mut running, &cancel) && running.is_none());
        assert!(!cancel.load(Ordering::Acquire) && !other.load(Ordering::Acquire));
        drop(Running(cancel.clone()));
        assert!(cancel.load(Ordering::Acquire));
    }

    #[test]
    fn a_clip_trimmed_shorter_keeps_its_cutout_and_one_trimmed_longer_does_not() {
        let cut = clip("talk", Some((4., 8.)));
        assert!(covered(&cut, &clip("talk", Some((5., 7.)))));
        assert!(covered(&cut, &clip("talk", Some((4., 8.05)))));
        assert!(!covered(&cut, &clip("talk", Some((3., 8.)))));
        assert!(!covered(&cut, &clip("talk", Some((4., 9.)))));
        assert!(!covered(&cut, &clip("other", Some((4., 8.)))));
        // A photo moved or made longer meanwhile shows what it did.
        let moved = Clip { timing: json!([3, 9]), ..clip("photo", None) };
        assert!(covered(&clip("photo", None), &moved));
        // Replace Footage keeps the asset's id; Interpret Footage its file.
        for change in [json!({"fingerprint":"new"}), json!({"interpret":{"frameRate":24}})] {
            let mut now = clip("talk", Some((5., 7.)));
            now.record.as_object_mut().unwrap().extend(change.as_object().unwrap().clone());
            assert!(!covered(&cut, &now));
        }
    }

    #[test]
    fn one_clip_that_fails_or_is_edited_does_not_cost_the_others() {
        let named = |name: &str, shown| Clip { layer: name.into(), name: name.into(), ..clip("talk", Some(shown)) };
        let cut = [named("a", (1., 2.)), named("b", (1., 2.)), named("c", (1., 2.))];
        let now = [named("a", (1., 2.)), named("b", (1., 9.)), named("c", (1., 2.))];
        let made = || Ok(Made { path: "x.mov".into(), source: json!({}) });
        let Ok((kept, failed)) = keep(&cut, &now, vec![made(), made(), Err("No “c”.".into())]) else {
            panic!("one is left");
        };
        assert_eq!(kept.iter().map(|(c, _)| c.name.as_str()).collect::<Vec<_>>(), ["a"]);
        let said = summary(&["a"], &failed);
        assert!(said.starts_with("Cut out the subject of “a”. “b” was changed") && said.ends_with("No “c”."), "{said}");
        let Err(Failure::Said(why)) = keep(&cut[1..2], &[], vec![made()]) else { panic!("nothing is left") };
        assert!(why.contains("“b” is locked or no longer"), "{why}");
    }

    #[test]
    fn a_cutout_takes_over_only_the_choices_that_fit_it() {
        let record = json!({"interpret":{"range":"full","frameRate":24}});
        let full = Reading { dropped: &["range"], field_order: Some("topFirst") };
        assert_eq!(source_record(&record, &full)["interpret"], json!({"frameRate":24,"fieldOrder":"topFirst"}));
        let chosen = json!({"interpret":{"fieldOrder":"progressive"}});
        assert_eq!(source_record(&chosen, &full), chosen);
        assert_eq!(source_record(&json!({}), &Reading::default()), json!({}));
        assert!(interpretation(&record).frame_rate.is_some());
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
        let found = in_open(&desk.published(), &ids(&["talk", "photo", "locked", "slow", "sound"]));
        let shown: Vec<_> = found.iter().map(|c| (c.layer.as_str(), c.shown)).collect();
        // Double speed from 1.5 s in, an interpreted rate's seconds too.
        assert_eq!(
            shown,
            [("photo", None), ("talk", Some((1.5, 9.5))), ("slow", Some((1.5, 9.5)))]
        );
        assert!(in_open(&desk.published(), &ids(&["locked", "sound"])).is_empty());
        // One that can't be cut out doesn't cost the others.
        let found = in_open(&desk.published(), &ids(&["frames", "photo"]));
        let Ok(made) = cut(&found, &Default::default(), Path::new("/"), &Watch::NOBODY) else { panic!() };
        let why: Vec<_> = made.into_iter().map(|m| m.err().unwrap()).collect();
        assert!(why[0].contains("“photo”. Its media is offline"), "{why:?}");
        assert!(why[1].contains("“frames”. Image sequences"), "{why:?}");
    }

    #[test]
    fn a_retimed_clip_is_read_off_main_and_as_it_plays() {
        let layer = json!({"id":"talk","name":"Talk","type":"video","from":0,"dur":4,"p":{},
            "d":{"asset":"talk","trim":2,"speed":1}});
        let mut project = crate::parity_tests::project(vec![layer]);
        project["assets"] = json!({"talk":{"id":"talk","name":"talk.mov","kind":"video","dur":20}});
        let desk = crate::parity_tests::Desk::new(project);
        let clip = || in_open(&desk.published(), &["talk".to_owned()]).remove(0);
        let plain = clip();
        assert_eq!(plain.shown, Some((2., 6.)));
        desk.select(&["talk"]);
        desk.run("freezeFrame", &[], 1.);
        let now = clip();
        assert!(now.shown.is_none() && now.unread.is_some());
        assert_eq!(seconds(&now), 4.);
        let mut cut = now.clone();
        cut.read_timing(&desk.published());
        assert_eq!(cut.shown, Some((3., 3.)));
        assert!(covered(&cut, &now), "timed as it was, it isn't read again");
        assert!(!covered(&plain, &now));
        // Retimed meanwhile, it is read once, off main.
        let (plain, published) = ([plain], desk.published());
        let current = |read: &[Clip]| super::now(&published, published.snapshot.open_comp().as_deref(), &plain, read);
        let mut read = retimed(&plain, &[], current(&[]));
        assert!(read.len() == 1 && read[0].unread.is_some());
        read[0].read_timing(&published);
        assert_eq!(current(&read)[0].shown, Some((3., 3.)));
        assert!(retimed(&plain, &read, current(&read)).is_empty());
        assert!(covered(&plain[0], &current(&read)[0]), "it shows a frame that was cut out");
        // One that can't be read isn't tried for ever.
        let unreadable = [now];
        assert!(retimed(&plain, &unreadable, current(&unreadable)).is_empty());
        assert!(retimed(&unreadable, &[], current(&[])).is_empty(), "timed as it was");
    }

    #[test]
    fn a_clip_is_found_in_its_composition_when_another_is_open() {
        let layer = json!({"id":"talk","name":"Talk","type":"video","from":0,"dur":4,"p":{},
            "d":{"asset":"talk","trim":2,"speed":{"v":1,"kf":[{"t":0,"v":1},{"t":4,"v":2}]}}});
        let comp = |id: &str, layers: Value| json!({"id":id,"name":id,"w":640,"h":360,"fps":30,"dur":10,"layers":layers});
        let desk = crate::parity_tests::Desk::new(json!({"id":"p","name":"Film","compId":"main","w":640,"h":360,
            "fps":30,"dur":10,"assets":{"talk":{"id":"talk","name":"talk.mov","kind":"video","dur":20}},
            "comps":{"main":comp("main", json!([layer])),"other":comp("other", json!([]))}}));
        let read = |comp: Option<&str>| {
            let mut found = clips(&desk.published(), comp, &["talk".to_owned()]);
            found.iter_mut().for_each(|c| c.read_timing(&desk.published()));
            found
        };
        let started = desk.published().snapshot.open_comp();
        let cut = read(started.as_deref());
        assert!(cut[0].shown.is_some());
        let document = desk.published().snapshot.doc_id;
        desk.call(pm_kernel::Call::OpenComposition { comp_id: "other".into(), document });
        assert!(in_open(&desk.published(), &["talk".to_owned()]).is_empty(), "another is open");
        let now = read(started.as_deref());
        assert!(covered(&cut[0], &now[0]));
        assert_eq!(cut[0].shown, now[0].shown);
    }

    #[test]
    fn a_wait_is_said_roughly_and_counts_down() {
        let said = |minutes: u64| about(Duration::from_secs(minutes * 60));
        assert_eq!([0, 1, 2, 14, 15, 23, 59, 61, 83, 118, 121].map(said), [
            "about a minute", "about a minute", "about 2 minutes", "about 14 minutes", "about 15 minutes",
            "about 25 minutes", "about 1 hour", "about 1 hour", "about 1 hour 25 minutes", "about 2 hours", "about 2 hours",
        ]);
        let mut shown = Shown { done: 0.1, ..Default::default() };
        assert_eq!(status("Talk", &shown).detail, "Talk");
        shown.left = Some((Duration::from_secs(540), 0.1, Instant::now()));
        assert_eq!(status("Talk", &shown).detail, "Talk · about 9 minutes left");
        shown.done = 0.7;
        assert_eq!(status("Talk", &shown).detail, "Talk · about 3 minutes left");
        // It took ten minutes for what was to take six.
        let since = Instant::now().checked_sub(Duration::from_secs(600)).unwrap();
        shown.left = Some((Duration::from_secs(540), 0.1, since));
        assert_eq!(status("Talk", &shown).detail, "Talk · about 5 minutes left");
    }

    #[test]
    fn only_a_long_one_is_asked_about() {
        let shown = Mutex::new(Shown::default());
        assert!(goes_on(&shown, LONG, &|| panic!("nothing to wait for")));
        assert!(shown.lock().unwrap().ask.is_none() && shown.lock().unwrap().left.is_some());
        for yes in [true, false] {
            std::thread::scope(|scope| {
                let asked = scope.spawn(|| goes_on(&shown, LONG * 2, &|| false));
                let tell = loop {
                    if let Some(tell) = shown.lock().unwrap().ask.take() {
                        break tell;
                    }
                    std::thread::yield_now();
                };
                tell.send(yes).unwrap();
                assert_eq!(asked.join().unwrap(), yes);
            });
        }
        assert!(!goes_on(&shown, LONG * 2, &|| true), "cancelled while it asks");
        assert_eq!(long_alert(LONG * 3).message, "Cutting this out takes about 30 minutes. Go on?");
    }

    #[test]
    fn a_whole_file_counts_for_its_length() {
        assert_eq!(seconds(&clip("talk", Some((4., 8.)))), 4.);
        assert_eq!(seconds(&clip("talk", Some((0., f64::INFINITY)))), 20.);
        assert_eq!(seconds(&clip("photo", None)), STILL);
    }
}
