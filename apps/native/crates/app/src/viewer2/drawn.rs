//! The viewer's options, its outline and the popout's window where the
//! interface is drawn by GPUI. The View menu's items are the drawn menu bar's.
use super::*;
use gpui::{
    App, Bounds, DevicePixels, FocusHandle, InteractiveElement as _, IntoElement, MouseButton,
    ParentElement as _, Pixels, Render, Size, Styled as _, Task, TitlebarOptions, WeakEntity,
    Window, WindowBounds, WindowHandle, WindowOptions, canvas, div, prelude::*, px, size,
};
use pm_engine_service::{
    Output, Viewer,
    screen::{ScreenPicture, Second},
};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::Arc,
};

pub fn install(_entity: &gpui::Entity<Controller>, _cx: &mut App) {}

/// Checkmarks of View ▸ Skimming: the drawn menu reads the state itself.
pub fn update_skim_checks(_skimming: bool, _audio: bool) {}

/// The screens by their headroom, which only the Mac tells.
pub fn screens() -> Vec<serde_json::Value> {
    vec![]
}

/// The popout viewer: a window of its own for the editor's pictures, each
/// drawn once for both ([`Viewer::beside`]).
pub struct Popout {
    /// A popout's own viewer, which only the Mac's has.
    pub viewer: Rc<RefCell<Option<Viewer>>>,
    pub output: Rc<Cell<Option<Output>>>,
    /// The window's room for the picture, in its pixels.
    room: Rc<Cell<Size<u32>>>,
    second: Rc<Second>,
    /// The window goes when this does.
    _open: async_channel::Sender<()>,
}
impl Popout {
    fn open(
        title: &str,
        controller: &Controller,
        cx: &mut Context<Controller>,
    ) -> anyhow::Result<(Self, async_channel::Receiver<()>)> {
        let (closed, rx) = async_channel::bounded(1);
        let (open, gone) = async_channel::bounded::<()>(1);
        let (output, room, second) = (Rc::default(), Rc::default(), Rc::<Second>::default());
        let bar = pm_shell::tokens().metrics.toolbar;
        let view = Picture {
            controller: cx.weak_entity(),
            host: controller.host.clone(),
            output: Rc::clone(&output),
            room: Rc::clone(&room),
            second: second.clone(),
            shown: None,
            asked: false,
            wake: None,
            focus: cx.focus_handle(),
        };
        let options = WindowOptions::new()
            .titlebar(Some(TitlebarOptions {
                title: Some(title.to_owned().into()),
                ..Default::default()
            }))
            .window_bounds(Some(WindowBounds::Windowed(Bounds::new(
                Default::default(),
                size(px(640.), px(360. + bar)),
            ))))
            .window_min_size(Some(size(px(240.), px(135. + bar))))
            // It plays as well while another window has the keyboard.
            .inactive_frame_interval(None);
        let window: WindowHandle<Picture> = cx.open_window(options, |window, cx| {
            window.on_window_should_close(cx, move |_, _| {
                let _ = closed.try_send(());
                true
            });
            cx.new(|cx| {
                view.follow(window, cx);
                window.focus(&view.focus, cx);
                view
            })
        })?;
        cx.spawn(async move |_, cx| {
            let _ = gone.recv().await;
            let _ = window.update(cx, |_, window, _| window.remove_window());
        })
        .detach();
        let viewer = Rc::default();
        Ok((Self { viewer, output, room, second, _open: open }, rx))
    }
    pub fn shutdown(self) {}
}
/// The whole composition as large as `room` has it.
fn fitted([w, h]: [f64; 2], room: Size<u32>) -> Option<Output> {
    let (across, down) = (f64::from(room.width) / w, f64::from(room.height) / h);
    let scale = across.min(down);
    (scale.is_finite() && scale > 0.).then(|| Output {
        width: (w * scale).round().max(1.) as u32,
        height: (h * scale).round().max(1.) as u32,
        display: 0,
        headroom: 1.,
        crop: None,
    })
}

