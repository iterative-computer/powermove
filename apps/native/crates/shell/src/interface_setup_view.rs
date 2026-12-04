//! Native GPUI Interface Setup Wizard (onboarding interface step & Settings ›
//! Mods & Extensions › Customize…).
//!
//! Styled identically to Powermove's other onboarding steps
//! (`welcome_view::stage_window`): `welcome_width × welcome_height` (`900×600`),
//! `welcome_view::stage_ground()` (solid dark left half + warm ember-orange
//! right field), centered `wt().column` typography, `wt().list_radius` grouped
//! choice list with inset hairlines and accent checkmarks, pinned prominent
//! primary AppKit button at `wt().actions_top` with quiet secondary links
//! underneath, and a floating live preview window on the right field.
use crate::{
    interface_mod::{PersistedInterfaceMod, build_onboarding_blend},
    kit::ink as rgba_tint,
    native_control::{ControlSpec, Kind, NativeControl},
    symbol::{Weight, symbol},
};
use gpui::{prelude::*, *};
use pm_design::{Scheme, Settings, Tokens};
use std::rc::Rc;

/// Action emitted when the user completes or resets the setup wizard.
#[derive(Clone, Debug)]
pub enum SetupAction {
    /// Reset all interface mods back to Powermove Default.
    UseDefault,
    /// Apply the blended `PersistedInterfaceMod`, optionally switching workspace
    /// and launching a follow-up agent customization prompt.
    Apply {
        bundle: PersistedInterfaceMod,
        workspace: String,
        agent_prompt: Option<String>,
        provider_id: Option<String>,
    },
}

pub type OnSetupAction = Rc<dyn Fn(SetupAction, &mut App)>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WizardStep {
    /// Pick the editors you know and blend them into one workspace.
    Blender,
    /// Pick an agent and optionally describe extra refinements.
    AgentTailor,
}

#[derive(Clone, Debug)]
struct EditorPreset {
    id: &'static str,
    name: &'static str,
    subtitle: &'static str,
    symbol_name: &'static str,
}

const EDITOR_PRESETS: [EditorPreset; 6] = [
    EditorPreset {
        id: "davinci-resolve",
        name: "DaVinci Resolve",
        subtitle: "Flat charcoal chrome · Bottom page bar",
        symbol_name: "slider.horizontal.3",
    },
    EditorPreset {
        id: "after-effects",
        name: "After Effects",
        subtitle: "Layer stack · Motion shortcuts",
        symbol_name: "square.stack.3d.up",
    },
    EditorPreset {
        id: "premiere-pro",
        name: "Premiere Pro",
        subtitle: "Tracks timeline · Classic panels",
        symbol_name: "film",
    },
    EditorPreset {
        id: "blender",
        name: "Blender",
        subtitle: "Dense slate · Left tool rail",
        symbol_name: "cube",
    },
    EditorPreset {
        id: "capcut",
        name: "CapCut",
        subtitle: "Minimal layout · Rounded chrome",
        symbol_name: "scissors",
    },
    EditorPreset {
        id: "final-cut-pro",
        name: "Final Cut Pro",
        subtitle: "Magnetic feel · Native glass",
        symbol_name: "play.rectangle",
    },
];

#[derive(Clone, Debug)]
pub struct ProviderOption {
    pub group: &'static str,
    pub id: &'static str,
    pub label: &'static str,
    pub detail: &'static str,
    pub mark: &'static str,
    pub connected: bool,
}

fn wt() -> pm_design::Welcome {
    crate::scale().welcome
}
fn ts() -> pm_design::TextSize {
    crate::scale().text_size
}
fn ink() -> pm_design::Ink {
    crate::scale().ink
}
fn alpha(rgb: u32, a: f32) -> u32 {
    pm_design::with_alpha(rgb, a)
}

pub struct InterfaceSetupView {
    pub tokens: Tokens,
    step: WizardStep,
    selected_apps: Vec<String>,
    preference_note: String,
    agent_prompt: String,
    providers: Vec<ProviderOption>,
    selected_provider: String,
    list_scroll: ScrollHandle,
    pref_input: Option<Entity<NativeControl>>,
    prompt_input: Option<Entity<NativeControl>>,
    btn_continue: Option<Entity<NativeControl>>,
    btn_apply: Option<Entity<NativeControl>>,
    on_action: OnSetupAction,
    focus: FocusHandle,
}

