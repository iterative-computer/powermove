//! Where the interface is drawn by GPUI, the panel that shows a film paints
//! it: with each frame of the window it takes what either viewer has drawn
//! last, and says when the next frame will be seen.
use super::{Plan, Tick};
use crate::session::Controller;
use gpui::{Bounds, DevicePixels, Pixels, Window, px, size};
use pm_engine_service::{FrameReport, Output, Viewer, ViewerConfig, memory, screen::ScreenPicture, trace};
use pm_protocol::common::{TICKS_PER_SECOND, Ticks};
use pm_shell::{FilmSides, Host};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::Arc,
};

/// What a side is drawn on: what the window has of its viewer.
pub(super) type Sheet = Rc<Side>;
#[derive(Default)]
pub(super) struct Side {
    viewer: RefCell<Option<Viewer>>,
    output: Cell<Option<Output>>,
    picture: RefCell<Option<ScreenPicture>>,
}
impl Side {
    /// Takes the picture whose turn it is; whether that is another one.
    fn takes(&self, output: Output, device: &gpui_wgpu::wgpu::Device) -> bool {
        let viewer = self.viewer.borrow();
        let Some(viewer) = &*viewer else { return false };
        if self.output.replace(Some(output)) != Some(output) {
            let _ = viewer.configure(output);
        }
        let mut picture = self.picture.borrow_mut();
        // A window on a new device can't paint the one it had.
        picture.take_if(|old| old.device != *device);
        let Some(new) = viewer.screen_picture(device) else { return false };
        let another = picture.as_ref().is_none_or(|old| !Arc::ptr_eq(&old.texture, &new.texture));
        *picture = Some(new);
        another
    }
}
/// The moment of what is seen of a side. `frame`, which its viewer has drawn,
/// comes to the window a little later.
pub(super) fn seen(sheet: &Sheet, _frame: &FrameReport) -> Option<Ticks> {
    sheet.picture.borrow().as_ref().map(|picture| picture.time)
}
/// Its viewer draws for the sheet as long as this is there. What it drew last
/// stays until the panel is done with it.
pub(super) struct Placed(Sheet);
impl Drop for Placed {
    fn drop(&mut self) {
        self.0.viewer.take();
    }
}
struct Sides {
    sheets: [Sheet; 2],
    tick: Tick,
    wake: async_channel::Sender<()>,
    runs: Cell<bool>,
    /// Host seconds of the last frame, and how far frames are apart.
    frame: Cell<Option<f64>>,
    interval: Cell<f64>,
}
impl FilmSides for Sides {
    fn frame(&self, [width, height]: [u32; 2], window: &mut Window) {
        let Some(context) = gpui_wgpu::WgpuContextHandle::from_window(window) else { return };
        let mut news = false;
        for sheet in &self.sheets {
            news |= sheet.takes(output([width, height]), context.device());
        }
        if self.runs.get() {
            let now = trace::now();
            let apart = self.frame.replace(Some(now)).map_or(0., |last| now - last);
            let mut interval = self.interval.get();
            // A frame that was missed says nothing about how far they are.
            if (0.002..interval * 1.5).contains(&apart) {
                interval += (apart - interval) * 0.1;
                self.interval.set(interval);
            }
            self.tick.set(Some((now + interval, interval)));
            news = true;
        }
        if news {
            let _ = self.wake.try_send(());
        }
    }
    fn paint(&self, side: usize, on: Bounds<Pixels>, window: &mut Window) {
        if let Some(picture) = &*self.sheets[side].picture.borrow() {
            let o = &picture.output;
            // On whole pixels it is as it was drawn.
            let scale = window.scale_factor();
            let on = on.map(|at| px((f32::from(at) * scale).round() / scale));
            window.paint_texture(on, picture.texture.clone(), size(DevicePixels(o.width as i32), DevicePixels(o.height as i32)));
        }
    }
    fn runs(&self) -> bool {
        self.runs.get()
    }
}
fn output([width, height]: [u32; 2]) -> Output {
    Output { width, height, display: 0, headroom: 1., crop: None }
}

pub(super) struct Link {
    sides: Rc<Sides>,
    host: Rc<RefCell<Host>>,
    /// No memory is given back while it plays: that would cost it frames.
    _busy: memory::Busy,
}
impl Drop for Link {
    fn drop(&mut self) {
        self.sides.runs.set(false);
        // What two viewers had is given back once this is gone for a while.
        memory::pressure_relief();
    }
}
impl Link {
    /// The panel asks for every frame of the window, or for none.
    pub(super) fn runs(&self, runs: bool) {
        if self.sides.runs.replace(runs) != runs {
            self.sides.frame.set(None);
            self.host.borrow().film_came();
        }
    }
    /// A viewer may have drawn something, which the panel looks at by itself
    /// while it runs.
    pub(super) fn looks(&self) {
        if !self.sides.runs.get() {
            self.host.borrow().film_came();
        }
    }
}
impl Controller {
    pub(super) fn film_sheets(&self) -> [Sheet; 2] {
        Default::default()
    }
    /// Has the open page show them, not seen yet: what says when a frame is
    /// due, and nothing where there is no such page.
    pub(super) fn film_link(&self, sheets: [&Sheet; 2], ratio: f64, tick: Tick, wake: async_channel::Sender<()>) -> Option<Link> {
        let pixels = self.host.borrow().film_size(ratio)?;
        for sheet in sheets {
            sheet.output.set(Some(output(pixels)));
        }
        let sides = Rc::new(Sides { sheets: sheets.map(Rc::clone), tick, wake, runs: Cell::default(), frame: Cell::default(), interval: Cell::new(1. / 60.) });
        let host = self.host.clone();
        let there = host.borrow().film_layers(sides.clone(), ratio);
        there.then_some(Link { sides, host, _busy: memory::busy() })
    }
    pub(super) fn film_config(&self, plan: Plan, sheet: &Sheet) -> Option<ViewerConfig> {
        Some(ViewerConfig {
            snapshot: plan.snapshot,
            composition: plan.composition,
            media: plan.media,
            output: sheet.output.get()?,
            rate: plan.rate,
            end: Some((plan.length * TICKS_PER_SECOND as f64) as i64),
            audio: true,
        })
    }
    pub(super) fn film_placed(&self, viewer: &Viewer, sheet: Sheet) -> Option<Placed> {
        sheet.viewer.replace(Some(viewer.clone()));
        Some(Placed(sheet))
    }
}
