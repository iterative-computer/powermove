//! Telemetry's place in the app (`pm-telemetry`): it starts before the first
//! window, beats the main thread's heartbeat for the hang watchdog, follows
//! whether the app is active, and reports the launch once the first window
//! has drawn. Release/dist builds compile it in (`--features telemetry`);
//! elsewhere every call is empty.
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

const LOCAL_PANIC_LOG_MAX_BYTES: usize = 64 * 1024;
const LOCAL_PANIC_MSG_MAX_BYTES: usize = 2048;
const LOCAL_PANIC_BT_MAX_BYTES: usize = 16 * 1024;

fn truncate_utf8(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

fn format_local_panic_entry(
    now_ms: i64,
    version: &str,
    build: &str,
    pid: u32,
    thread_name: &str,
    location: Option<&str>,
    message: &str,
    backtrace: &str,
) -> String {
    let msg = truncate_utf8(message, LOCAL_PANIC_MSG_MAX_BYTES);
    let bt = truncate_utf8(backtrace, LOCAL_PANIC_BT_MAX_BYTES);
    let loc = location.unwrap_or("<unknown>");
    format!(
        "=== panic ts_ms={now_ms} version={version} build={build} pid={pid} thread={thread_name:?} ===\n\
         location: {loc}\n\
         message: {msg}\n\
         backtrace:\n{bt}\n\n"
    )
}

fn append_bounded_panic_log(path: &Path, entry: &str) {
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let existing = std::fs::read_to_string(path).unwrap_or_default();
    let combined = if existing.len() + entry.len() <= LOCAL_PANIC_LOG_MAX_BYTES {
        format!("{existing}{entry}")
    } else if entry.len() >= LOCAL_PANIC_LOG_MAX_BYTES {
        truncate_utf8(entry, LOCAL_PANIC_LOG_MAX_BYTES).to_owned()
    } else {
        let keep = LOCAL_PANIC_LOG_MAX_BYTES - entry.len();
        let mut start = existing.len().saturating_sub(keep);
        while start < existing.len() && !existing.is_char_boundary(start) {
            start += 1;
        }
        format!("{}{entry}", &existing[start..])
    };
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .open(path)
    {
        let _ = file.write_all(combined.as_bytes());
        let _ = file.flush();
        let _ = file.sync_data();
    }
}

/// A crash that is no panic, in our code or a library's, leaves its own file
/// in a folder of its own: the Error Log takes `diagnostics` only as it made it.
#[cfg(target_os = "linux")]
pub fn install_crash_log(profile: &Path) {
    #[cfg(target_arch = "x86_64")]
    pm_telemetry::crash_log::install(
        &profile.join("crashes"),
        env!("CARGO_PKG_VERSION"),
        env!("PM_BUILD_COMMIT"),
    );
}

/// Persists every panic's location, payload message, and backtrace to a
/// bounded local-only file (`<profile>/diagnostics/last-panic.log`) before
/// unwinding can hit a non-unwinding FFI boundary (`extern "C" fn step` ->
/// `panic_cannot_unwind` -> `abort()`). Never leaves the local machine.
fn install_local_panic_log(profile: &Path, app_version: &str, build: &str) {
    static INSTALLED: OnceLock<PathBuf> = OnceLock::new();
    static IN_HOOK: AtomicBool = AtomicBool::new(false);
    let log_path = profile.join("diagnostics").join("last-panic.log");
    if INSTALLED.set(log_path.clone()).is_err() {
        return;
    }
    let version = app_version.to_owned();
    let build = build.to_owned();
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        if !IN_HOOK.swap(true, Ordering::Relaxed) {
            let now_ms = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_millis() as i64);
            let thread = std::thread::current();
            let thread_name = thread.name().unwrap_or("<unnamed>");
            let location = info
                .location()
                .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()));
            let message = if let Some(s) = info.payload().downcast_ref::<&str>() {
                (*s).to_owned()
            } else if let Some(s) = info.payload().downcast_ref::<String>() {
                s.clone()
            } else {
                "<non-string panic payload>".to_owned()
            };
            let bt = std::backtrace::Backtrace::force_capture();
            // The packed program holds no names: its addresses are read with
            // the debug file of the same build (tools/linux/trace.py).
            #[cfg(target_os = "linux")]
            let bt = format!("program at {:#x}\n{bt:#}", pm_telemetry::process::program().map_or(0, |p| p.start));
            #[cfg(not(target_os = "linux"))]
            let bt = bt.to_string();
            let entry = format_local_panic_entry(
                now_ms,
                &version,
                &build,
                std::process::id(),
                thread_name,
                location.as_deref(),
                &message,
                &bt,
            );
            append_bounded_panic_log(&log_path, &entry);
            IN_HOOK.store(false, Ordering::Relaxed);
        }
        previous(info);
    }));
}

