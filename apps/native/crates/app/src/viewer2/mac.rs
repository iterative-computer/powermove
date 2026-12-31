//! The View menu's Viewer section, the popout's window and what else of the
//! viewer is AppKit's.
use super::*;
use foreign_types::ForeignType;
use gpui::{App, WeakEntity};
use objc2::{
    DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, rc::Retained,
    runtime::AnyObject, sel,
};
use objc2_app_kit::{
    NSBackingStoreType, NSMenu, NSMenuDelegate, NSMenuItem, NSView, NSWindow, NSWindowStyleMask,
};
use objc2_foundation::{NSObject, NSObjectProtocol, NSPoint, NSRect, NSSize, NSString};
use std::{cell::RefCell, rc::Rc};

struct MenuIvars {
    actions: async_channel::Sender<Action>,
}
define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "PMNativeViewerMenuTarget"]
    #[ivars = MenuIvars]
    struct MenuTarget;
    impl MenuTarget {
        #[unsafe(method(act:))]
        fn act(&self, sender: &NSMenuItem) {
            if let Some(action) = Action::from_tag(sender.tag()) {
                let _ = self.ivars().actions.try_send(action);
            }
        }
    }
);

/// `SEL *` out-parameter of `menuHasKeyEquivalent:forEvent:target:action:`.
#[repr(transparent)]
struct SelOut(*mut std::ffi::c_void);
unsafe impl objc2::encode::Encode for SelOut {
    const ENCODING: objc2::encode::Encoding =
        objc2::encode::Encoding::Pointer(&objc2::encode::Encoding::Sel);
}
define_class!(
    /// The Skimming menu shows its shortcuts (⌥S, ⌥⇧S) without matching
    /// them: the shell's chord resolver owns them, so in a text field ⌥S
    /// still types.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "PMNativeSkimMenuDelegate"]
    struct DisplayOnly;
    unsafe impl NSObjectProtocol for DisplayOnly {}
    unsafe impl NSMenuDelegate for DisplayOnly {
        #[unsafe(method(menuHasKeyEquivalent:forEvent:target:action:))]
        fn has_key_equivalent(
            &self,
            _: &NSMenu,
            _: &objc2_app_kit::NSEvent,
            _: *mut *mut AnyObject,
            _: SelOut,
        ) -> bool {
            false
        }
    }
);

struct Menu {
    _target: Retained<MenuTarget>,
    _skim_delegate: Option<Retained<DisplayOnly>>,
    items: Vec<(Action, Retained<NSMenuItem>)>,
    controllers: Vec<WeakEntity<Controller>>,
}
thread_local! { static MENU: RefCell<Option<Menu>> = const { RefCell::new(None) }; }

