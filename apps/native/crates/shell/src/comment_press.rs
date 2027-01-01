//! The Comment tool marks the interface. The viewer handles its own comments,
//! and the window buttons, tools and Agent keep their gestures. Hold ⌥ to
//! mark the docked Agent panel or ⌘ to use any control normally.
use super::*;

/// A press that moved less than this (points) is a click.
const SLOP: f64 = 3.;
/// How to stop, beside the pointer while the tool is in hand.
const TIP: &str = "Press Esc to leave comment mode";
/// The tip's corner from the pointer: clear of the crosshair.
const BESIDE: f64 = 14.;

/// A control of AppKit's own: what it calls it, and where it is in window
/// points.
struct Control {
    label: String,
    area: [f64; 4],
}
/// The press under way, in window points from the top left.
pub(super) struct Press {
    at: [f64; 2],
    moved: bool,
    control: Option<Control>,
    down: Retained<NSEvent>,
}
#[derive(Default)]
pub(super) struct CommentPress {
    pub on: Cell<bool>,
    agent: Cell<Option<crate::layout::Rect>>,
    list: Cell<Option<crate::layout::Rect>>,
    pins: RefCell<Vec<crate::layout::Rect>>,
    press: RefCell<Option<Press>>,
    /// The last click's events, in case it was for the control under it.
    click: RefCell<Option<[Retained<NSEvent>; 2]>>,
    /// A comment is open: the pointer and Escape are its.
    writing: Cell<bool>,
    tip: RefCell<Option<Tip>>,
}
/// [`TIP`] in a help tag's look. A window of its own, so that following the
/// pointer draws nothing and it stands over the toolbar and the comments.
struct Tip(Retained<NSWindow>);
impl Tip {
    fn over(parent: &NSWindow, tokens: &pm_design::Tokens) -> Self {
        let mtm = parent.mtm();
        let label = NSTextField::labelWithString(&NSString::from_str(TIP), mtm);
        label.setFont(Some(&NSFont::systemFontOfSize(tokens.typography.minimum as f64)));
        label.setTextColor(Some(&native_color(tokens.colors.text)));
        let (text, side, above) = (label.fittingSize(), tokens.space.md as f64, tokens.space.xs as f64);
        let size = NSSize::new((text.width + 2. * side).ceil(), (text.height + 2. * above).ceil());
        label.setFrame(NSRect::new(NSPoint::new(side, above), NSSize::new(size.width - 2. * side, text.height)));
        let ground = NSView::initWithFrame(NSView::alloc(mtm), NSRect::new(NSPoint::ZERO, size));
        ground.setWantsLayer(true);
        if let Some(layer) = ground.layer() {
            layer.setBackgroundColor(Some(&native_color(tokens.colors.floating).CGColor()));
            layer.setBorderColor(Some(&native_color(tokens.colors.hairline).CGColor()));
            layer.setBorderWidth(tokens.metrics.border as f64);
            layer.setCornerRadius(tokens.radius.sm as f64);
        }
        ground.addSubview(&label);
        // SAFETY: a borderless window this struct keeps; it is only ordered
        // out, never closed.
        let window = unsafe {
            NSWindow::initWithContentRect_styleMask_backing_defer(
                NSWindow::alloc(mtm),
                NSRect::new(NSPoint::ZERO, size),
                NSWindowStyleMask::Borderless,
                NSBackingStoreType::Buffered,
                false,
            )
        };
        unsafe { window.setReleasedWhenClosed(false) };
        window.setOpaque(false);
        window.setBackgroundColor(Some(&NSColor::clearColor()));
        window.setHasShadow(true);
        window.setIgnoresMouseEvents(true);
        window.setHidesOnDeactivate(true);
        window.setAnimationBehavior(NSWindowAnimationBehavior::None);
        window.setContentView(Some(&ground));
        Self(window)
    }
    /// Beside the pointer, or out of sight.
    fn show(&self, parent: &NSWindow, shown: bool) {
        let own = &self.0;
        if !shown {
            if own.isVisible() {
                parent.removeChildWindow(own);
                own.orderOut(None);
            }
            return;
        }
        own.setFrameOrigin(tip_corner(NSEvent::mouseLocation(), own.frame().size, parent.frame()));
        if !own.isVisible() {
            // SAFETY: both windows are alive, and this one is out of the
            // list before it goes (`Drop`).
            unsafe { parent.addChildWindow_ordered(own, NSWindowOrderingMode::Above) };
        }
    }
}
impl Drop for Tip {
    fn drop(&mut self) {
        if let Some(parent) = self.0.parentWindow() {
            parent.removeChildWindow(&self.0);
        }
        self.0.orderOut(None);
    }
}
/// Where a tip of `size` stands for the pointer at `at`: below it and to the
/// right, on the other side where the window ends (screen points, up).
fn tip_corner(at: NSPoint, size: NSSize, window: NSRect) -> NSPoint {
    let right = window.origin.x + window.size.width;
    let x = if at.x + BESIDE + size.width <= right { at.x + BESIDE } else { at.x - BESIDE - size.width };
    let below = at.y - BESIDE - size.height;
    NSPoint::new(x.max(window.origin.x), if below >= window.origin.y { below } else { at.y + BESIDE })
}
/// `[x, y, w, h]` between two points.
fn area(a: [f64; 2], b: [f64; 2]) -> [f64; 4] {
    [a[0].min(b[0]), a[1].min(b[1]), (a[0] - b[0]).abs(), (a[1] - b[1]).abs()]
}

