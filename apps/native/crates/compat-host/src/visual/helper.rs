//! `pm-visual-helper`: the windows visual replies are shown in, one each, and
//! the system's WebKitGTK in them, which is looked for as it starts. It is a
//! program of its own so that a page, WebKit or GTK that hangs or crashes
//! takes nothing of the app along, and so that they load the system's
//! libraries, never the ones the app brings.
//!
//! What the Mac's viewer promises holds here (`mac.rs`): the document's
//! Content Security Policy, nothing kept, no bridge to the app, no way past
//! the document, and no camera, files, dialogs or windows for it. A page is
//! given to WebKit only once its process is seen in WebKit's sandbox, which
//! WebKit leaves out without a word where it believes it can't have one.
use super::linux::{IDLE, LIBRARIES, READY, Reply};
use std::{
    cell::{Cell, RefCell},
    ffi::{CStr, CString, c_char, c_int, c_uint, c_void},
    io::{BufRead, Write},
    ptr::{null, null_mut},
    rc::Rc,
    sync::OnceLock,
};

/// A GObject, or whatever else only the libraries look into.
type Object = *mut c_void;
type Text = *const c_char;
/// Where a signal goes: each has its own arguments (`on`).
type Callback = *const c_void;
/// What the program ends with where no page can be shown.
const REFUSED: i32 = 3;
/// How long the first window may take, in seconds.
const PATIENCE: c_uint = 20;

macro_rules! library {
    ($($name:ident($($argument:ty),* $(; $more:tt)?) $(-> $result:ty)?;)*) => {
        /// The functions both versions of WebKitGTK and GTK have.
        struct Library {
            handle: *mut c_void,
            /// WebKitGTK 6.0, on GTK 4; otherwise 4.1, on GTK 3.
            four: bool,
            $($name: unsafe extern "C" fn($($argument),* $(, $more)?) $(-> $result)?,)*
        }
        impl Library {
            unsafe fn load(handle: *mut c_void, four: bool) -> Option<Self> {
                Some(Self {
                    handle,
                    four,
                    $($name: unsafe {
                        let found = libc::dlsym(handle, concat!(stringify!($name), "\0").as_ptr().cast());
                        if found.is_null() {
                            return None;
                        }
                        std::mem::transmute::<*mut c_void, unsafe extern "C" fn($($argument),* $(, $more)?) $(-> $result)?>(found)
                    },)*
                })
            }
        }
    };
}
library! {
    g_set_prgname(Text);
    g_idle_add(unsafe extern "C" fn(Object) -> c_int, Object) -> c_uint;
    g_main_loop_new(Object, c_int) -> Object;
    g_main_loop_run(Object);
    g_object_new(usize, Text; ...) -> Object;
    g_object_set(Object, Text; ...);
    g_signal_connect_data(Object, Text, Callback, Object, Object, c_int) -> u64;
    gtk_settings_get_default() -> Object;
    gtk_header_bar_new() -> Object;
    gtk_css_provider_new() -> Object;
    gtk_widget_set_size_request(Object, c_int, c_int);
    gtk_widget_get_preferred_size(Object, *mut [c_int; 2], *mut [c_int; 2]);
    gtk_window_set_title(Object, Text);
    gtk_window_set_titlebar(Object, Object);
    gtk_window_set_default_size(Object, c_int, c_int);
    gtk_window_present(Object);
    gdk_display_get_default() -> Object;
    gdk_rgba_parse(Object, Text) -> c_int;
    webkit_web_view_get_type() -> usize;
    webkit_settings_new() -> Object;
    webkit_web_view_load_html(Object, Text, Text);
    webkit_web_view_set_background_color(Object, Object);
    webkit_network_proxy_settings_new(Text, *const Text) -> Object;
    webkit_navigation_policy_decision_get_navigation_action(Object) -> Object;
    webkit_navigation_action_get_request(Object) -> Object;
    webkit_response_policy_decision_get_request(Object) -> Object;
    webkit_uri_request_get_uri(Object) -> Text;
    webkit_policy_decision_use(Object);
    webkit_policy_decision_ignore(Object);
    webkit_permission_request_deny(Object);
    webkit_file_chooser_request_cancel(Object);
    webkit_download_cancel(Object);
    webkit_context_menu_get_items(Object) -> *const List;
    webkit_context_menu_item_get_stock_action(Object) -> c_int;
    webkit_context_menu_remove(Object, Object);
}
#[repr(C)]
struct List {
    data: Object,
    next: *const List,
}
// SAFETY: functions, and a handle that is never closed.
unsafe impl Send for Library {}
unsafe impl Sync for Library {}
static LIBRARY: OnceLock<Library> = OnceLock::new();
fn library() -> &'static Library {
    LIBRARY.get().expect("loaded before anything asks")
}
impl Library {
    fn find() -> Option<Self> {
        LIBRARIES.iter().zip([true, false]).find_map(|(name, four)| unsafe {
            let name = CString::new(*name).ok()?;
            let handle = libc::dlopen(name.as_ptr(), libc::RTLD_NOW | libc::RTLD_GLOBAL);
            (!handle.is_null()).then(|| Self::load(handle, four)).flatten()
        })
    }
    /// A function only one of the two has, or that isn't alike in both.
    ///
    /// # Safety
    /// `F` is the function's type in the version that was found.
    unsafe fn own<F: Copy>(&self, name: &CStr) -> F {
        let found = unsafe { libc::dlsym(self.handle, name.as_ptr()) };
        if found.is_null() {
            refuse();
        }
        unsafe { std::mem::transmute_copy(&found) }
    }
}