/// What is in the window.
struct Picture {
    controller: WeakEntity<Controller>,
    host: Rc<RefCell<pm_shell::Host>>,
    output: Rc<Cell<Option<Output>>>,
    room: Rc<Cell<Size<u32>>>,
    second: Rc<Second>,
    shown: Option<ScreenPicture>,
    /// A frame is asked for.
    asked: bool,
    /// Asks for one when the next picture may be taken.
    wake: Option<Task<()>>,
    focus: FocusHandle,
}
impl Picture {
    fn follow(&self, window: &Window, cx: &Context<Self>) {
        let news = self.second.news.clone();
        cx.spawn_in(window, async move |this, cx| {
            while news.recv().await.is_ok() {
                if this.update_in(cx, |this, window, cx| this.ask(window, cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
    }
    /// Looks for a picture in the window's next frame, which one that can't be
    /// seen doesn't get.
    fn ask(&mut self, window: &mut Window, cx: &Context<Self>) {
        if !std::mem::replace(&mut self.asked, true) {
            cx.on_next_frame(window, |this, window, cx| {
                this.asked = false;
                this.pick(window, cx);
            });
        }
    }
    fn pick(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let fits = self.controller.upgrade().and_then(|v| fitted(v.read(cx).dimensions, self.room.get()));
        if fits != self.output.get() || self.second.missed() {
            let _ = self.controller.update(cx, |v, _| v.options_applied());
        }
        let Some(context) = gpui_wgpu::WgpuContextHandle::from_window(window) else { return };
        // A window on a new device can't paint the one it had.
        if self.shown.as_ref().is_some_and(|old| old.device != *context.device()) {
            self.shown = None;
        }
        if let Some(new) = self.second.picture(context.device())
            && Some((new.output.width, new.output.height))
                == self.output.get().map(|o| (o.width, o.height))
            && self.shown.as_ref().is_none_or(|old| !Arc::ptr_eq(&old.texture, &new.texture))
        {
            self.shown = Some(new);
            cx.notify();
        }
        // A frame asked for now would come before the picture's time or, as
        // nothing is drawn meanwhile, well after it.
        self.wake = self.second.next_in().map(|wait| {
            cx.spawn_in(window, async move |this, cx| {
                cx.background_executor().timer(wait).await;
                let _ = this.update_in(cx, |this, window, cx| this.ask(window, cx));
            })
        });
    }
    fn paint(&mut self, place: Bounds<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let scale = window.scale_factor();
        let room = place.size.map(|side| (f32::from(side) * scale).round() as u32);
        if self.room.replace(room) != room {
            self.ask(window, cx);
        }
        let Some(shown) = &self.shown else { return };
        let (w, h) = (shown.output.width, shown.output.height);
        // One of an older size fills the room as well as it can.
        let Some(fits) = fitted([w.into(), h.into()], room) else { return };
        let at = |room: u32, side: u32| px((room.saturating_sub(side) / 2) as f32 / scale);
        let origin =
            place.origin + gpui::point(at(room.width, fits.width), at(room.height, fits.height));
        let side = |side: u32| px(side as f32 / scale);
        window.paint_texture(
            Bounds::new(origin, size(side(fits.width), side(fits.height))),
            shown.texture.clone(),
            size(DevicePixels(w as i32), DevicePixels(h as i32)),
        );
    }
}
impl Render for Picture {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (this, host, ups) = (cx.entity(), self.host.clone(), self.host.clone());
        div()
            .size_full()
            .bg(gpui::black())
            .track_focus(&self.focus)
            .on_key_down(move |event, window, cx| {
                if event.keystroke.key == "escape" && window.is_fullscreen() {
                    window.toggle_fullscreen();
                    cx.stop_propagation();
                } else if pm_shell::popout_key_down(&host, event, window, cx) {
                    cx.stop_propagation();
                }
            })
            .on_key_up(move |event, window, cx| {
                pm_shell::popout_key_up(&ups, event, window, cx);
            })
            .on_mouse_down(MouseButton::Left, |event, window, _| {
                if event.click_count == 2 {
                    window.toggle_fullscreen();
                }
            })
            .child(
                canvas(
                    |_, _, _| (),
                    move |place, _, window, cx| {
                        this.update(cx, |this, cx| this.paint(place, window, cx));
                    },
                )
                .size_full(),
            )
    }
}

impl Controller {
    pub(super) fn master(&self, viewer: &Viewer) -> anyhow::Result<()> {
        viewer.mastering(self.output_mode.mastering())
    }
    /// The popout shows the viewer's pictures, with the guides alone.
    pub(super) fn options_applied(&mut self) {
        let Some(viewer) = &self.viewer else { return };
        let beside = self.popout.as_ref().and_then(|popout| {
            popout.output.set(fitted(self.dimensions, popout.room.get()));
            Some(popout.second.sized(popout.output.get()?, self.popout_overlay()))
        });
        if let Err(e) = viewer.beside(beside) {
            self.message = format!("Popout viewer failed: {e}");
        }
    }
    pub(super) fn window_title(&self) -> String {
        self.host.borrow().document_title().0
    }
    pub(super) fn open_popout(
        &self,
        title: &str,
        cx: &mut Context<Self>,
    ) -> anyhow::Result<(Popout, async_channel::Receiver<()>)> {
        Popout::open(title, self, cx)
    }
    /// A new document (or a first popout): its viewer draws for both windows.
    pub fn rebuild_popout_viewer(&mut self) {
        self.options_applied();
    }
}
