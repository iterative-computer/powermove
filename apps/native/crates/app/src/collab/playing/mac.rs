//! A film in two layers of the panel's own, one over the other, whose screen
//! says when their next frame is due.
use super::{Plan, Tick};
use crate::session::Controller;
use pm_engine_service::{
    FrameReport, Viewer, ViewerConfig,
    layers::{DisplayLink, OutputBinding, configure_layer},
};
use pm_protocol::common::{TICKS_PER_SECOND, Ticks};
use std::rc::Rc;

/// What a side is drawn on.
pub(super) type Sheet = metal::MetalLayer;
/// Keeps its viewer drawing for the screen and the size it is seen at.
pub(super) type Placed = OutputBinding;
pub(super) struct Link(DisplayLink);
impl Link {
    pub(super) fn runs(&self, runs: bool) {
        self.0.set_paused(!runs);
    }
    /// A layer shows by itself what is drawn on it.
    pub(super) fn looks(&self) {}
}
/// The moment of what is seen of a side, where its viewer has drawn `frame`.
pub(super) fn seen(_: &Sheet, frame: &FrameReport) -> Option<Ticks> {
    Some(frame.time)
}
impl Controller {
    pub(super) fn film_sheets(&self) -> [Sheet; 2] {
        let mtm = objc2::MainThreadMarker::new().expect("the main thread");
        let device = self.engine.metal_device();
        [(); 2].map(|()| {
            let layer = metal::MetalLayer::new();
            let _ = configure_layer(mtm, &layer, &device);
            layer
        })
    }
    /// Has the open page show them, not seen yet: what says when a frame is
    /// due, and nothing where there is no such page.
    pub(super) fn film_link(&self, sheets: [&Sheet; 2], ratio: f64, tick: Tick, wake: async_channel::Sender<()>) -> Option<Link> {
        let view = self.host.borrow().film_layers(sheets, ratio)?;
        Some(Link(DisplayLink::new(&view, 120., Rc::new(move |target, interval| {
            tick.set(Some((target, interval)));
            let _ = wake.try_send(());
        }))))
    }
    pub(super) fn film_config(&self, plan: Plan, sheet: &Sheet) -> Option<ViewerConfig> {
        let window = self.host.borrow().film_window()?;
        Some(ViewerConfig {
            snapshot: plan.snapshot,
            composition: plan.composition,
            media: plan.media,
            output: crate::viewer2::output_of(sheet, &window),
            layer: Some(sheet.clone()),
            rate: plan.rate,
            end: Some((plan.length * TICKS_PER_SECOND as f64) as i64),
            audio: true,
        })
    }
    pub(super) fn film_placed(&self, viewer: &Viewer, sheet: Sheet) -> Option<Placed> {
        let window = self.host.borrow().film_window()?;
        let told = viewer.clone();
        let placed = OutputBinding::new(&window, sheet, Rc::new(move |output| drop(told.configure(output))));
        placed.sync();
        Some(placed)
    }
}