/// One reply's window.
struct Viewer {
    reply: Reply,
    window: Object,
    page: Object,
    /// Whether the page had the one document it may go to.
    given: Cell<bool>,
    /// Whether that was the reply, no longer the empty page before it.
    shown: Cell<bool>,
}
#[derive(Default)]
struct State {
    open: Vec<Rc<Viewer>>,
    /// Replies received, and whether a window was ever shown.
    received: u64,
    ready: bool,
    context: Shared,
}
/// The web context and, in 6.0, the network session every page has.
struct Shared(Object, Object);
impl Default for Shared {
    fn default() -> Self {
        Self(null_mut(), null_mut())
    }
}
thread_local! {
    static STATE: RefCell<State> = RefCell::default();
}
fn viewer(found: impl Fn(&Viewer) -> bool) -> Option<Rc<Viewer>> {
    STATE.with_borrow(|s| s.open.iter().find(|v| found(v)).cloned())
}

/// Ends the program: this system can't show a page.
fn refuse() -> ! {
    // SAFETY: a plain process call; GTK's own exit handlers have nothing to save.
    unsafe { libc::_exit(REFUSED) }
}
fn say(line: &str) {
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{line}").and_then(|()| out.flush());
}
fn text(s: &str) -> CString {
    CString::new(s.replace('\0', "\u{fffd}")).expect("no zero is left")
}