impl CommentPress {
    /// The crosshair and its Escape hint go together. The Comments list and
    /// the docked Agent have their own pointers and help tags.
    fn crosshair(&self, x: f32, y: f32, flags: NSEventModifierFlags) -> bool {
        !self.list.get().is_some_and(|r| r.contains(x, y)) && !self.agent_takes(x, y, flags)
    }

    /// Route the whole gesture at mouse-down. A pin above the Agent panel
    /// still opens its thread without pressing the control underneath.
    fn agent_takes(&self, x: f32, y: f32, flags: NSEventModifierFlags) -> bool {
        self.agent.get().is_some_and(|r| r.contains(x, y))
            && !flags.contains(NSEventModifierFlags::Option)
            && !self.pins.borrow().iter().any(|pin| pin.contains(x, y))
    }
}

impl Host {
    pub(crate) fn set_comment_agent(&self, bounds: Option<crate::layout::Rect>) {
        self.comment_press.agent.set(bounds);
    }
    pub fn set_comment_pins(&self, pins: Vec<crate::layout::Rect>) {
        *self.comment_press.pins.borrow_mut() = pins;
    }
    pub(crate) fn comment_crosshair(&self, x: f32, y: f32) -> bool {
        self.comment_press.crosshair(x, y, NSEvent::modifierFlags_class())
    }
    /// The Comment tool is in hand or not, and whether a comment is open.
    /// Told again as long as it is, which puts the tip away when the pointer
    /// left the window without a word.
    pub fn set_commenting(&self, on: bool, writing: bool, list: Option<crate::layout::Rect>) {
        let own = &self.comment_press;
        own.on.set(on);
        own.writing.set(writing);
        own.list.set(list);
        if !on {
            *own.press.borrow_mut() = None;
            own.agent.set(None);
            own.pins.borrow_mut().clear();
            *own.tip.borrow_mut() = None;
            return;
        }
        let at = NSEvent::mouseLocation();
        // The window a press there would reach: another one can lie over ours.
        let here = NSWindow::windowNumberAtPoint_belowWindowWithWindowNumber(at, 0, self.window.mtm());
        self.show_comment_tip(here == self.window.windowNumber());
    }
    fn show_comment_tip(&self, here: bool) {
        let own = &self.comment_press;
        let shown = here
            && !own.writing.get()
            && NSApplication::sharedApplication(self.window.mtm()).isActive()
            && {
                let (x, y) = self.pointer();
                self.comment_crosshair(x, y)
            };
        let mut tip = own.tip.borrow_mut();
        if shown || tip.is_some() {
            tip.get_or_insert_with(|| Tip::over(&self.window, &self.tokens)).show(&self.window, shown);
        }
    }
    /// The Comment tool has the window: nothing else is open over it.
    fn comment_free(&self) -> bool {
        self.comment_press.on.get()
            && self.window.attachedSheet().is_none()
            && ![&self.palette, &self.fields].iter().any(|p| p.try_borrow().map_or(true, |p| p.model.open))
            && !self.chooser.as_ref().is_some_and(|c| c.is_open())
            && !self.flowchart_open()
    }
    /// Escape puts the tool down as the tip says, also while a field has the
    /// keyboard; with a comment open it is the comment's.
    pub(super) fn leaves_comments(&self, e: &NSEvent) -> bool {
        const ESCAPE: u16 = 53;
        let held = NSEventModifierFlags::Command | NSEventModifierFlags::Option | NSEventModifierFlags::Control | NSEventModifierFlags::Shift;
        let leaves = e.r#type() == NSEventType::KeyDown
            && e.keyCode() == ESCAPE
            && !e.modifierFlags().intersects(held)
            && e.windowNumber() == self.window.windowNumber()
            && !self.comment_press.writing.get()
            && self.comment_free();
        if leaves {
            self.send_command("cancel", vec![]);
        }
        leaves
    }
    pub fn commenting(&self) -> bool {
        self.comment_press.on.get()
    }
    fn window_point(&self, e: &NSEvent) -> [f64; 2] {
        let p = self.gpui.convertPoint_fromView(e.locationInWindow(), None);
        [p.x, if self.gpui.isFlipped() { p.y } else { self.gpui.bounds().size.height - p.y }]
    }
    /// The control of AppKit's own under the pointer, or `Err` for the ones
    /// that keep their clicks: the tools, Agent launcher and window buttons.
    fn appkit_control(&self, e: &NSEvent) -> Result<Option<Control>, ()> {
        let frame = self.window.contentView().and_then(|v| unsafe { v.superview() });
        let mut next = frame.and_then(|v| v.hitTest(e.locationInWindow()));
        let mut control = None;
        while let Some(view) = next {
            let own = [
                NSWindowButton::CloseButton,
                NSWindowButton::MiniaturizeButton,
                NSWindowButton::ZoomButton,
            ];
            let buttons = own.iter().filter_map(|b| self.window.standardWindowButton(*b));
            if buttons.into_iter().any(|b| std::ptr::addr_eq(&**b, &*view)) {
                return Err(());
            }
            let id = objc2_app_kit::NSAccessibility::accessibilityIdentifier(&*view);
            if id.is_some_and(|id| matches!(id.to_string().as_str(), "shell.toolbar.tools" | "shell.toolbar.agent")) {
                return Err(());
            }
            if control.is_none()
                && view.isKindOfClass(NSControl::class())
                && let Some(label) = objc2_app_kit::NSAccessibility::accessibilityLabel(&*view)
                && !label.to_string().trim().is_empty()
            {
                let at = view.convertRect_toView(view.bounds(), Some(&self.gpui));
                let y = if self.gpui.isFlipped() {
                    at.origin.y
                } else {
                    self.gpui.bounds().size.height - at.origin.y - at.size.height
                };
                let area = [at.origin.x, y, at.size.width, at.size.height];
                control = Some(Control { label: label.to_string(), area });
            }
            next = unsafe { view.superview() };
        }
        Ok(control)
    }
    /// The pointer moved, pressed or not.
    pub(super) fn comment_pointer(&self, e: &NSEvent) {
        if self.comment_press.on.get() {
            self.show_comment_tip(e.windowNumber() == self.window.windowNumber());
        }
    }
    /// Whether the event was the Comment tool's.
    pub(super) fn takes_comment(&self, event: std::ptr::NonNull<NSEvent>) -> bool {
        let own = &self.comment_press;
        // SAFETY: AppKit hands the monitor a live event.
        let (e, kept) = unsafe { (event.as_ref(), || Retained::retain(event.as_ptr()).unwrap()) };
        let send = |name: &str, area: [f64; 4], control: Option<&Control>| {
            let (label, bounds) = (control.map(|c| &c.label), control.map(|c| c.area));
            self.send_command(name, vec![serde_json::json!(area), serde_json::json!(label), serde_json::json!(bounds)]);
        };
        match e.r#type() {
            NSEventType::LeftMouseDown => {
                *own.press.borrow_mut() = None;
                if e.windowNumber() != self.window.windowNumber()
                    || e.modifierFlags().contains(NSEventModifierFlags::Command)
                    || !self.comment_free()
                {
                    return false;
                }
                let at = self.window_point(e);
                if own.agent_takes(at[0] as f32, at[1] as f32, e.modifierFlags()) {
                    return false;
                }
                let on = |r: &crate::layout::Rect| {
                    (r.x..r.x + r.w).contains(&(at[0] as f32)) && (r.y..r.y + r.h).contains(&(at[1] as f32))
                };
                if self.viewer_rect.get().is_some_and(|r| on(&r)) || self.viewer_tiles.borrow().iter().any(on) {
                    return false;
                }
                let Ok(control) = self.appkit_control(e) else { return false };
                *own.press.borrow_mut() = Some(Press { at, moved: false, control, down: kept() });
                true
            }
            NSEventType::LeftMouseDragged => {
                let mut press = own.press.borrow_mut();
                let Some(press) = press.as_mut() else { return false };
                let marked = area(press.at, self.window_point(e));
                press.moved |= marked[2].hypot(marked[3]) >= SLOP;
                if press.moved {
                    send("interfaceComment.drag", marked, None);
                }
                true
            }
            NSEventType::LeftMouseUp => {
                let Some(press) = own.press.borrow_mut().take() else { return false };
                let marked = if press.moved {
                    area(press.at, self.window_point(e))
                } else {
                    *own.click.borrow_mut() = Some([press.down, kept()]);
                    [press.at[0], press.at[1], 0., 0.]
                };
                send("interfaceComment.mark", marked, press.control.as_ref());
                true
            }
            _ => false,
        }
    }
    /// The last click's events, for [`click_through`]: it was for the control
    /// under it after all.
    pub fn take_comment_click(&self) -> Option<[Retained<NSEvent>; 2]> {
        self.comment_press.click.borrow_mut().take()
    }
}
/// Gives a click the Comment tool took to the window. Never inside a GPUI
/// update: the window's own handlers run in it.
pub fn click_through(window: &NSWindow, click: &[Retained<NSEvent>; 2]) {
    for event in click {
        window.sendEvent(event);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn comment_list_owns_hover_only_inside_its_visible_bounds() {
        use crate::layout::Rect;
        let tool = CommentPress::default();
        let list = Rect { x: 200., y: 110., w: 300., h: 340. };
        let inspector = Rect { x: 200., y: 80., w: 300., h: 220. };
        let plain = NSEventModifierFlags::empty();
        tool.list.set(Some(inspector.intersection(list)));
        assert!(tool.crosshair(230., 90., plain));
        assert!(!tool.crosshair(200., 110., plain));
        assert!(!tool.crosshair(499., 299., plain));
        assert!(tool.crosshair(230., 300., plain));
        assert!(tool.crosshair(500., 140., plain));
        tool.list.set(None);
        assert!(tool.crosshair(230., 140., plain));
    }

    #[test]
    fn the_docked_agent_keeps_presses_unless_option_marks_it() {
        let tool = CommentPress::default();
        tool.agent.set(Some(crate::layout::Rect { x: 200., y: 80., w: 300., h: 500. }));
        let plain = NSEventModifierFlags::empty();
        assert!(tool.agent_takes(200., 80., plain));
        assert!(tool.agent_takes(490., 570., plain));
        assert!(!tool.agent_takes(490., 570., NSEventModifierFlags::Option));
        assert!(!tool.agent_takes(500., 570., plain));
        tool.pins.borrow_mut().push(crate::layout::Rect { x: 480., y: 560., w: 24., h: 24. });
        assert!(!tool.agent_takes(490., 570., plain));
        tool.agent.set(None);
        assert!(!tool.agent_takes(200., 80., plain));
    }

    #[test]
    fn the_tip_stands_beside_the_pointer_inside_the_window() {
        let (size, window) = (NSSize::new(200., 24.), NSRect::new(NSPoint::new(100., 100.), NSSize::new(1000., 700.)));
        let corner = |x, y| {
            let p = tip_corner(NSPoint::new(x, y), size, window);
            (p.x, p.y)
        };
        assert_eq!(corner(500., 500.), (514., 462.));
        // At the right edge it is on the left, at the bottom above.
        assert_eq!(corner(1090., 500.), (876., 462.));
        assert_eq!(corner(500., 110.), (514., 124.));
    }
    #[test]
    fn a_drag_marks_the_same_area_from_any_corner() {
        assert_eq!(super::area([10., 40.], [30., 20.]), [10., 20., 20., 20.]);
        assert_eq!(super::area([30., 20.], [10., 40.]), [10., 20., 20., 20.]);
    }
}
