//! Where the interface is drawn by GPUI a page keeps its pictures: the bar that
//! would play them isn't drawn yet, so nobody asks for a film.
use super::{Plan, Tick};
use crate::session::Controller;
use pm_engine_service::{Viewer, ViewerConfig};

pub(super) type Sheet = ();
pub(super) type Placed = ();
pub(super) enum Link {}
impl Link {
    pub(super) fn runs(&self, _: bool) {
        match *self {}
    }
}
impl Controller {
    pub(super) fn film_sheets(&self) -> [Sheet; 2] {
        [(); 2]
    }
    pub(super) fn film_link(&self, _: [&Sheet; 2], _: f64, _: Tick, _: async_channel::Sender<()>) -> Option<Link> {
        None
    }
    pub(super) fn film_config(&self, _: Plan, _: &Sheet) -> Option<ViewerConfig> {
        None
    }
    pub(super) fn film_placed(&self, _: &Viewer, _: Sheet) -> Option<Placed> {
        None
    }
}