/// The whole program. Its one argument is the app the windows belong to.
pub fn helper() -> i32 {
    // WebKit aborts where it finds no sandbox, and a memory dump of that
    // would hold the answer up. One byte means none, to a dump's reader too.
    let no_dump = libc::rlimit { rlim_cur: 1, rlim_max: 1 };
    // SAFETY: plain process calls. `alarm` ends a start that hangs; `loaded`
    // takes it back.
    unsafe {
        libc::setrlimit(libc::RLIMIT_CORE, &no_dump);
        libc::alarm(PATIENCE);
    }
    let Some(found) = Library::find() else {
        return REFUSED;
    };
    let _ = LIBRARY.set(found);
    let l = library();
    let app = text(&std::env::args().nth(1).unwrap_or_default());
    // SAFETY: GTK is used from this thread alone, and as its headers say.
    unsafe {
        (l.g_set_prgname)(app.as_ptr());
        let started = if l.four {
            l.own::<unsafe extern "C" fn() -> c_int>(c"gtk_init_check")()
        } else {
            l.own::<unsafe extern "C" fn(Object, Object) -> c_int>(c"gtk_init_check")(
                null_mut(),
                null_mut(),
            )
        };
        if started == 0 {
            return REFUSED;
        }
        let context = context(l);
        STATE.with_borrow_mut(|s| s.context = context);
        std::thread::spawn(read);
        (l.g_main_loop_run)((l.g_main_loop_new)(null_mut(), 0));
    }
    0
}
/// Reads replies until the app lets go of the program or is gone itself: then
/// it ends, even if GTK hangs.
fn read() {
    for line in std::io::stdin().lock().lines().map_while(Result::ok) {
        if let Ok(reply) = serde_json::from_str::<Reply>(&line) {
            let reply = Box::into_raw(Box::new(reply)).cast();
            // SAFETY: made to be called from any thread; `received` takes the box.
            unsafe { (library().g_idle_add)(received, reply) };
        }
    }
    // SAFETY: as in `refuse`.
    unsafe { libc::_exit(0) }
}
unsafe extern "C" fn received(reply: Object) -> c_int {
    // SAFETY: `read` made it, for this one call.
    let reply = *unsafe { Box::from_raw(reply.cast::<Reply>()) };
    STATE.with_borrow_mut(|s| s.received += 1);
    match viewer(|v| v.reply.id == reply.id) {
        Some(open) if open.shown.get() => unsafe { (library().gtk_window_present)(open.window) },
        Some(_) => {}
        None => unsafe { open(reply) },
    }
    0
}

/// Nothing a page makes is kept, and its network is an address where nobody
/// answers: should the document's policy ever let something through, it stays
/// here, a name to look up included.
unsafe fn context(l: &Library) -> Shared {
    const NOWHERE: &CStr = c"http://127.0.0.1:0";
    const CUSTOM: c_int = 2;
    unsafe {
        let proxy = (l.webkit_network_proxy_settings_new)(NOWHERE.as_ptr(), null());
        type Make = unsafe extern "C" fn() -> Object;
        type Proxy = unsafe extern "C" fn(Object, c_int, Object);
        let (context, session) = if l.four {
            let context = l.own::<Make>(c"webkit_web_context_new")();
            let session = l.own::<Make>(c"webkit_network_session_new_ephemeral")();
            l.own::<Proxy>(c"webkit_network_session_set_proxy_settings")(session, CUSTOM, proxy);
            (context, session)
        } else {
            let context = l.own::<Make>(c"webkit_web_context_new_ephemeral")();
            l.own::<unsafe extern "C" fn(Object, c_int)>(c"webkit_web_context_set_sandbox_enabled")(context, 1);
            let data = l.own::<unsafe extern "C" fn(Object) -> Object>(c"webkit_web_context_get_website_data_manager")(context);
            l.own::<Proxy>(c"webkit_website_data_manager_set_network_proxy_settings")(data, CUSTOM, proxy);
            (context, null_mut())
        };
        let downloads = if l.four { session } else { context };
        on(downloads, c"download-started", download as Callback);
        Shared(context, session)
    }
}
unsafe fn on(object: Object, signal: &CStr, callback: Callback) {
    unsafe {
        (library().g_signal_connect_data)(object, signal.as_ptr(), callback, null_mut(), null_mut(), 0)
    };
}

