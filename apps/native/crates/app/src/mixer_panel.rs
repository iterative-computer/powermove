//! Window ▸ Panels ▸ Mixer (S097) over pm-services `surface_backing::mixer`:
//! a strip per top-level layer that carries sound, Master pinned first. Meters
//! read the engine's level taps of what is heard and run the backing's
//! ballistics; they sample only while the panel is painted. Levels, mute and
//! the level keyframe write the document as today's mixer does; Solo is the
//! engine's monitor solo, a listening aid that is never saved.
//!
//! Each strip shows its audio effects as insert slots (a click bypasses one;
//! a dynamics effect's slot shows the gain it takes off) and its pan (the
//! Channels effect's, added on the first pan). Master reads its integrated
//! loudness and true peak as it plays. The quick fixes for the selected clip
//! lead the strips (`crate::audio_fixes`). Properties edits the same chains.
use pm_environment::here;
use crate::session::Controller;
use gpui::{prelude::*, *};
use pm_engine_service::audio::GainPreview;
use pm_kernel::{Call, Caller, Command, Published, Reply, Request, WriteBody};
use pm_services::surface_backing::mixer::{
    self as backing, Kind, Listening, Meter, MixerSource, Silence, Strip,
};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    time::{Duration, Instant},
};

const TICK: Duration = Duration::from_millis(33);
const HIDDEN: Duration = Duration::from_secs(1);
// The fader's law, shared with the timeline's level line.
pub use pm_panel_timeline::level::{DETENT_DB, MARKS, fader_db, fader_position, format_db};
/// `levelLabel`: the Undo step a level edit is named for.
fn level_label(strip: Option<&Strip>) -> &'static str {
    match strip {
        None => "Master level",
        Some(s) if s.kind == Kind::Audio => "Gain",
        Some(_) => "Audio gain",
    }
}
/// The backing's command objects (today's edit commands) as kernel commands.
fn kernel_command(command: &Value) -> Option<Command> {
    use pm_kernel::commands::{comps::CompPatch, layers::LayerPatch, properties::SetProperty};
    let target = || command["target"].as_str().map(str::to_owned);
    let model = |v: &Value| pm_model::json::parse(&v.to_string()).ok();
    Some(match command["type"].as_str()? {
        "set_composition" => pm_kernel::CompCommand::Set {
            patch: Box::new(CompPatch {
                audio_gain: command["patch"]["audioGain"].as_f64(),
                ..Default::default()
            }),
        }
        .into(),
        "set_property" => {
            let mut set = SetProperty::new(
                target()?,
                command["path"].as_str()?,
                model(&command["value"])?,
                command["time"].as_f64()?,
            );
            set.preserve_hand_edits = command["preserveHandEdits"] != false;
            pm_kernel::PropertyCommand::Set(set).into()
        }
        "set_content" => {
            let pm_model::Value::Object(patch) = model(&command["patch"])? else {
                return None;
            };
            pm_kernel::ContentCommand::Set {
                layer_id: target()?,
                patch,
                time: command["time"].as_f64().unwrap_or(0.),
            }
            .into()
        }
        "set_layer" => pm_kernel::LayerCommand::Set {
            layer_id: target()?,
            patch: LayerPatch {
                visible: command["patch"]["visible"].as_bool(),
                ..Default::default()
            },
        }
        .into(),
        _ => return None,
    })
}

/// A drag of one strip's fader (`None`: Master). The knob and readout
/// follow the pointer; the release writes the level as one Undo step.
struct Drag {
    strip: Option<Strip>,
    at: f64,
    gain: f64,
    gesture: u64,
}

impl Drag {
    fn command(&self) -> Option<Command> {
        kernel_command(&backing::level_command(self.strip.as_ref(), self.gain, self.at).ok()?)
    }
}

#[derive(Default)]
pub struct State {
    painted: Option<Instant>,
    running: bool,
    /// The open composition's layers and every composition, as JSON, for
    /// the revision they were read at.
    pub(crate) cache: Option<(u64, u64, Value, BTreeMap<String, Value>)>,
    meters: HashMap<String, [Meter; 2]>,
    master: [Meter; 2],
    sampled: Option<Instant>,
    listening: Listening,
    heard: Vec<String>,
    rails: HashMap<String, Bounds<Pixels>>,
    drag: Option<Drag>,
    cancelled_press: bool,
    /// The document and revision last drawn.
    drawn: Option<(u64, u64)>,
    /// A pan drag in progress.
    pan: Option<PanDrag>,
    /// The quick fixes' state (`crate::audio_fixes`).
    pub(crate) fixes: crate::audio_fixes::State,
}

/// A pan drag: the strip's layer, its Channels effect (`None`: added on
/// release), where the press was, the pan it started from and the pan shown.
struct PanDrag {
    layer: String,
    effect: Option<String>,
    x: Pixels,
    from: f64,
    pan: f64,
}

/// The most insert slots a strip shows; a longer chain's last slot counts
/// the rest.
const SLOTS: usize = 6;

/// The shortest fader travel a strip gives way to: a short-throw fader
/// still reads +12, 0, −20 and −60 on its scale and sets a level to a
/// tenth of a dB near unity. Secondary rows give way before it does.
pub(crate) const LEAST_TRAVEL: f32 = 64.;
/// The travel insert slots leave the fader: about a console's short fader,
/// every mark of the scale apart, before a chain's slots take any height.
pub(crate) const EASY_TRAVEL: f32 = 160.;
/// The scale's marks by how long they stay as the fader shortens: unity,
/// then the ends, then the in-betweens.
const MARK_ORDER: [f64; 9] = [0., 12., -60., -20., -6., -40., 6., -12., -30.];

/// One line of text at `size`, as the strip sets it.
fn line(t: &pm_design::Tokens, size: f32) -> f32 {
    (size * t.typography.dense_leading).round()
}

/// How a strip spends the panel's height: what every strip keeps (its
/// level readout, the fader, Mute and Solo, its name), then its pan (or
/// Master's loudness) while the fader keeps [`LEAST_TRAVEL`], then insert
/// slots while it keeps [`EASY_TRAVEL`]; the fader takes the rest.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Layout {
    pub pan: bool,
    pub slots: usize,
    /// The fader's travel: the rail the knob's centre runs, in points.
    pub travel: f32,
}

impl Layout {
    /// For a panel body `height` points tall whose longest chain wants
    /// `wanted` slots.
    pub(crate) fn of(height: f32, wanted: usize, t: &pm_design::Tokens) -> Self {
        let (m, ty) = (&t.metrics, &t.typography);
        let small = line(t, ty.minimum);
        // The row's inset above and below, the readout, the scale's end
        // labels standing half out of the rail at either end, Mute and Solo,
        // the name, and the gaps between those four rows.
        let kept = m.gap * 2. + line(t, ty.body) + small + m.hit + small + m.gap * 3.;
        let mut travel = height - kept;
        let pan = travel - (small + m.gap) >= LEAST_TRAVEL;
        let mut slots = 0;
        if pan {
            travel -= small + m.gap;
            while slots < wanted.min(SLOTS) {
                // The first slot brings the slots' gap to the pan row.
                let cost = small + if slots == 0 { m.gap } else { 2. };
                if travel - cost < EASY_TRAVEL {
                    break;
                }
                travel -= cost;
                slots += 1;
            }
        }
        Self {
            pan,
            slots,
            travel: travel.max(0.),
        }
    }
}

/// The scale marks a fader of `travel` points shows, top down: no label
/// stands closer to another than a label's `height`, and 0 dB always shows.
pub(crate) fn marks(travel: f32, height: f32) -> Vec<(f64, f64)> {
    let mut shown: Vec<(f64, f64)> = vec![];
    for db in MARK_ORDER {
        let Some(&(_, at)) = MARKS.iter().find(|(mark, _)| *mark == db) else {
            continue;
        };
        if shown
            .iter()
            .all(|(_, p)| (p - at).abs() * f64::from(travel) >= f64::from(height))
        {
            shown.push((db, at));
        }
    }
    shown.sort_by(|a, b| b.1.total_cmp(&a.1));
    shown
}

