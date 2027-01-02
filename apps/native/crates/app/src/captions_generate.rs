//! Generate Captions (S090; today's `captions/generate.ts` and its command):
//! the speech of the selected audio and video clips, transcribed on this Mac,
//! placed on the composition through each clip's trim, speed and time
//! remapping and split into readable cues, added as one captions layer in one
//! Undo step. Runs off main as a Background Tasks row with Cancel; the agent's
//! `generate_captions` runs the same [`generate`].
use crate::{
    session::Controller,
    transcription::{self, Failure},
};
use gpui::Context;
use pm_captions::{
    CaptionWord,
    generate::{
        ClipTiming, SegmentOptions, capitalize_sentence_starts, map_words_to_composition,
        replace_words, segment_words_at_joins, within,
    },
};
use pm_kernel::Published;
use pm_transcribe::store::{Model, format_bytes};
use serde_json::{Value, json};
use std::{
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

/// One clip to caption, read from the open composition.
#[derive(Clone, Debug)]
pub struct Target {
    pub name: String,
    pub index: usize,
    pub asset: String,
    pub from: f64,
    pub dur: f64,
    /// Constant-rate: `trim` and `speed` give its timing without sampling.
    pub linear: Option<(f64, f64)>,
    /// The composition it plays in (None: the open one).
    pub comp: Option<String>,
    /// That composition's width over its height.
    pub aspect: f64,
}
fn animated(v: &Value) -> bool {
    v.is_object()
        && (v["kf"].as_array().is_some_and(|k| !k.is_empty())
            || v["expr"].as_str().is_some_and(|e| !e.is_empty()))
}
/// A switch as the document holds it: plain, or a property as Time Remap,
/// Freeze Frame and Time-Reverse Layer write it.
fn switched_on(v: &Value) -> bool {
    let plain = if v.is_object() { &v["v"] } else { v };
    animated(v) || plain.as_bool().unwrap_or_else(|| plain.as_f64().is_some_and(|n| n != 0.))
}
fn number(v: &Value, fallback: f64) -> f64 {
    if v.is_object() { &v["v"] } else { v }
        .as_f64()
        .filter(|n| n.is_finite())
        .unwrap_or(fallback)
}
/// The captionable clips among `ids` (audio or video with media).
pub fn targets(comp: &Value, ids: &[String]) -> Vec<Target> {
    let aspect =
        comp["w"].as_f64().unwrap_or(16.) / comp["h"].as_f64().filter(|h| *h > 0.).unwrap_or(9.);
    comp["layers"]
        .as_array()
        .into_iter()
        .flatten()
        .enumerate()
        .filter(|(_, l)| {
            ids.iter().any(|id| l["id"] == id.as_str())
                && matches!(l["type"].as_str(), Some("audio" | "video"))
                && l["d"]["asset"].as_str().is_some_and(|a| !a.is_empty())
        })
        .map(|(index, l)| {
            let d = &l["d"];
            let remapped = switched_on(&d["timeRemap"]) && d["sourceTime"].is_object();
            let varying = animated(&d["speed"]) || animated(&d["trim"]) || remapped;
            let speed = number(&d["speed"], 1.);
            Target {
                name: l["name"].as_str().unwrap_or("Clip").into(),
                index,
                asset: d["asset"].as_str().unwrap_or_default().into(),
                from: l["from"].as_f64().unwrap_or(0.),
                dur: l["dur"].as_f64().unwrap_or(0.).max(0.),
                linear: (!varying).then(|| (number(&d["trim"], 0.), speed)),
                comp: None,
                aspect,
            }
        })
        .collect()
}
/// Readable cues for the frame they play in: a vertical video takes short
/// lines (its captions wrapped to five lines across a face at the 16:9
/// line length, w188), a square one medium ones.
pub fn segment_options(aspect: f64) -> SegmentOptions {
    let max_chars_per_line = if aspect <= 0.8 {
        20
    } else if aspect < 1.2 {
        30
    } else {
        42
    };
    SegmentOptions {
        max_chars_per_line,
        ..SegmentOptions::default()
    }
}
/// The open composition as wire JSON and its id.
pub fn open_comp(published: &Published) -> Option<(String, Value)> {
    let root = published.snapshot.root()?;
    let id = published.snapshot.open_comp();
    let node = pm_kernel::model::comp_node(root, id.as_deref()).unwrap_or(root);
    let comp: Value =
        serde_json::from_str(&pm_model::json::to_canonical_string(&node.to_value())).ok()?;
    Some((published.snapshot.render_comp(), comp))
}
/// The composition an agent names by `compositionId` (the root's id or a
/// nested one's; without one, the open composition), as the id the
/// kernel's queries take and its wire JSON.
pub fn composition(published: &Published, wanted: Option<&str>) -> Option<(String, Value)> {
    let Some(id) = wanted else {
        let open = published
            .snapshot
            .open_comp()
            .unwrap_or_else(|| published.snapshot.render_comp());
        return open_comp(published).map(|(_, comp)| (open, comp));
    };
    let root = published.snapshot.root()?;
    let node = match pm_kernel::model::comp_node(root, Some(id)) {
        Some(node) => node,
        None if root.get("compId").and_then(crate::node_string) == Some(id) => root,
        None => return None,
    };
    let comp = serde_json::from_str(&pm_model::json::to_canonical_string(&node.to_value())).ok()?;
    Some((id.to_owned(), comp))
}
/// The clip's composition → source map: two samples when constant, else the
/// kernel's `sourceTime` at 120 per second (today's sampling rate).
pub fn clip_timing(published: &Published, target: &Target) -> Result<ClipTiming, Failure> {
    let comp = target
        .comp
        .clone()
        .or_else(|| published.snapshot.open_comp())
        .unwrap_or_else(|| published.snapshot.render_comp());
    if let Some((trim, speed)) = target.linear {
        return Ok(ClipTiming::linear(target.from, target.dur, trim, speed));
    }
    let steps = ((target.dur * 120.).ceil() as usize).clamp(1, 120 * 60 * 60);
    let mut mirror = pm_kernel::QueryMirror::new(published);
    let queries = mirror.queries();
    let mut samples = Vec::with_capacity(steps + 1);
    for i in 0..=steps {
        let t = target.from + target.dur * i as f64 / steps as f64;
        let request = json!({"op":"sourceTime","comp":comp,"open":comp,"layer":target.index,"t":t,"retiming":"legacy"});
        let value = pm_model::json::parse(&request.to_string())
            .ok()
            .and_then(|r| queries.query(&r).ok())
            .and_then(|v| v.as_f64())
            .filter(|v| v.is_finite())
            .ok_or_else(|| {
                Failure::Failed(format!("Couldn’t read how “{}” is timed.", target.name))
            })?;
        samples.push(value);
    }
    Ok(ClipTiming {
        from: target.from,
        dur: target.dur,
        samples,
    })
}
/// A transcript's words; a segment without word times counts as one word.
fn words(transcript: &transcription::Transcript) -> Vec<CaptionWord> {
    transcript
        .segments
        .iter()
        .flat_map(|s| {
            if s.words.is_empty() {
                vec![CaptionWord {
                    text: s.text.trim().into(),
                    start: s.start,
                    end: s.end,
                }]
            } else {
                s.words
                    .iter()
                    .map(|w| CaptionWord {
                        text: w.text.trim().into(),
                        start: w.start,
                        end: w.end,
                    })
                    .collect()
            }
        })
        .filter(|w| !w.text.is_empty())
        .collect()
}
/// How the words read: the most a cue shows (0: as many as fit) and the
/// transcript's mishearings corrected (heard → said), as an agent asks.
#[derive(Clone, Debug, Default)]
pub struct Wording {
    pub max_words: usize,
    pub replace: Vec<(String, String)>,
}
#[derive(Clone)]
pub enum Outcome {
    /// Cues in composition seconds, the transcript language and a layer name.
    Captions {
        cues: Value,
        count: usize,
        language: Option<String>,
        name: String,
    },
    /// No speech in any clip.
    Empty,
}
/// Transcribes each target's visible source span and segments the words.
/// Blocking: run it off main. `progress` gets 0…1 for the whole job.
pub fn generate(
    published: &Published,
    targets: &[Target],
    profile: &Path,
    cancel: &Arc<AtomicBool>,
    progress: Arc<dyn Fn(f64) + Send + Sync>,
    wording: &Wording,
) -> Result<Outcome, Failure> {
    let sources = crate::media::sources(published, profile).unwrap_or_default();
    let transcripts = crate::transcripts::shared(profile);
    let mut heard = vec![];
    let mut language = None;
    for (i, target) in targets.iter().enumerate() {
        if cancel.load(Ordering::Acquire) {
            return Err(Failure::Cancelled);
        }
        let clip = clip_timing(published, target)?;
        let [start, end] = clip.visible_source_range();
        let path = sources.get(&target.asset).cloned().ok_or_else(|| {
            Failure::Failed(format!(
                "The media of “{}” is offline. Relink it first.",
                target.name
            ))
        })?;
        // The file's dialogue read, when one is kept: its words are aligned
        // and on the measured sound, the same edges the cuts were made on,
        // so captions keep sync across every cut (reading each kept piece
        // again timed words a little differently at each piece's edges).
        // A word counts in a piece when most of it plays there.
        if let Some(reading) = crate::dialogue::kept_reading(&path, profile) {
            let shown: Vec<CaptionWord> = reading
                .words
                .iter()
                .filter(|w| {
                    let len = (w.end - w.start).max(1e-6);
                    w.end.min(end) - w.start.max(start) >= len / 2. && !reading.heard_only(w)
                })
                .map(|w| CaptionWord {
                    text: w.text.trim().into(),
                    start: w.start,
                    end: w.end,
                })
                .filter(|w| !w.text.is_empty())
                .collect();
            heard.extend(map_words_to_composition(&shown, &clip));
            progress((i as f64 + 1.) / targets.len() as f64);
            continue;
        }
        let total = targets.len() as f64;
        let report = progress.clone();
        let transcript = transcripts.transcribe(
            transcription::Request {
                path,
                start: (start > 0.).then_some(start),
                end: (end > start).then_some(end),
                language: None,
                word_timestamps: true,
                background: None,
                project: Some(published.project.clone()),
            },
            cancel.clone(),
            move |p| report((i as f64 + p.clamp(0., 1.)) / total),
        )?;
        if cancel.load(Ordering::Acquire) {
            return Err(Failure::Cancelled);
        }
        language = language.or(transcript.language.clone());
        heard.extend(map_words_to_composition(&words(&transcript), &clip));
    }
    if heard.is_empty() {
        return Ok(Outcome::Empty);
    }
    heard.sort_by(|a, b| a.start.total_cmp(&b.start));
    let aspect = targets.first().map_or(16. / 9., |t| t.aspect);
    let mut heard = replace_words(&heard, &wording.replace);
    // A cut that took a sentence's first words leaves its next word opening
    // it: on a capital (w238).
    capitalize_sentence_starts(&mut heard);
    let options = SegmentOptions {
        max_words: wording.max_words,
        ..segment_options(aspect)
    };
    // Each clip's edges are joins: a cue never reads across a cut.
    let joins: Vec<f64> = targets
        .iter()
        .flat_map(|t| [t.from, t.from + t.dur])
        .collect();
    let cues = segment_words_at_joins(&heard, options, &joins, &mut || pm_kernel::new_id("cue"));
    let end = targets
        .first()
        .and_then(|t| composition(published, t.comp.as_deref()))
        .and_then(|(_, comp)| comp["dur"].as_f64())
        .unwrap_or(f64::INFINITY);
    let cues = within(cues, end);
    let name = match targets {
        [one] => format!("{} Captions", one.name),
        _ => "Captions".into(),
    };
    Ok(Outcome::Captions {
        count: cues.len(),
        cues: serde_json::to_value(&cues).unwrap_or_default(),
        language,
        name,
    })
}

/// Captions from the edit as it plays: every audio and video piece of the
/// composition, the words of its media's kept dialogue read whose middle
/// plays in it (the same words pm.timeline.transcript and the cuts use),
/// each once when picture and sound play it together. No transcription:
/// a piece whose media has no dialogue read yet is an error that says so.
pub fn from_edit(
    published: &Published,
    comp: &Value,
    comp_id: &str,
    profile: &Path,
    wording: &Wording,
) -> Result<Outcome, Failure> {
    let ids: Vec<String> = comp["layers"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|l| l["enabled"] != false && l["hidden"] != true)
        .filter_map(|l| l["id"].as_str().map(str::to_owned))
        .collect();
    let mut targets = targets(comp, &ids);
    for t in &mut targets {
        t.comp = Some(comp_id.to_owned());
    }
    let sources = crate::media::sources(published, profile).unwrap_or_default();
    let mut heard: Vec<CaptionWord> = vec![];
    for target in &targets {
        let clip = clip_timing(published, target)?;
        let [start, end] = clip.visible_source_range();
        let path = sources.get(&target.asset).cloned().ok_or_else(|| {
            Failure::Failed(format!("The media of “{}” is offline. Relink it first.", target.name))
        })?;
        let reading = crate::dialogue::kept_reading(&path, profile).ok_or_else(|| {
            Failure::Failed(format!(
                "“{}” has no dialogue read yet: read it first (pm.media.understand(asset, {{ dialogue: true }})).",
                target.name
            ))
        })?;
        let shown: Vec<CaptionWord> = reading
            .words
            .iter()
            .filter(|w| {
                let mid = (w.start + w.end) / 2.;
                // A sliver under 50 ms at a piece's edge is what a cut left
                // of a word, not a word that plays (w227: "uh," 0.02 s).
                let sliver = w.end - w.start < 0.05 && (w.start - start < 0.01 || end - w.end < 0.01);
                mid > start && mid < end && !sliver && !reading.heard_only(w)
            })
            .map(|w| CaptionWord { text: w.text.trim().into(), start: w.start, end: w.end })
            .filter(|w| !w.text.is_empty())
            .collect();
        for w in map_words_to_composition(&shown, &clip) {
            if !heard.iter().any(|h| h.text == w.text && (h.start - w.start).abs() < 1e-3) {
                heard.push(w);
            }
        }
    }
    if heard.is_empty() {
        return Ok(Outcome::Empty);
    }
    heard.sort_by(|a, b| a.start.total_cmp(&b.start));
    let aspect = targets.first().map_or(16. / 9., |t| t.aspect);
    let mut heard = replace_words(&heard, &wording.replace);
    capitalize_sentence_starts(&mut heard);
    let options = SegmentOptions {
        max_words: wording.max_words,
        ..segment_options(aspect)
    };
    // Each piece's edges are joins: a cue never reads across a cut.
    let joins: Vec<f64> = targets
        .iter()
        .flat_map(|t| [t.from, t.from + t.dur])
        .collect();
    let cues = segment_words_at_joins(&heard, options, &joins, &mut || pm_kernel::new_id("cue"));
    // Never past the composition's end (w227: a reel's last cues ran on).
    let cues = within(cues, comp["dur"].as_f64().unwrap_or(f64::INFINITY));
    if cues.is_empty() {
        return Ok(Outcome::Empty);
    }
    Ok(Outcome::Captions {
        count: cues.len(),
        cues: serde_json::to_value(&cues).unwrap_or_default(),
        language: None,
        name: "Captions".into(),
    })
}

/// What a download loads, and how much that is.
fn loads(brings: &[Model]) -> String {
    let names: Vec<&str> = brings.iter().map(|model| model.name.as_str()).collect();
    let size = format_bytes(brings.iter().map(Model::size).sum());
    match &names[..] {
        [] => String::new(),
        [name] => format!("Downloads {name}, {size}."),
        names => format!("Downloads {}, {size} in all.", names.join(" and the ")),
    }
}
/// How far what a download loads has come.
#[derive(Debug, PartialEq)]
enum Arriving {
    Here,
    Coming(String),
    Failed(String),
    /// Cancelled from elsewhere (Settings).
    Stopped,
}
/// `brings` in the store's `status`: one after another, counted as one.
fn arriving(status: &Value, brings: &[Model]) -> Arriving {
    let (mut done, mut next) = (0, None);
    for model in brings {
        let models = status["models"].as_array().into_iter().flatten();
        let shown = models.clone().find(|m| m["id"] == model.id.as_str()).unwrap_or(&Value::Null);
        if shown["state"] == "ready" {
            done += model.size();
        } else {
            done += shown["downloadedBytes"].as_u64().unwrap_or(0);
            next = next.or(Some((&model.name, shown)));
        }
    }
    let Some((name, shown)) = next else {
        return Arriving::Here;
    };
    match shown["state"].as_str() {
        Some("downloading") => {
            let size = brings.iter().map(Model::size).sum();
            Arriving::Coming(format!("Downloading {name} — {} of {}", format_bytes(done), format_bytes(size)))
        }
        Some("error") => {
            let why = shown["error"].as_str().unwrap_or("The download failed. Try again.");
            Arriving::Failed(format!("{name}: {why}"))
        }
        _ => Arriving::Stopped,
    }
}

/// What [`Controller::download_sheet`] offers.
pub(crate) struct Download<'a> {
    pub title: &'a str,
    /// Why one is needed.
    pub reason: &'a str,
    pub label: &'a str,
    /// What is to be known about any of them.
    pub about: String,
    /// Each model's id and what the list says of it.
    pub offered: Vec<(String, String)>,
}
impl Controller {
    /// Generate Captions on `ids` (the selection when `None`).
    pub fn generate_captions(&mut self, ids: Option<Vec<String>>, cx: &mut Context<Self>) {
        let Some(published) = self.published.clone() else {
            return;
        };
        let ids = ids.unwrap_or_else(|| published.selection.layers().to_vec());
        let Some((_, comp)) = open_comp(&published) else {
            return;
        };
        let targets = targets(&comp, &ids);
        if targets.is_empty() {
            return self.note("Select an audio or video clip to caption.".into(), cx);
        }
        if self.captions.generating.is_some() {
            return self.note("Captions are already being generated.".into(), cx);
        }
        let Some(store) = transcription::store() else {
            return self.note("Transcription isn’t available here.".into(), cx);
        };
        if !transcription::can_transcribe(true, Some(&published.project)) {
            let reason = if store.active().is_some() {
                "Captions need a speech model that times each word."
            } else {
                "Captions need a speech model."
            };
            return self.model_sheet(reason, ids, cx);
        }
        let total = targets.iter().map(|t| t.dur).sum::<f64>().ceil().max(1.) as u64;
        let title = match targets.as_slice() {
            [one] => one.name.clone(),
            _ => format!("{} clips", targets.len()),
        };
        let task = match crate::export_coordinator::AgentExport::begin(
            pm_promedia::tasks::TaskSpec {
                title,
                kind: pm_promedia::tasks::TaskKind::Captions,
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
        self.captions.generating = Some(cancel.clone());
        cx.notify();
        let profile = self.profile.clone();
        let doc = published.snapshot.doc_id;
        let row = task.clone();
        let job = cx.background_executor().spawn(async move {
            let progress: Arc<dyn Fn(f64) + Send + Sync> =
                Arc::new(move |p| row.progress((p * total as f64) as u64, total));
            generate(
                &published,
                &targets,
                &profile,
                &cancel,
                progress,
                &Wording::default(),
            )
        });
        cx.spawn(async move |this, cx| {
            let result = job.await;
            let task = Arc::try_unwrap(task).ok();
            let _ = this.update(cx, |v, cx| {
                v.captions.generating = None;
                let finish = |result: Result<(), String>| {
                    if let Some(task) = task {
                        task.finish(result);
                    }
                };
                if v.published.as_ref().map(|p| p.snapshot.doc_id) != Some(doc) {
                    finish(Err("The project changed before captions were ready.".into()));
                    return v.note("The project changed before captions were ready.".into(), cx);
                }
                match result {
                    Ok(Outcome::Captions {
                        cues,
                        count,
                        language,
                        name,
                    }) => {
                        finish(Ok(()));
                        let (id, command) =
                            crate::captions_panel::cues_command(&name, cues, language);
                        v.captions_apply(
                            "Generate Captions",
                            vec![command],
                            move |v, cx| {
                                v.captions_show_layer(&id, cx);
                                let noun = if count == 1 { "caption" } else { "captions" };
                                v.note(format!("Added {count} {noun}"), cx);
                            },
                            cx,
                        );
                    }
                    Ok(Outcome::Empty) => {
                        finish(Ok(()));
                        v.note("No speech was found in the selected clips.".into(), cx);
                    }
                    Err(Failure::Cancelled) => {
                        finish(Err("cancelled".into()));
                        v.note("Caption generation was cancelled.".into(), cx);
                    }
                    Err(e) => {
                        finish(Err(e.to_string()));
                        v.message = format!("Couldn’t generate captions. {e}");
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }
    /// S091 Download a Speech Model: the models that would let captions run,
    /// recommended first; the generation continues once one is ready.
    fn model_sheet(&mut self, reason: &str, ids: Vec<String>, cx: &mut Context<Self>) {
        use pm_services::surfaces::transcription::Status;
        let Some(store) = transcription::store() else {
            return;
        };
        let status: Status = match serde_json::from_value(store.status()) {
            Ok(status) => status,
            Err(_) => return self.note("Couldn’t read the transcription models.".into(), cx),
        };
        let mut offered: Vec<_> = status.offered(true).into_iter().cloned().collect();
        offered.sort_by_key(|m| !m.recommended);
        if offered.is_empty() {
            return self.note(reason.into(), cx);
        }
        let raw = store.status();
        let facts = |id: &str| {
            raw["models"]
                .as_array()
                .and_then(|m| m.iter().find(|m| m["id"] == id))
                .map(|m| {
                    let name = m["name"].as_str().unwrap_or(id);
                    let tag = if m["recommended"] == true {
                        " · Recommended"
                    } else {
                        ""
                    };
                    format!("{name}{tag} — {}", pm_builtins::speech::facts(m))
                })
                .unwrap_or_else(|| id.to_owned())
        };
        let computer = if cfg!(target_os = "macos") { "Mac" } else { "computer" };
        self.download_sheet(
            Download {
                title: "Download a Speech Model",
                reason,
                label: "Speech Model",
                about: format!("Runs on this {computer}. Your audio is never uploaded."),
                offered: offered.iter().map(|m| (m.id.clone(), facts(&m.id))).collect(),
            },
            move |v, cx| v.generate_captions(Some(ids), cx),
            cx,
        );
    }
    /// Offers models of the store to download, keeps the sheet up with the
    /// progress and goes on with `then` once the chosen one is ready and all
    /// that comes with it. Cancel stops what is loading.
    pub(crate) fn download_sheet(
        &mut self,
        what: Download<'_>,
        then: impl FnOnce(&mut Self, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) {
        use crate::dialogs::{Button, DialogId, Field, NativePiece, Surface, WindowId};
        let Some(store) = transcription::store() else {
            return;
        };
        let (offered, facts): (Vec<String>, Vec<String>) = what.offered.into_iter().unzip();
        let about = what.about;
        // What is loaded besides the model is said before it is.
        let says = move |brings: &[Model]| format!("{} {about}", loads(brings));
        let lines: Vec<String> = offered.iter().map(|id| says(&store.brings(id))).collect();
        let piece = if facts.len() == 1 && cfg!(not(target_os = "macos")) { NativePiece::Fact } else { NativePiece::PopUpButton };
        let field = Field::new("model", what.label, piece, facts);
        let project = self
            .session
            .as_ref()
            .map(|s| s.project.clone())
            .unwrap_or_default();
        let mut surface = Surface::sheet(
            DialogId(format!("speech-model:{project}")),
            WindowId(project),
            what.title,
            vec![field],
            "Download",
        );
        surface.line = Some(what.reason.into());
        surface.buttons = vec![Button::cancel(false), Button::action("Download")];
        let longest = lines.iter().max_by_key(|line| line.chars().count()).cloned();
        surface.below = lines.into_iter().next().zip(longest);
        let tokens = self.host.borrow().tokens.clone();
        let open = std::rc::Rc::new(crate::sheets::OpenSheet::present(
            crate::sheets::from_surface(&surface, &tokens),
            &self.host.borrow().window,
            None,
        ));
        let actions = open.actions.clone();
        cx.spawn(async move |this, cx| {
            let colours = tokens.colors;
            let chosen = || offered.get(open.popup("model").unwrap_or(0)).cloned().unwrap_or_default();
            // What is being loaded.
            let mut loading: Option<Vec<Model>> = None;
            loop {
                if let Some(brings) = &loading {
                    let stopped = match arriving(&store.status(), brings) {
                        Arriving::Here => {
                            open.close();
                            let _ = this.update(cx, |v, cx| then(v, cx));
                            return;
                        }
                        Arriving::Coming(line) => {
                            open.describe("below", &line, colours.secondary);
                            false
                        }
                        Arriving::Failed(why) => {
                            open.describe("below", &why, colours.danger);
                            true
                        }
                        Arriving::Stopped => {
                            open.describe("below", &says(&store.brings(&chosen())), colours.secondary);
                            true
                        }
                    };
                    if stopped {
                        open.enable("apply", true);
                        open.enable("model", true);
                        loading = None;
                    }
                }
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(250))
                    .await;
                let Ok(action) = actions.try_recv() else {
                    if actions.is_closed() {
                        return;
                    }
                    continue;
                };
                match action.as_str() {
                    "cancel" => {
                        open.close();
                        // What has arrived stays for the next time.
                        if let Some(brings) = loading {
                            brings.iter().for_each(|model| store.cancel(&model.id));
                            let _ = this.update(cx, |v, cx| v.note("The download was cancelled.".into(), cx));
                        }
                        return;
                    }
                    "model" if loading.is_none() => {
                        open.describe("below", &says(&store.brings(&chosen())), colours.secondary);
                    }
                    "apply" if loading.is_none() => {
                        let brings = store.brings(&chosen());
                        // The first brings the others. None is left where
                        // they came another way meanwhile.
                        if let Some(Err(e)) = brings.first().map(|model| store.download(&model.id)) {
                            open.describe("below", &e, colours.danger);
                            continue;
                        }
                        open.enable("apply", false);
                        open.enable("model", false);
                        loading = Some(brings);
                    }
                    _ => {}
                }
            }
        })
        .detach();
    }
    /// Settings › Transcription's Delete…: confirmed, then the files go.
    pub fn confirm_speech_delete(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(store) = transcription::store() else {
            return;
        };
        let status = store.status();
        let Some(model) = status["models"]
            .as_array()
            .and_then(|m| m.iter().find(|m| m["id"] == id))
            .cloned()
        else {
            return;
        };
        let name = model["name"].as_str().unwrap_or(id).to_owned();
        let size = pm_transcribe::store::format_bytes(model["size"].as_u64().unwrap_or(0));
        use crate::alert::{Alert, Button};
        let alert = Alert::new(
            format!("Delete {name}?"),
            format!("This frees {size}. You can download it again at any time."),
            vec![
                Button::new("Cancel", false).default().cancel(),
                Button::new("Delete", true).destructive(),
            ],
        );
        let settings = self.builtins.windows.get("settings").copied();
        let window = settings
            .and_then(|h| {
                h.update(cx, |_, w, _| pm_shell::os_window(w))
                    .ok()
                    .flatten()
            })
            .unwrap_or_else(|| self.host.borrow().window.clone());
        let answer = alert.sheet(&window);
        let id = id.to_owned();
        cx.spawn(async move |this, cx| {
            if answer.recv().await == Ok(Some(true)) {
                let removed = cx
                    .background_executor()
                    .spawn(async move { store.remove(&id) })
                    .await;
                if let Err(e) = removed {
                    let _ = this.update(cx, |v, cx| {
                        v.message = format!("Couldn’t delete {name}. {e}");
                        cx.notify();
                    });
                }
            }
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pm_captions::generate::segment_words;
    #[test]
    fn a_download_says_all_it_loads_and_how_far_that_is() {
        let speech = pm_transcribe::store::catalog().remove(0);
        let brings = [speech.clone(), pm_transcribe::store::aligner()];
        let all = format_bytes(brings.iter().map(Model::size).sum());
        assert_eq!(loads(&brings), format!("Downloads {} and the Word Timing Aligner, {all} in all.", speech.name));
        assert_eq!(loads(&brings[..1]), format!("Downloads {}, {}.", speech.name, format_bytes(speech.size())));
        let at = |first: Value, second: Value| {
            let id = |i: usize, mut shown: Value| {
                shown["id"] = json!(brings[i].id);
                shown
            };
            arriving(&json!({"models":[id(1, second), id(0, first)]}), &brings)
        };
        let (here, absent) = (json!({"state":"ready"}), json!({"state":"absent"}));
        let coming = json!({"state":"downloading","downloadedBytes":13_000_000});
        let first = Arriving::Coming(format!("Downloading {} — 13 MB of {all}", speech.name));
        assert_eq!(at(coming.clone(), absent.clone()), first);
        let done = format_bytes(speech.size() + 13_000_000);
        let second = Arriving::Coming(format!("Downloading Word Timing Aligner — {done} of {all}"));
        assert_eq!(at(here.clone(), coming), second);
        let failed = json!({"state":"error","error":"No network."});
        assert_eq!(at(here.clone(), failed), Arriving::Failed("Word Timing Aligner: No network.".into()));
        assert_eq!(at(absent.clone(), absent), Arriving::Stopped);
        assert_eq!(at(here.clone(), here), Arriving::Here);
    }
    #[test]
    fn only_selected_clips_with_media_are_captionable() {
        let comp = json!({"layers":[
            {"id":"a","type":"video","name":"Interview","from":2,"dur":10,"d":{"asset":"m1","trim":3,"speed":{"v":2}}},
            {"id":"b","type":"text","name":"Title","from":0,"dur":5,"d":{}},
            {"id":"c","type":"audio","name":"VO","from":0,"dur":4,"d":{"asset":"m2","speed":{"v":1,"kf":[{"t":0,"v":1},{"t":2,"v":2}]}}},
            {"id":"d","type":"audio","name":"Empty","from":0,"dur":4,"d":{}}
        ]});
        let ids: Vec<String> = ["a", "b", "c", "d"].map(String::from).into();
        let found = targets(&comp, &ids);
        assert_eq!(
            found.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(),
            ["Interview", "VO"]
        );
        assert_eq!(found[0].linear, Some((3., 2.)));
        assert_eq!(found[0].index, 0);
        assert_eq!(found[1].linear, None);
        let keyed = json!({"layers":[{"id":"a","type":"video","name":"A","from":0,"dur":4,
            "d":{"asset":"m1","trim":{"v":0,"kf":[{"t":0,"v":0},{"t":4,"v":10}]}}}]});
        assert_eq!(targets(&keyed, &["a".into()])[0].linear, None, "its trim is read at each time");
        assert!(targets(&comp, &["b".into()]).is_empty());
    }
    /// A vertical composition's captions are cut for short lines: w188's
    /// TikTok cut wrapped a 16:9-length cue to five lines across a face.
    #[test]
    fn a_vertical_composition_gets_short_caption_lines() {
        let text = "Well, I do wonder, you know, when it's, I don't know if you actually \
            put head to pillow when you're in space";
        let words: Vec<CaptionWord> = text
            .split_whitespace()
            .enumerate()
            .map(|(i, t)| CaptionWord {
                text: t.into(),
                start: i as f64 * 0.3,
                end: i as f64 * 0.3 + 0.25,
            })
            .collect();
        let comp = json!({"w":1080,"h":1920,"layers":[
            {"id":"a","type":"video","name":"Talk","from":0,"dur":10,"d":{"asset":"m1"}}]});
        let found = targets(&comp, &["a".into()]);
        let cues = segment_words(&words, segment_options(found[0].aspect), &mut || "c".into());
        assert!(cues.len() >= 3, "{cues:?}");
        for cue in &cues {
            assert!(
                pm_captions::display_length(&cue.text) <= 2 * 20 + 20 / 8,
                "{}",
                cue.text
            );
        }
        assert_eq!(segment_options(16. / 9.), SegmentOptions::default());
    }
}