/// A window for `reply`, not shown yet: its page is empty until `loaded` has
/// seen the sandbox.
unsafe fn open(reply: Reply) {
    let l = library();
    let end = null::<c_char>();
    unsafe {
        let settings = (l.webkit_settings_new)();
        // Off is what most are already; a page depends on none of them.
        for name in [
            c"enable-developer-extras",
            c"enable-dns-prefetching",
            c"enable-fullscreen",
            c"enable-html5-database",
            c"enable-html5-local-storage",
            c"enable-media-stream",
            c"enable-page-cache",
            c"enable-webrtc",
            c"javascript-can-access-clipboard",
            c"javascript-can-open-windows-automatically",
        ] {
            (l.g_object_set)(settings, name.as_ptr(), 0 as c_int, end);
        }
        let (context, session) = STATE.with_borrow(|s| (s.context.0, s.context.1));
        let kind = (l.webkit_web_view_get_type)();
        let page = if l.four {
            (l.g_object_new)(
                kind,
                c"web-context".as_ptr(),
                context,
                c"network-session".as_ptr(),
                session,
                c"settings".as_ptr(),
                settings,
                end,
            )
        } else {
            (l.g_object_new)(
                kind,
                c"web-context".as_ptr(),
                context,
                c"settings".as_ptr(),
                settings,
                end,
            )
        };
        on(page, c"decide-policy", policy as Callback);
        on(page, c"create", popout as Callback);
        on(page, c"permission-request", permission as Callback);
        on(page, c"run-file-chooser", files as Callback);
        on(page, c"script-dialog", handled as Callback);
        on(page, c"print", handled as Callback);
        on(page, c"show-notification", handled as Callback);
        on(page, c"enter-fullscreen", handled_alone as Callback);
        on(page, c"context-menu", menu as Callback);
        on(page, c"load-changed", loaded as Callback);
        on(page, c"web-process-terminated", terminated as Callback);
        // GdkRGBA is four floats in GTK 4 and four doubles in GTK 3.
        let mut colour = [0u64; 4];
        let colour = colour.as_mut_ptr().cast();
        (l.gdk_rgba_parse)(colour, text(&reply.background).as_ptr());
        (l.webkit_web_view_set_background_color)(page, colour);

        let window = if l.four {
            l.own::<unsafe extern "C" fn() -> Object>(c"gtk_window_new")()
        } else {
            l.own::<unsafe extern "C" fn(c_int) -> Object>(c"gtk_window_new")(0)
        };
        on(window, if l.four { c"close-request" } else { c"delete-event" }, closing as Callback);
        on(window, c"destroy", closed as Callback);
        (l.gtk_window_set_title)(window, text(&reply.title).as_ptr());
        let bar = (l.gtk_header_bar_new)();
        if !l.four {
            (l.g_object_set)(bar, c"show-close-button".as_ptr(), 1 as c_int, c"title".as_ptr(), text(&reply.title).as_ptr(), end);
        }
        (l.gtk_window_set_titlebar)(window, bar);
        dress(l, &reply);
        let (width, height) = super::size(reply.height);
        let mut natural = [0; 2];
        (l.gtk_widget_get_preferred_size)(bar, null_mut(), &mut natural);
        (l.gtk_window_set_default_size)(window, width as c_int, height as c_int + natural[1]);
        let (width, height) = super::SMALLEST;
        (l.gtk_widget_set_size_request)(page, width as c_int, height as c_int);
        let hold = if l.four { c"gtk_window_set_child" } else { c"gtk_container_add" };
        l.own::<unsafe extern "C" fn(Object, Object)>(hold)(window, page);

        let given = Cell::new(false);
        let viewer = Viewer { reply, window, page, given, shown: Cell::new(false) };
        STATE.with_borrow_mut(|s| s.open.push(Rc::new(viewer)));
        (l.webkit_web_view_load_html)(page, c"".as_ptr(), null());
    }
}
/// The title bar in the document's colours, and GTK's parts light or dark as
/// the app is. All windows follow the reply opened last, as the app does.
unsafe fn dress(l: &Library, reply: &Reply) {
    const APPLICATION: c_uint = 600;
    let css = text(&format!(
        "window,headerbar{{background:{0};color:{1};}}headerbar{{border:none;box-shadow:none;}}",
        reply.background, reply.foreground
    ));
    unsafe {
        let dark = c"gtk-application-prefer-dark-theme";
        (l.g_object_set)((l.gtk_settings_get_default)(), dark.as_ptr(), reply.dark as c_int, null::<c_char>());
        let style = (l.gtk_css_provider_new)();
        let display = (l.gdk_display_get_default)();
        type Add = unsafe extern "C" fn(Object, Object, c_uint);
        if l.four {
            l.own::<unsafe extern "C" fn(Object, Text, isize)>(c"gtk_css_provider_load_from_data")(style, css.as_ptr(), -1);
            l.own::<Add>(c"gtk_style_context_add_provider_for_display")(display, style, APPLICATION);
        } else {
            l.own::<unsafe extern "C" fn(Object, Text, isize, Object) -> c_int>(c"gtk_css_provider_load_from_data")(style, css.as_ptr(), -1, null_mut());
            let screen = l.own::<unsafe extern "C" fn(Object) -> Object>(c"gdk_display_get_default_screen")(display);
            l.own::<Add>(c"gtk_style_context_add_provider_for_screen")(screen, style, APPLICATION);
        }
    }
}