/// Adds a "Viewer" section to the shell's View menu (AppKit, like the Undo
/// label update). The shell's menu model stays unchanged; when the shell grows
/// these commands, this glue is removed.
pub fn install(entity: &gpui::Entity<Controller>, cx: &mut App) {
    let weak = entity.downgrade();
    let first = MENU.with(|m| m.borrow().is_none());
    if first {
        let mtm = MainThreadMarker::new().unwrap();
        let (tx, rx) = async_channel::unbounded();
        let target: Retained<MenuTarget> = unsafe {
            msg_send![
                super(MenuTarget::alloc(mtm).set_ivars(MenuIvars { actions: tx })),
                init
            ]
        };
        let (items, skim_delegate) = match view_menu(mtm) {
            Some(view) => add_section(mtm, &view, &target),
            None => (vec![], None),
        };
        // The shell builds the menu bar again when a mod renames its words
        // or the keymap changes: the section goes back into the new View menu.
        pm_shell::on_menus_installed(Box::new(reinstall_section));
        MENU.with(|m| {
            *m.borrow_mut() = Some(Menu {
                _target: target,
                _skim_delegate: skim_delegate,
                items,
                controllers: vec![],
            })
        });
        cx.spawn(async move |cx| {
            while let Ok(action) = rx.recv().await {
                cx.update(|cx| {
                    if let Some(c) = focused(cx) {
                        c.update(cx, |v, cx| v.viewer_action(action, cx));
                    }
                });
            }
        })
        .detach();
    }
    MENU.with(|m| {
        if let Some(m) = &mut *m.borrow_mut() {
            m.controllers.push(weak);
        }
    });
    // The checkmarks say the choice from the start: it may have loaded
    // before this menu existed, and they were only set when it changed.
    let skimming = entity.read(cx).skimming;
    update_skim_checks(skimming.on, skimming.audio);
}
/// The Viewer section of View: output, media, channels, guides, rendering,
/// Skimming and interpretation. Returns the items whose checks follow state.
fn add_section(
    mtm: MainThreadMarker,
    view: &NSMenu,
    target: &MenuTarget,
) -> (Vec<(Action, Retained<NSMenuItem>)>, Option<Retained<DisplayOnly>>) {
    let mut items = vec![];
    let mut skim_delegate = None;
    view.addItem(&NSMenuItem::separatorItem(mtm));
    let output =
        NSMenu::initWithTitle(NSMenu::alloc(mtm), &NSString::from_str("Viewer Output"));
    for mode in OutputMode::ALL {
        let item = menu_item(mtm, mode.label(), Action::Output(mode), &target, "");
        output.addItem(&item);
        items.push((Action::Output(mode), item));
    }
    let parent = menu_item(
        mtm,
        "Viewer Output",
        Action::Output(OutputMode::Sdr),
        &target,
        "",
    );
    unsafe { parent.setAction(None) };
    parent.setSubmenu(Some(&output));
    view.addItem(&parent);
    let media =
        NSMenu::initWithTitle(NSMenu::alloc(mtm), &NSString::from_str("Viewer Media"));
    for (mode, label) in MEDIA_MODES {
        let item = menu_item(mtm, label, Action::Media(mode), &target, "");
        media.addItem(&item);
        items.push((Action::Media(mode), item));
    }
    let parent = menu_item(
        mtm,
        "Viewer Media",
        Action::Media(MediaMode::Automatic),
        &target,
        "",
    );
    unsafe { parent.setAction(None) };
    parent.setSubmenu(Some(&media));
    view.addItem(&parent);
    let channels =
        NSMenu::initWithTitle(NSMenu::alloc(mtm), &NSString::from_str("Channels"));
    for (mode, label, _) in CHANNELS {
        let item = menu_item(mtm, label, Action::Channels(mode), &target, "");
        channels.addItem(&item);
        items.push((Action::Channels(mode), item));
    }
    let parent = menu_item(
        mtm,
        "Channels",
        Action::Channels(Channels::Rgb),
        &target,
        "",
    );
    unsafe { parent.setAction(None) };
    parent.setSubmenu(Some(&channels));
    view.addItem(&parent);
    for (label, action) in [
        ("Toggle Proxies", Action::ToggleProxies),
        ("Show Rulers", Action::Rulers),
        ("Show Grid", Action::Grid),
        ("Clear Guides", Action::ClearGuides),
        GUIDE_TOGGLES[0],
        GUIDE_TOGGLES[1],
        ("Show Safe Areas", Action::SafeAreas),
        ("Show Guides", Action::Guides),
        ("Show Comments", Action::Comments),
        ("Popout Viewer", Action::Popout),
    ] {
        let item = menu_item(mtm, label, action, &target, "");
        view.addItem(&item);
        items.push((action, item));
    }
    view.addItem(&NSMenuItem::separatorItem(mtm));
    for (label, action) in [
        ("Render Selection", Action::RenderSelection),
        ("Keep Rendered", Action::KeepRendered),
        ("Delete Rendered Frames", Action::DeleteRendered),
    ] {
        view.addItem(&menu_item(mtm, label, action, &target, ""));
    }
    view.addItem(&NSMenuItem::separatorItem(mtm));
    let skim = NSMenu::initWithTitle(NSMenu::alloc(mtm), &NSString::from_str("Skimming"));
    let display_only: Retained<DisplayOnly> =
        unsafe { msg_send![DisplayOnly::alloc(mtm), init] };
    skim.setDelegate(Some(objc2::runtime::ProtocolObject::from_ref(
        &*display_only,
    )));
    for (label, action, shift) in [
        ("Skimming", Action::Skimming, false),
        ("Audio Skimming", Action::AudioSkimming, true),
    ] {
        let item = menu_item(mtm, label, action, &target, "s");
        let mut mask = objc2_app_kit::NSEventModifierFlags::Option;
        if shift {
            mask |= objc2_app_kit::NSEventModifierFlags::Shift;
        }
        item.setKeyEquivalentModifierMask(mask);
        skim.addItem(&item);
        items.push((action, item));
    }
    let parent = menu_item(mtm, "Skimming", Action::Skimming, &target, "");
    unsafe { parent.setAction(None) };
    parent.setSubmenu(Some(&skim));
    view.addItem(&parent);
    skim_delegate = Some(display_only);
    view.addItem(&NSMenuItem::separatorItem(mtm));
    view.addItem(&menu_item(mtm, "Apply LUT…", Action::ApplyLut, &target, ""));
    view.addItem(&menu_item(
        mtm,
        "Interpret Footage…",
        Action::InterpretFootage,
        &target,
        "",
    ));
    let interpret = NSMenu::initWithTitle(
        NSMenu::alloc(mtm),
        &NSString::from_str("Interpret Selection As"),
    );
    interpret.addItem(&menu_item(
        mtm,
        "As the File Says",
        Action::Interpret(None),
        &target,
        "",
    ));
    for (index, log) in crate::colour::CAMERA_LOGS.iter().enumerate() {
        let action = Action::Interpret(Some(index));
        interpret.addItem(&menu_item(mtm, log.label, action, &target, ""));
    }
    interpret.addItem(&NSMenuItem::separatorItem(mtm));
    interpret.addItem(&menu_item(
        mtm,
        "Crop to Clean Aperture",
        Action::CleanAperture,
        &target,
        "",
    ));
    let parent = menu_item(
        mtm,
        "Interpret Selection As",
        Action::Interpret(None),
        &target,
        "",
    );
    unsafe { parent.setAction(None) };
    parent.setSubmenu(Some(&interpret));
    view.addItem(&parent);
    (items, skim_delegate)
}

