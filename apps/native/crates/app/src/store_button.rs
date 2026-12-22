//! The Store's controls: one Liquid Glass push button wherever a page asks
//! for a press, and one Liquid Glass segmented control. A window that hosts no AppKit views (a test)
//! draws the kit's instead.
use gpui::{prelude::*, *};
use pm_design::Tokens;
use pm_shell::{
    kit::{Button, Kit},
    native_control::{ControlSpec, Kind, NativeControl},
};
use serde_json::{Value, json};
use std::{cell::RefCell, rc::Rc};

type Press = Rc<dyn Fn(&ClickEvent, &mut Window, &mut App)>;

#[derive(IntoElement)]
pub(crate) struct Push {
    id: SharedString,
    label: SharedString,
    enabled: bool,
    primary: bool,
    tokens: Tokens,
    drawn: Stateful<Div>,
    press: Option<Press>,
}
impl Push {
    pub(crate) fn new(
        id: impl Into<SharedString>,
        label: impl Into<SharedString>,
        enabled: bool,
        primary: bool,
        tokens: &Tokens,
        kit: &Kit,
    ) -> Self {
        let (id, label) = (id.into(), label.into());
        let kind = if primary {
            Button::Primary
        } else {
            Button::Neutral
        };
        let drawn = kit
            .button(id.clone(), label.clone(), kind, None, None)
            .rounded_full()
            .aria_disabled(!enabled)
            .when(!enabled, |d| kit.disabled(d));
        Self {
            id,
            label,
            enabled,
            primary,
            tokens: tokens.clone(),
            drawn,
            press: None,
        }
    }
    pub(crate) fn on_click(
        mut self,
        press: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.press = Some(Rc::new(press));
        self
    }
}

/// A hosted button and what its press does now.
struct Hosted {
    control: Entity<NativeControl>,
    press: Rc<RefCell<Option<Press>>>,
    tint: Option<u32>,
}
impl Hosted {
    fn new(push: &Push, tint: Option<u32>, window: &mut Window, cx: &mut App) -> Self {
        let control = cx.new(|cx| {
            NativeControl::new(
                ControlSpec {
                    kind: Kind::Push,
                    label: &push.label,
                    identifier: &push.id,
                    value: &Value::Null,
                    options: vec![],
                    disabled: !push.enabled,
                    default: false,
                    destructive: false,
                    inline: false,
                    quiet: false,
                    pull: false,
                    tint,
                    symbol: None,
                    glass: true,
                    well: false,
                },
                &push.tokens,
                window,
                cx,
            )
        });
        let press: Rc<RefCell<Option<Press>>> = Rc::default();
        let (now, handle) = (press.clone(), window.window_handle());
        cx.subscribe(&control, move |_, _: &Value, cx| {
            let Some(press) = now.borrow().clone() else {
                return;
            };
            let _ = handle.update(cx, |_, window, cx| {
                press(&ClickEvent::default(), window, cx)
            });
        })
        .detach();
        Self {
            control,
            press,
            tint,
        }
    }
}

impl RenderOnce for Push {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let selector = self.id.clone();
        if !pm_shell::text::available(window) {
            let press = self.press.filter(|_| self.enabled);
            return self
                .drawn
                .debug_selector(move || selector.to_string())
                .when_some(press, |d, press| {
                    d.on_click(move |e, w, cx| press(e, w, cx))
                })
                .into_any_element();
        }
        let tint = (self.primary && self.enabled).then_some(self.tokens.colors.accent);
        let hosted = window.use_keyed_state(self.id.clone(), cx, |window, cx| {
            Hosted::new(&self, tint, window, cx)
        });
        // The bezel's colour is set as the button is made.
        if hosted.read(cx).tint != tint {
            let next = Hosted::new(&self, tint, window, cx);
            hosted.update(cx, |hosted, _| *hosted = next);
        }
        let Hosted { control, press, .. } = hosted.read(cx);
        *press.borrow_mut() = self.press.clone();
        let control = control.clone();
        control.update(cx, |control, cx| {
            control.retitle(&self.label, cx);
            control.update(&Value::Null, &[], !self.enabled, cx);
        });
        div()
            .flex_none()
            .debug_selector(move || selector.to_string())
            .child(control)
            .into_any_element()
    }
}

type Choose = Rc<dyn Fn(usize, &mut Window, &mut App)>;

/// A few choices side by side, one chosen; `drawn` stands in for it in a
/// window that hosts no AppKit views.
#[derive(IntoElement)]
pub(crate) struct Segments {
    pub id: SharedString,
    pub label: &'static str,
    pub options: Vec<&'static str>,
    pub chosen: usize,
    pub tokens: Tokens,
    pub drawn: AnyElement,
    pub choose: Choose,
}
struct HostedSegments {
    control: Entity<NativeControl>,
    choose: Rc<RefCell<Choose>>,
}
impl RenderOnce for Segments {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        if !pm_shell::text::available(window) {
            return self.drawn;
        }
        let options: Vec<Value> = self.options.iter().map(|o| json!(o)).collect();
        let value = json!(self.chosen);
        // Other choices are another control: its segments keep their widths.
        let key = SharedString::from(format!("{}-{}", self.id, self.options.join("-")));
        let hosted = window.use_keyed_state(key, cx, |window, cx| {
            let control = cx.new(|cx| {
                NativeControl::new(
                    ControlSpec {
                        kind: Kind::Segmented,
                        label: self.label,
                        identifier: &self.id,
                        value: &value,
                        options: options.clone(),
                        disabled: false,
                        default: false,
                        destructive: false,
                        inline: false,
                        quiet: false,
                        pull: false,
                        tint: None,
                        symbol: None,
                        glass: true,
                        well: false,
                    },
                    &self.tokens,
                    window,
                    cx,
                )
            });
            let choose = Rc::new(RefCell::new(self.choose.clone()));
            let (now, handle) = (choose.clone(), window.window_handle());
            cx.subscribe(&control, move |_, _, value: &Value, cx| {
                let Some(index) = value.as_u64() else { return };
                let choose = now.borrow().clone();
                let _ = handle.update(cx, |_, window, cx| choose(index as usize, window, cx));
            })
            .detach();
            HostedSegments { control, choose }
        });
        let HostedSegments { control, choose } = hosted.read(cx);
        *choose.borrow_mut() = self.choose.clone();
        let control = control.clone();
        control.update(cx, |control, cx| {
            control.update(&value, &options, false, cx)
        });
        control.into_any_element()
    }
}
