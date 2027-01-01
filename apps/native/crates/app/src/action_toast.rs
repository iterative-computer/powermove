//! A window-local, non-focusing action toast shared by Home and the editor.
use gpui::{prelude::*, *};
use pm_design::{Elevation, Text};
use pm_shell::kit::{Button, Kit, Recipes};
use pm_shell::symbol::Weight;
use pm_surface::kit::ActionToast;
use std::time::{Duration, Instant};

/// A toast button: its label and what it does.
type Answer = (&'static str, Box<dyn Fn(&mut App)>);

pub(crate) struct ToastView {
    toast: Option<ActionToast<()>>,
    icon: Option<&'static str>,
    action: Option<Box<dyn Fn(&mut App)>>,
    action_label: &'static str,
    /// A second, quiet answer ("Not now"); the toast then sits in the
    /// window's trailing corner instead of its bottom centre.
    decline: Option<Answer>,
    /// The decline is a close ✕, and the toast stays until it is answered.
    close: bool,
    /// It lapses after all, by the time this window is in front.
    front: Option<AnyWindowHandle>,
    hovered: bool,
    motion: pm_shell::motion::Motion<u64>,
}
impl ToastView {
    pub(crate) fn new(
        message: String,
        action: impl Fn(&mut App) + 'static,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::with_action(message, "Undo", action, cx)
    }

    pub(crate) fn with_action(
        message: String,
        action_label: &'static str,
        action: impl Fn(&mut App) + 'static,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::build(None, message, Some((action_label, Box::new(action))), cx)
    }

    pub(crate) fn with_icon_action(
        icon: &'static str,
        message: String,
        action_label: &'static str,
        action: impl Fn(&mut App) + 'static,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::build(
            Some(icon),
            message,
            Some((action_label, Box::new(action))),
            cx,
        )
    }

    pub(crate) fn notice(
        icon: Option<&'static str>,
        message: String,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::build(icon, message, None, cx)
    }

    /// A question with two answers, in the window's trailing corner, for
    /// `life` (hover holds it). Letting it go answers neither.
    pub(crate) fn ask(
        message: String,
        (action_label, action): (&'static str, impl Fn(&mut App) + 'static),
        (decline_label, decline): (&'static str, impl Fn(&mut App) + 'static),
        life: Duration,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut toast = Self::build(None, message, Some((action_label, Box::new(action))), cx);
        toast.decline = Some((decline_label, Box::new(decline)));
        toast.toast = toast.toast.map(|t| t.lasting(life));
        toast
    }

    /// A notice with one action and a close ✕, in the window's trailing
    /// corner, until one of them is chosen: it never lapses on its own.
    pub(crate) fn closable(
        message: String,
        (action_label, action): (&'static str, impl Fn(&mut App) + 'static),
        close: impl Fn(&mut App) + 'static,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut toast = Self::build(None, message, Some((action_label, Box::new(action))), cx);
        toast.decline = Some(("Close", Box::new(close)));
        toast.close = true;
        toast.toast = toast.toast.map(|t| t.lasting(Duration::MAX));
        toast
    }

    /// A closable notice that also goes by itself, after `life` in front.
    #[cfg(target_os = "linux")]
    pub(crate) fn lapsing(mut self, life: Duration, window: AnyWindowHandle) -> Self {
        self.toast = self.toast.map(|t| t.lasting(life));
        self.front = Some(window);
        self
    }

    /// Still on screen: not answered, not lapsed.
    pub(crate) fn live(&self) -> bool {
        self.toast.is_some()
    }

    fn build(
        icon: Option<&'static str>,
        message: String,
        action: Option<Answer>,
        cx: &mut Context<Self>,
    ) -> Self {
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(100))
                    .await;
                let alive = this.update(cx, |v, cx| {
                    // A closable toast never lapses: nothing to count down.
                    if v.close && v.front.is_none() {
                        return false;
                    }
                    let held = v.hovered || v.front.is_some_and(|w| cx.active_window() != Some(w));
                    if v.toast
                        .as_mut()
                        .is_some_and(|t| t.update(Instant::now(), held))
                    {
                        v.toast = None;
                        cx.notify();
                    }
                    v.toast.is_some()
                });
                if !matches!(alive, Ok(true)) {
                    break;
                }
            }
        })
        .detach();
        let (action_label, action) = match action {
            Some((label, cb)) => (label, Some(cb)),
            None => ("", None),
        };
        Self {
            toast: Some(ActionToast::new(message, (), Instant::now())),
            icon,
            action,
            action_label,
            decline: None,
            close: false,
            front: None,
            hovered: false,
            motion: Default::default(),
        }
    }
}
impl Render for ToastView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(toast) = &self.toast else {
            return div().into_any_element();
        };
        let message = toast.message.clone();
        let tokens = pm_shell::tokens();
        let kit = Kit::new(&tokens, &self.motion, |v| &mut v.motion, window, cx);
        let action_btn = self.action.is_some().then(|| {
            kit.button(
                "toast-action",
                self.action_label,
                Button::Neutral,
                None,
                None,
            )
            .on_click(cx.listener(|v, _, _, cx| {
                if v.toast.take().is_some() {
                    if let Some(action) = &v.action {
                        action(cx);
                    }
                    cx.notify();
                }
            }))
        });
        let decline_btn = self.decline.as_ref().map(|(label, _)| {
            if self.close {
                kit.icon_button("toast-decline", "xmark", *label, false)
            } else {
                kit.button("toast-decline", *label, Button::Quiet, None, None)
            }
            .on_click(cx.listener(|v, _, _, cx| {
                if v.toast.take().is_some() {
                    if let Some((_, decline)) = &v.decline {
                        decline(cx);
                    }
                    cx.notify();
                }
            }))
        });
        let corner = decline_btn.is_some();
        let pill = if let Some(decline) = decline_btn {
            let t = &kit.t;
            let answers = div()
                .id("toast-answers")
                .flex()
                .items_center()
                .gap(px(t.space.sm))
                .children(action_btn)
                .child(decline);
            // The quiet decline button carries its own inset on the right:
            // the message gets the same, so both edges read alike.
            kit.action_toast(message, answers).pl(px(t.space.md * 2.))
        } else if let Some(icon) = self.icon {
            let t = &kit.t;
            div()
                .id("action-toast")
                .flex()
                .items_center()
                .gap(px(t.space.md))
                .px(px(t.space.lg))
                .py(px(t.space.md))
                .bg(rgb(t.colors.floating))
                .text_color(rgb(t.colors.text))
                .text_role(t, Text::Label)
                .corner(t, t.radius.lg)
                .elevated(t, Elevation::Menu)
                .aria_label(message.clone())
                .child(kit.symbol(icon, 13., Weight::Medium, t.colors.warning))
                .child(message)
                .children(action_btn)
        } else if let Some(action) = action_btn {
            kit.action_toast(message, action)
        } else {
            let t = &kit.t;
            div()
                .id("action-toast")
                .flex()
                .items_center()
                .gap(px(t.space.md))
                .px(px(t.space.lg))
                .py(px(t.space.md))
                .bg(rgb(t.colors.floating))
                .text_color(rgb(t.colors.text))
                .text_role(t, Text::Label)
                .corner(t, t.radius.lg)
                .elevated(t, Elevation::Menu)
                .aria_label(message.clone())
                .child(message)
        };
        div()
            .absolute()
            .bottom(px(24.))
            .left(px(0.))
            .w_full()
            .flex()
            .when(corner, |d| d.justify_end().pr(px(24.)))
            .when(!corner, |d| d.justify_center())
            .child(
                pill.role(Role::Status)
                    .on_hover(cx.listener(|v, hovered: &bool, _, cx| {
                        if let Some(toast) = &mut v.toast {
                            toast.update(Instant::now(), *hovered);
                        }
                        v.hovered = *hovered;
                        cx.notify();
                    })),
            )
            .into_any_element()
    }
}