/// The bytes the app holds on the graphics card, where they can be asked for.
pub type CardBytes = Option<std::sync::Arc<dyn Fn() -> u64 + Send + Sync>>;

/// Which Powermove this is, as its package says: only the one that is given
/// out has the file (`package.py --release`), as on the Mac only that bundle
/// has the shipped identity. Anything built or packed otherwise has none, and
/// sends nothing.
#[cfg(target_os = "linux")]
fn packaged() -> Option<String> {
    let program = std::env::current_exe().ok()?;
    let id = std::fs::read_to_string(program.parent()?.parent()?.join("share/powermove/id")).ok()?;
    Some(id.trim().to_owned())
}

/// The mode telemetry runs in this session. `graphics`: the card and its
/// driver, where the chip's name doesn't say them.
pub fn init(
    profile: &Path,
    info_plist: Option<&str>,
    development: bool,
    metal_bytes: CardBytes,
    graphics: Option<(String, String)>,
) -> pm_telemetry::Mode {
    let marked = info_plist.is_some_and(|plist| {
        plist.contains("<key>PMRequireProfile</key>") || plist.contains("<key>PMLaneProfile</key>")
    });
    let plist_string = |key: &str| {
        let plist = info_plist?;
        let after = &plist[plist.find(&format!("<key>{key}</key>"))?..];
        let start = after.find("<string>")? + "<string>".len();
        let end = after[start..].find("</string>")?;
        Some(after[start..start + end].trim().to_owned())
    };
    let bundle_id = plist_string("CFBundleIdentifier");
    #[cfg(target_os = "linux")]
    let bundle_id = bundle_id.or_else(packaged);
    // Known once there is a window (`install`).
    #[cfg(not(target_os = "macos"))]
    let displays = None;
    #[cfg(target_os = "macos")]
    let displays = objc2::MainThreadMarker::new()
        .map(|mtm| {
            let screens = objc2_app_kit::NSScreen::screens(mtm);
            let scale = screens
                .iter()
                .map(|s| s.backingScaleFactor() as f32)
                .fold(1f32, f32::max);
            (screens.len() as u32, scale)
        })
        .or(Some((1, 1.)));
    let app_version = plist_string("CFBundleShortVersionString")
        .unwrap_or_else(|| env!("CARGO_PKG_VERSION").to_owned());
    let build = env!("PM_BUILD_COMMIT").to_owned();
    install_local_panic_log(profile, &app_version, &build);
    pm_telemetry::init(pm_telemetry::Config {
        profile: profile.to_owned(),
        app_version,
        build,
        bundle_id,
        headless: false,
        development: development || marked,
        debug_build: cfg!(debug_assertions),
        displays,
        graphics,
        metal_bytes,
    })
}

/// When the first run's own window (the intro and setup, or the copy of an
/// older library) showed and when the person was through it, in
/// milliseconds since the process started. 0: this launch had none.
static WELCOME: [std::sync::atomic::AtomicU64; 2] = [
    std::sync::atomic::AtomicU64::new(0),
    std::sync::atomic::AtomicU64::new(0),
];

/// The first run's window is on screen.
pub fn welcome_shown() {
    let now = pm_telemetry::since_process_start_ms().max(1);
    let _ = WELCOME[0].compare_exchange(0, now, Ordering::Relaxed, Ordering::Relaxed);
}

/// The person is through the first run: the editor opens next.
pub fn welcome_finished() {
    WELCOME[1].store(pm_telemetry::since_process_start_ms().max(1), Ordering::Relaxed);
}