/// One line of `text` that fades out over its last points when it runs past
/// its room, as the timeline's labels do, rather than ending in an ellipsis.
fn faded_line(text: SharedString, size: f32, color: u32, height: f32) -> Canvas<()> {
    canvas(
        |_, _, _| (),
        move |bounds, _, window, cx| {
            let run = TextRun {
                len: text.len(),
                font: window.text_style().font(),
                color: rgb_to_hsla(rgb(color)),
                background_color: None,
                underline: None,
                strikethrough: None,
                letter_spacing: None,
            };
            let (size, height) = (px(size), px(height));
            let mut line = window
                .text_system()
                .shape_line(text.clone(), size, std::slice::from_ref(&run));
            let room = f32::from(bounds.size.width);
            if f32::from(line.width) > room {
                let x = |i: usize| {
                    line.platform_layout
                        .caret_bounds(CaretPosition::attached_to_next_cluster(i), height)
                        .map_or(0., |b| f32::from(b.origin.x))
                };
                let spans: Vec<_> = text
                    .char_indices()
                    .map(|(i, c)| (i..i + c.len_utf8(), x(i), x(i + c.len_utf8())))
                    .collect();
                let Some(fades) = crate::timeline_surface::tail_fade(
                    &spans,
                    room,
                    crate::timeline_surface::NAME_FADE,
                    1,
                ) else {
                    return;
                };
                let runs: Vec<TextRun> = fades
                    .into_iter()
                    .map(|(range, alpha)| TextRun {
                        len: range.len(),
                        color: run.color.opacity(alpha),
                        ..run.clone()
                    })
                    .collect();
                line = window.text_system().shape_line(text.clone(), size, &runs);
            }
            let origin = point(
                bounds.origin.x,
                bounds.origin.y + (bounds.size.height - height) / 2.,
            );
            window.with_content_mask(
                Some(ContentMask {
                    bounds,
                    ..Default::default()
                }),
                |window| {
                    let _ = line.paint(origin, height, TextAlign::Left, None, window, cx);
                },
            );
        },
    )
}

/// Whether `text` at `size` runs past `room` points.
fn runs_past(text: &str, size: f32, room: f32, window: &Window) -> bool {
    let run = TextRun {
        len: text.len(),
        font: window.text_style().font(),
        color: Hsla::default(),
        background_color: None,
        underline: None,
        strikethrough: None,
        letter_spacing: None,
    };
    let line = window
        .text_system()
        .shape_line(text.to_owned().into(), px(size), &[run]);
    f32::from(line.width) > room
}

/// An audio effect of a strip's chain.
#[derive(Clone, Debug)]
pub(crate) struct Insert {
    pub id: String,
    pub kind: String,
    pub label: String,
    pub on: bool,
}

/// A strip's chain as the cache holds it: its effects, the Channels
/// effect's id and pan at the playhead, and the layer's sound role.
#[derive(Clone, Debug, Default)]
pub(crate) struct Chain {
    pub inserts: Vec<Insert>,
    pub pan: Option<(String, f64)>,
    pub role: Option<String>,
}

/// The label of an audio effect type (its definition's).
fn effect_label(kind: &str) -> String {
    static LABELS: std::sync::OnceLock<HashMap<String, String>> = std::sync::OnceLock::new();
    LABELS
        .get_or_init(|| {
            pm_fx_defs::audio::definitions()
                .into_iter()
                .map(|d| (d.id, d.label))
                .collect()
        })
        .get(kind)
        .cloned()
        .unwrap_or_else(|| kind.to_owned())
}

/// The effects of an `audioFx` chain.
pub(crate) fn inserts(chain: &Value) -> Vec<Insert> {
    chain
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|e| {
            let kind = e["type"].as_str()?.to_owned();
            Some(Insert {
                id: e["id"].as_str()?.to_owned(),
                label: effect_label(&kind),
                on: e["on"] != false && e["on"]["v"] != false,
                kind,
            })
        })
        .collect()
}

/// A pan as a mixer reads it: C, L 30, R 30.
fn format_pan(pan: f64) -> String {
    let n = pan.round();
    if n == 0. {
        "C".into()
    } else if n < 0. {
        format!("L{}", -n)
    } else {
        format!("R{n}")
    }
}

/// A plain JSON object as a model map.
pub(crate) fn model_map(v: &Value) -> pm_model::Map {
    match pm_model::json::parse(&v.to_string()) {
        Ok(pm_model::Value::Object(map)) => map,
        _ => pm_model::Map::new(),
    }
}

pub fn panel(
    v: &mut Controller,
    id: &str,
    bounds: pm_shell::layout::Rect,
    window: &mut Window,
    cx: &mut Context<Controller>,
) -> Option<AnyElement> {
    (id == "mixer").then(|| render(v, bounds, window, cx))
}

/// Values of the open composition at `time` through the kernel's evaluator.
struct Source<'a> {
    published: &'a Published,
    layers: &'a [Value],
    fps: f64,
    mirror: std::cell::RefCell<pm_kernel::QueryMirror>,
}
impl MixerSource for Source<'_> {
    fn evaluate(
        &self,
        layer: &Value,
        raw: &Value,
        time: f64,
        path: &str,
    ) -> pm_services::Result<Value> {
        if !raw.get("kf").is_some_and(Value::is_array) {
            return Ok(raw.clone());
        }
        let index = self.layers.iter().position(|l| l["id"] == layer["id"]);
        let open = self.published.snapshot.open_comp();
        let query = json!({"op":"evP","comp":open,"open":open,"layer":index,"t":time,"key":path,"prop":raw});
        let value = pm_model::json::parse(&query.to_string())
            .ok()
            .and_then(|q| self.mirror.borrow_mut().queries().query(&q).ok())
            .map(|v| pm_model::json::to_canonical_string(&v));
        Ok(value
            .and_then(|v| serde_json::from_str(&v).ok())
            .unwrap_or_else(|| raw["v"].clone()))
    }
    fn key_at(&self, layer: &Value, raw: &Value, time: f64) -> pm_services::Result<bool> {
        let local = ((time - layer["from"].as_f64().unwrap_or(0.)) * self.fps).round() / self.fps;
        let half = 0.5 / self.fps;
        Ok(raw["kf"].as_array().is_some_and(|keys| {
            keys.iter()
                .any(|k| k["t"].as_f64().is_some_and(|t| (t - local).abs() < half))
        }))
    }
    fn group_ancestors(&self, layer: &Value) -> pm_services::Result<Vec<Value>> {
        let mut out = vec![];
        let mut next = layer["group"].as_str();
        while let Some(id) = next {
            let Some(group) = self.layers.iter().find(|l| l["id"] == id) else {
                break;
            };
            if out.iter().any(|g: &Value| g["id"] == id) {
                break;
            }
            out.push(group.clone());
            next = group["group"].as_str();
        }
        Ok(out)
    }
}