/// After the shell rebuilt the menu bar: the section again, its checks as
/// they were.
fn reinstall_section() {
    let Some(mtm) = MainThreadMarker::new() else { return };
    let Some(view) = view_menu(mtm) else { return };
    MENU.with(|m| {
        if let Some(m) = &mut *m.borrow_mut() {
            let (items, delegate) = add_section(mtm, &view, &m._target);
            m.items = items;
            m._skim_delegate = delegate;
        }
    });
    let (on, audio) = LAST_SKIM.with(|s| s.get());
    update_skim_checks(on, audio);
    if let Some((output, media, channels, rulers_grid, safe, guides, popout)) =
        LAST_CHECKS.with(|c| c.get())
    {
        update_checks(output, media, channels, rulers_grid, safe, guides, popout);
    }
}
thread_local! { static LAST_SKIM: std::cell::Cell<(bool, bool)> = const { std::cell::Cell::new((true, true)) }; }
type Checks = (OutputMode, MediaMode, Channels, [bool; 2], bool, bool, bool);
thread_local! { static LAST_CHECKS: std::cell::Cell<Option<Checks>> = const { std::cell::Cell::new(None) }; }

fn view_menu(_: MainThreadMarker) -> Option<Retained<NSMenu>> {
    let app = objc2_app_kit::NSApplication::sharedApplication(MainThreadMarker::new().unwrap());
    app.mainMenu()?
        .itemArray()
        .iter()
        .find(|i| {
            let title = i.title().to_string();
            title == "View" || title == pm_shell::strings::apply("View")
        })?
        .submenu()
}
fn menu_item(
    mtm: MainThreadMarker,
    label: &str,
    action: Action,
    target: &MenuTarget,
    key: &str,
) -> Retained<NSMenuItem> {
    let item = unsafe {
        NSMenuItem::initWithTitle_action_keyEquivalent(
            NSMenuItem::alloc(mtm),
            &NSString::from_str(label),
            Some(sel!(act:)),
            &NSString::from_str(key),
        )
    };
    item.setTag(action.tag());
    unsafe { item.setTarget(Some(target)) };
    item
}
/// The controller owning the key window (editor or its popout), else the
/// first live one.
fn focused(cx: &mut App) -> Option<gpui::Entity<Controller>> {
    let live: Vec<_> = MENU.with(|m| {
        m.borrow_mut().as_mut().map_or(vec![], |m| {
            m.controllers.retain(|w| w.upgrade().is_some());
            m.controllers.iter().filter_map(|w| w.upgrade()).collect()
        })
    });
    live.iter()
        .find(|c| {
            let v = c.read(cx);
            v.host.borrow().window.isKeyWindow()
                || v.popout.as_ref().is_some_and(|p| p.window.isKeyWindow())
        })
        .or(live.first())
        .cloned()
}
/// Checkmarks follow the focused controller's state.
pub fn update_checks(
    output: OutputMode,
    media: MediaMode,
    channels: Channels,
    [rulers, grid]: [bool; 2],
    safe: bool,
    guides: bool,
    popout: bool,
) {
    LAST_CHECKS.with(|c| {
        c.set(Some((output, media, channels, [rulers, grid], safe, guides, popout)))
    });
    MENU.with(|m| {
        if let Some(m) = &*m.borrow() {
            for (action, item) in &m.items {
                let on = match action {
                    Action::Output(mode) => *mode == output,
                    Action::Media(mode) => *mode == media,
                    Action::Channels(mode) => *mode == channels,
                    Action::Rulers => rulers,
                    Action::Grid => grid,
                    Action::ClearGuides => false,
                    Action::LockGuides | Action::Snapping => guide_checked(
                        *action,
                        pm_shell::viewer_preference("PowermoveGuidesLocked", false),
                        pm_shell::viewer_preference("PowermoveViewerSnapping", true),
                    ),
                    Action::ToggleProxies => proxies_checked(media),
                    Action::SafeAreas => safe,
                    Action::Guides => guides,
                    Action::Comments => crate::comments::shown(),
                    Action::Popout => popout,
                    Action::ApplyLut
                    | Action::Interpret(_)
                    | Action::InterpretFootage
                    | Action::CleanAperture
                    | Action::RenderSelection
                    | Action::KeepRendered
                    | Action::DeleteRendered => false,
                    Action::Skimming | Action::AudioSkimming => continue,
                };
                item.setState(if on { 1 } else { 0 });
            }
        }
    });
}

