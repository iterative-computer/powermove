//! The Audio panel's quick fixes for the selected clip, leading its strips:
//! what the clip carries (Dialogue, Music, Effects: the layer's
//! `audioRole`), and for that role the fix a person reaches for: a voice's
//! clean-up and room trim (Voice Enhance), a music bed ducked under the
//! dialogue. Under them, the mix's delivery loudness. Each writes the same
//! chains and commands Properties and `pm.audio` do.
use crate::mixer_panel::{Chain, model_map, model_number};
use crate::session::Controller;
use gpui::{prelude::*, *};
use pm_kernel::Command;
use pm_kernel::commands::effects::{EffectCommand, add_audio_effect};
use pm_services::surface_backing::mixer::Strip;
use pm_shell::kit::Recipes as _;
use pm_shell::native_control::{ControlSpec, Kind, NativeControl};
use serde_json::{Value, json};
use std::collections::HashMap;

/// The roles, as stored and as shown.
const ROLES: [(&str, &str); 3] = [
    ("dialogue", "Dialogue"),
    ("music", "Music"),
    ("effects", "Effects"),
];
/// Delivery loudness (integrated LUFS): vertical and streaming, landscape.
const TARGETS: [f64; 2] = [-14., -16.];
/// The true-peak ceiling the loudness target keeps (dBTP).
const CEILING: f64 = -1.;
/// A ducking compressor's settings (the Music Bed preset's under a voice).
const DUCK: [(&str, f64); 4] = [
    ("threshold", -30.),
    ("ratio", 4.),
    ("attack", 5.),
    ("release", 300.),
];

#[derive(Default)]
pub struct State {
    role: Option<Entity<NativeControl>>,
    /// The role control's layer: a change of selection re-reads it.
    role_layer: Option<String>,
    slide: Option<Slide>,
    rails: HashMap<&'static str, Bounds<Pixels>>,
    /// The last loudness pass, as one line, or the pass running.
    loudness: Option<String>,
    measuring: bool,
    /// The kit's hovers and values for this column.
    motion: pm_shell::motion::Motion<u64>,
}

/// A slider drag: the parameter of Voice Enhance, its layer, the value shown.
struct Slide {
    key: &'static str,
    layer: String,
    value: f64,
}

impl State {
    pub(crate) fn sliding(&self) -> bool {
        self.slide.is_some()
    }
}

/// The selected clip's Voice Enhance: its id and `amount`, `dereverb`.
fn voice(layer: &Value) -> Option<(String, f64, f64)> {
    layer["audioFx"].as_array()?.iter().find_map(|e| {
        (e["type"] == pm_fx_defs::audio::VOICE).then(|| {
            let v = |k: &str| e["p"][k]["v"].as_f64().or_else(|| e["p"][k].as_f64());
            (
                e["id"].as_str().unwrap_or_default().to_owned(),
                v("amount").unwrap_or(70.),
                v("dereverb").unwrap_or(0.),
            )
        })
    })
}

/// The selected clip's ducking compressors (those keyed by a sidechain).
fn ducks(layer: &Value) -> Vec<String> {
    layer["audioFx"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|e| {
            e["type"] == "audio.compressor"
                && e["inputs"]["sidechain"]
                    .as_str()
                    .is_some_and(|s| !s.is_empty())
        })
        .filter_map(|e| e["id"].as_str().map(str::to_owned))
        .collect()
}

impl Controller {
    /// The one selected top-level layer that sounds, as cached JSON.
    fn fixes_layer(&self, strips: &[Strip]) -> Option<Value> {
        let selection = self.published.as_ref()?.selection.layers().to_vec();
        let [id] = selection.as_slice() else {
            return None;
        };
        strips.iter().find(|s| &s.id == id)?;
        let comp = &self.mixer.cache.as_ref()?.2;
        comp["layers"]
            .as_array()?
            .iter()
            .find(|l| l["id"] == id.as_str())
            .cloned()
    }

    fn fixes_role(&mut self, layer: String, index: usize, cx: &mut Context<Self>) {
        let Some((role, _)) = ROLES.get(index) else {
            return;
        };
        let command = pm_kernel::LayerCommand::Set {
            layer_id: layer,
            patch: pm_kernel::commands::layers::LayerPatch {
                audio_role: Some(Some((*role).to_owned())),
                ..Default::default()
            },
        };
        self.mixer_apply("Set Audio Role", vec![command.into()], cx);
    }