/// What a launch took of a person's waiting: to the first window, and to
/// the editor. The intro and setup in between are theirs to take as long as
/// they like, and are not the app being slow.
fn launch_times(shown: u64, finished: u64, first_window: u64, interactive: u64) -> (u64, u64) {
    if shown == 0 {
        return (first_window, interactive);
    }
    let setup = finished.saturating_sub(shown);
    (shown.min(first_window), interactive.saturating_sub(setup))
}

/// With the first window: the heartbeat, the app's activity, the launch
/// report after the first frame, and the forced-failure checks.
pub fn install(window: &mut gpui::Window, cx: &mut gpui::App) {
    if !pm_telemetry::running() {
        return;
    }
    pm_telemetry::main_thread::install();
    crate::gpui_system::feel::observe(pm_telemetry::frame, pm_telemetry::note_input);
    // Four beats a second: the watchdog calls a main thread hung after 2 s.
    let timer = cx.background_executor().clone();
    cx.spawn(async move |_| {
        loop {
            pm_telemetry::main_thread::beat();
            timer.timer(Duration::from_millis(250)).await;
        }
    })
    .detach();
    #[cfg(target_os = "linux")]
    {
        beat_the_queue(cx);
        tell_once(cx);
    }
    follow_activity(cx);
    let first_window_ms = pm_telemetry::since_process_start_ms();
    window.on_next_frame(move |window, _| {
        // The frame after the first one: the first has been presented.
        window.on_next_frame(move |_window, _cx| {
            #[cfg(target_os = "linux")]
            {
                let (count, largest) = _cx.screens();
                let scale = if count == 1 { _window.scale_factor() } else { largest };
                pm_telemetry::screens(count, scale, _cx.compositor_name());
            }
            let [shown, finished] = [0, 1].map(|i| WELCOME[i].load(Ordering::Relaxed));
            let (window, interactive) = launch_times(
                shown,
                finished,
                first_window_ms,
                pm_telemetry::since_process_start_ms(),
            );
            pm_telemetry::launched(window, interactive);
        });
        window.refresh();
    });
    if let Some(failure) = pm_telemetry::dev_failure() {
        let timer = cx.background_executor().clone();
        cx.spawn(async move |_| {
            timer.timer(Duration::from_secs(5)).await;
            force(&failure);
        })
        .detach();
    }
}

/// `PM_TELEMETRY_DEV_FAIL` (only with `PM_TELEMETRY_DEV=1`): the failures
/// the end-to-end check forces on the main thread.
fn force(failure: &str) {
    match failure {
        "panic" => panic!("PM_TELEMETRY_DEV_FAIL forced panic"),
        "abort" => std::process::abort(),
        // SAFETY: none; this is the forced segmentation fault the crash
        // report check needs.
        "segv" => unsafe { std::ptr::null_mut::<u64>().write_volatile(1) },
        // The watchdog counts hangs only while the app is active; a lane app
        // stays in the background, so the check marks it active itself.
        "hang" => {
            pm_telemetry::set_active(true);
            std::thread::sleep(Duration::from_secs(3));
        }
        _ => {}
    }
}

/// On the first start that sends, the person is told so before anything
/// leaves, with the way to turn it off.
#[cfg(target_os = "linux")]
fn tell_once(cx: &mut gpui::App) {
    let timer = cx.background_executor().clone();
    cx.spawn(async move |cx| {
        while pm_telemetry::notice_waits() {
            timer.timer(Duration::from_millis(250)).await;
            if pm_telemetry::sharing() && cx.update(show_notice) {
                break;
            }
        }
    })
    .detach();
}

/// False while there is no window for it, or another toast is up there.
#[cfg(target_os = "linux")]
fn show_notice(cx: &mut gpui::App) -> bool {
    use gpui::AppContext as _;
    let Some((editor, window)) = crate::entry::editor_windows(cx).into_iter().next() else {
        return false;
    };
    if editor.read(cx).action_toast.as_ref().is_some_and(|toast| toast.read(cx).live()) {
        return false;
    }
    let settings = |cx: &mut gpui::App| cx.defer(|cx| crate::settings_window::show_page("privacy", cx));
    window
        .update(cx, |_, window, cx| {
            let front = window.window_handle();
            let toast = cx.new(|cx| {
                crate::action_toast::ToastView::closable(
                    pm_telemetry::NOTICE.into(),
                    ("Open Settings", settings),
                    |_| {},
                    cx,
                )
                .lapsing(Duration::from_secs(20), front)
            });
            editor.update(cx, |v, cx| {
                v.action_toast = Some(toast);
                cx.notify();
            });
            // The frame after the one that drew it.
            window.on_next_frame(|window, _| {
                window.on_next_frame(|_, _| pm_telemetry::notice_shown());
                window.refresh();
            });
        })
        .is_ok()
}