/// Checkmarks of View ▸ Skimming.
pub fn update_skim_checks(skimming: bool, audio: bool) {
    LAST_SKIM.with(|s| s.set((skimming, audio)));
    MENU.with(|m| {
        if let Some(m) = &*m.borrow() {
            for (action, item) in &m.items {
                match action {
                    Action::Skimming => item.setState(if skimming { 1 } else { 0 }),
                    Action::AudioSkimming => item.setState(if audio { 1 } else { 0 }),
                    _ => {}
                }
            }
        }
    });
}

struct ViewIvars {
    layer: metal::MetalLayer,
    closed: async_channel::Sender<()>,
    /// An embedded pane's pointer: down/drag/up at normalized view points
    /// (top-left origin) and scroll deltas.
    input: std::cell::RefCell<Option<async_channel::Sender<PaneInput>>>,
}
define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[name = "PMNativePopoutViewerView"]
    #[ivars = ViewIvars]
    struct PopoutView;
    impl PopoutView {
        #[unsafe(method(isOpaque))]
        fn is_opaque(&self) -> bool { true }
        #[unsafe(method(setFrameSize:))]
        fn set_frame_size(&self, size: NSSize) {
            let _: () = unsafe { msg_send![super(self), setFrameSize: size] };
            self.fit();
        }
        #[unsafe(method(viewDidChangeBackingProperties))]
        fn backing_changed(&self) {
            let _: () = unsafe { msg_send![super(self), viewDidChangeBackingProperties] };
            self.fit();
        }
        #[unsafe(method(windowWillClose:))]
        fn will_close(&self, _: Option<&objc2_foundation::NSNotification>) {
            let _ = self.ivars().closed.try_send(());
        }
        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, event: &objc2_app_kit::NSEvent) {
            self.pointer(event, PaneInput::Down);
        }
        #[unsafe(method(mouseDragged:))]
        fn mouse_dragged(&self, event: &objc2_app_kit::NSEvent) {
            self.pointer(event, PaneInput::Drag);
        }
        #[unsafe(method(mouseUp:))]
        fn mouse_up(&self, event: &objc2_app_kit::NSEvent) {
            self.pointer(event, PaneInput::Up);
        }
        #[unsafe(method(scrollWheel:))]
        fn scroll_wheel(&self, event: &objc2_app_kit::NSEvent) {
            if let Some(tx) = &*self.ivars().input.borrow() {
                // A mouse wheel reports lines; a trackpad reports points.
                let dy = event.scrollingDeltaY()
                    * if event.hasPreciseScrollingDeltas() { 1. } else { 10. };
                let _ = tx.try_send(PaneInput::Scroll(dy));
            }
        }
    }
);
impl PopoutView {
    fn pointer(&self, event: &objc2_app_kit::NSEvent, kind: fn([f64; 2]) -> PaneInput) {
        let Some(tx) = &*self.ivars().input.borrow() else {
            return;
        };
        let p = self.convertPoint_fromView(event.locationInWindow(), None);
        let b = self.bounds().size;
        let uv = [
            (p.x / b.width.max(1.)).clamp(0., 1.),
            (1. - p.y / b.height.max(1.)).clamp(0., 1.),
        ];
        let _ = tx.try_send(kind(uv));
    }
    /// The layer fills the view; its drawable follows bounds × backing scale.
    /// The engine-side OutputBinding observes `drawableSize` and reconfigures.
    fn fit(&self) {
        let bounds = self.bounds();
        let scale = self.window().map_or(2., |w| w.backingScaleFactor());
        let layer = &self.ivars().layer;
        unsafe {
            let p = layer.as_ptr() as *mut AnyObject;
            let _: () = msg_send![objc2::class!(CATransaction), begin];
            let _: () = msg_send![objc2::class!(CATransaction), setDisableActions: true];
            // The view's backing layer: its frame is in the superview's
            // space (the popout's view fills its window; a pane doesn't).
            let _: () = msg_send![p, setFrame: self.frame()];
            let _: () = msg_send![p, setContentsScale: scale];
            // CGSize and NSSize share a layout on 64-bit macOS.
            let drawable = NSSize::new(
                (bounds.size.width * scale).round().max(1.),
                (bounds.size.height * scale).round().max(1.),
            );
            let _: () = msg_send![p, setDrawableSize: drawable];
            let _: () = msg_send![objc2::class!(CATransaction), commit];
        }
    }
}

