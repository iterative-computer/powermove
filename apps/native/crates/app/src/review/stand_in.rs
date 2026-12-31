//! What the surface asks of [`flip`] and [`fix`]. In a debug build with the
//! made-up cloud it is answered here where nobody else does yet: the open
//! composition stands for the client's video, and an agent that changes
//! nothing takes a moment and says so.
use super::{fix::{self, Agent, Fix}, flip::{self, Flip}};
use crate::session::Controller;
use gpui::{App, Context};
use pm_cloud_client::wire::{Uuid, reviews::{Review, ReviewVideo}};

#[cfg(debug_assertions)]
mod made_up {
    use super::*;
    use gpui::Global;
    use std::{collections::BTreeMap, time::{Duration, Instant}};
    #[derive(Default)]
    pub struct Stand {
        pub flip: Option<(Flip, ReviewVideo)>,
        /// Where the editor was in their own edit: time, zoom, scroll.
        pub left: Option<(f64, [f64; 3])>,
        pub fixes: BTreeMap<Uuid, (Instant, bool)>,
    }
    impl Global for Stand {}
    pub const WORKS: Duration = Duration::from_millis(2600);
    pub fn stands(cx: &App) -> bool {
        cx.has_global::<Stand>()
    }
}
#[cfg(debug_assertions)]
use made_up::{WORKS, stands};
#[cfg(debug_assertions)]
pub use made_up::Stand;
/// From here on the made-up answers count.
#[cfg(debug_assertions)]
pub fn stand_in(cx: &mut App) {
    cx.set_global(Stand::default());
}

pub fn flip(controller: &Controller, cx: &App) -> Option<Flip> {
    let _ = cx;
    #[cfg(debug_assertions)]
    if stands(cx) && let Some((flip, video)) = &cx.global::<Stand>().flip {
        let rate = video.film.frame_rate;
        let at = (controller.sought() - flip::moment(video, 0)) * f64::from(rate.num) / f64::from(rate.den);
        let frame = (at + 1e-3).floor().clamp(0., f64::from(video.film.frames.saturating_sub(1))) as u32;
        return Some(Flip { frame, plays: controller.playing(), ..flip.clone() });
    }
    flip::state(controller)
}
pub fn enter(controller: &mut Controller, review: &Review, video: &ReviewVideo, frame: Option<u32>, cx: &mut Context<Controller>) {
    #[cfg(debug_assertions)]
    if stands(cx) {
        let view = controller.builtins.timeline.as_ref().map_or([100., 0., 0.], |t| {
            let t = t.read(cx);
            let (pps, x, _) = t.time_mapping();
            [pps, x, t.scroll_y()]
        });
        let left = (controller.time(), view);
        let stand = cx.global_mut::<Stand>();
        stand.left.get_or_insert(left);
        let picture = if video.state == pm_cloud_client::wire::reviews::VideoState::Removed { flip::Picture::Gone } else { flip::Picture::There };
        let made = Flip { review: review.id.clone(), video: video.id.clone(), picture, edit: true, frame: 0, plays: false };
        stand.flip = Some((made, video.clone()));
        return go(controller, frame.unwrap_or(0), cx);
    }
    flip::enter(controller, review, video, frame, cx);
}
pub fn go(controller: &mut Controller, frame: u32, cx: &mut Context<Controller>) {
    #[cfg(debug_assertions)]
    if stands(cx) {
        if let Some(at) = cx.global::<Stand>().flip.as_ref().map(|(_, video)| flip::moment(video, frame)) {
            show(controller, at, cx);
        }
        return;
    }
    flip::go(controller, frame, cx);
}
pub fn leave(controller: &mut Controller, cx: &mut Context<Controller>) {
    #[cfg(debug_assertions)]
    if stands(cx) {
        let stand = cx.global_mut::<Stand>();
        stand.flip = None;
        if let Some((time, [pps, x, y])) = stand.left.take() {
            show(controller, time, cx);
            if let Some(timeline) = controller.builtins.timeline.clone() {
                timeline.update(cx, |t, cx| t.set_view(Some(pps), Some(x), Some(y), cx));
            }
        }
        return;
    }
    flip::leave(controller, cx);
}
/// Stands still at `seconds` of the open composition.
pub fn show(controller: &mut Controller, seconds: f64, cx: &mut Context<Controller>) {
    if let Some(viewer) = &controller.viewer && controller.playing() {
        let _ = viewer.command(pm_protocol::clock::TransportCommand::Pause);
    }
    controller.seek(seconds);
    cx.notify();
}

pub fn agents(cx: &App) -> Vec<Agent> {
    #[cfg(debug_assertions)]
    if stands(cx) {
        return [("aero", "Aero"), ("claude", "Claude Code"), ("codex", "Codex")].map(|(id, name)| Agent { id: id.into(), name: name.into() }).into();
    }
    fix::agents(cx)
}
pub fn fix(note: &Uuid, cx: &App) -> Option<Fix> {
    #[cfg(debug_assertions)]
    if stands(cx) {
        let (since, after) = cx.global::<Stand>().fixes.get(note)?;
        return Some(if since.elapsed() < WORKS { Fix::Works } else {
            Fix::Ready { says: "The line is bigger now: 84, it was 50.".into(), changes: vec![], at: None, after: *after }
        });
    }
    fix::state(note, cx)
}
pub fn start(controller: &mut Controller, review: &Uuid, note: &Uuid, agent: &Agent, cx: &mut Context<Controller>) {
    #[cfg(debug_assertions)]
    if stands(cx) {
        let now = std::time::Instant::now();
        cx.global_mut::<Stand>().fixes.insert(note.clone(), (now, true));
        cx.spawn(async move |_, cx| {
            cx.background_executor().timer(WORKS + std::time::Duration::from_millis(20)).await;
            let _ = cx.update(|cx| { cx.global_mut::<Stand>(); });
        }).detach();
        return;
    }
    fix::start(controller, review, vec![note.clone()], agent, cx);
}
pub fn stop(note: &Uuid, cx: &mut App) {
    #[cfg(debug_assertions)]
    if stands(cx) {
        cx.global_mut::<Stand>().fixes.remove(note);
        return;
    }
    fix::stop(note, cx);
}
pub fn compare(controller: &mut Controller, note: &Uuid, after: bool, cx: &mut Context<Controller>) {
    #[cfg(debug_assertions)]
    if stands(cx) {
        if let Some((_, shows)) = cx.global_mut::<Stand>().fixes.get_mut(note) {
            *shows = after;
        }
        return;
    }
    fix::show(controller, note, after, cx);
}
pub fn keep(controller: &mut Controller, note: &Uuid, cx: &mut Context<Controller>) {
    #[cfg(debug_assertions)]
    if stands(cx) {
        return stop(note, cx);
    }
    fix::keep(controller, note, cx);
}
pub fn refuse(controller: &mut Controller, note: &Uuid, cx: &mut Context<Controller>) {
    #[cfg(debug_assertions)]
    if stands(cx) {
        return stop(note, cx);
    }
    fix::refuse(controller, note, cx);
}