/// The main thread's second heartbeat (`main_thread::post_queue_beats`): a
/// task that only a thread of its own wakes, without the shared timers.
#[cfg(target_os = "linux")]
fn beat_the_queue(cx: &mut gpui::App) {
    let (post, posted) = async_channel::bounded(1);
    cx.spawn(async move |_| {
        while posted.recv().await.is_ok() {
            pm_telemetry::main_thread::queue_answered();
        }
    })
    .detach();
    let _ = std::thread::Builder::new().name("pm-main-queue-beat".into()).spawn(move || {
        pm_telemetry::main_thread::post_queue_beats(|| {
            let _ = post.try_send(());
        })
    });
}

#[cfg(not(target_os = "macos"))]
thread_local! {
    static SETTINGS: std::cell::Cell<Option<gpui::AnyWindowHandle>> = const { std::cell::Cell::new(None) };
}
/// The Settings window, for a `hang`'s surface.
#[cfg(not(target_os = "macos"))]
pub fn settings_opened(window: gpui::AnyWindowHandle) {
    SETTINGS.set(Some(window));
}

#[cfg(not(target_os = "macos"))]
fn follow_activity(cx: &mut gpui::App) {
    let timer = cx.background_executor().clone();
    cx.spawn(async move |cx| {
        loop {
            let window = cx.update(|cx| cx.active_window());
            let front = window.is_some();
            crate::gpui_system::note_front(front);
            pm_telemetry::set_active(front);
            if front {
                pm_telemetry::note_settings_key(window == SETTINGS.get());
            }
            timer.timer(Duration::from_millis(250)).await;
        }
    })
    .detach();
}
#[cfg(target_os = "macos")]
fn follow_activity(_: &mut gpui::App) {
    use objc2_app_kit::{
        NSApplicationDidBecomeActiveNotification, NSApplicationDidResignActiveNotification,
    };
    for (name, active) in [
        (unsafe { NSApplicationDidBecomeActiveNotification }, true),
        (unsafe { NSApplicationDidResignActiveNotification }, false),
    ] {
        let block = block2::RcBlock::new(
            move |_: std::ptr::NonNull<objc2_foundation::NSNotification>| {
                pm_telemetry::set_active(active);
            },
        );
        // SAFETY: a notification name constant; the observer lives for the
        // process.
        let token = unsafe {
            objc2_foundation::NSNotificationCenter::defaultCenter()
                .addObserverForName_object_queue_usingBlock(Some(name), None, None, &block)
        };
        std::mem::forget(token);
    }
    // A `hang`'s surface: the Settings window is key, or another window is.
    let block = block2::RcBlock::new(
        |note: std::ptr::NonNull<objc2_foundation::NSNotification>| {
            // SAFETY: AppKit hands a live notification whose object is the window.
            let window = unsafe { note.as_ref() }
                .object()
                .and_then(|o| o.downcast::<objc2_app_kit::NSWindow>().ok());
            pm_telemetry::note_settings_key(
                window.is_some_and(|w| pm_shell::settings_window::is_settings(&w)),
            );
        },
    );
    // SAFETY: a notification name constant; the observer lives for the process.
    let token = unsafe {
        objc2_foundation::NSNotificationCenter::defaultCenter()
            .addObserverForName_object_queue_usingBlock(
                Some(objc2_app_kit::NSWindowDidBecomeKeyNotification),
                None,
                None,
                &block,
            )
    };
    std::mem::forget(token);
    if let Some(mtm) = objc2::MainThreadMarker::new() {
        pm_telemetry::set_active(objc2_app_kit::NSApplication::sharedApplication(mtm).isActive());
    }
}

/// An open on its way: reported once its first publication arrives (the
/// project on screen), its facts counted off the main thread.
pub struct Opening {
    pub started: std::time::Instant,
    pub source: pm_telemetry::OpenSource,
    /// The kernel opened it; the next publication shows it.
    pub settled: bool,
}