/// A second viewer on the same engine device, following the editor's
/// publications and transport. It has no audio (the editor's viewer owns
/// the audio device) and its own display link and output binding, so it
/// reconfigures independently when dragged to another display.
pub struct Popout {
    pub window: pm_shell::OsWindow,
    view: Retained<PopoutView>,
    pub layer: metal::MetalLayer,
    pub viewer: Rc<RefCell<Option<pm_engine_service::Viewer>>>,
    pub output: Rc<std::cell::Cell<Option<pm_engine_service::Output>>>,
    binding: Option<pm_engine_service::layers::OutputBinding>,
    link: Option<pm_engine_service::layers::DisplayLink>,
    /// Last transport state mirrored from the editor: (playing, media ticks).
    pub mirrored: Option<(bool, i64)>,
    /// A pane inside the editor window (Studio 3D views), not a window.
    embedded: bool,
    /// The pane's camera and preview pull-down (embedded panes only).
    pub menu: Option<Retained<objc2_app_kit::NSPopUpButton>>,
    /// The tile behind an embedded pane, in the viewer's ground, so every
    /// pane frames its picture as the main viewer does.
    backdrop: Option<Retained<NSView>>,
}
impl Popout {
    pub fn open(
        device: &metal::DeviceRef,
        title: &str,
    ) -> anyhow::Result<(Self, async_channel::Receiver<()>)> {
        let mtm = MainThreadMarker::new().unwrap();
        let layer = metal::MetalLayer::new();
        pm_engine_service::layers::configure_layer(mtm, &layer, device)?;
        // Points; the drawable is pixels (640 × 360 at 1×, 1280 × 720 at 2×).
        let content = NSRect::new(NSPoint::new(160., 160.), NSSize::new(640., 360.));
        let window = unsafe {
            NSWindow::initWithContentRect_styleMask_backing_defer(
                NSWindow::alloc(mtm),
                content,
                NSWindowStyleMask::Titled
                    | NSWindowStyleMask::Closable
                    | NSWindowStyleMask::Resizable
                    | NSWindowStyleMask::Miniaturizable,
                NSBackingStoreType::Buffered,
                false,
            )
        };
        unsafe { window.setReleasedWhenClosed(false) };
        window.setTitle(&NSString::from_str(title));
        window.setContentAspectRatio(NSSize::new(16., 9.));
        let (closed, rx) = async_channel::bounded(1);
        let view: Retained<PopoutView> = unsafe {
            msg_send![super(PopoutView::alloc(mtm).set_ivars(ViewIvars {
                layer: layer.clone(),
                closed,
                input: Default::default(),
            })), initWithFrame: NSRect::new(NSPoint::ZERO, content.size)]
        };
        unsafe {
            let _: () = msg_send![&*view, setLayer: layer.as_ptr() as *mut AnyObject];
        }
        view.setWantsLayer(true);
        window.setContentView(Some(&view));
        unsafe {
            objc2_foundation::NSNotificationCenter::defaultCenter()
                .addObserver_selector_name_object(
                    &view,
                    sel!(windowWillClose:),
                    Some(&NSString::from_str("NSWindowWillCloseNotification")),
                    Some(AsRef::<AnyObject>::as_ref(&*window)),
                );
        }
        // Bottom-right of the editor's screen: a fully covered editor viewer
        // gets its drawables back slowly, which stalls the shared worker.
        if let Some(screen) = window.screen() {
            let v = screen.visibleFrame();
            window.setFrameOrigin(NSPoint::new(
                v.origin.x + v.size.width - window.frame().size.width,
                v.origin.y,
            ));
        }
        gpui_macos::child_window::present(&window, true);
        view.fit();
        Ok((
            Self {
                window,
                view,
                layer,
                viewer: Default::default(),
                output: Default::default(),
                binding: None,
                link: None,
                mirrored: None,
                embedded: false,
                menu: None,
                backdrop: None,
            },
            rx,
        ))
    }
    /// A pane in `window`'s content, above the editor's GPUI view: one of the
    /// Studio 3D views, with its own layer, display link and viewer.
    pub fn embed(device: &metal::DeviceRef, window: &pm_shell::OsWindowRef) -> anyhow::Result<Self> {
        let mtm = MainThreadMarker::new().unwrap();
        let layer = metal::MetalLayer::new();
        pm_engine_service::layers::configure_layer(mtm, &layer, device)?;
        let (closed, _) = async_channel::bounded(1);
        let view: Retained<PopoutView> = unsafe {
            msg_send![super(PopoutView::alloc(mtm).set_ivars(ViewIvars {
                layer: layer.clone(),
                closed,
                input: Default::default(),
            })), initWithFrame: NSRect::new(NSPoint::ZERO, NSSize::new(16., 9.))]
        };
        unsafe {
            let _: () = msg_send![&*view, setLayer: layer.as_ptr() as *mut AnyObject];
        }
        view.setWantsLayer(true);
        view.setHidden(true);
        let content = window
            .contentView()
            .ok_or_else(|| anyhow::anyhow!("no content view"))?;
        content.addSubview(&view);
        let backdrop = NSView::initWithFrame(NSView::alloc(mtm), NSRect::ZERO);
        backdrop.setWantsLayer(true);
        if let Some(l) = backdrop.layer() {
            let ground = pm_shell::appkit::native_color(
                pm_design::Tokens::new(Default::default(), Default::default())
                    .colors
                    .viewer,
            );
            l.setBackgroundColor(Some(&ground.CGColor()));
        }
        backdrop.setHidden(true);
        content.addSubview_positioned_relativeTo(
            &backdrop,
            objc2_app_kit::NSWindowOrderingMode::Below,
            Some(&view),
        );
        Ok(Self {
            window: objc2::Message::retain(window),
            view,
            layer,
            viewer: Default::default(),
            output: Default::default(),
            binding: None,
            link: None,
            mirrored: None,
            embedded: true,
            menu: None,
            backdrop: Some(backdrop),
        })
    }
    /// Takes an embedded pane off screen until it is placed again.
    pub fn hide(&self) {
        if let Some(backdrop) = &self.backdrop
            && !backdrop.isHidden()
        {
            backdrop.setHidden(true);
        }
        // Its menu is a subview: it goes with it.
        if !self.view.isHidden() {
            self.view.setHidden(true);
        }
    }
    /// Places an embedded pane: `[x, y, w, h]` in content points, top-left
    /// origin, as the shell lays out the viewer.
    pub fn place(&self, rect: [f64; 4], tile: [f64; 4]) {
        let Some(content) = self.window.contentView() else {
            return;
        };
        let h = content.bounds().size.height;
        if let Some(backdrop) = &self.backdrop {
            let y = if content.isFlipped() {
                tile[1]
            } else {
                h - tile[1] - tile[3]
            };
            let frame = NSRect::new(NSPoint::new(tile[0], y), NSSize::new(tile[2], tile[3]));
            if backdrop.frame() != frame || backdrop.isHidden() {
                backdrop.setFrame(frame);
                backdrop.setHidden(false);
            }
        }
        let y = if content.isFlipped() {
            rect[1]
        } else {
            h - rect[1] - rect[3]
        };
        let frame = NSRect::new(
            NSPoint::new(rect[0], y),
            NSSize::new(rect[2].max(1.), rect[3].max(1.)),
        );
        if self.view.frame() != frame || self.view.isHidden() {
            self.view.setFrame(frame);
            self.view.setHidden(false);
            self.view.fit();
        }
        if let Some(menu) = &self.menu {
            let size = menu.fittingSize();
            let inset = 6.;
            menu.setFrame(NSRect::new(
                NSPoint::new(inset, frame.size.height - size.height - inset),
                size,
            ));
        }
    }
    pub fn view(&self) -> &NSView {
        &self.view
    }
    /// Where an embedded pane's pointer input goes.
    pub fn listen(&self, input: async_channel::Sender<PaneInput>) {
        *self.view.ivars().input.borrow_mut() = Some(input);
    }
    /// Binds output/display-link feeds to the current viewer (call after
    /// creating or replacing it).
    pub fn bind(&mut self, viewer: pm_engine_service::Viewer, hz: f64) {
        if let Some(old) = self.viewer.borrow_mut().replace(viewer) {
            old.retire();
        }
        self.mirrored = None;
        let placed = self.viewer.clone();
        let output = self.output.clone();
        let binding = pm_engine_service::layers::OutputBinding::new(
            &self.window,
            self.layer.clone(),
            Rc::new(move |o| {
                output.set(Some(o));
                if let Some(v) = &*placed.borrow() {
                    let _ = v.configure(o);
                }
            }),
        );
        binding.sync();
        self.binding = Some(binding);
        if self.link.is_none() {
            let ticks = self.viewer.clone();
            self.link = Some(pm_engine_service::layers::DisplayLink::new(
                &self.view,
                hz,
                Rc::new(move |target, interval| {
                    if let Some(v) = &*ticks.borrow() {
                        let _ = v.display_tick(target, interval);
                    }
                }),
            ));
        }
    }
    pub fn initial_output(&self) -> pm_engine_service::Output {
        output_of(&self.layer, &self.window)
    }
    pub fn set_link_paused(&self, paused: bool) {
        if let Some(link) = &self.link {
            link.set_paused(paused);
        }
    }
    /// Stops feeds and retires the viewer; the window closes if still open.
    pub fn shutdown(mut self) {
        self.binding.take();
        self.link.take();
        if let Some(v) = self.viewer.borrow_mut().take() {
            v.retire();
        }
        unsafe {
            objc2_foundation::NSNotificationCenter::defaultCenter().removeObserver(&self.view);
        }
        if self.embedded {
            // A pane leaves the editor window; the window stays.
            self.view.removeFromSuperview();
            if let Some(b) = &self.backdrop {
                b.removeFromSuperview();
            }
        } else if self.window.isVisible() {
            self.window.close();
        }
    }
}