impl Controller {
    /// The strips and the Master level at the playhead, from the cached JSON
    /// of the current revision.
    fn mixer_strips(&mut self) -> Option<(Vec<Strip>, f64)> {
        let published = self.published.clone()?;
        let stamp = (published.snapshot.doc_id, published.revision());
        if self
            .mixer
            .cache
            .as_ref()
            .is_none_or(|c| (c.0, c.1) != stamp)
        {
            let root = published.snapshot.root()?;
            let open = published.snapshot.open_comp();
            let comp = pm_kernel::model::comp_node(root, open.as_deref()).unwrap_or(root);
            let wire = |n: &pm_model::Node| -> Option<Value> {
                serde_json::from_str(&pm_model::json::to_canonical_string(&n.to_value())).ok()
            };
            let comp = wire(comp)?;
            let comps = root
                .get("comps")
                .and_then(wire)
                .and_then(|c| serde_json::from_value(c).ok())
                .unwrap_or_default();
            self.mixer.cache = Some((stamp.0, stamp.1, comp, comps));
        }
        let (_, _, comp, comps) = self.mixer.cache.as_ref()?;
        let time = self.time();
        let source = Source {
            published: &published,
            layers: comp["layers"].as_array().map(Vec::as_slice).unwrap_or(&[]),
            fps: comp["fps"].as_f64().filter(|f| *f > 0.).unwrap_or(30.),
            mirror: std::cell::RefCell::new(pm_kernel::QueryMirror::new(&published)),
        };
        let strips = backing::strips(comp, comps, &source, time).ok()?;
        let master = backing::clamp_gain(comp["audioGain"].as_f64().unwrap_or(1.));
        Some((strips, master))
    }

    /// Every top-level layer's chain (by id) and the master's (`""`), from
    /// the cached JSON; pans at the playhead.
    pub(crate) fn mixer_chains(&mut self) -> HashMap<String, Chain> {
        let time = self.time();
        let (Some(published), Some((_, _, comp, _))) =
            (self.published.clone(), self.mixer.cache.as_ref())
        else {
            return HashMap::new();
        };
        let layers = comp["layers"].as_array().map(Vec::as_slice).unwrap_or(&[]);
        let source = Source {
            published: &published,
            layers,
            fps: comp["fps"].as_f64().filter(|f| *f > 0.).unwrap_or(30.),
            mirror: std::cell::RefCell::new(pm_kernel::QueryMirror::new(&published)),
        };
        let mut chains: HashMap<String, Chain> = layers
            .iter()
            .filter_map(|layer| {
                let id = layer["id"].as_str()?.to_owned();
                let pan = layer["audioFx"].as_array().into_iter().flatten().find_map(|e| {
                    (e["type"] == pm_fx_defs::audio::CHANNEL).then(|| {
                        let fid = e["id"].as_str().unwrap_or_default().to_owned();
                        let raw = &e["p"]["pan"];
                        let pan = source
                            .evaluate(layer, raw, time, &format!("{fid}.pan"))
                            .ok()
                            .and_then(|v| v.as_f64().or_else(|| v["v"].as_f64()))
                            .unwrap_or(0.);
                        (fid, pan)
                    })
                });
                Some((
                    id,
                    Chain {
                        inserts: inserts(&layer["audioFx"]),
                        pan,
                        role: layer["audioRole"].as_str().map(str::to_owned),
                    },
                ))
            })
            .collect();
        chains.insert(
            String::new(),
            Chain {
                inserts: inserts(&comp["audioFx"]),
                ..Default::default()
            },
        );
        chains
    }

    /// Bypass one effect of a strip's chain, or turn it back on (`layer`
    /// `None`: the master bus).
    fn mixer_bypass(&mut self, layer: Option<String>, insert: &Insert, cx: &mut Context<Self>) {
        let on = !insert.on;
        let label = if on {
            "Turn On Audio Effect"
        } else {
            "Bypass Audio Effect"
        };
        let command: Command = match layer {
            Some(layer) => pm_kernel::PropertyCommand::Set(
                pm_kernel::commands::properties::SetProperty::new(
                    layer,
                    format!("{}.$enabled", insert.id),
                    pm_model::Value::Bool(on),
                    self.time(),
                ),
            )
            .into(),
            None => {
                let Some(mut chain) = self.mixer.cache.as_ref().map(|c| c.2["audioFx"].clone())
                else {
                    return;
                };
                for e in chain.as_array_mut().into_iter().flatten() {
                    if e["id"] == insert.id.as_str() {
                        e["on"] = json!(on);
                    }
                }
                let Ok(chain) = pm_model::json::parse(&chain.to_string()) else {
                    return;
                };
                pm_kernel::CompCommand::Set {
                    patch: Box::new(pm_kernel::commands::comps::CompPatch {
                        audio_fx: Some(chain),
                        ..Default::default()
                    }),
                }
                .into()
            }
        };
        self.mixer_apply(label, vec![command], cx);
    }

    /// The pan drag's release: the pan as one Undo step (the Channels effect
    /// added when the strip had none).
    fn mixer_pan_release(&mut self, cx: &mut Context<Self>) {
        let Some(drag) = self.mixer.pan.take() else {
            return;
        };
        let pan = drag.pan.round();
        if pan == drag.from.round() {
            cx.notify();
            return;
        }
        let command: Command = match drag.effect {
            Some(effect) => pm_kernel::PropertyCommand::Set(
                pm_kernel::commands::properties::SetProperty::new(
                    drag.layer,
                    format!("{effect}.pan"),
                    model_number(pan),
                    self.time(),
                ),
            )
            .into(),
            None => {
                let Some(add) = pm_kernel::commands::effects::add_audio_effect(
                    &drag.layer,
                    pm_fx_defs::audio::CHANNEL,
                    model_map(&json!({ "pan": pan })),
                    None,
                ) else {
                    return;
                };
                pm_kernel::commands::effects::EffectCommand::Add(Box::new(add)).into()
            }
        };
        self.mixer_apply("Pan", vec![command], cx);
    }

    /// One edit as one Undo step.
    pub(crate) fn mixer_apply(&mut self, label: &str, commands: Vec<Command>, cx: &mut Context<Self>) {
        self.mixer_write(label, commands, None, cx);
    }

