//! The Mac's application host: AppKit's application and the Metal device.
use super::{Finish, Gate, OpenUrls, open_editor, open_editor_window, restore_session, tokens};
use crate::{integration, native, view};
use gpui::{prelude::*, *};
use pm_design::{Scheme, Tokens};
use std::{cell::RefCell, path::PathBuf, rc::Rc};
struct SharedMetalDevice(metal::Device);
impl Global for SharedMetalDevice {}
/// Initializes native chrome with activation prohibited and every window hidden.
#[cfg(debug_assertions)]
pub fn smoke() -> anyhow::Result<()> {
    launch(
        metal::Device::system_default().ok_or_else(|| anyhow::anyhow!("Metal unavailable"))?,
        true,
        None,
        None,
        None,
        None,
    )
}
/// Launch using the engine device and app-owned panel/command implementation.
pub fn run_integrated(device: metal::Device, factory: integration::Factory) -> anyhow::Result<()> {
    launch(device, false, Some(factory), None, None, None)
}
/// As `run_integrated`, with no editor window until `gate` calls its `Finish`.
pub fn run_gated(
    device: metal::Device,
    factory: integration::Factory,
    gate: Gate,
    open_urls: OpenUrls,
    drop_directory: PathBuf,
) -> anyhow::Result<()> {
    launch(
        device,
        false,
        Some(factory),
        Some(gate),
        Some(open_urls),
        Some(drop_directory),
    )
}
fn launch(
    device: metal::Device,
    smoke: bool,
    factory: Option<integration::Factory>,
    gate: Option<Gate>,
    open_urls: Option<OpenUrls>,
    drop_directory: Option<PathBuf>,
) -> anyhow::Result<()> {
    native::install_identity();
    let platform = gpui_macos::MacPlatform::new_with_metal_device(false, device.clone());
    let platform = match drop_directory {
        Some(path) => platform.with_drop_directory(path),
        None => platform,
    };
    let app = Application::with_platform(Rc::new(platform));
    let app = if smoke {
        app.with_activation_policy(MacActivationPolicy::Prohibited)
    } else {
        app
    };
    // A cold start delivers its documents before `run`'s callback: listen
    // first, hand them over once the app exists.
    let (urls_tx, urls_rx) = async_channel::unbounded::<Vec<String>>();
    app.on_open_urls(move |urls| {
        let _ = urls_tx.try_send(urls);
    });
    let ready = Rc::new(std::cell::Cell::new(false));
    if !smoke {
        let ready = ready.clone();
        app.on_reopen(move |cx| {
            if ready.get() {
                reopen_editor(cx);
            }
        });
    }
    app.with_accessibility_forced().run(move |cx| {
        cx.set_global(SharedMetalDevice(device));
        if let Some(open_urls) = open_urls {
            cx.spawn(async move |cx| {
                while let Ok(urls) = urls_rx.recv().await {
                    cx.update(|cx| open_urls(urls, cx));
                }
            })
            .detach();
        }
        if let Some(factory) = factory {
            cx.set_global(integration::AppIntegration(factory));
        }
        native::install_menus();
        native::install_accent();
        // Dev/test appearance override: menus and sheets follow it too.
        if std::env::var_os("PM_NATIVE_APPEARANCE").is_some() {
            native::app_appearance(&tokens());
        }
        if smoke {
            open_editor_window(cx, false, None, None);
        } else if let Some(gate) = gate {
            gate(
                Rc::new(move |cx| {
                    restore_session(cx);
                    ready.set(true);
                }),
                cx,
            );
        } else {
            restore_session(cx);
            ready.set(true);
        }
        if smoke {
            cx.quit();
        } else if objc2_foundation::NSBundle::mainBundle()
            .bundleIdentifier()
            .is_none()
        {
            // A bare binary (`cargo run`) isn't activated by LaunchServices.
            // A bundled app never asks: LaunchServices brings a normal launch
            // forward itself, and a background one (`open -g`, a login item,
            // an agent) must stay behind the person's app; an activation
            // request at launch could take the launcher's grant and come
            // to the front anyway.
            cx.activate(false);
        }
    });
    Ok(())
}
/// Development builds: an app that runs `run` and shows nothing (never
/// activated, no Dock icon): captures of real windows placed off every
/// display (`gpui_macos::allow_offscreen_windows`).
#[cfg(debug_assertions)]
pub fn capture_app(device: metal::Device, run: impl FnOnce(&mut App) + 'static) {
    let platform = gpui_macos::MacPlatform::new_with_metal_device(false, device.clone());
    Application::with_platform(Rc::new(platform))
        .with_activation_policy(MacActivationPolicy::Prohibited)
        .run(move |cx| {
            cx.set_global(SharedMetalDevice(device));
            run(cx);
        });
}
/// Whether the left mouse button is down now, as the hardware (HID system)
/// state has it: whatever events reached this app, or the session's view of
/// the button after a release that went astray.
pub(super) fn button_down() -> bool {
    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {
        fn CGEventSourceButtonState(state: i32, button: u32) -> bool;
    }
    // Held only while both the hardware (kCGEventSourceStateHIDSystemState)
    // and the session (kCGEventSourceStateCombinedSessionState, which also
    // sees posted events) say so: a release over an extension's own window
    // (a native panel body) never reaches the editor view, and a drag must
    // still end there with its drop (PM-289).
    unsafe { CGEventSourceButtonState(1, 0) && CGEventSourceButtonState(0, 0) }
}
/// The appearance the system asks for.
pub(super) fn system_scheme() -> Scheme {
    use objc2_app_kit::*;
    let app = NSApplication::sharedApplication(objc2::MainThreadMarker::new().unwrap());
    let name = app.effectiveAppearance().name().to_string();
    if name.contains("Dark") {
        Scheme::Dark
    } else {
        Scheme::Light
    }
}
/// AppKit calls this when the Dock icon is clicked with no visible windows.
fn reopen_editor(cx: &mut App) {
    let existing = cx
        .windows()
        .into_iter()
        .find_map(|handle| handle.downcast::<view::Editor>());
    if let Some(existing) = existing {
        let _ = existing.update(cx, |editor, window, _| {
            // AppKit restores minimized windows as part of its default reopen.
            if let Some(host) = &editor.host {
                let host = host.borrow();
                if !host.window.isMiniaturized() && !host.window.isVisible() {
                    window.activate();
                }
            }
        });
    } else {
        open_editor(cx);
    }
}
pub(super) fn window_options() -> WindowOptions {
    // Content runs under the glass toolbar (full-size content view), so the
    // window tint and blur continue behind it.
    WindowOptions::new().macos_window_background(MacosWindowBackground::Transparent)
}
pub(super) fn install_host(
    window: &mut Window,
    tokens: Tokens,
    cx: &mut App,
) -> (Rc<RefCell<native::Host>>, async_channel::Receiver<native::Command>) {
    let device = cx.global::<SharedMetalDevice>().0.clone();
    native::Host::install(window, &device, tokens)
}