/// What a viewer that draws into `layer` in `window` starts with.
pub(crate) fn output_of(layer: &metal::MetalLayerRef, window: &pm_shell::OsWindowRef) -> pm_engine_service::Output {
    let size = layer.drawable_size();
    let base = pm_engine_service::Output {
        width: size.width.round().max(1.) as u32,
        height: size.height.round().max(1.) as u32,
        display: 0,
        headroom: 1.,
        crop: None,
    };
    let mtm = MainThreadMarker::new().unwrap();
    window
        .screen()
        .and_then(|s| pm_engine_service::layers::screen_output(mtm, &s, base.width, base.height).ok())
        .map_or(base, |(o, _)| o)
}

/// Moves an AppKit window onto screen `index` (automation: display moves).
pub fn move_to_screen(window: &pm_shell::OsWindowRef, index: usize) -> anyhow::Result<()> {
    let mtm = MainThreadMarker::new().unwrap();
    let screens = objc2_app_kit::NSScreen::screens(mtm);
    anyhow::ensure!(
        index < screens.len(),
        "no screen {index} ({} screens)",
        screens.len()
    );
    let target = screens.objectAtIndex(index);
    let visible = target.visibleFrame();
    let frame = window.frame();
    let size = NSSize::new(
        frame.size.width.min(visible.size.width),
        frame.size.height.min(visible.size.height),
    );
    let origin = NSPoint::new(
        visible.origin.x + (visible.size.width - size.width) / 2.,
        visible.origin.y + (visible.size.height - size.height) / 2.,
    );
    window.setFrame_display(NSRect::new(origin, size), true);
    Ok(())
}
/// Screens with their current and potential EDR headroom (automation).
pub fn screens() -> Vec<serde_json::Value> {
    let mtm = MainThreadMarker::new().unwrap();
    objc2_app_kit::NSScreen::screens(mtm)
        .iter()
        .map(|s| {
            let f = s.frame();
            let id = pm_engine_service::layers::screen_output(mtm, &s, 1, 1)
                .map(|(o, _)| o.display)
                .unwrap_or(0);
            serde_json::json!({
                "display": id,
                "frame": [f.origin.x, f.origin.y, f.size.width, f.size.height],
                "headroom": s.maximumExtendedDynamicRangeColorComponentValue(),
                "potential_headroom": s.maximumPotentialExtendedDynamicRangeColorComponentValue(),
                "max_fps": s.maximumFramesPerSecond(),
            })
        })
        .collect()
}