static NEXT_OPEN_NEW: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// A new project was made (it opens next, as `new`).
pub fn project_created() {
    if pm_telemetry::enabled() {
        NEXT_OPEN_NEW.store(true, std::sync::atomic::Ordering::Relaxed);
        pm_telemetry::capture(pm_telemetry::Event::ProjectCreated(
            pm_telemetry::ProjectCreated {},
        ));
    }
}

/// An open from Home or the library: a project made just before is `new`.
pub fn home_source() -> pm_telemetry::OpenSource {
    if NEXT_OPEN_NEW.swap(false, std::sync::atomic::Ordering::Relaxed) {
        pm_telemetry::OpenSource::New
    } else {
        pm_telemetry::OpenSource::Recent
    }
}

/// An open by its kernel source (a file, the library, a new project).
pub fn note_source(slot: &mut Option<Opening>, source: &pm_kernel::session::SessionSource) {
    use pm_kernel::session::SessionSource;
    let source = match source {
        SessionSource::File(_) => pm_telemetry::OpenSource::File,
        SessionSource::New(_) | SessionSource::Created(_) => pm_telemetry::OpenSource::New,
        SessionSource::Library { .. } => home_source(),
    };
    match slot {
        Some(opening) if !opening.settled => opening.source = source,
        _ => *slot = opening(source),
    }
}

/// A tool chosen (only the shipped tools are named).
pub fn tool_selected(command: &str) {
    if !pm_telemetry::enabled() {
        return;
    }
    let tool_id = match command {
        "toolSelect" => "select",
        "toolHand" => "hand",
        "toolZoom" => "zoom",
        "toolRotate" => "rotate",
        "toolAnchor" => "anchor",
        "toolShape" => "shape",
        "toolPen" => "pen",
        "toolText" => "text",
        "toolComment" => "comment",
        _ => return,
    };
    pm_telemetry::capture(pm_telemetry::Event::ToolSelected(
        pm_telemetry::ToolSelected { tool_id },
    ));
}

pub fn opening(source: pm_telemetry::OpenSource) -> Option<Opening> {
    pm_telemetry::enabled().then(|| Opening {
        started: std::time::Instant::now(),
        source,
        settled: false,
    })
}

pub fn project_opened(opening: Opening, published: std::sync::Arc<pm_kernel::Published>) {
    let open_ms = opening.started.elapsed().as_millis() as u64;
    let _ = std::thread::Builder::new()
        .name("pm-telemetry-open".into())
        .spawn(move || {
            let Some(facts) = Facts::of_published(&published) else {
                return;
            };
            pm_telemetry::capture(pm_telemetry::Event::ProjectOpened(
                pm_telemetry::ProjectOpened {
                    source: opening.source,
                    open_ms,
                    layer_count: pm_telemetry::count_bucket(facts.layers),
                    comp_count: pm_telemetry::count_bucket(facts.comps),
                    duration: pm_telemetry::duration_bucket(facts.duration),
                    fps: facts.fps as f32,
                    resolution: pm_telemetry::resolution_bucket(
                        facts.width as u32,
                        facts.height as u32,
                    ),
                    has_3d: facts.has_3d,
                    extension_effect_count: pm_telemetry::count_bucket(facts.extension_effects),
                },
            ));
        });
}

/// What `project_opened` counts in a document (no names, no content).
#[derive(Debug, Default, PartialEq)]
struct Facts {
    layers: usize,
    comps: usize,
    duration: f64,
    fps: f64,
    width: f64,
    height: f64,
    has_3d: bool,
    extension_effects: usize,
}