    /// A Voice Enhance slider's release: the value set, Voice Enhance added
    /// first in the chain when the clip had none.
    pub(crate) fn fixes_release(&mut self, cx: &mut Context<Self>) {
        let Some(slide) = self.mixer.fixes.slide.take() else {
            return;
        };
        let value = slide.value.round();
        let layer = self.mixer.cache.as_ref().and_then(|c| {
            c.2["layers"]
                .as_array()?
                .iter()
                .find(|l| l["id"] == slide.layer.as_str())
                .cloned()
        });
        let Some(layer) = layer else {
            return;
        };
        let command: Command = match voice(&layer) {
            Some((id, ..)) => {
                pm_kernel::PropertyCommand::Set(pm_kernel::commands::properties::SetProperty::new(
                    slide.layer,
                    format!("{id}.{}", slide.key),
                    model_number(value),
                    self.time(),
                ))
                .into()
            }
            None => {
                let Some(mut add) = add_audio_effect(
                    &slide.layer,
                    pm_fx_defs::audio::VOICE,
                    model_map(&json!({ slide.key: value })),
                    None,
                ) else {
                    return;
                };
                add.index = Some(0);
                EffectCommand::Add(Box::new(add)).into()
            }
        };
        self.mixer_apply("Voice Enhance", vec![command], cx);
    }

    pub(crate) fn fixes_slide_to(&mut self, x: Pixels, cx: &mut Context<Self>) {
        let Some(slide) = self.mixer.fixes.slide.as_mut() else {
            return;
        };
        let Some(rail) = self.mixer.fixes.rails.get(slide.key) else {
            return;
        };
        let width = f32::from(rail.size.width).max(1.);
        slide.value = (f64::from(f32::from(x - rail.left()) / width) * 100.).clamp(0., 100.);
        cx.notify();
    }

    /// Duck the selected music under the dialogue, or stop.
    fn fixes_duck(&mut self, layer: &Value, under: Option<String>, cx: &mut Context<Self>) {
        let Some(id) = layer["id"].as_str().map(str::to_owned) else {
            return;
        };
        let commands: Vec<Command> = match under {
            Some(voice) => {
                let params: serde_json::Map<String, Value> = DUCK
                    .iter()
                    .map(|(k, v)| ((*k).to_owned(), json!(v)))
                    .collect();
                let inputs = pm_model::json::parse(&json!({ "sidechain": voice }).to_string()).ok();
                add_audio_effect(
                    &id,
                    "audio.compressor",
                    model_map(&Value::Object(params)),
                    inputs,
                )
                .map(|add| EffectCommand::Add(Box::new(add)).into())
                .into_iter()
                .collect()
            }
            None => ducks(layer)
                .into_iter()
                .map(|effect| {
                    EffectCommand::Remove {
                        layer_id: id.clone(),
                        effect,
                    }
                    .into()
                })
                .collect(),
        };
        self.mixer_apply("Duck Under Dialogue", commands, cx);
    }

    /// The mix to a delivery loudness: measured offline as export renders
    /// it, the master level moved by the difference, and the master limiter
    /// at −1 dBTP when the peaks would pass it.
    fn fixes_loudness(&mut self, target: f64, cx: &mut Context<Self>) {
        let Some(published) = self.published.clone() else {
            return;
        };
        if self.mixer.fixes.measuring {
            return;
        }
        self.mixer.fixes.measuring = true;
        self.mixer.fixes.loudness = Some("Measuring the mix…".into());
        let profile = self.profile.clone();
        let end = self
            .mixer
            .cache
            .as_ref()
            .and_then(|c| c.2["dur"].as_f64())
            .unwrap_or(0.);
        let task = cx.background_spawn(async move {
            crate::mcp_services::measure_mix(&published, &profile, 0., end, &[])
        });
        cx.spawn(async move |this, cx| {
            let measured = task.await;
            let _ = this.update(cx, |v, cx| {
                v.mixer.fixes.measuring = false;
                let (lufs, peak, gain) = match measured {
                    Ok(m) => match m.integrated_lufs {
                        Some(lufs) => (lufs, m.true_peak_db, m.master_gain),
                        None => {
                            v.mixer.fixes.loudness = Some("The mix is silent".into());
                            cx.notify();
                            return;
                        }
                    },
                    Err(_) => {
                        v.mixer.fixes.loudness = Some("Couldn’t measure the mix".into());
                        cx.notify();
                        return;
                    }
                };
                let change = target - lufs;
                let level = pm_services::surface_backing::mixer::clamp_gain(
                    gain * 10f64.powf(change / 20.),
                );
                let limit = peak.is_some_and(|p| p + change > CEILING);
                let patch = pm_kernel::commands::comps::CompPatch {
                    audio_gain: Some(level),
                    audio_limit: limit.then_some(Some(CEILING)),
                    ..Default::default()
                };
                v.mixer.fixes.loudness = Some(format!(
                    "{} LUFS → {} LUFS{}",
                    crate::mixer_panel::format_db(lufs),
                    crate::mixer_panel::format_db(target),
                    if limit { ", limiter at −1 dBTP" } else { "" }
                ));
                v.mixer_apply(
                    "Mix Loudness",
                    vec![
                        pm_kernel::CompCommand::Set {
                            patch: Box::new(patch),
                        }
                        .into(),
                    ],
                    cx,
                );
            });
        })
        .detach();
    }
}

