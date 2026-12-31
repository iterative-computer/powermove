//! No stage yet: a panel drag shows where the panel would go in the workspace
//! itself (`still_drag`).
use super::{Home, Landing, Scene};
use crate::{layout::Rect, window_capture::Picture};
use pm_design::Tokens;
use std::rc::Rc;

pub struct Stage {
    pub serial: u64,
    pub landing: Option<Landing>,
    pub scene: Scene,
    pub refreshing: bool,
    pub laid: u64,
    pub ready: bool,
    pub based: bool,
}
impl Stage {
    pub fn new(
        _parent: &crate::OsWindowRef,
        _picture: Option<&Picture>,
        _t: &Tokens,
        _area: Rect,
        _home: Vec<Home>,
        _held: Option<(Home, (f32, f32))>,
    ) -> Option<Self> {
        None
    }
    pub fn has(&self, _key: &str) -> bool {
        false
    }
    pub fn lift(&mut self, _at: (f32, f32)) {}
    pub fn hold(&mut self, _shown: bool) {}
    pub fn show(&mut self, scene: Scene, _glide: bool) {
        self.scene = scene;
    }
    pub fn land(&mut self, _to: Rect, _speed: (f32, f32)) {}
    pub fn forget_arrival(&mut self) {}
    pub fn arrive(&mut self, _foreseen: bool) {}
    pub fn picture(&mut self, _picture: &Rc<Picture>, _cards: Vec<(String, Rect)>, _held: Option<Rect>, _seconds: f64) {}
    pub fn leave(&self) {}
}
/// No window here has a number to be photographed by.
pub fn number(_window: &crate::OsWindowRef) -> isize {
    0
}
pub fn closed_hand() {}