impl InterfaceSetupView {
    pub fn new(
        tokens: Tokens,
        initial_apps: Vec<String>,
        providers: Vec<ProviderOption>,
        on_action: OnSetupAction,
        cx: &mut Context<Self>,
    ) -> Self {
        // Onboarding stage steps always render on the dark left half + warm orange right field.
        let stage_tokens = Tokens::new(Scheme::Dark, tokens.accessibility);
        // Default to Powermove's own native style until the user explicitly selects editors to blend.
        let selected_apps = initial_apps;
        let selected_provider = providers
            .iter()
            .find(|p| p.connected)
            .or_else(|| providers.first())
            .map(|p| p.id.to_owned())
            .unwrap_or_else(|| "aero".into());
        Self {
            tokens: stage_tokens,
            step: WizardStep::Blender,
            selected_apps,
            preference_note: String::new(),
            agent_prompt: String::new(),
            providers,
            selected_provider,
            list_scroll: ScrollHandle::new(),
            pref_input: None,
            prompt_input: None,
            btn_continue: None,
            btn_apply: None,
            on_action,
            focus: cx.focus_handle(),
        }
    }

    fn toggle_app(&mut self, id: &str, cx: &mut Context<Self>) {
        if let Some(pos) = self.selected_apps.iter().position(|a| a == id) {
            self.selected_apps.remove(pos);
        } else {
            self.selected_apps.push(id.to_owned());
        }
        cx.notify();
    }