impl Facts {
    /// The composition it shows carries the frame and rate.
    fn of_published(published: &pm_kernel::Published) -> Option<Facts> {
        let root = published.snapshot.root()?;
        let comp = published.snapshot.render_comp();
        let main = pm_kernel::model::comp_node(root, Some(&comp)).unwrap_or(root);
        Some(Facts::of(root, main))
    }
    fn of(root: &pm_model::Node, main: &pm_model::Node) -> Facts {
        use pm_model::NodeKind;
        let number = |node: Option<&pm_model::Node>| match node.map(|n| n.kind()) {
            Some(NodeKind::Number(n)) => *n,
            _ => 0.,
        };
        let list = |node: Option<&pm_model::Node>| match node.map(|n| n.kind()) {
            Some(NodeKind::Array(items)) => items.clone(),
            _ => Default::default(),
        };
        let truthy = |node: Option<&pm_model::Node>| match node.map(|n| n.kind()) {
            Some(NodeKind::Bool(b)) => *b,
            Some(NodeKind::Number(n)) => *n != 0.,
            _ => false,
        };
        let mut facts = Facts {
            duration: number(main.get("dur")),
            fps: number(main.get("fps")),
            width: number(main.get("w")),
            height: number(main.get("h")),
            ..Default::default()
        };
        let mut count = |layers: &[pm_model::Node]| {
            for layer in layers {
                facts.layers += 1;
                facts.has_3d |= truthy(layer.get("threeD"));
                for effect in list(layer.get("fx")).iter() {
                    let builtin = match effect.get("type").map(|t| t.kind()) {
                        Some(NodeKind::String(t)) => t
                            .as_str()
                            .is_some_and(|t| pm_fx_defs::builtins().effect(t).is_some()),
                        _ => true,
                    };
                    facts.extension_effects += usize::from(!builtin);
                }
            }
        };
        count(&list(root.get("layers")));
        let mut comps = 0;
        if let Some(NodeKind::Object(map)) = root.get("comps").map(|c| c.kind()) {
            for (_, comp) in map.iter() {
                comps += 1;
                count(&list(comp.get("layers")));
            }
        }
        facts.comps = comps;
        facts
    }
}

/// A person runs a command in an editor window: what it shows, and its
/// project, for a `hang`. The project is counted only if a hang comes, on the
/// telemetry thread, from the kernel's publication at that moment.
pub fn note_editor(
    surface: pm_telemetry::Surface,
    kernel: &pm_kernel::KernelHandle,
    project: Option<&str>,
) {
    if !pm_telemetry::enabled() {
        return;
    }
    let facts = project.map(|project| {
        let (kernel, project) = (kernel.clone(), project.to_owned());
        std::sync::Arc::new(move || -> Option<(usize, bool)> {
            let published = kernel.published(&project)?;
            let facts = Facts::of_published(&published)?;
            Some((facts.layers, facts.has_3d))
        }) as pm_telemetry::ProjectFacts
    });
    pm_telemetry::note_editor(surface, facts);
}

/// A save finished: how long it took, and the file's size (read off the
/// main thread) when it went to a file.
pub fn project_saved(ms: u64, file: Option<std::path::PathBuf>) {
    if !pm_telemetry::enabled() {
        return;
    }
    let _ = std::thread::Builder::new()
        .name("pm-telemetry-save".into())
        .spawn(move || {
            let size = match file.and_then(|f| std::fs::metadata(f).ok()) {
                Some(meta) => pm_telemetry::size_bucket(meta.len()),
                None => "library",
            };
            pm_telemetry::capture(pm_telemetry::Event::ProjectSaved(
                pm_telemetry::ProjectSaved { ms, size },
            ));
        });
}

/// Panels a window shows now: each newly shown one a person asked for is
/// `panel_opened` (a restore or an extension's panel arriving is not).
pub fn panels_shown(
    seen: &mut Option<std::collections::BTreeSet<String>>,
    open: &[&str],
    store_owner: impl Fn(&str) -> Option<String>,
) {
    if !pm_telemetry::enabled() {
        return;
    }
    let now: std::collections::BTreeSet<String> = open.iter().map(|s| (*s).to_owned()).collect();
    if let Some(before) = seen.as_ref() {
        for id in now.difference(before) {
            if !pm_shell::telemetry::take_requested(id) {
                continue;
            }
            let panel_id = if pm_shell::layout::PANELS.contains(&id.as_str()) {
                pm_telemetry::Origin::builtin(id)
            } else {
                match store_owner(id) {
                    Some(extension) => pm_telemetry::Origin::extension(&extension),
                    None => pm_telemetry::Origin::LOCAL,
                }
            };
            pm_telemetry::capture(pm_telemetry::Event::PanelOpened(
                pm_telemetry::PanelOpened { panel_id },
            ));
        }
    }
    *seen = Some(now);
}

