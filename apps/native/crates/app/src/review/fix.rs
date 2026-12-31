//! Has an agent see to a client's note. The run can look at this project and
//! change it, and do nothing else: its text is a stranger's. What it changed
//! stands apart until the editor keeps it.
use gpui::{App, Context};
use pm_cloud_client::wire::Uuid;
use crate::session::Controller;

/// An agent on this Mac that can be held to such a run.
#[derive(Clone, Debug, PartialEq)]
pub struct Agent {
    pub id: String,
    pub name: String,
}
#[derive(Clone, Debug, PartialEq)]
pub enum Fix {
    Works,
    Ready {
        /// What it did, in a line of its own words.
        says: String,
        /// What changed that a picture doesn't show, a line each.
        changes: Vec<String>,
        /// Where to look at it in the editor's own edit, in seconds.
        at: Option<f64>,
        /// The edit shows it, or is shown without it.
        after: bool,
    },
    /// It changed nothing, and says why.
    Nothing { says: String, at: Option<f64> },
    Failed { says: String },
}
/// Those that can, the one used last first.
pub fn agents(_cx: &App) -> Vec<Agent> {
    vec![]
}
pub fn state(_note: &Uuid, _cx: &App) -> Option<Fix> {
    None
}
/// Each note is a run of its own, one after the other.
pub fn start(_controller: &mut Controller, _review: &Uuid, _notes: Vec<Uuid>, _agent: &Agent, _cx: &mut Context<Controller>) {}
pub fn stop(_note: &Uuid, _cx: &mut App) {}
pub fn show(_controller: &mut Controller, _note: &Uuid, _after: bool, _cx: &mut Context<Controller>) {}
/// One undo step. The note is done.
pub fn keep(_controller: &mut Controller, _note: &Uuid, _cx: &mut Context<Controller>) {}
/// Only what this run changed goes: what the editor did meanwhile stays.
pub fn refuse(_controller: &mut Controller, _note: &Uuid, _cx: &mut Context<Controller>) {}