    fn ensure_pref_input(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<NativeControl> {
        if let Some(ctrl) = &self.pref_input {
            return ctrl.clone();
        }
        let tokens = self.tokens.clone();
        let initial = serde_json::Value::String(self.preference_note.clone());
        let ctrl = cx.new(|cx| {
            let c = NativeControl::new(
                ControlSpec {
                    kind: Kind::Text,
                    label: "What do you like about them?",
                    identifier: "interface-setup-preference-note",
                    value: &initial,
                    options: vec![],
                    disabled: false,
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
            c.placeholder("Optional: e.g. Resolve chrome + AE shortcuts");
            c
        });
        cx.subscribe_in(&ctrl, window, |this, _, value: &serde_json::Value, _, cx| {
            if let Some(s) = value.as_str() {
                this.preference_note = s.to_owned();
                cx.notify();
            }
        })
        .detach();
        self.pref_input = Some(ctrl.clone());
        ctrl
    }

    fn ensure_prompt_input(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<NativeControl> {
        if let Some(ctrl) = &self.prompt_input {
            return ctrl.clone();
        }
        let tokens = self.tokens.clone();
        let initial = serde_json::Value::String(self.agent_prompt.clone());
        let ctrl = cx.new(|cx| {
            let c = NativeControl::new(
                ControlSpec {
                    kind: Kind::Text,
                    label: "Describe any extra tweaks for your agent",
                    identifier: "interface-setup-agent-prompt",
                    value: &initial,
                    options: vec![],
                    disabled: false,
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
            c.placeholder("Optional: e.g. compact inspector, scopes on the right");
            c
        });
        cx.subscribe_in(&ctrl, window, |this, _, value: &serde_json::Value, _, cx| {
            if let Some(s) = value.as_str() {
                this.agent_prompt = s.to_owned();
                cx.notify();
            }
        })
        .detach();
        self.prompt_input = Some(ctrl.clone());
        ctrl
    }

    fn make_primary_button(
        &self,
        label: &str,
        identifier: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<NativeControl> {
        let tokens = self.tokens.clone();
        cx.new(|cx| {
            let mut control = NativeControl::new(
                ControlSpec {
                    kind: Kind::Push,
                    label,
                    identifier,
                    value: &serde_json::Value::Null,
                    options: vec![],
                    disabled: false,
                    default: true,
                    destructive: false,
                    inline: false,
                    quiet: false,
                    pull: false,
                    tint: Some(tokens.colors.accent),
                    symbol: None,
                    glass: false,
                    well: false,
                },
                &tokens,
                window,
                cx,
            );
            control.prominent(wt().primary_width);
            control
        })
    }

    fn ensure_continue_button(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<NativeControl> {
        if let Some(b) = &self.btn_continue {
            return b.clone();
        }
        let b = self.make_primary_button("Continue", "interface-setup-build", window, cx);
        cx.subscribe_in(&b, window, |this, _, _: &serde_json::Value, _, cx| {
            this.step = WizardStep::AgentTailor;
            this.list_scroll = ScrollHandle::new();
            cx.notify();
        })
        .detach();
        self.btn_continue = Some(b.clone());
        b
    }

    fn ensure_apply_button(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<NativeControl> {
        if let Some(b) = &self.btn_apply {
            return b.clone();
        }
        let b = self.make_primary_button("Apply Interface", "interface-setup-apply", window, cx);
        cx.subscribe_in(&b, window, |this, _, _: &serde_json::Value, window, cx| {
            this.trigger_apply(true, window, cx);
        })
        .detach();
        self.btn_apply = Some(b.clone());
        b
    }

    fn trigger_default(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let cb = self.on_action.clone();
        let handle = window.window_handle();
        cx.defer(move |cx| {
            let _ = handle.update(cx, |_, w, _| w.remove_window());
            cb(SetupAction::UseDefault, cx);
        });
    }

    fn trigger_apply(&mut self, include_prompt: bool, window: &mut Window, cx: &mut Context<Self>) {
        let (bundle, workspace) = build_onboarding_blend(&self.selected_apps, &self.preference_note);
        let prompt = include_prompt
            .then(|| {
                let p = self.agent_prompt.trim();
                if !p.is_empty() {
                    Some(p.to_owned())
                } else if !self.preference_note.trim().is_empty() {
                    Some(self.preference_note.trim().to_owned())
                } else {
                    None
                }
            })
            .flatten();
        let provider_id = Some(self.selected_provider.clone());
        let cb = self.on_action.clone();
        let handle = window.window_handle();
        cx.defer(move |cx| {
            let _ = handle.update(cx, |_, w, _| w.remove_window());
            cb(
                SetupAction::Apply {
                    bundle,
                    workspace,
                    agent_prompt: prompt,
                    provider_id,
                },
                cx,
            );
        });
    }

    fn render_editor_choices(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let t = self.tokens.clone();
        let c = &t.colors;
        let offset = -f32::from(self.list_scroll.offset().y);
        let room = f32::from(self.list_scroll.max_offset().y);
        let fade = |on: bool| px(if on { wt().list_fade } else { 0. }).into();

        let mut group = div()
            .id("setup-editor-choices")
            .role(Role::Group)
            .w(px(wt().column + 2. * wt().list_widen))
            .ml(px(-wt().list_widen))
            .max_h(px(wt().list_max_height))
            .overflow_y_scroll()
            .track_scroll(&self.list_scroll)
            .overflow_fade(Edges::<AbsoluteLength> {
                top: fade(offset > 1.),
                bottom: fade(room == 0. || offset < room - 1.),
                left: px(0.).into(),
                right: px(0.).into(),
            })
            .on_scroll_wheel(cx.listener(|_, _, _, cx| cx.notify()))
            .flex()
            .flex_col()
            .rounded(px(wt().list_radius))
            .rounded_smoothing(t.radius.smoothing)
            .bg(rgba(alpha(c.text, ink().well)));

        let tile_radius = t.radius.nested(wt().list_radius, 6.);
        for (index, preset) in EDITOR_PRESETS.iter().enumerate() {
            let selected = self.selected_apps.iter().any(|a| a == preset.id);
            let id = preset.id;
            if index > 0 {
                group = group.child(
                    div()
                        .flex_none()
                        .ml(px(wt().list_inset))
                        .h(px(0.5))
                        .bg(rgba(alpha(c.text, ink().edge))),
                );
            }
            let mark = div()
                .flex_none()
                .size(px(wt().icon_tile))
                .rounded(px(tile_radius))
                .bg(rgba(alpha(c.text, ink().well)))
                .flex()
                .items_center()
                .justify_center()
                .child(symbol(
                    preset.symbol_name,
                    18.,
                    Weight::Regular,
                    c.text,
                    window,
                ));
            let row = div()
                .id(SharedString::from(format!("setup-editor-{}", preset.id)))
                .role(Role::CheckBox)
                .aria_label(preset.name)
                .aria_selected(selected)
                .tab_index(0)
                .flex_none()
                .h(px(wt().list_row))
                .px(px(wt().list_inset))
                .py(px(8.))
                .flex()
                .items_center()
                .gap(px(10.))
                .hover_style(|s| s.bg(rgba(alpha(c.text, ink().wash))))
                .on_click(cx.listener(move |this, _, _, cx| this.toggle_app(id, cx)))
                .child(mark)
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .child(
                            div()
                                .min_w(px(0.))
                                .truncate()
                                .text_size(px(ts().base))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(rgb(c.text))
                                .child(preset.name),
                        )
                        .child(
                            div()
                                .min_w(px(0.))
                                .truncate()
                                .text_size(px(ts().xs))
                                .line_height(px(14.))
                                .text_color(rgb(c.secondary))
                                .child(preset.subtitle),
                        ),
                )
                .when(selected, |d| {
                    d.child(symbol("checkmark", 12., Weight::Semibold, c.accent, window))
                });
            group = group.child(row);
        }
        group.into_any_element()
    }

    fn render_provider_choices(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let t = self.tokens.clone();
        let c = &t.colors;
        let providers = self.providers.clone();
        let selected_provider = self.selected_provider.clone();
        let tile_radius = t.radius.nested(wt().list_radius, 6.);

        let mut group = div()
            .id("setup-provider-choices")
            .role(Role::RadioGroup)
            .w(px(wt().column + 2. * wt().list_widen))
            .ml(px(-wt().list_widen))
            .max_h(px(wt().list_max_height))
            .overflow_y_scroll()
            .track_scroll(&self.list_scroll)
            .flex()
            .flex_col()
            .rounded(px(wt().list_radius))
            .rounded_smoothing(t.radius.smoothing)
            .bg(rgba(alpha(c.text, ink().well)));

        for (index, p) in providers.into_iter().enumerate() {
            let active = p.id == selected_provider;
            let pid = p.id.to_owned();
            if index > 0 {
                group = group.child(
                    div()
                        .flex_none()
                        .ml(px(wt().list_inset))
                        .h(px(0.5))
                        .bg(rgba(alpha(c.text, ink().edge))),
                );
            }
            let mark = if p.mark == "powermove" {
                div()
                    .flex_none()
                    .size(px(wt().icon_tile))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(crate::brand::app_icon(
                        wt().icon_tile,
                        true,
                        window.scale_factor(),
                    ))
            } else {
                let mark_ink = if p.mark == "provider.claude" {
                    crate::scale().colors.brand_claude
                } else {
                    c.text
                };
                div()
                    .flex_none()
                    .size(px(wt().icon_tile))
                    .rounded(px(tile_radius))
                    .bg(rgba(alpha(c.text, ink().well)))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(symbol(p.mark, 20., Weight::Regular, mark_ink, window))
            };
            let row = div()
                .id(SharedString::from(format!("setup-provider-{}", p.id)))
                .role(Role::RadioButton)
                .aria_label(p.label)
                .aria_selected(active)
                .tab_index(0)
                .flex_none()
                .h(px(wt().list_row))
                .px(px(wt().list_inset))
                .py(px(8.))
                .flex()
                .items_center()
                .gap(px(10.))
                .hover_style(|s| s.bg(rgba(alpha(c.text, ink().wash))))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.selected_provider = pid.clone();
                    cx.notify();
                }))
                .child(mark)
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .child(
                            div()
                                .min_w(px(0.))
                                .truncate()
                                .text_size(px(ts().base))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(rgb(c.text))
                                .child(p.label),
                        )
                        .child(
                            div()
                                .min_w(px(0.))
                                .truncate()
                                .text_size(px(ts().xs))
                                .line_height(px(14.))
                                .text_color(rgb(c.secondary))
                                .child(format!("{} · {}", p.group, p.detail)),
                        ),
                )
                .when(active, |d| {
                    d.child(symbol("checkmark", 12., Weight::Semibold, c.accent, window))
                });
            group = group.child(row);
        }
        group.into_any_element()
    }

    /// Floating live editor preview on the warm orange stage field — matching
    /// `welcome_view::preview()`'s exact placement, corners, hairline rim and shadow.
    fn render_stage_preview(&self) -> impl IntoElement {
        let t = &self.tokens;
        let has = |id: &str| self.selected_apps.iter().any(|a| a == id);
        let flat =
            has("davinci-resolve") || has("after-effects") || has("premiere-pro") || has("blender");
        let resolve_rail = has("davinci-resolve");
        let left_rail = has("blender") || (has("after-effects") && !resolve_rail);

        let pc = pm_design::Colors::of(Scheme::Dark);
        let picker = Settings::of(Scheme::Dark).picker;
        let accent = if has("davinci-resolve") {
            0xE64B3D_u32
        } else if has("after-effects") {
            0x2D8CEB
        } else if has("premiere-pro") {
            0x4F7FFF
        } else if has("blender") {
            0xE8823A
        } else if has("capcut") {
            0x00C4CC
        } else {
            pc.accent
        };
        let win_bg = if flat { 0x161618_u32 } else { pc.window };
        let panel_bg = if flat { 0x202024_u32 } else { pc.panel };
        let radius = 16. * wt().window_scale;
        let pane_r = if flat { 3.0_f32 } else { t.radius.nested(radius, 6.) };
        let ctrl_r = if flat { 3.0_f32 } else { 6.0_f32 };

        div()
            .absolute()
            .top_0()
            .bottom_0()
            .right_0()
            .left(px(wt().half))
            .overflow_hidden()
            .child(
                div()
                    .absolute()
                    .left(px(wt().window_left))
                    .top(px(wt().window_top))
                    .w(px(580.))
                    .h(px(460.))
                    .rounded(px(radius))
                    .shadow(vec![
                        BoxShadow {
                            color: hsla(14. / 360., 0.8, 0.08, 0.55).into(),
                            offset: point(px(0.), px(28.)),
                            blur_radius: px(64.),
                            spread_radius: px(-8.),
                            inset: false,
                        },
                        BoxShadow {
                            color: hsla(0., 0., 0., 0.25).into(),
                            offset: point(px(0.), px(2.)),
                            blur_radius: px(6.),
                            spread_radius: px(0.),
                            inset: false,
                        },
                    ])
                    .child(
                        div()
                            .size_full()
                            .rounded(px(radius))
                            .bg(rgb(win_bg))
                            .overflow_hidden()
                            .border(px(0.5))
                            .border_color(hsla(0., 0., 1., 0.22))
                            .flex()
                            .flex_col()
                            // Mini titlebar / toolbar
                            .child(
                                div()
                                    .h(px(34.))
                                    .px(px(12.))
                                    .bg(rgb(panel_bg))
                                    .border_b_1()
                                    .border_color(rgba_tint(pc.text, 0.08))
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(px(6.))
                                            .child(
                                                div()
                                                    .flex()
                                                    .items_center()
                                                    .gap(px(5.))
                                                    .mr(px(8.))
                                                    .child(div().size(px(8.)).rounded_full().bg(rgb(picker.close)))
                                                    .child(div().size(px(8.)).rounded_full().bg(rgb(picker.minimize)))
                                                    .child(div().size(px(8.)).rounded_full().bg(rgb(picker.zoom))),
                                            )
                                            .child(
                                                div()
                                                    .px(px(8.))
                                                    .py(px(3.))
                                                    .rounded(px(ctrl_r))
                                                    .bg(rgb(accent))
                                                    .text_size(px(10.5))
                                                    .font_weight(FontWeight::MEDIUM)
                                                    .text_color(rgb(pc.white))
                                                    .child("Select"),
                                            )
                                            .children(["Blade", "Pen", "Type"].into_iter().map(|lbl| {
                                                div()
                                                    .px(px(6.))
                                                    .py(px(3.))
                                                    .rounded(px(ctrl_r))
                                                    .text_size(px(10.5))
                                                    .text_color(rgb(pc.secondary))
                                                    .child(lbl)
                                            })),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(11.))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(rgb(pc.text))
                                            .child("Summer in Lisbon"),
                                    ),
                            )
                            // Editor upper dock row
                            .child(
                                div()
                                    .flex_1()
                                    .min_h(px(0.))
                                    .flex()
                                    .flex_row()
                                    .p(px(5.))
                                    .gap(px(5.))
                                    .when(left_rail, |row| {
                                        row.child(
                                            div()
                                                .w(px(28.))
                                                .flex_none()
                                                .rounded(px(pane_r))
                                                .bg(rgb(panel_bg))
                                                .py(px(6.))
                                                .flex()
                                                .flex_col()
                                                .items_center()
                                                .gap(px(5.))
                                                .children(["V", "T", "Q", "G", "A"].into_iter().enumerate().map(
                                                    |(i, g)| {
                                                        div()
                                                            .size(px(18.))
                                                            .rounded(px(3.))
                                                            .bg(if i == 0 {
                                                                rgb(accent).into()
                                                            } else {
                                                                rgba_tint(pc.text, 0.06)
                                                            })
                                                            .flex()
                                                            .items_center()
                                                            .justify_center()
                                                            .text_size(px(9.))
                                                            .text_color(rgb(if i == 0 {
                                                                pc.white
                                                            } else {
                                                                pc.secondary
                                                            }))
                                                            .child(g)
                                                    },
                                                )),
                                        )
                                    })
                                    // Media Pool
                                    .child(
                                        div()
                                            .w(px(128.))
                                            .flex_none()
                                            .rounded(px(pane_r))
                                            .bg(rgb(panel_bg))
                                            .p(px(9.))
                                            .flex()
                                            .flex_col()
                                            .gap(px(7.))
                                            .child(
                                                div()
                                                    .flex()
                                                    .items_center()
                                                    .gap(px(8.))
                                                    .text_size(px(10.))
                                                    .child(
                                                        div()
                                                            .font_weight(FontWeight::MEDIUM)
                                                            .text_color(rgb(pc.text))
                                                            .child(if has("after-effects") && !resolve_rail {
                                                                "Project"
                                                            } else {
                                                                "Media Pool"
                                                            }),
                                                    )
                                                    .child(div().text_color(rgb(pc.muted)).child("Effects")),
                                            )
                                            .child(
                                                div()
                                                    .flex()
                                                    .flex_col()
                                                    .gap(px(5.))
                                                    .child(
                                                        div()
                                                            .flex()
                                                            .gap(px(5.))
                                                            .child(div().flex_1().h(px(38.)).rounded(px(3.)).bg(rgba_tint(pc.labels.red, 0.45)))
                                                            .child(div().flex_1().h(px(38.)).rounded(px(3.)).bg(rgba_tint(pc.labels.blue, 0.45))),
                                                    )
                                                    .child(
                                                        div()
                                                            .flex()
                                                            .gap(px(5.))
                                                            .child(div().flex_1().h(px(38.)).rounded(px(3.)).bg(rgba_tint(pc.labels.teal, 0.40)))
                                                            .child(div().flex_1().h(px(38.)).rounded(px(3.)).bg(rgba_tint(pc.labels.violet, 0.42))),
                                                    ),
                                            ),
                                    )
                                    // Viewer
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w(px(0.))
                                            .rounded(px(pane_r))
                                            .bg(rgb(0x0B0B0D))
                                            .p(px(10.))
                                            .flex()
                                            .flex_col()
                                            .justify_between()
                                            .child(
                                                div()
                                                    .flex()
                                                    .items_center()
                                                    .justify_between()
                                                    .text_size(px(9.5))
                                                    .text_color(rgb(pc.muted))
                                                    .child(if has("after-effects") && !resolve_rail {
                                                        "Composition · Main"
                                                    } else {
                                                        "Timeline Viewer"
                                                    })
                                                    .child("00:04:12:08"),
                                            )
                                            .child(
                                                div()
                                                    .flex_1()
                                                    .flex()
                                                    .items_center()
                                                    .justify_center()
                                                    .child(
                                                        div()
                                                            .w(px(150.))
                                                            .h(px(84.))
                                                            .rounded(px(4.))
                                                            .bg(rgba_tint(accent, 0.16))
                                                            .border_1()
                                                            .border_color(rgba_tint(accent, 0.45))
                                                            .flex()
                                                            .items_center()
                                                            .justify_center()
                                                            .child(
                                                                div()
                                                                    .text_size(px(13.))
                                                                    .font_weight(FontWeight::SEMIBOLD)
                                                                    .text_color(rgb(pc.white))
                                                                    .child("Title"),
                                                            ),
                                                    ),
                                            ),
                                    ),
                            )
                            // Timeline bottom dock
                            .child(
                                div()
                                    .h(px(155.))
                                    .mx(px(5.))
                                    .mb(px(5.))
                                    .rounded(px(pane_r))
                                    .bg(rgb(panel_bg))
                                    .p(px(9.))
                                    .flex()
                                    .flex_col()
                                    .gap(px(6.))
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .justify_between()
                                            .child(
                                                div()
                                                    .flex()
                                                    .items_center()
                                                    .gap(px(10.))
                                                    .text_size(px(10.))
                                                    .child(
                                                        div()
                                                            .pb(px(2.))
                                                            .border_b_2()
                                                            .border_color(rgb(accent))
                                                            .font_weight(FontWeight::MEDIUM)
                                                            .text_color(rgb(pc.text))
                                                            .child("Layers"),
                                                    )
                                                    .child(div().text_color(rgb(pc.muted)).child("Tracks")),
                                            )
                                            .child(
                                                div()
                                                    .text_size(px(9.5))
                                                    .text_color(rgb(pc.muted))
                                                    .child("00:00  ·  00:04  ·  00:08  ·  00:12"),
                                            ),
                                    )
                                    .children([
                                        ("V2  Title", pc.labels.red, 18., 190.),
                                        ("V1  Main Footage", pc.labels.blue, 0., 310.),
                                        ("A1  Soundtrack", pc.labels.teal, 0., 350.),
                                    ].into_iter().map(|(label, col, offset, width)| {
                                        div()
                                            .h(px(22.))
                                            .flex()
                                            .items_center()
                                            .gap(px(8.))
                                            .child(
                                                div()
                                                    .w(px(105.))
                                                    .truncate()
                                                    .text_size(px(9.5))
                                                    .text_color(rgb(pc.secondary))
                                                    .child(label),
                                            )
                                            .child(
                                                div()
                                                    .flex_1()
                                                    .h_full()
                                                    .flex()
                                                    .items_center()
                                                    .pl(px(offset))
                                                    .child(
                                                        div()
                                                            .w(px(width))
                                                            .h(px(16.))
                                                            .rounded(px(ctrl_r))
                                                            .bg(rgba_tint(col, 0.55)),
                                                    ),
                                            )
                                    })),
                            )
                            // Optional Resolve page rail
                            .when(resolve_rail, |win| {
                                win.child(
                                    div()
                                        .h(px(26.))
                                        .bg(rgb(0x131316))
                                        .border_t_1()
                                        .border_color(rgba_tint(pc.text, 0.08))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .gap(px(14.))
                                        .children(["Media", "Cut", "Edit", "Fusion", "Color", "Deliver"].into_iter().map(|page| {
                                            let active = page == "Edit";
                                            div()
                                                .text_size(px(9.5))
                                                .font_weight(if active { FontWeight::SEMIBOLD } else { FontWeight::NORMAL })
                                                .text_color(rgb(if active { accent } else { pc.muted }))
                                                .child(page)
                                        })),
                                )
                            }),
                    ),
            )
    }
}