/// An export under way: what `export_finished` adds its result to.
pub struct ExportRun {
    started: std::time::Instant,
    export: pm_telemetry::Export,
    seconds: f64,
}

pub fn export_started(
    options: &pm_promedia::export_panel::Options,
    frames: Option<u64>,
) -> Option<ExportRun> {
    use pm_promedia::export_panel::Format;
    if !pm_telemetry::enabled() {
        return None;
    }
    let name = |value: &dyn std::fmt::Debug| format!("{value:?}").to_ascii_lowercase();
    let codec = match options.format {
        Format::Prores => name(&options.profile),
        Format::Mp4 => name(&options.codec),
        _ => "none".into(),
    };
    let seconds = frames.unwrap_or(0) as f64 / options.fps.max(1.);
    let export = pm_telemetry::Export {
        format: name(&options.format),
        codec,
        resolution: pm_telemetry::resolution_bucket(options.width, options.height),
        duration: pm_telemetry::duration_bucket(seconds),
        fps: options.fps as f32,
        render_ms: None,
        realtime_factor: None,
        result: None,
        error_kind: None,
    };
    pm_telemetry::capture(pm_telemetry::Event::ExportStarted(export.clone()));
    Some(ExportRun {
        started: std::time::Instant::now(),
        export,
        seconds,
    })
}

pub fn export_finished(
    run: ExportRun,
    outcome: pm_telemetry::Outcome,
    error_kind: Option<&'static str>,
) {
    let render = run.started.elapsed().as_secs_f64();
    let mut export = run.export;
    export.render_ms = Some((render * 1000.) as u64);
    export.realtime_factor = (outcome == pm_telemetry::Outcome::Ok && render > 0.)
        .then(|| (run.seconds / render) as f32);
    export.result = Some(outcome);
    export.error_kind = error_kind;
    pm_telemetry::capture(pm_telemetry::Event::ExportFinished(export));
}

#[cfg(test)]
mod tests {
    /// A first launch counted the intro and setup as the app being slow.
    #[test]
    fn a_first_launch_leaves_out_the_time_spent_in_the_intro_and_setup() {
        use super::launch_times;
        assert_eq!(launch_times(0, 0, 900, 1_300), (900, 1_300));
        assert_eq!(launch_times(1_000, 61_000, 61_400, 62_000), (1_000, 2_000));
    }
    #[test]
    fn a_documents_facts_are_counts_only() {
        let value = serde_json::json!({
            "w": 1920, "h": 1080, "fps": 30, "dur": 12,
            "layers": [{"name": "Secret", "threeD": true, "fx": [{"type": "someone.glow"}]}, {}],
            "comps": {"c1": {"name": "Inner", "layers": [{}]}},
        });
        let root = pm_model::Node::parse_bytes(value.to_string().as_bytes(), 0).unwrap();
        let facts = super::Facts::of(&root, &root);
        assert_eq!(
            facts,
            super::Facts {
                layers: 3,
                comps: 1,
                duration: 12.,
                fps: 30.,
                width: 1920.,
                height: 1080.,
                has_3d: true,
                extension_effects: 1,
            }
        );
    }

    #[test]
    fn local_panic_log_records_details_and_stays_bounded() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("diagnostics").join("last-panic.log");
        let entry = super::format_local_panic_entry(
            1_700_000_000_000,
            "2.1.3",
            "abc1234",
            42,
            "main",
            Some("crates/app/src/example.rs:99:5"),
            "cannot read Editor while it is already being updated",
            "0: frame_a\n1: frame_b",
        );
        super::append_bounded_panic_log(&path, &entry);
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("version=2.1.3"));
        assert!(text.contains("location: crates/app/src/example.rs:99:5"));
        assert!(text.contains("cannot read Editor while it is already being updated"));
        assert!(text.contains("0: frame_a"));

        // Repeated entries never grow past LOCAL_PANIC_LOG_MAX_BYTES.
        for _ in 0..400 {
            super::append_bounded_panic_log(&path, &entry);
        }
        let capped = std::fs::read_to_string(&path).unwrap();
        assert!(capped.len() <= super::LOCAL_PANIC_LOG_MAX_BYTES);
        assert!(capped.ends_with(&entry));
    }
}