impl Controller {
    /// The outline and handles: drawn by the app over the picture
    /// (`gizmo_layer`), on screen with the first picture of the revision
    /// they show (`gizmo_depicts`), never ahead of it.
    pub fn set_gizmos(
        &mut self,
        lines: Vec<OverlayLine>,
        at: Option<crate::gizmo_layer::Placement>,
    ) {
        // They are of the editor's own picture.
        let bare = self.bare_picture || crate::review::flip::is_on(self);
        let host = self.host.borrow();
        let Some(parent) = crate::gizmo_layer::layer_of(&host.viewer_view()) else {
            return;
        };
        let scale = host.window.backingScaleFactor();
        drop(host);
        // Of the playhead as it stands. The skimmer's picture is of another
        // time, and one the playhead has left never comes.
        let start = |seconds: f64| crate::session::frame_start_at(self.rate, seconds);
        let time = self.gizmo_time.filter(|_| self.skimming.at.is_none()).and_then(start).filter(|time| start(self.sought()) == Some(*time));
        self.gizmo_lock.attach(parent);
        self.gizmo_lock.draw(crate::gizmo_layer::Drawing {
            depicts: if at.is_some() {
                self.gizmo_depicts
            } else {
                crate::gizmo_layer::Depicts::Now
            },
            time,
            lines: if bare { Vec::new() } else { lines },
            marks: if bare { Vec::new() } else { self.gizmo_marks.clone() },
            at,
            scale,
            since: std::time::Instant::now(),
        });
    }
    /// The picture on screen finished: outlines waiting for it (or an
    /// earlier one) that its present didn't take show now; one waiting past
    /// `GIZMO_WAIT_AT_MOST` (a failed frame, a hidden viewer) shows anyway.
    pub fn settle_gizmos(&self, frame: Option<&pm_engine_service::FrameReport>) {
        if let Some(frame) = frame {
            self.gizmo_lock.retired(frame.stamp.revision, frame.time.get());
        }
        if self
            .gizmo_lock
            .waiting_since()
            .is_some_and(|since| since.elapsed() >= GIZMO_WAIT_AT_MOST)
        {
            self.gizmo_lock.flush();
        }
    }
    /// Re-applies output mode, media, Preview Resolution and overlays to
    /// every viewer of this editor (after any viewer is created or an option
    /// changes).
    pub fn apply_viewer_options(&mut self) {
        let mtm = MainThreadMarker::new().unwrap();
        let popout = self.popout.as_ref().and_then(|p| p.viewer.borrow().clone());
        // Selection gizmos belong to the editing viewer alone.
        let geometries = [
            (self.viewer.as_ref(), self.overlay()),
            (
                popout.as_ref(),
                OverlayGeometry::lossy(overlay_lines(self.safe_areas, self.guides, &self.guide_look))
                    .with_channels(self.channels),
            ),
        ];
        for (viewer, geometry) in geometries {
            let Some(viewer) = viewer else { continue };
            if let Err(e) = viewer
                .mastering(mtm, self.output_mode.mastering())
                .and_then(|_| viewer.media_mode(self.media_mode))
                .and_then(|_| viewer.quality(self.quality))
                .and_then(|_| viewer.focus_group(self.focus_group.clone()))
                .and_then(|_| viewer.safe_areas(geometry))
            {
                self.message = format!("Viewer: {e}");
            }
        }
        update_checks(
            self.output_mode,
            self.media_mode,
            self.channels,
            [self.rulers, self.grid],
            self.safe_areas,
            self.guides,
            self.popout.is_some(),
        );
    }
    pub fn toggle_popout(&mut self, cx: &mut Context<Self>) {
        if let Some(p) = self.popout.take() {
            p.shutdown();
            self.apply_viewer_options();
            cx.notify();
            return;
        }
        let title = format!("{} — Viewer", self.host.borrow().window.title());
        match Popout::open(&self.engine.metal_device(), &title) {
            Ok((popout, closed)) => {
                self.popout = Some(popout);
                self.rebuild_popout_viewer();
                cx.spawn(async move |this, cx| {
                    if closed.recv().await.is_ok() {
                        let _ = this.update(cx, |v, cx| {
                            if let Some(p) = v.popout.take() {
                                p.shutdown();
                            }
                            v.apply_viewer_options();
                            cx.notify();
                        });
                    }
                })
                .detach();
            }
            Err(e) => self.message = format!("Popout viewer failed: {e}"),
        }
        self.apply_viewer_options();
        cx.notify();
    }
    /// A new document (or a first popout) needs a popout viewer for it.
    pub fn rebuild_popout_viewer(&mut self) {
        let (Some(popout), Some(p)) = (&mut self.popout, &self.published) else {
            return;
        };
        let comp = p.snapshot.render_comp();
        let hz = std::env::var("PM_NATIVE_VERIFY_HZ")
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(120.);
        // The popout follows the window's extensions from its first frame,
        // as the editor's viewer does.
        let fed = self.engine.viewer_fed(
            pm_engine_service::ViewerConfig {
                snapshot: p.snapshot.clone(),
                composition: comp,
                media: self.media.clone(),
                output: popout.initial_output(),
                layer: Some(popout.layer.clone()),
                rate: self.rate,
                end: Some(
                    (crate::session::composition_duration(p)
                        * pm_protocol::common::TICKS_PER_SECOND as f64) as i64,
                ),
                audio: false,
            },
            &self.resource_feed,
        );
        match fed {
            Ok(viewer) => popout.bind(viewer, hz),
            Err(e) => self.message = format!("Popout viewer failed: {e}"),
        }
        self.apply_viewer_options();
    }
    /// Mirrors the editor transport: play/pause state and the paused frame.
    pub fn sync_popout(&mut self, clock: &pm_protocol::clock::ClockSample) {
        use pm_protocol::clock::{SeekMode, TransportCommand, TransportState};
        let Some(popout) = &mut self.popout else {
            return;
        };
        let Some(viewer) = popout.viewer.borrow().clone() else {
            return;
        };
        let playing = clock.state != TransportState::Stopped && clock.rate.num != 0;
        let time = clock.media_time.get();
        let want = (playing, if playing { 0 } else { time });
        if popout.mirrored == Some(want) {
            return;
        }
        let result = if playing {
            viewer
                .command(TransportCommand::Seek {
                    time: clock.media_time,
                    mode: SeekMode::Exact,
                })
                .and_then(|_| viewer.command(TransportCommand::Play { rate: clock.rate }))
        } else {
            viewer.scrub(clock.media_time)
        };
        if result.is_ok() {
            popout.mirrored = Some(want);
        }
        popout.set_link_paused(!playing);
    }
}
