//! A comparison's film plays in the Mac's own layers. Elsewhere a page keeps
//! its pictures, and the bar over them has nothing to play.
use super::compared::{Place, Plays};
use crate::session::Controller;
use gpui::Context;

pub enum Playing {}
impl Playing {
    pub(super) fn is_of(&self, _: Place) -> bool {
        match *self {}
    }
    pub(super) fn moves(&mut self, _: Place, _: Place) {
        match *self {}
    }
    pub(super) fn plays(&self) -> Plays {
        match *self {}
    }
}
impl Controller {
    pub(crate) fn film_pressed(&mut self, _: &str, args: &[serde_json::Value], _: &mut Context<Self>) -> bool {
        matches!(args.first().and_then(|action| action.as_str()), Some("play" | "scrub" | "pause" | "let-go" | "turn"))
    }
    pub(crate) fn film_published(&mut self, _: &pm_kernel::Published) {}
}