impl Render for InterfaceSetupView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = self.tokens.clone();
        let c = &t.colors;

        let (title, subtitle, choices_el, input_el, primary_btn, links): (
            &str,
            &str,
            AnyElement,
            Entity<NativeControl>,
            Entity<NativeControl>,
            Vec<(&'static str, &'static str)>,
        ) = match self.step {
            WizardStep::Blender => {
                let choices = self.render_editor_choices(window, cx);
                let input = self.ensure_pref_input(window, cx);
                let primary = self.ensure_continue_button(window, cx);
                (
                    "Make Powermove feel like home",
                    "Pick the editors you know — blend them into one workspace.",
                    choices,
                    input,
                    primary,
                    vec![("default", "Use Default")],
                )
            }
            WizardStep::AgentTailor => {
                let choices = self.render_provider_choices(window, cx);
                let input = self.ensure_prompt_input(window, cx);
                let primary = self.ensure_apply_button(window, cx);
                (
                    "Tailor it with your agent",
                    "Pick an agent to refine your workspace, or apply right away.",
                    choices,
                    input,
                    primary,
                    vec![("skip", "Skip for Now"), ("back", "Back")],
                )
            }
        };

        let column = div()
            .w(px(wt().column))
            .h(px((wt().actions_top - wt().actions_room) - wt().logo_top))
            .flex()
            .flex_col()
            .items_center()
            .text_center()
            .child(
                div()
                    .id("setup-title")
                    .role(Role::Heading)
                    .aria_label(title)
                    .mt(px(8.))
                    .text_size(px(ts().x4l))
                    .font_weight(FontWeight::SEMIBOLD)
                    .line_height(relative(1.15))
                    .letter_spacing(px(-0.4))
                    .text_color(rgb(c.text))
                    .child(title),
            )
            .child(
                div()
                    .id("setup-line")
                    .role(Role::Label)
                    .aria_label(subtitle)
                    .mt(px(8.))
                    .text_size(px(ts().base))
                    .line_height(px(18.))
                    .text_color(rgb(c.secondary))
                    .child(subtitle),
            )
            .child(
                div()
                    .id("setup-content")
                    .w(px(wt().column + 2. * wt().list_widen))
                    .flex_none()
                    .px(px(wt().list_widen))
                    .mt(px(18.))
                    .flex_1()
                    .min_h(px(0.))
                    .flex()
                    .flex_col()
                    .gap(px(10.))
                    .text_left()
                    .child(choices_el)
                    .child(
                        div()
                            .w(px(wt().column + 2. * wt().list_widen))
                            .ml(px(-wt().list_widen))
                            .h(px(32.))
                            .flex()
                            .items_center()
                            .child(input_el),
                    ),
            );

        let left = div()
            .absolute()
            .left_0()
            .top_0()
            .bottom_0()
            .w(px(wt().half))
            .flex()
            .flex_col()
            .items_center()
            .pt(px(wt().logo_top - 24.))
            .child(column);

        let actions = div()
            .id("setup-actions")
            .absolute()
            .left_0()
            .w(px(wt().half))
            .top(px(wt().actions_top))
            .flex()
            .flex_col()
            .items_center()
            .child(
                div()
                    .h(px(wt().primary_height))
                    .flex()
                    .justify_center()
                    .child(primary_btn),
            )
            .child(
                div()
                    .mt(px(12.))
                    .flex()
                    .justify_center()
                    .gap(px(18.))
                    .children(links.into_iter().map(|(id, label)| {
                        div()
                            .id(SharedString::from(format!("setup-link-{id}")))
                            .role(Role::Link)
                            .aria_label(label)
                            .tab_index(0)
                            .text_size(px(ts().base))
                            .text_color(rgb(c.secondary))
                            .hover_style(|s| s.text_color(rgb(c.text)))
                            .child(label)
                            .on_click(cx.listener(move |this, _, window, cx| match id {
                                "default" => this.trigger_default(window, cx),
                                "skip" => this.trigger_apply(false, window, cx),
                                "back" => {
                                    this.step = WizardStep::Blender;
                                    this.list_scroll = ScrollHandle::new();
                                    cx.notify();
                                }
                                _ => {}
                            }))
                    })),
            );

        let right = self.render_stage_preview();

        div()
            .id("interface-setup-root")
            .role(Role::Group)
            .accessibility_id("shell.interface_setup")
            .relative()
            .size_full()
            .font_family(pm_design::TEXT_FONT)
            .track_focus(&self.focus)
            .child(crate::welcome_view::stage_ground())
            .child(left)
            .child(right)
            .child(actions)
    }
}