/// The empty page is there, so its process is: if that one is guarded, the
/// reply takes its place and the window comes up.
unsafe extern "C" fn loaded(page: Object, event: c_int, _: Object) {
    const FINISHED: c_int = 3;
    let Some(viewer) = viewer(|v| v.page == page).filter(|v| !v.shown.get()) else { return };
    if event != FINISHED {
        return;
    }
    if !guarded() {
        refuse();
    }
    let l = library();
    viewer.shown.set(true);
    viewer.given.set(false);
    unsafe {
        (l.webkit_web_view_load_html)(page, text(&viewer.reply.document).as_ptr(), null());
        if !l.four {
            l.own::<unsafe extern "C" fn(Object)>(c"gtk_widget_show_all")(viewer.window);
        }
        (l.gtk_window_present)(viewer.window);
        libc::alarm(0);
    }
    if !STATE.with_borrow_mut(|s| std::mem::replace(&mut s.ready, true)) {
        say(READY);
    }
}
/// Whether every web page's process below this one is in a sandbox: in a
/// process namespace of its own, with its system calls filtered.
fn guarded() -> bool {
    let status = |pid: &str| std::fs::read_to_string(format!("/proc/{pid}/status"));
    let field = |status: &str, name: &str| {
        status.lines().find_map(|l| Some(l.strip_prefix(name)?.trim().to_owned()))
    };
    let mut family = vec![std::process::id().to_string()];
    let mut others: Vec<(String, String, String)> = std::fs::read_dir("/proc")
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let pid = entry.file_name().into_string().ok()?;
            pid.parse::<u32>().ok()?;
            let status = status(&pid).ok()?;
            Some((pid, field(&status, "PPid:")?, status))
        })
        .collect();
    let mut pages = vec![];
    while let Some(parent) = family.pop() {
        others.retain(|(pid, above, status)| {
            if *above != parent {
                return true;
            }
            family.push(pid.clone());
            // The name is cut to fifteen letters.
            if field(status, "Name:").is_some_and(|n| n.starts_with("WebKitWebProces")) {
                pages.push(
                    field(status, "NSpid:").is_some_and(|ids| ids.split_whitespace().count() > 1)
                        && field(status, "Seccomp:").as_deref() == Some("2"),
                );
            }
            false
        });
    }
    !pages.is_empty() && pages.iter().all(|guarded| *guarded)
}

