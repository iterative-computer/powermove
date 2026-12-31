//! Linux's application host: a Wayland or X11 session, and windows drawn with
//! the engine's own device.
use super::{Finish, Gate, OpenUrls, restore_session};
use crate::{integration, native};
use gpui::*;
use gpui_wgpu::{DeviceMaker, WgpuDeviceRequirements};
use pm_design::{Scheme, Tokens};
use std::{
    cell::{Cell, RefCell},
    path::PathBuf,
    rc::Rc,
};

thread_local! {
    static PLATFORM: RefCell<Option<Rc<dyn Platform>>> = const { RefCell::new(None) };
    /// The left button went down over an editor window and has not come up.
    static BUTTON: Cell<bool> = const { Cell::new(false) };
}
/// The platform the app runs on, for the clipboard and the dialogs of code
/// that has no `App` at hand. None before the app starts and off its thread.
pub fn platform() -> Option<Rc<dyn Platform>> {
    PLATFORM.with_borrow(Clone::clone)
}
/// Launch with the maker of the engine's device and the app's panels and
/// commands.
pub fn run_integrated(device: DeviceMaker, factory: integration::Factory) -> anyhow::Result<()> {
    launch(device, factory, None, None)
}
/// As `run_integrated`, with no editor window until `gate` calls its `Finish`.
/// Files dropped here are files already: none is written to a folder for them.
pub fn run_gated(
    device: DeviceMaker,
    factory: integration::Factory,
    gate: Gate,
    open_urls: OpenUrls,
    _drop_directory: PathBuf,
) -> anyhow::Result<()> {
    launch(device, factory, Some(gate), Some(open_urls))
}
fn launch(
    device: DeviceMaker,
    factory: integration::Factory,
    gate: Option<Gate>,
    open_urls: Option<OpenUrls>,
) -> anyhow::Result<()> {
    let platform = gpui_linux::current_platform(false);
    PLATFORM.set(Some(platform.clone()));
    let app = Application::with_platform(platform);
    let (urls_tx, urls_rx) = async_channel::unbounded::<Vec<String>>();
    app.on_open_urls(move |urls| {
        let _ = urls_tx.try_send(urls);
    });
    app.run(move |cx| {
        cx.set_gpu_requirements(Box::new(WgpuDeviceRequirements {
            device: Some(device),
            ..Default::default()
        }));
        if let Some(open_urls) = open_urls {
            cx.spawn(async move |cx| {
                while let Ok(urls) = urls_rx.recv().await {
                    cx.update(|cx| open_urls(urls, cx));
                }
            })
            .detach();
        }
        cx.set_global(integration::AppIntegration(factory));
        native::install_menus();
        let finish: Finish = Rc::new(restore_session);
        match gate {
            Some(gate) => gate(finish, cx),
            None => finish(cx),
        }
    });
    Ok(())
}
/// An editor window saw the left button go down or come up.
pub(crate) fn note_button(down: bool) {
    BUTTON.set(down);
}
/// Whether the left mouse button is down now, as the windows saw it: the
/// desktop sends the release to the window the press was in, wherever it is.
pub(super) fn button_down() -> bool {
    BUTTON.get()
}
/// The appearance the system asks for.
pub(super) fn system_scheme() -> Scheme {
    match platform().map(|platform| platform.window_appearance()) {
        Some(WindowAppearance::Light | WindowAppearance::VibrantLight) => Scheme::Light,
        _ => Scheme::Dark,
    }
}
/// The window's bar, its edges and its corners are drawn here
/// (`native::Host::frame`).
pub(super) fn window_options() -> WindowOptions {
    WindowOptions::new()
        .linux_window_background(LinuxWindowBackground::Transparent)
        .window_decorations(Some(WindowDecorations::Client))
}
pub(super) fn install_host(
    window: &mut Window,
    tokens: Tokens,
    cx: &mut App,
) -> (Rc<RefCell<native::Host>>, async_channel::Receiver<native::Command>) {
    native::Host::install(window, tokens, cx)
}