    fn mixer_write(
        &mut self,
        label: &str,
        commands: Vec<Command>,
        gesture: Option<u64>,
        cx: &mut Context<Self>,
    ) {
        let Some(session) = &self.session else {
            if let Some(gesture) = gesture {
                self.audio_gain_preview(GainPreview::Finish {
                    gesture,
                    revision: None,
                });
            }
            return;
        };
        let revision = self.published.as_ref().map(|p| p.revision());
        let call = Call::Transact {
            label: Some(label.into()),
            expected_revision: revision,
            body: WriteBody::Commands(commands),
        };
        let pending = self
            .kernel
            .call(&session.project, Request::new(Caller::native(), call));
        cx.spawn(async move |this, cx| {
            let result = pending.await;
            let _ = this.update(cx, |v, cx| {
                if let Some(gesture) = gesture {
                    let revision = match &result {
                        Some(Ok(ack)) if !matches!(ack.reply, Reply::Throw(_)) => {
                            Some(ack.revision)
                        }
                        _ => None,
                    };
                    v.audio_gain_preview(GainPreview::Finish { gesture, revision });
                }
                match result {
                    Some(Ok(ack)) => {
                        if let Reply::Throw(e) = ack.reply {
                            v.message = e.to_string();
                        }
                        cx.notify();
                    }
                    _ => {
                        v.message = "Couldn’t change the level".into();
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    fn mixer_drag_to(&mut self, key: &str, y: Pixels, snap: bool, cx: &mut Context<Self>) {
        let Some(rail) = self.mixer.rails.get(key).copied() else {
            return;
        };
        let height = f32::from(rail.size.height).max(1.);
        let position = (f32::from(rail.bottom() - y) / height).clamp(0., 1.) as f64;
        let mut db = fader_db(position);
        if snap && db.abs() < DETENT_DB {
            db = 0.;
        }
        let Some(drag) = self.mixer.drag.as_mut() else {
            return;
        };
        drag.gain = backing::db_to_gain(db);
        if let Some(command) = drag.command() {
            let gesture = drag.gesture;
            self.audio_gain_preview(GainPreview::Sample {
                gesture,
                base_revision: None,
                commands: vec![command],
            });
        }
        cx.notify();
    }

    fn mixer_release(&mut self, cx: &mut Context<Self>) {
        let Some(drag) = self.mixer.drag.take() else {
            return;
        };
        if let Some(command) = drag.command() {
            self.mixer_write(
                level_label(drag.strip.as_ref()),
                vec![command],
                Some(drag.gesture),
                cx,
            );
        } else {
            self.audio_gain_preview(GainPreview::Finish {
                gesture: drag.gesture,
                revision: None,
            });
        }
        cx.notify();
    }

    pub(crate) fn mixer_cancel(&mut self, cx: &mut Context<Self>) -> bool {
        if self.mixer.pan.take().is_some() {
            cx.notify();
            return true;
        }
        let Some(drag) = self.mixer.drag.take() else {
            return false;
        };
        self.audio_gain_preview(GainPreview::Finish {
            gesture: drag.gesture,
            revision: None,
        });
        cx.notify();
        true
    }

    /// The engine hears exactly the soloed strips (or every strip).
    fn mixer_monitor(&mut self) {
        let heard: Vec<String> = self.mixer.listening.solo.iter().cloned().collect();
        if heard != self.mixer.heard {
            if let Some(viewer) = &self.viewer {
                let _ = viewer.monitor_solo(heard.clone());
            }
            self.mixer.heard = heard;
        }
    }

    /// Meter ballistics from the engine's latest levels.
    fn mixer_sample(&mut self, strips: &[Strip]) {
        let now = Instant::now();
        let dt = self
            .mixer
            .sampled
            .map_or(0., |at| now.duration_since(at).as_secs_f64());
        self.mixer.sampled = Some(now);
        let status = self.viewer.as_ref().map(|viewer| viewer.status());
        let levels = status.as_ref().and_then(|s| s.levels.as_ref());
        let playing = status.as_ref().is_some_and(|s| {
            s.clock
                .is_some_and(|c| c.state == pm_protocol::clock::TransportState::Playing)
        });
        let step = |meters: &mut [Meter; 2], peak: &[f32], rms: &[f32]| {
            for (i, meter) in meters.iter_mut().enumerate() {
                // Mono feeds both sides, as the taps upmix it.
                let pick = |v: &[f32]| v.get(i).or(v.first()).copied().unwrap_or(0.) as f64;
                let (p, r) = if playing {
                    (pick(peak), pick(rms))
                } else {
                    (0., 0.)
                };
                let _ = meter.step(p, r, dt);
            }
        };
        let master = levels.map(|l| (l.master.peak.clone(), l.master.rms.clone()));
        let (peak, rms) = master.unwrap_or_default();
        step(&mut self.mixer.master, &peak, &rms);
        let ids: BTreeSet<String> = strips.iter().map(|s| s.id.clone()).collect();
        self.mixer.meters.retain(|id, _| ids.contains(id));
        for strip in strips {
            let tap = levels.and_then(|l| l.strips.iter().find(|s| s.id == strip.id));
            let (peak, rms) = tap.map_or((vec![], vec![]), |t| {
                (t.levels.peak.clone(), t.levels.rms.clone())
            });
            step(
                self.mixer.meters.entry(strip.id.clone()).or_default(),
                &peak,
                &rms,
            );
        }
    }
}

/// A number as a model value.
pub(crate) fn model_number(n: f64) -> pm_model::Value {
    pm_model::json::parse(&json!(n).to_string()).unwrap_or(pm_model::Value::Null)
}

/// Ticks while the panel is painted; ends itself (and the monitor solo,
/// which belongs to an open Mixer) once it isn't.
fn start(cx: &mut Context<Controller>) {
    cx.spawn(async move |this, cx| {
        loop {
            cx.background_executor().timer(TICK).await;
            let alive = this.update(cx, |v, cx| {
                if v.mixer.painted.is_none_or(|p| p.elapsed() > HIDDEN) {
                    v.mixer.running = false;
                    v.mixer.listening.panel_shown = false;
                    v.mixer.listening.solo.clear();
                    v.mixer_cancel(cx);
                    v.mixer_monitor();
                    return false;
                }
                let moving = v
                    .mixer
                    .meters
                    .values()
                    .chain(std::iter::once(&v.mixer.master))
                    .flatten()
                    .any(|m| m.peak_db > -119. || m.hold_db > -119.);
                let playing = v.viewer.as_ref().is_some_and(|viewer| {
                    viewer
                        .status()
                        .clock
                        .is_some_and(|c| c.state == pm_protocol::clock::TransportState::Playing)
                });
                let stamp = v
                    .published
                    .as_ref()
                    .map(|p| (p.snapshot.doc_id, p.revision()));
                // An edit, undo or another panel's change redraws the strips.
                if playing || moving || stamp != v.mixer.drawn {
                    cx.notify();
                }
                true
            });
            if !matches!(alive, Ok(true)) {
                break;
            }
        }
    })
    .detach();
}

fn render(
    v: &mut Controller,
    bounds: pm_shell::layout::Rect,
    window: &mut Window,
    cx: &mut Context<Controller>,
) -> AnyElement {
    // The panel's own look: its `panel:mixer` scope over the window's.
    let t = v.host.borrow().tokens.panel("mixer");
    v.mixer.painted = Some(Instant::now());
    v.mixer.drawn = v
        .published
        .as_ref()
        .map(|p| (p.snapshot.doc_id, p.revision()));
    v.mixer.listening.panel_shown = true;
    if !v.mixer.running {
        v.mixer.running = true;
        start(cx);
    }
    let height = (bounds.h - t.metrics.header).max(0.);
    let Some((strips, master)) = v.mixer_strips().filter(|(s, _)| !s.is_empty()) else {
        return div()
            .w_full()
            .h(px(height))
            .child(pm_shell::view::empty_state(
                &t,
                "No Audio",
                "No audio in this composition.",
            ))
            .into_any_element();
    };
    let ids: BTreeSet<String> = strips.iter().map(|s| s.id.clone()).collect();
    v.mixer.listening.reconcile(&ids);
    v.mixer_monitor();
    v.mixer_sample(&strips);
    let selected: BTreeSet<String> = v
        .published
        .as_ref()
        .map(|p| p.selection.layers().iter().cloned().collect())
        .unwrap_or_default();
    let m = &t.metrics;
    let this = cx.entity();
    // The strips fill the panel's height at their own width, from the
    // leading edge, and scroll sideways once they outrun the panel; Master
    // follows them, apart by whitespace, and never scrolls, so it stands at
    // the trailing edge when they overflow (as v1).
    let mut row = div()
        .id("mixer-strips")
        .flex_initial()
        .min_w_0()
        .h_full()
        .flex()
        .flex_row()
        .gap(px(m.border * 2.))
        .py(px(m.gap))
        .pl(px(m.gap))
        .overflow_x_scroll();
    // A live drag follows the pointer anywhere in the window and always
    // sees its release, as the gizmos do.
    if v.mixer.drag.is_some()
        || v.mixer.pan.is_some()
        || v.mixer.fixes.sliding()
        || v.mixer.cancelled_press
    {
        let this = this.clone();
        row = row.child(
            canvas(
                |_, _, _| (),
                move |_, _, window, _| {
                    let pressed = this.clone();
                    window.on_mouse_event(move |e: &MouseDownEvent, phase, _, cx| {
                        if phase != DispatchPhase::Capture {
                            return;
                        }
                        pressed.update(cx, |v, cx| {
                            if e.button == MouseButton::Left {
                                v.mixer.cancelled_press = false;
                            } else if e.button == MouseButton::Right
                                && (v.mixer.cancelled_press || v.mixer_cancel(cx))
                            {
                                v.mixer.cancelled_press = true;
                                cx.stop_propagation();
                            }
                        });
                    });
                    let moved = this.clone();
                    window.on_mouse_event(move |e: &MouseMoveEvent, phase, _, cx| {
                        if phase == DispatchPhase::Capture {
                            moved.update(cx, |v, cx| {
                                if v.mixer.cancelled_press && e.pressed_button.is_some() {
                                    cx.stop_propagation();
                                    return;
                                }
                                if v.mixer.fixes.sliding() {
                                    v.fixes_slide_to(e.position.x, cx);
                                    return;
                                }
                                if let Some(pan) = v.mixer.pan.as_mut() {
                                    // A point a unit; Option for a fifth.
                                    let step = if e.modifiers.alt { 0.2 } else { 1. };
                                    pan.pan = (pan.from + f64::from(f32::from(e.position.x - pan.x)) * step)
                                        .clamp(-100., 100.);
                                    cx.notify();
                                    return;
                                }
                                let key = v.mixer.drag.as_ref().map(|d| {
                                    d.strip
                                        .as_ref()
                                        .map_or_else(|| "master".to_owned(), |s| s.id.clone())
                                });
                                if let Some(key) = key {
                                    v.mixer_drag_to(&key, e.position.y, !e.modifiers.alt, cx);
                                }
                            });
                        }
                    });
                    let released = this.clone();
                    window.on_mouse_event(move |e: &MouseUpEvent, phase, _, cx| {
                        if phase != DispatchPhase::Capture {
                            return;
                        }
                        released.update(cx, |v, cx| match e.button {
                            MouseButton::Right if v.mixer.cancelled_press => cx.stop_propagation(),
                            MouseButton::Left => {
                                if std::mem::take(&mut v.mixer.cancelled_press) {
                                    cx.stop_propagation();
                                } else if v.mixer.fixes.sliding() {
                                    v.fixes_release(cx);
                                } else if v.mixer.pan.is_some() {
                                    v.mixer_pan_release(cx);
                                } else {
                                    v.mixer_release(cx);
                                }
                            }
                            _ => {}
                        });
                    });
                },
            )
            .absolute()
            .size_0(),
        );
    }
    let mut chains = v.mixer_chains();
    // Insert slots, then the pan row, give way to the fader.
    let wanted = chains.values().map(|c| c.inserts.len()).max().unwrap_or(0);
    let layout = Layout::of(height, wanted, &t);
    // The quick fixes lead the strips when the panel has room for both.
    let fixes = (bounds.w >= m.column_least + m.channel_strip * 4.)
        .then(|| crate::audio_fixes::column(v, &strips, &chains, &t, window, cx));
    for strip in strips {
        let on = selected.contains(&strip.id);
        let gain = strip.gain;
        let chain = chains.remove(&strip.id).unwrap_or_default();
        row = row.child(strip_view(
            v,
            Some(strip),
            gain,
            chain,
            layout,
            &t,
            on,
            this.clone(),
            window,
            cx,
        ));
    }
    let master_chain = chains.remove("").unwrap_or_default();
    let master = div()
        .flex_none()
        .h_full()
        .py(px(m.gap))
        .pl(px(m.inset))
        .pr(px(m.gap))
        .child(strip_view(
            v,
            None,
            master,
            master_chain,
            layout,
            &t,
            false,
            this.clone(),
            window,
            cx,
        ));
    div()
        .id("mixer")
        .w_full()
        .h(px(height))
        .flex()
        .flex_row()
        .children(fixes)
        .child(row)
        .child(master)
        .into_any_element()
}

#[allow(clippy::too_many_arguments)]
fn strip_view(
    v: &mut Controller,
    strip: Option<Strip>,
    gain: f64,
    chain: Chain,
    layout: Layout,
    t: &pm_design::Tokens,
    selected: bool,
    this: Entity<Controller>,
    window: &Window,
    cx: &mut Context<Controller>,
) -> AnyElement {
    let (c, m, ty) = (&t.colors, &t.metrics, &t.typography);
    let (small, body) = (line(t, ty.minimum), line(t, ty.body));
    let slots = layout.slots;
    let key = strip
        .as_ref()
        .map_or_else(|| "master".to_owned(), |s| s.id.clone());
    let name = strip
        .as_ref()
        .map_or("Master".to_owned(), |s| s.name.clone().unwrap_or_default());
    // A drag shows its own level until the kernel publishes it.
    let gain = match &v.mixer.drag {
        Some(d) if d.strip.as_ref().map(|s| &s.id) == strip.as_ref().map(|s| &s.id) => d.gain,
        _ => gain,
    };
    let db = backing::gain_to_db(gain);
    let meters = match &strip {
        Some(s) => v.mixer.meters.get(&s.id).cloned().unwrap_or_default(),
        None => v.mixer.master.clone(),
    };
    let clipped = meters.iter().any(|m| m.clipped);
    let quiet = strip.as_ref().and_then(|s| {
        if s.muted {
            Some("Muted")
        } else {
            match s.silence {
                Some(Silence::Off) => Some("Switched off on the timeline"),
                Some(Silence::Remap) => Some("Time remapping mutes the sound"),
                Some(Silence::TimelineSolo) => Some("Silenced by a soloed layer"),
                None => (!v.mixer.listening.solo.is_empty()
                    && !v.mixer.listening.solo.contains(&s.id))
                .then_some("Silenced by solo"),
            }
        }
    });
    let locked = strip.as_ref().is_some_and(|s| s.locked);
    // The unlit channel (meter, rail, clip light): a visible channel on paper,
    // a quiet one in the dark (v1), as steps of the one ink.
    let channel = pm_shell::kit::ink(
        c.text,
        if t.scheme == pm_design::Scheme::Light {
            t.translucency.selected
        } else {
            t.translucency.hover
        },
    );
    let ink = if quiet.is_some() { c.muted } else { c.text };
    let tabular = || FontFeatures(std::sync::Arc::new(vec![("tnum".into(), 1)]));

    // Level keyframe diamond (none on Master).
    let diamond = match &strip {
        Some(s) => {
            let s2 = s.clone();
            let label = if s.key_at_time {
                format!("Remove {name} level keyframe")
            } else {
                format!("Add {name} level keyframe")
            };
            div()
                .id(SharedString::from(format!("{key}-key")))
                .role(Role::Button)
                .aria_label(label)
                .size(px(m.keyframe))
                // As v1: the level's diamond shows under the pointer, or
                // when the level is animated.
                .when(!s.animated, |d| {
                    d.opacity(0.)
                        .group_hover_style(SharedString::from(format!("{key}-strip-group")), |s| {
                            s.opacity(1.)
                        })
                })
                .child({
                    let (edge, fill) = (
                        rgb(if s.animated { c.text } else { c.muted }),
                        (!s.key_at_time).then(|| rgb(c.panel)),
                    );
                    let inset = px(m.border * 1.5);
                    canvas(
                        |_, _, _| (),
                        move |bounds, _, window, _| {
                            diamond(bounds, edge, window);
                            if let Some(fill) = fill {
                                let inner = Bounds {
                                    origin: bounds.origin + point(inset, inset),
                                    size: size(
                                        bounds.size.width - inset * 2.,
                                        bounds.size.height - inset * 2.,
                                    ),
                                };
                                diamond(inner, fill, window);
                            }
                        },
                    )
                    .size_full()
                })
                .when(!locked, |d| {
                    d.on_click(cx.listener(move |v, _, _, cx| {
                        let command = pm_kernel::KeyframeCommand::Toggle {
                            layer_id: s2.id.clone(),
                            channel: format!("c.{}", s2.gain_key()),
                            time: v.time(),
                            key_id: pm_kernel::new_id("k"),
                            value: None,
                        };
                        v.mixer_apply(level_label(Some(&s2)), vec![command.into()], cx);
                    }))
                })
                .into_any_element()
        }
        None => div().size(px(m.keyframe)).into_any_element(),
    };

    // The level's keyframe diamond leads its readout on one row; the same
    // room after it keeps the readout centred over the strip.
    let readout = div()
        .flex_none()
        .h(px(body))
        .flex()
        .items_center()
        .justify_center()
        .gap(px(2.))
        .child(diamond)
        .child(
            div()
                .id(SharedString::from(format!("{key}-readout")))
                .aria_label(format!("{name} level in decibels"))
                .flex()
                .gap(px(2.))
                .text_size(px(ty.body))
                .line_height(px(body))
                .font_features(tabular())
                .text_color(rgb(ink))
                .child(format_db(db))
                .child(div().text_color(rgb(c.muted)).child("dB")),
        )
        .child(div().flex_none().size(px(m.keyframe)));

    // Meters: a stereo pair on the fader's own scale.
    let bar = |meter: &Meter| {
        let level = fader_position(meter.peak_db) as f32;
        let hold = fader_position(meter.hold_db) as f32;
        let colour = if meter.peak_db > 0. {
            c.danger
        } else if meter.peak_db > -12. {
            c.warning
        } else {
            c.success
        };
        div()
            .relative()
            .w(px(m.gap))
            .h_full()
            .bg(channel)
            .child(
                div()
                    .absolute()
                    .bottom_0()
                    .w_full()
                    .h(relative(level))
                    .bg(rgb(if quiet.is_some() { c.muted } else { colour })),
            )
            .child(
                div()
                    .absolute()
                    .w_full()
                    .h(px(1.))
                    .bottom(relative(hold))
                    .bg(rgb(c.text)),
            )
    };
    // As many marks as stand apart at this travel, each label's line
    // centred on its mark as the knob's line is.
    let scale = marks(layout.travel, small)
        .into_iter()
        .fold(div().relative().h_full().w(px(m.hit)), |d, (mark, pos)| {
            d.child(
                div()
                    .absolute()
                    .bottom(relative(pos as f32))
                    .mb(px(-small / 2.))
                    .right_0()
                    .h(px(small))
                    .text_size(px(ty.minimum))
                    .line_height(px(small))
                    .font_features(tabular())
                    .text_color(rgb(if mark == 0. { c.text } else { c.muted }))
                    .child(if mark > 0. {
                        format!("+{mark}")
                    } else {
                        format!("{}", mark.abs())
                    }),
            )
        });
    // Fader: the whole column is the pointer target.
    let knob_at = fader_position(db) as f32;
    let rail_key = key.clone();
    let drag_strip = strip.clone();
    let fader = div()
        .id(SharedString::from(format!("{key}-fader")))
        .role(Role::Slider)
        .aria_label(format!("{name} level"))
        .relative()
        .w(px(m.hit))
        .h_full()
        .flex()
        .justify_center()
        .child(div().w(px(m.border * 2.)).h_full().bg(channel))
        .child(
            div()
                .absolute()
                .bottom(relative(knob_at))
                .mb(px(-m.fader_knob / 2.))
                .w(px(m.hit))
                .h(px(m.fader_knob))
                .rounded(px(m.inner_radius))
                .bg(rgb(c.floating))
                .border(px(m.border))
                .border_color(rgb(c.separator))
                .flex()
                .items_center()
                .child(div().w_full().h(px(1.)).bg(rgb(c.text))),
        )
        .child(
            canvas(
                {
                    let this = this.clone();
                    let key = rail_key.clone();
                    move |bounds, _, cx| {
                        this.update(cx, |v, _| {
                            v.mixer.rails.insert(key, bounds);
                        })
                    }
                },
                |_, _, _, _| {},
            )
            .absolute()
            .size_full(),
        )
        .when(!locked, |d| {
            let key = rail_key.clone();
            d.on_mouse_down(
                MouseButton::Left,
                cx.listener(move |v, e: &MouseDownEvent, _, cx| {
                    if e.click_count >= 2 {
                        // Double-click returns to 0 dB as one step.
                        v.mixer_cancel(cx);
                        if let Ok(command) =
                            backing::level_command(drag_strip.as_ref(), 1., v.time())
                            && let Some(command) = kernel_command(&command)
                        {
                            v.mixer_apply(level_label(drag_strip.as_ref()), vec![command], cx);
                        }
                        return;
                    }
                    let at = v.time();
                    v.mixer.drag = Some(Drag {
                        gesture: GainPreview::gesture(),
                        strip: drag_strip.clone(),
                        at,
                        gain: drag_strip.as_ref().map_or(1., |s| s.gain),
                    });
                    v.mixer_drag_to(&key, e.position.y, !e.modifiers.alt, cx);
                }),
            )
        });
    // The clip light caps the meter pair, as a console's over light does:
    // lit until clicked.
    let clip_key = key.clone();
    let clip = div()
        .id(SharedString::from(format!("{key}-clip")))
        .role(Role::Button)
        .aria_label(if clipped {
            format!("{name} clipped. Clear")
        } else {
            format!("{name} has not clipped")
        })
        .absolute()
        .left_0()
        .right_0()
        .top(px(-small / 2.))
        .h(px(small / 2.))
        .pb(px(2.))
        .flex()
        .flex_col()
        .justify_end()
        .child(
            div()
                .w_full()
                .h(px(m.border * 3.))
                .rounded(px(m.border))
                .bg(if clipped { rgb(c.danger) } else { channel }),
        )
        .tooltip(pm_shell::view::tooltip(
            t,
            if clipped {
                "Clipped · Click to Clear"
            } else {
                "Clip Indicator"
            },
        ))
        .on_click(cx.listener(move |v, _, _, cx| {
            let meters = if clip_key == "master" {
                Some(&mut v.mixer.master)
            } else {
                v.mixer.meters.get_mut(&clip_key)
            };
            for meter in meters.into_iter().flatten() {
                meter.clear_clip();
            }
            cx.notify();
        }));
    // The fader's travel, with room above and below for the scale's end
    // labels, the knob's ends and the clip light.
    let middle = div()
        .flex_none()
        .h(px(layout.travel + small))
        .py(px(small / 2.))
        .w_full()
        .flex()
        .flex_row()
        .justify_center()
        .gap(px(2.))
        .child(
            div()
                .relative()
                .h_full()
                .flex()
                .gap(px(2.))
                .child(bar(&meters[0]))
                .child(bar(&meters[1]))
                .child(clip),
        )
        .child(scale)
        .child(fader);

    let toggle = |id: &str, letter: &'static str, label: String, on: bool, warn: bool| {
        div()
            .id(SharedString::from(format!("{key}-{id}")))
            .role(Role::Button)
            .aria_label(label)
            .size(px(m.hit))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(m.inner_radius))
            .text_size(px(ty.body))
            .font_weight(FontWeight(ty.semibold_weight))
            .when(on, |d| d.bg(rgb(c.selected_fill)))
            .text_color(rgb(if on && warn { c.warning } else { c.text }))
            .child(letter)
    };
    // Master has no Mute or Solo, but keeps the row so faders line up.
    let mut buttons = div().flex().gap(px(2.)).h(px(m.hit));
    if let Some(s) = &strip {
        let mute = s.clone();
        let tip: &'static str = if s.mute_animated {
            "Mute is animated on the timeline"
        } else {
            "Mute"
        };
        buttons = buttons.child(
            toggle("mute", "M", format!("Mute {name}"), s.muted, false)
                .tooltip(pm_shell::view::tooltip(t, tip))
                .on_click(cx.listener(move |v, _, _, cx| {
                    if let Ok(command) = backing::mute_command(&mute, v.time())
                        && let Some(command) = kernel_command(&command)
                    {
                        v.mixer_apply(
                            if mute.muted { "Unmute" } else { "Mute" },
                            vec![command],
                            cx,
                        );
                    }
                })),
        );
        let solo = s.id.clone();
        let soloed = v.mixer.listening.solo.contains(&s.id);
        buttons = buttons.child(
            toggle("solo", "S", format!("Solo {name}"), soloed, true)
                .tooltip(pm_shell::view::tooltip(t, here!("Option-click to hear only this", "Alt-click to hear only this")))
                .on_click(cx.listener(move |v, e: &ClickEvent, _, cx| {
                    v.mixer.listening.toggle(&solo, e.modifiers().alt);
                    v.mixer_monitor();
                    cx.notify();
                })),
        );
    }
    // Insert slots: each effect in order, unlit slots after it so every
    // strip's fader lines up; the last slot counts a longer chain's rest.
    let layer = strip.as_ref().map(|s| s.id.clone());
    let slot = |id: String| {
        div()
            .id(SharedString::from(id))
            .relative()
            .flex_none()
            .w_full()
            .h(px(small))
            .px(px(2.))
            .rounded(px(m.inner_radius))
            .bg(channel)
            .overflow_hidden()
            .text_size(px(ty.minimum))
            .line_height(px(small))
            .whitespace_nowrap()
    };
    let mut fx = div().flex_none().w_full().flex().flex_col().gap(px(2.));
    let rest = chain.inserts.len().saturating_sub(slots.saturating_sub(1));
    for (i, insert) in chain.inserts.iter().enumerate().take(slots) {
        if i + 1 == slots && rest > 1 {
            fx = fx.child(
                slot(format!("{key}-fx-more"))
                    .text_color(rgb(c.muted))
                    .child(format!("{rest} more")),
            );
            break;
        }
        // Dynamics: the gain taken off now, from the trailing edge in.
        let taken = pm_audio::fx::reduces_gain(&insert.kind)
            .then(|| {
                pm_audio::meter::heard_reduction(layer.as_deref().unwrap_or(""), &insert.id)
            })
            .flatten()
            .map(|db| (-db / 24.).clamp(0., 1.))
            .filter(|t| *t > 0.);
        let (bypass, layer, insert) = (insert.clone(), layer.clone(), insert.clone());
        fx = fx.child(
            slot(format!("{key}-fx-{}", insert.id))
                .role(Role::Button)
                .aria_label(if insert.on {
                    format!("{}, on. Bypass", insert.label)
                } else {
                    format!("{}, bypassed. Turn on", insert.label)
                })
                .text_color(rgb(if insert.on { ink } else { c.muted }))
                .tooltip(pm_shell::view::tooltip(
                    t,
                    if insert.on {
                        "Click to Bypass"
                    } else {
                        "Bypassed · Click to Turn On"
                    },
                ))
                .child(
                    faded_line(
                        insert.label.clone().into(),
                        ty.minimum,
                        if insert.on { ink } else { c.muted },
                        small,
                    )
                    .size_full(),
                )
                .when_some(taken, |d, taken| {
                    d.child(
                        div()
                            .absolute()
                            .bottom_0()
                            .right_0()
                            .h(px(m.border * 2.))
                            .w(relative(taken))
                            .bg(rgb(c.accent)),
                    )
                })
                .when(!locked, |d| {
                    d.on_click(cx.listener(move |v, _, _, cx| {
                        v.mixer_bypass(layer.clone(), &bypass, cx)
                    }))
                }),
        );
    }
    for i in chain.inserts.len()..slots {
        fx = fx.child(slot(format!("{key}-fx-empty-{i}")).child("\u{a0}"));
    }
    let tabular_row = |id: String| {
        div()
            .id(SharedString::from(id))
            .flex_none()
            .w_full()
            .flex()
            .justify_center()
            .text_size(px(ty.minimum))
            .line_height(px(small))
            .font_features(tabular())
    };
    let pan_row = match (&strip, pm_audio::meter::heard_master_loudness()) {
        // Pan: drag sideways, double-click to centre.
        (Some(s), _) => {
            let shown = match &v.mixer.pan {
                Some(d) if d.layer == s.id => d.pan,
                _ => chain.pan.as_ref().map_or(0., |p| p.1),
            };
            let (layer, effect, from) = (
                s.id.clone(),
                chain.pan.as_ref().map(|p| p.0.clone()),
                chain.pan.as_ref().map_or(0., |p| p.1),
            );
            slot(format!("{key}-pan"))
                .role(Role::Slider)
                .aria_label(format!("{name} pan"))
                .aria_numeric_value(shown)
                .flex()
                .justify_center()
                .font_features(tabular())
                .text_color(rgb(ink))
                .tooltip(pm_shell::view::tooltip(t, "Pan · Drag, Double-Click to Centre"))
                .child(format_pan(shown))
                .when(!locked, |d| {
                    d.on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |v, e: &MouseDownEvent, _, cx| {
                            v.mixer_cancel(cx);
                            v.mixer.pan = Some(PanDrag {
                                layer: layer.clone(),
                                effect: effect.clone(),
                                x: e.position.x,
                                from,
                                pan: if e.click_count >= 2 { 0. } else { from },
                            });
                            if e.click_count >= 2 {
                                v.mixer_pan_release(cx);
                            }
                            cx.notify();
                        }),
                    )
                })
                .into_any_element()
        }
        // Master: its integrated loudness as it plays.
        (None, loudness) => tabular_row(format!("{key}-lufs"))
            .h(px(small))
            .aria_label("Master integrated loudness")
            .gap(px(2.))
            .text_color(rgb(c.text))
            .child(
                loudness
                    .and_then(|l| l.0)
                    .map_or_else(|| "—".to_owned(), format_db),
            )
            .child(div().text_color(rgb(c.muted)).child("LUFS"))
            .into_any_element(),
    };
    // Master keeps Mute and Solo's row for its true peak.
    if strip.is_none() {
        let peak = pm_audio::meter::heard_master_loudness().map(|l| l.1);
        buttons = buttons.child(
            tabular_row(format!("{key}-true-peak"))
                .aria_label("Master true peak")
                .h_full()
                .items_center()
                .gap(px(2.))
                .text_color(rgb(if peak.is_some_and(|p| p > -1.) {
                    c.warning
                } else {
                    c.text
                }))
                .child(peak.map_or_else(|| "—".to_owned(), format_db))
                .child(div().text_color(rgb(c.muted)).child("dBTP")),
        );
    }
    let select = strip.as_ref().map(|s| s.id.clone());
    // The name fades out at its end when it is longer than the strip; the
    // tooltip then gives it whole.
    let cut = runs_past(&name, ty.minimum, m.channel_strip - m.gap * 2. - 4., window);
    let tip = match (quiet, cut) {
        (Some(why), true) => Some(format!("{name} · {why}")),
        (Some(why), false) => Some(why.to_owned()),
        (None, true) => Some(name.clone()),
        (None, false) => None,
    };
    let label = div()
        .id(SharedString::from(format!("{key}-name")))
        .aria_label(name.clone())
        .flex_none()
        .w_full()
        .h(px(small))
        .px(px(2.))
        .rounded(px(m.inner_radius))
        .when(selected, |d| d.bg(rgb(c.selected_fill)))
        .text_size(px(ty.minimum))
        .child(faded_line(name.clone().into(), ty.minimum, ink, small).size_full())
        .when_some(tip, |d, tip| d.tooltip(pm_shell::view::tooltip(t, tip)))
        .when_some(select, |d, id| {
            d.on_click(cx.listener(move |v, _, _, cx| {
                v.call(
                    pm_kernel::SelectionCall::Layers {
                        ids: vec![id.clone()],
                        add: false,
                    }
                    .user()
                    .into(),
                    cx,
                );
            }))
        });
    div()
        .id(SharedString::from(format!("{key}-strip")))
        .role(Role::Group)
        .aria_label(name)
        .flex_none()
        .w(px(m.channel_strip))
        .h_full()
        .flex()
        .flex_col()
        .items_center()
        .gap(px(m.gap))
        .px(px(m.gap))
        .group(SharedString::from(format!("{key}-strip-group")))
        .when(slots > 0, |d| d.child(fx))
        .when(layout.pan, |d| d.child(pan_row))
        .child(readout)
        .child(middle)
        .child(buttons.flex_none())
        .child(label)
        .into_any_element()
}

/// A keyframe diamond filling `area` (the timeline's shape).
fn diamond(area: Bounds<Pixels>, color: Rgba, window: &mut Window) {
    let c = area.center();
    let (w, h) = (area.size.width / 2., area.size.height / 2.);
    let mut path = PathBuilder::fill();
    path.move_to(point(c.x, c.y - h));
    path.line_to(point(c.x + w, c.y));
    path.line_to(point(c.x, c.y + h));
    path.line_to(point(c.x - w, c.y));
    path.close();
    if let Ok(path) = path.build() {
        window.paint_path(path, color);
    }
}

#[cfg(test)]
mod tests {
    use super::{
        Command, Kind, MARKS, Strip, backing, fader_db, fader_position, format_db, kernel_command,
        level_label,
    };

    #[test]
    fn the_fader_law_and_readout_match_todays_mixer() {
        for (db, position) in MARKS {
            assert!((fader_position(db) - position).abs() < 1e-12);
            assert!((fader_db(position) - db).abs() < 1e-9);
        }
        assert_eq!(fader_position(f64::NEG_INFINITY), 0.);
        assert_eq!(fader_position(20.), 1.);
        assert!((fader_db(fader_position(-80.)) + 80.).abs() < 1e-9);
        assert_eq!(format_db(0.04), "0.0");
        assert_eq!(format_db(2.5), "+2.5");
        assert_eq!(format_db(-3.21), "−3.2");
        assert_eq!(format_db(f64::NEG_INFINITY), "−∞");
    }

    /// The strip as the panel stacks it, in points: every row and gap, for
    /// a panel body `height` tall.
    fn stacked(layout: super::Layout, t: &pm_design::Tokens) -> f32 {
        let (m, ty) = (&t.metrics, &t.typography);
        let small = super::line(t, ty.minimum);
        let mut rows = vec![super::line(t, ty.body), layout.travel + small, m.hit, small];
        if layout.pan {
            rows.push(small);
        }
        if layout.slots > 0 {
            rows.push(small * layout.slots as f32 + 2. * (layout.slots - 1) as f32);
        }
        m.gap * 2. + rows.iter().sum::<f32>() + m.gap * (rows.len() - 1) as f32
    }

    #[test]
    fn the_strip_gives_its_secondary_rows_up_before_the_fader() {
        use super::{EASY_TRAVEL, LEAST_TRAVEL, Layout, marks};
        let t = pm_design::Tokens::new(pm_design::Scheme::Dark, Default::default());
        let small = super::line(&t, t.typography.minimum);
        let mut last: Option<Layout> = None;
        // The panel's whole height, its tab row included.
        for panel in [200., 220., 250., 330., 400., 500., 640., 800.] {
            let body = panel - t.metrics.header;
            for wanted in [0, 2, 9] {
                let layout = Layout::of(body, wanted, &t);
                assert!(
                    layout.travel >= LEAST_TRAVEL,
                    "{panel} pt: travel {}",
                    layout.travel
                );
                // The rows fill the body exactly: the fader takes the rest.
                assert!((stacked(layout, &t) - body).abs() < 0.01, "{panel} pt");
                // Slots only with the pan row, and only past an easy travel.
                assert!(layout.slots == 0 || (layout.pan && layout.travel >= EASY_TRAVEL));
                assert!(layout.slots <= wanted.min(super::SLOTS));
                // Each row shows once it fits: one more would cost the fader
                // its least (pan) or easy (slots) travel.
                if !layout.pan {
                    assert!(layout.travel - small - t.metrics.gap < LEAST_TRAVEL);
                }
                if layout.pan && layout.slots < wanted.min(super::SLOTS) {
                    let cost = small + if layout.slots == 0 { t.metrics.gap } else { 2. };
                    assert!(layout.travel - cost < EASY_TRAVEL, "{panel} pt");
                }
                // No scale label overlaps another, 0 dB always shows, and
                // the ends show whenever a label fits between them and 0.
                let shown = marks(layout.travel, small);
                for pair in shown.windows(2) {
                    let gap = (pair[0].1 - pair[1].1) * f64::from(layout.travel);
                    assert!(gap >= f64::from(small), "{panel} pt: {pair:?} {gap}");
                }
                assert!(shown.iter().any(|m| m.0 == 0.));
                assert!(shown.iter().any(|m| m.0 == 12.) && shown.iter().any(|m| m.0 == -60.));
            }
            let layout = Layout::of(body, 0, &t);
            // Taller panels never take rows away or shorten the fader.
            if let Some(last) = last {
                assert!(layout.travel >= last.travel && (layout.pan || !last.pan));
            }
            last = Some(layout);
        }
        // The owner's dock (about 330 pt) keeps the pan row and every mark;
        // the shortest gives the pan row up and keeps the ends and unity.
        let dock = Layout::of(330. - t.metrics.header, 0, &t);
        assert!(dock.pan && marks(dock.travel, small).len() == 9, "{dock:?}");
        let short = Layout::of(200. - t.metrics.header, 4, &t);
        assert!(!short.pan && short.slots == 0, "{short:?}");
        let tall = Layout::of(800. - t.metrics.header, 4, &t);
        assert!(tall.pan && tall.slots == 4 && tall.travel > 400., "{tall:?}");
    }

    #[test]
    fn inserts_read_their_chain_and_pans_read_as_a_mixer_does() {
        let chain = serde_json::json!([
            {"id": "f1", "type": "audio.voice", "on": true, "p": {}},
            {"id": "f2", "type": "audio.compressor", "on": false, "p": {}},
            {"id": "f3", "type": "audio.eq", "on": {"v": false, "kf": []}, "p": {}},
        ]);
        let read = super::inserts(&chain);
        let on: Vec<(&str, bool)> = read.iter().map(|i| (i.id.as_str(), i.on)).collect();
        assert_eq!(on, [("f1", true), ("f2", false), ("f3", false)]);
        assert_eq!(read[0].label, "Voice Enhance");
        assert_eq!(super::format_pan(0.4), "C");
        assert_eq!(super::format_pan(-30.), "L30");
        assert_eq!(super::format_pan(100.), "R100");
    }

    #[test]
    fn the_backings_edits_become_kernel_commands() {
        let strip = Strip {
            id: "a".into(),
            name: Some("Music".into()),
            kind: Kind::Audio,
            gain: 1.,
            animated: false,
            key_at_time: false,
            muted: false,
            mute_animated: false,
            locked: false,
            silence: None,
        };
        let level = kernel_command(&backing::level_command(Some(&strip), 0.5, 2.).unwrap());
        let Some(Command::Content(pm_kernel::ContentCommand::Set { layer_id, .. })) = level else {
            panic!("{level:?}");
        };
        assert_eq!(layer_id, "a");
        let animated = Strip {
            animated: true,
            ..strip.clone()
        };
        let keyed = kernel_command(&backing::level_command(Some(&animated), 0.5, 2.).unwrap());
        let Some(Command::Property(pm_kernel::PropertyCommand::Set(set))) = keyed else {
            panic!("{keyed:?}");
        };
        assert_eq!((set.channel.as_str(), set.time), ("c.gain", 2.));
        let master = kernel_command(&backing::level_command(None, 2., 0.).unwrap());
        let Some(Command::Comp(pm_kernel::CompCommand::Set { patch })) = master else {
            panic!("{master:?}");
        };
        assert_eq!(patch.audio_gain, Some(2.));
        let mute = kernel_command(&backing::mute_command(&strip, 0.).unwrap());
        let Some(Command::Layer(pm_kernel::LayerCommand::Set { patch, .. })) = mute else {
            panic!("{mute:?}");
        };
        assert_eq!(patch.visible, Some(false));
        assert_eq!(level_label(None), "Master level");
        assert_eq!(level_label(Some(&strip)), "Gain");
    }
}