unsafe extern "C" fn policy(page: Object, decision: Object, kind: c_int, _: Object) -> c_int {
    const NAVIGATION: c_int = 0;
    const RESPONSE: c_int = 2;
    let l = library();
    unsafe {
        let request = match kind {
            NAVIGATION => (l.webkit_navigation_action_get_request)(
                (l.webkit_navigation_policy_decision_get_navigation_action)(decision),
            ),
            RESPONSE => (l.webkit_response_policy_decision_get_request)(decision),
            _ => null_mut(),
        };
        let url = if request.is_null() { null() } else { (l.webkit_uri_request_get_uri)(request) };
        let url = if url.is_null() { "".into() } else { CStr::from_ptr(url).to_string_lossy() };
        let allow = match kind {
            NAVIGATION => viewer(|v| v.page == page)
                .is_some_and(|v| super::allowed(&url, !v.given.replace(true))),
            RESPONSE => url == "about:blank",
            _ => false,
        };
        if allow {
            (l.webkit_policy_decision_use)(decision);
        } else {
            (l.webkit_policy_decision_ignore)(decision);
        }
    }
    1
}
unsafe extern "C" fn popout(_: Object, _: Object, _: Object) -> Object {
    null_mut()
}
unsafe extern "C" fn permission(_: Object, request: Object, _: Object) -> c_int {
    unsafe { (library().webkit_permission_request_deny)(request) };
    1
}
unsafe extern "C" fn files(_: Object, request: Object, _: Object) -> c_int {
    unsafe { (library().webkit_file_chooser_request_cancel)(request) };
    1
}
unsafe extern "C" fn download(_: Object, download: Object, _: Object) {
    unsafe { (library().webkit_download_cancel)(download) };
}
/// Dialogs, printing and notifications: taken, and nothing done with them.
unsafe extern "C" fn handled(_: Object, _: Object, _: Object) -> c_int {
    1
}
unsafe extern "C" fn handled_alone(_: Object, _: Object) -> c_int {
    1
}
/// Of WebKit's menu only what works on text stays.
unsafe extern "C" fn menu(_: Object, menu: Object) -> c_int {
    const COPY_CUT_PASTE: std::ops::RangeInclusive<c_int> = 14..=16;
    const SELECT_ALL: c_int = 18;
    let l = library();
    unsafe {
        let mut items = vec![];
        let mut next = (l.webkit_context_menu_get_items)(menu);
        while let Some(item) = next.as_ref() {
            items.push(item.data);
            next = item.next;
        }
        let mut left = false;
        for item in items {
            let action = (l.webkit_context_menu_item_get_stock_action)(item);
            if COPY_CUT_PASTE.contains(&action) || action == SELECT_ALL {
                left = true;
            } else {
                (l.webkit_context_menu_remove)(menu, item);
            }
        }
        !left as c_int
    }
}
/// A page whose process ended, by a crash or for its memory, has nothing to
/// show. Before the first window it means there is no sandbox to start it in.
unsafe extern "C" fn terminated(page: Object, _: c_int, _: Object) {
    let Some(viewer) = viewer(|v| v.page == page) else { return };
    if !STATE.with_borrow(|s| s.ready) {
        refuse();
    }
    // WebKit still uses the page after this signal.
    unsafe { (library().g_idle_add)(close, viewer.window) };
}
unsafe extern "C" fn close(window: Object) -> c_int {
    if viewer(|v| v.window == window).is_some() {
        let l = library();
        let destroy = if l.four { c"gtk_window_destroy" } else { c"gtk_widget_destroy" };
        unsafe { l.own::<unsafe extern "C" fn(Object)>(destroy)(window) };
    }
    0
}
/// The process of a page whose script never ends wouldn't go with the window.
/// GTK 3 passes an event too, which nothing here needs.
unsafe extern "C" fn closing(window: Object, _: Object) -> c_int {
    if let Some(viewer) = viewer(|v| v.window == window) {
        type End = unsafe extern "C" fn(Object);
        unsafe { library().own::<End>(c"webkit_web_view_terminate_web_process")(viewer.page) };
    }
    0
}
/// A closed window gives its page back now.
unsafe extern "C" fn closed(window: Object, _: Object) {
    let idle = STATE.with_borrow_mut(|s| {
        s.open.retain(|v| v.window != window);
        s.open.is_empty().then_some(s.received)
    });
    if let Some(received) = idle {
        say(&format!("{IDLE}{received}"));
    }
}