/// The quick fixes column: the selected clip's role and its fixes, then the
/// mix's loudness.
pub(crate) fn column(
    v: &mut Controller,
    strips: &[Strip],
    chains: &HashMap<String, Chain>,
    t: &pm_design::Tokens,
    window: &mut Window,
    cx: &mut Context<Controller>,
) -> AnyElement {
    let (c, m, ty) = (&t.colors, &t.metrics, &t.typography);
    let layer = v.fixes_layer(strips);
    let id = layer
        .as_ref()
        .and_then(|l| l["id"].as_str())
        .map(str::to_owned);
    let locked = layer.as_ref().is_some_and(|l| l["lock"] == true);
    let role = id
        .as_ref()
        .and_then(|id| chains.get(id))
        .and_then(|c| c.role.clone());
    let row = |label: &str| {
        div()
            .w_full()
            .min_h(px(m.field))
            .flex()
            .items_center()
            .gap(px(m.gap))
            .child(
                div()
                    .w(px(m.label_column.min(m.column_least * 0.4)))
                    .flex_none()
                    .text_size(px(ty.body))
                    .text_color(rgb(c.muted))
                    .child(label.to_owned()),
            )
    };
    let mut col = div()
        .id("audio-fixes")
        .flex_none()
        .w(px(m.column_least))
        .h_full()
        .p(px(m.gap))
        .flex()
        .flex_col()
        .gap(px(m.gap))
        .overflow_y_scroll()
        .child(
            div()
                .text_size(px(ty.body))
                .font_weight(FontWeight(ty.semibold_weight))
                .text_color(rgb(if layer.is_some() { c.text } else { c.muted }))
                .overflow_hidden()
                .text_ellipsis()
                .whitespace_nowrap()
                .child(layer.as_ref().map_or_else(
                    || "Select a clip".to_owned(),
                    |l| l["name"].as_str().unwrap_or("Clip").to_owned(),
                )),
        );

    // Role: the kit's one segmented control.
    if let Some(id) = &id {
        let selected = ROLES
            .iter()
            .position(|(r, _)| Some(*r) == role.as_deref())
            .map_or(Value::Null, |i| json!(i));
        let options: Vec<Value> = ROLES.iter().map(|(_, l)| json!({ "label": l })).collect();
        if v.mixer.fixes.role.is_none() && pm_shell::text::available(window) {
            let tokens = t.clone();
            let control = cx.new(|cx| {
                let mut s = NativeControl::new(
                    ControlSpec {
                        kind: Kind::Segmented,
                        label: "Audio Role",
                        identifier: "audio-role",
                        value: &selected,
                        options: options.clone(),
                        disabled: locked,
                        default: false,
                        destructive: false,
                        inline: false,
                        quiet: false,
                        pull: false,
                        tint: None,
                        symbol: None,
                        glass: false,
                        well: true,
                    },
                    &tokens,
                    window,
                    cx,
                );
                s.stretch();
                s
            });
            cx.subscribe(&control, move |v: &mut Controller, _, value: &Value, cx| {
                let layer = v.mixer.fixes.role_layer.clone();
                if let (Some(layer), Some(index)) = (layer, value.as_u64()) {
                    v.fixes_role(layer, index as usize, cx);
                }
            })
            .detach();
            v.mixer.fixes.role = Some(control);
        }
        v.mixer.fixes.role_layer = Some(id.clone());
        let place = div()
            .id("audio-role")
            .w_full()
            .h(px(m.field))
            .flex()
            .items_center();
        col = col.child(match v.mixer.fixes.role.clone() {
            Some(control) => {
                control.update(cx, |s, cx| s.update(&selected, &options, locked, cx));
                place.child(control)
            }
            None => place,
        });
    } else {
        v.mixer.fixes.role_layer = None;
    }

    let kit = pm_shell::kit::Kit::new(
        t,
        &v.mixer.fixes.motion,
        |v: &mut Controller| &mut v.mixer.fixes.motion,
        window,
        cx,
    );
    match (layer.as_ref(), role.as_deref()) {
        // A voice: clean-up and room trim, Voice Enhance's two dials.
        (Some(l), Some("dialogue")) => {
            let id = id.clone().unwrap_or_default();
            let fx = voice(l);
            // Its two dials two up, each its name over its well.
            let mut dials = div().flex().gap(px(t.space.md));
            for (key, label, value) in [
                ("amount", "Clean-up", fx.as_ref().map_or(0., |f| f.1)),
                ("dereverb", "Room", fx.as_ref().map_or(0., |f| f.2)),
            ] {
                let shown = match &v.mixer.fixes.slide {
                    Some(s) if s.key == key && s.layer == id => s.value,
                    _ => value,
                };
                let this = cx.entity();
                let layer = id.clone();
                let over = pm_shell::kit::ink(c.text, t.translucency.hover);
                let well = div()
                    .id(SharedString::from(format!("audio-fix-{key}")))
                    .role(Role::Slider)
                    .aria_label(format!("{label}, Voice Enhance"))
                    .relative()
                    .flex()
                    .items_center()
                    .h(px(m.field))
                    .px(px(m.gap))
                    .overflow_hidden()
                    .well(t, m.inner_radius)
                    .text_size(px(ty.body))
                    .text_color(rgb(if locked { c.muted } else { c.text }))
                    .child(
                        canvas(
                            move |bounds, _, cx| {
                                this.update(cx, |v, _| {
                                    v.mixer.fixes.rails.insert(key, bounds);
                                })
                            },
                            |_, _, _, _| {},
                        )
                        .absolute()
                        .top_0()
                        .left_0()
                        .size_full(),
                    )
                    .when(!locked, |d| {
                        d.hover_style(move |s| s.bg(over)).on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |v, e: &MouseDownEvent, _, cx| {
                                v.mixer.fixes.slide = Some(Slide {
                                    key,
                                    layer: layer.clone(),
                                    value,
                                });
                                v.fixes_slide_to(e.position.x, cx);
                            }),
                        )
                    });
                dials = dials.child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .flex()
                        .flex_col()
                        .gap(px(t.space.hair))
                        .child(
                            div()
                                .truncate()
                                .text_size(px(ty.label))
                                .text_color(rgb(c.secondary))
                                .child(label),
                        )
                        .child(pm_shell::kit::level(
                            t,
                            well,
                            (shown / 100.) as f32,
                            format!("{}", shown.round()),
                        )),
                );
            }
            col = col.child(dials);
        }
        // A music bed: ducked under the dialogue.
        (Some(l), Some("music")) => {
            let ducked = !ducks(l).is_empty();
            let under = strips
                .iter()
                .find(|s| chains.get(&s.id).and_then(|c| c.role.as_deref()) == Some("dialogue"))
                .map(|s| s.id.clone());
            let layer = l.clone();
            let enabled = !locked && (ducked || under.is_some());
            col = col.child(
                row("Ducking").child(
                    div()
                        .id("audio-fix-duck")
                        .flex()
                        .items_center()
                        .gap(px(m.gap))
                        .text_size(px(ty.body))
                        .text_color(rgb(if enabled { c.text } else { c.muted }))
                        .child(kit.check("audio-fix-duck-check", ducked, false))
                        .child("Under dialogue")
                        .when(!ducked && under.is_none(), |d| {
                            d.tooltip(pm_shell::view::tooltip(t, "Mark a clip Dialogue first"))
                        })
                        .when(enabled, |d| {
                            d.on_click(cx.listener(move |v, _, _, cx| {
                                v.fixes_duck(&layer, (!ducked).then(|| under.clone()).flatten(), cx)
                            }))
                        }),
                ),
            );
        }
        _ => {}
    }

    // The mix's delivery loudness.
    let button = |target: f64| {
        let id = format!("audio-fix-lufs{}", -target as i64);
        pm_shell::kit::well_button(&t, SharedString::from(id), format!("−{} LUFS", -target), true)
            .aria_label(format!("Mix to {} LUFS", target))
            .flex_1()
            .on_click(cx.listener(move |v, _, _, cx| v.fixes_loudness(target, cx)))
    };
    col = col
        .child(div().flex_1())
        .child(
            div()
                .text_size(px(ty.body))
                .text_color(rgb(c.muted))
                .child("Mix Loudness"),
        )
        .child(
            div()
                .w_full()
                .flex()
                .gap(px(m.gap))
                .child(button(TARGETS[0]))
                .child(button(TARGETS[1])),
        );
    if let Some(line) = &v.mixer.fixes.loudness {
        col = col.child(
            div()
                .text_size(px(ty.minimum))
                .text_color(rgb(c.muted))
                .child(line.clone()),
        );
    }
    col.into_any_element()
}
