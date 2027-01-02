//! The two sheets of a look for updates: what it is doing, while somebody
//! waits for it, and the version it found.
use super::{Stage, Work};
use crate::{
    sheets::layer::{self, Card},
    whats_new_sheet::{self, WhatsNewContent},
};
use gpui::{prelude::*, *};
use pm_design::{Elevation, Text, Tokens};
use pm_services::surface_backing::maintenance::Release;
use pm_shell::{
    OsWindow,
    kit::{Kit, Recipes},
    motion::Motion,
    native_control::{ControlSpec, Kind, NativeControl},
};
use pm_updater::feed::Offer;
use std::{
    cell::Cell,
    rc::Rc,
    sync::{Arc, atomic::Ordering},
    time::Duration,
};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Answer {
    Skip,
    Later,
    Install,
}
/// Asks whether to have `offer`, with what is new in it.
pub fn offer(window: &OsWindow, offer: &Offer, current: &str) -> async_channel::Receiver<Option<Answer>> {
    let (tell, told) = async_channel::bounded(1);
    let id = Rc::new(Cell::new(0));
    let own = id.clone();
    let content = content(offer, current);
    let labels = vec!["Skip This Version", "Remind Me Later", "Install Update"];
    id.set(whats_new_sheet::ask(window, content, &pm_shell::tokens(), labels, false, move |chosen| {
        let answer = chosen.map(|at| [Answer::Skip, Answer::Later, Answer::Install][at]);
        let _ = tell.try_send(answer);
        if answer.is_some() {
            layer::leave(own.get());
        }
    }));
    told
}
fn content(offer: &Offer, current: &str) -> WhatsNewContent {
    let release = Release {
        version: offer.version.clone(),
        draft: false,
        prerelease: false,
        metadata: serde_json::json!({"body": offer.notes}),
    };
    WhatsNewContent {
        title: "A New Version of Powermove Is Available".into(),
        summary: format!("Powermove {} is now available. You have {current}.", offer.version),
        cover_image: None,
        ..WhatsNewContent::from_releases(&[release], current, super::RELEASES_PAGE)
    }
}

/// Stands the sheet that says how far `work` is, with a way to stop it.
pub fn progress(window: &OsWindow, work: Arc<Work>) -> u64 {
    let stopped = work.clone();
    let stop = move || stopped.cancel.store(true, Ordering::Relaxed);
    layer::stand(window, false, stop, move |window, cx| Progress::new(work, window, cx))
}
struct Progress {
    work: Arc<Work>,
    cancel: Entity<NativeControl>,
    tokens: Tokens,
    focus: FocusHandle,
    motion: Motion<u64>,
}
impl Progress {
    fn new(work: Arc<Work>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let tokens = pm_shell::tokens();
        let cancel = cx.new(|cx| {
            let spec = ControlSpec {
                kind: Kind::Push,
                label: "Cancel",
                identifier: "Cancel",
                value: &serde_json::Value::Null,
                options: Vec::new(),
                disabled: false,
                default: false,
                destructive: false,
                inline: false,
                quiet: false,
                pull: false,
                tint: None,
                symbol: None,
                glass: false,
                well: false,
            };
            NativeControl::new(spec, &tokens, window, cx)
        });
        cx.subscribe(&cancel, |this, _, _: &serde_json::Value, _| this.stop()).detach();
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(100)).await;
                if this.update(cx, |_, cx| cx.notify()).is_err() {
                    break;
                }
            }
        })
        .detach();
        Self { work, cancel, tokens, focus: cx.focus_handle(), motion: Motion::default() }
    }
    /// The look ends, and takes the sheet away.
    fn stop(&self) {
        self.work.cancel.store(true, Ordering::Relaxed);
    }
}
impl Focusable for Progress {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}
impl Card for Progress {
    fn tokens(&self) -> &Tokens {
        &self.tokens
    }
    fn key(&mut self, key: &Keystroke, window: &mut Window, cx: &mut Context<Self>) -> bool {
        match key.key.as_str() {
            "tab" => self.cancel.focus_handle(cx).focus(window, cx),
            "enter" if self.cancel.focus_handle(cx).is_focused(window) => self.stop(),
            "escape" => self.stop(),
            _ => return false,
        }
        true
    }
}
/// What the sheet says, and how much of it is done.
fn words(stage: &Stage, done: u64) -> (String, String, Option<f32>) {
    match stage {
        Stage::Checking | Stage::Asking => ("Checking for updates…".into(), String::new(), None),
        Stage::Downloading { version, size } => (
            format!("Downloading Powermove {version}…"),
            format!("{} of {}", crate::pro_media::bytes(done), crate::pro_media::bytes(*size)),
            Some(done as f32 / *size as f32),
        ),
        Stage::Verifying => ("Verifying…".into(), String::new(), None),
    }
}
impl Render for Progress {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = self.tokens.clone();
        let inset = t.metrics.sheet_inset;
        let width = (t.metrics.sheet_width - 2. * inset).min(f32::from(window.viewport_size().width) - 2. * t.space.lg);
        let (title, detail, done) = words(&self.work.stage(), self.work.done.load(Ordering::Relaxed));
        let bar = Kit::new(&t, &self.motion, |v: &mut Self| &mut v.motion, window, cx).progress(done);
        div()
            .id("update-progress")
            .track_focus(&self.focus)
            .role(Role::Dialog)
            .aria_label(title.clone())
            .occlude()
            .w(px(width))
            .flex()
            .flex_col()
            .gap(px(t.space.md))
            .corner(&t, t.radius.xl)
            .bg(rgb(t.colors.panel_secondary))
            .elevated(&t, Elevation::Sheet)
            .p(px(inset))
            .child(div().text_role(&t, Text::Label).text_color(rgb(t.colors.text)).child(title))
            .child(bar)
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(t.space.md))
                    .child(div().text_role(&t, Text::Caption).text_color(rgb(t.colors.muted)).child(detail))
                    .child(self.cancel.clone()),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::{Stage, words};
    #[test]
    fn a_download_says_how_far_it_is() {
        let stage = Stage::Downloading { version: "2.1.0".into(), size: 200_000_000 };
        let (title, detail, done) = words(&stage, 50_000_000);
        assert_eq!((title.as_str(), detail.as_str()), ("Downloading Powermove 2.1.0…", "50 MB of 200 MB"));
        assert_eq!(done, Some(0.25));
    }
}
