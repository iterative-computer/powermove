//! The agents the card offers. In a debug build with the made-up cloud they
//! are made up too, for somebody to see one work.
use super::fix::{self, Agent};
use crate::session::Controller;
use gpui::{App, Context};
use pm_cloud_client::wire::Uuid;

#[cfg(debug_assertions)]
struct Stand;
#[cfg(debug_assertions)]
impl gpui::Global for Stand {}
/// From here on the made-up ones answer.
#[cfg(debug_assertions)]
pub fn stand_in(cx: &mut App) {
    cx.set_global(Stand);
}

pub fn agents(cx: &App) -> Vec<Agent> {
    #[cfg(debug_assertions)]
    if cx.has_global::<Stand>() {
        let all = [("aero", "Aero"), ("claude", "Claude Code"), ("codex", "Codex")];
        return fix::used_first(all.map(|(id, name)| Agent { id: id.into(), name: name.into() }).into(), cx);
    }
    fix::agents(cx)
}
pub fn start(controller: &mut Controller, review: &Uuid, note: &Uuid, agent: &Agent, cx: &mut Context<Controller>) {
    #[cfg(debug_assertions)]
    if cx.has_global::<Stand>() {
        return fix::made_up::start(controller, review, note, agent, cx);
    }
    fix::start(controller, review, vec![note.clone()], agent, cx);
}
