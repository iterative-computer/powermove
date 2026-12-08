//! AppKit Agent launcher and its list of running threads.
use super::*;
use crate::agent_launcher::{Launcher, Snapshot, Tone};
use objc2_foundation::{NSRunLoop, NSRunLoopCommonModes, NSTimer};
fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}
fn animation_now() -> u64 {
    static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    START
        .get_or_init(std::time::Instant::now)
        .elapsed()
        .as_millis() as u64
}
fn timer(
    delay: f64,
    repeats: bool,
    block: &block2::RcBlock<dyn Fn(std::ptr::NonNull<NSTimer>)>,
) -> Retained<NSTimer> {
    let t = unsafe { NSTimer::timerWithTimeInterval_repeats_block(delay, repeats, block) };
    unsafe {
        NSRunLoop::mainRunLoop().addTimer_forMode(&t, NSRunLoopCommonModes);
    }
    t
}
pub(super) struct State {
    model: RefCell<Launcher>,
    tokens: RefCell<Tokens>,
    toolbar_mod: RefCell<Option<ExtensionToolbarMod>>,
    control_style: RefCell<Option<pm_design::ResolvedControlStyle>>,
    hovered: Cell<bool>,
    target: Retained<Target>,
    presence_visible: Cell<bool>,
    hover: RefCell<Option<Retained<NSTimer>>>,
    popover: RefCell<Option<Retained<NSPopover>>>,
    task_refresh: RefCell<Option<Retained<NSTimer>>>,
}
define_class!(
    #[unsafe(super(NSButton))]
    #[thread_kind=MainThreadOnly]
    #[name="PMAgentLauncherButton"]
    #[ivars=State]
    pub(super) struct AgentButton;
    impl AgentButton {
        #[unsafe(method(updateTrackingAreas))]
        fn tracking(&self) {
            unsafe { let _: () = msg_send![super(self), updateTrackingAreas]; }
            for a in self.trackingAreas().to_vec() { self.removeTrackingArea(&a); }
            let a = unsafe { NSTrackingArea::initWithRect_options_owner_userInfo(<NSTrackingArea as objc2::AllocAnyThread>::alloc(),self.bounds(),NSTrackingAreaOptions::MouseEnteredAndExited | NSTrackingAreaOptions::ActiveAlways | NSTrackingAreaOptions::InVisibleRect,Some(self),None) };
            self.addTrackingArea(&a);
        }
        /// Flat-styled, it is as big as the bar's other flat buttons (their
        /// height, square), not its image's size.
        #[unsafe(method(intrinsicContentSize))]
        fn intrinsic_size(&self) -> NSSize {
            let flat = self.ivars().control_style.borrow().as_ref().map(|style| {
                let tokens = self.ivars().tokens.borrow();
                f64::from(style.height.unwrap_or(tokens.metrics.control)).round().max(26.)
            });
            match flat {
                Some(side) => NSSize::new(side, side),
                None => unsafe { msg_send![super(self), intrinsicContentSize] },
            }
        }
        #[unsafe(method(alignmentRectInsets))]
        fn alignment_insets(&self) -> objc2_foundation::NSEdgeInsets {
            if self.ivars().control_style.borrow().is_some() {
                objc2_foundation::NSEdgeInsets { top: 0., left: 0., bottom: 0., right: 0. }
            } else {
                unsafe { msg_send![super(self), alignmentRectInsets] }
            }
        }
        #[unsafe(method(mouseEntered:))]
        fn entered(&self, _: &NSEvent) {
            self.ivars().hovered.set(true);
            self.paint_control_style();
            if let Some(t) = self.ivars().hover.borrow_mut().take() { t.invalidate(); }
            let weak = objc2::rc::Weak::new(self);
            let block = block2::RcBlock::new(move |_: std::ptr::NonNull<NSTimer>| { if let Some(button)=weak.load() {button.show_tasks();} });
            *self.ivars().hover.borrow_mut() = Some(timer(0.180,false,&block));
        }
        #[unsafe(method(mouseExited:))]
        fn exited(&self, _: &NSEvent) {
            self.ivars().hovered.set(false);
            self.paint_control_style();
            if let Some(t) = self.ivars().hover.borrow_mut().take() { t.invalidate(); }
            self.schedule_leave();
        }
        #[unsafe(method(openTask:))]
        fn open_task(&self, sender: &NSButton) {
            if let Some(id) = sender.identifier() {
                self.ivars().target.send(Command { name:"agent.launcher.task".into(), args:vec![serde_json::json!(id.to_string())], token:None });
            }
            self.dismiss();
        }
        #[unsafe(method(launch:))]
        fn launch(&self, _: &NSButton) {
            self.dismiss();
            self.ivars().target.send(Command {
                name: "agent.launcher.open".into(),
                args: vec![],
                token: None,
            });
        }
    }
);
define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind=MainThreadOnly]
    #[name="PMAgentLauncherTaskList"]
    #[ivars=objc2::rc::Weak<AgentButton>]
    struct TaskList;
    impl TaskList {
        #[unsafe(method(updateTrackingAreas))]
        fn tracking(&self) {
            unsafe {let _:()=msg_send![super(self),updateTrackingAreas];}
            for a in self.trackingAreas().to_vec() {self.removeTrackingArea(&a);}
            let area=unsafe {NSTrackingArea::initWithRect_options_owner_userInfo(<NSTrackingArea as objc2::AllocAnyThread>::alloc(),self.bounds(),NSTrackingAreaOptions::MouseEnteredAndExited | NSTrackingAreaOptions::ActiveAlways | NSTrackingAreaOptions::InVisibleRect,Some(self),None)};
            self.addTrackingArea(&area);
        }
        #[unsafe(method(mouseEntered:))]
        fn entered(&self,_:&NSEvent) {if let Some(b)=self.ivars().load() {if let Some(t)=b.ivars().hover.borrow_mut().take(){t.invalidate();}}}
        #[unsafe(method(mouseExited:))]
        fn exited(&self,_:&NSEvent) {if let Some(b)=self.ivars().load() {b.schedule_leave();}}
    }
);
impl AgentButton {
    pub(super) fn new(
        mtm: MainThreadMarker,
        target: Retained<Target>,
        tokens: Tokens,
    ) -> Retained<Self> {
        let b: Retained<Self> = unsafe {
            msg_send![super(Self::alloc(mtm).set_ivars(State { model:RefCell::new(Launcher::default()), tokens:RefCell::new(tokens), toolbar_mod:RefCell::default(), control_style:RefCell::new(None), hovered:Cell::new(false), target, presence_visible:Cell::new(false), hover:RefCell::new(None), popover:RefCell::new(None), task_refresh:RefCell::new(None) })), initWithFrame:NSRect::new(NSPoint::ZERO,NSSize::new(32.,28.))]
        };
        unsafe {
            b.setTarget(Some(&b));
            b.setAction(Some(sel!(launch:)));
        }
        b.setBezelStyle(NSBezelStyle::AccessoryBarAction);
        b.setImagePosition(NSCellImagePosition::ImageOnly);
        b.setAccessibilityIdentifier(Some(&NSString::from_str("shell.toolbar.agent")));
        b.paint();
        b
    }
    fn dismiss(&self) {
        if let Some(t) = self.ivars().task_refresh.borrow_mut().take() {
            t.invalidate();
        }
        if let Some(p) = self.ivars().popover.borrow_mut().take() {
            p.close();
        }
    }
    pub(super) fn set_presence_visible(&self, visible: bool) {
        if self.ivars().presence_visible.replace(visible) != visible {
            self.paint();
        }
    }
    pub(super) fn set_tokens(&self, tokens: Tokens) {
        if *self.ivars().tokens.borrow() != tokens {
            *self.ivars().tokens.borrow_mut() = tokens;
            self.paint();
        }
    }
    pub(super) fn set_toolbar_mod(&self, patch: Option<ExtensionToolbarMod>) {
        if *self.ivars().toolbar_mod.borrow() != patch {
            self.ivars().toolbar_mod.replace(patch);
            self.paint();
        }
    }
    /// Applies or clears a flat/square developer control style override on the Agent button.
    pub(super) fn apply_control_style(&self, resolved: &pm_design::ResolvedControlStyle) {
        let next = resolved
            .wants_flat_native_replacement()
            .then(|| resolved.clone());
        if *self.ivars().control_style.borrow() == next {
            return;
        }
        *self.ivars().control_style.borrow_mut() = next;
        self.invalidateIntrinsicContentSize();
        self.paint_control_style();
        if self.ivars().control_style.borrow().is_none() {
            self.paint();
        }
    }
    fn paint_control_style(&self) {
        let style = self.ivars().control_style.borrow().clone();
        let tokens = self.ivars().tokens.borrow().clone();
        let Some(style) = style else {
            self.setBordered(true);
            self.setBezelStyle(NSBezelStyle::AccessoryBarAction);
            self.setContentTintColor(None);
            self.setAlphaValue(1.0);
            if let Some(layer) = self.layer() {
                CATransaction::begin();
                CATransaction::setDisableActions(true);
                layer.setBackgroundColor(None);
                layer.setBorderWidth(0.0);
                layer.setBorderColor(None);
                layer.setCornerRadius(0.0);
                CATransaction::commit();
            }
            return;
        };
        self.setBordered(false);
        self.setWantsLayer(true);
        let hovered = self.ivars().hovered.get();
        let fill = if style.material == pm_design::ControlMaterial::Transparent {
            if hovered { style.hover_fill } else { None }
        } else if hovered {
            style.hover_fill.or(style.fill)
        } else {
            style.fill
        };
        let ink = style.text_color.unwrap_or(tokens.colors.text);
        self.setContentTintColor(Some(&native_color(ink)));
        if let Some(layer) = self.layer() {
            CATransaction::begin();
            CATransaction::setDisableActions(true);
            layer.setCornerRadius(f64::from(style.radius));
            layer.setMasksToBounds(style.shadow != Some(true));
            layer.setBackgroundColor(fill.map(|rgb| native_color(rgb).CGColor()).as_deref());
            if style.border_width > 0.0
                && let Some(border_rgb) = style.border_color
            {
                layer.setBorderWidth(f64::from(style.border_width));
                layer.setBorderColor(Some(&native_color(border_rgb).CGColor()));
            } else {
                layer.setBorderWidth(0.0);
                layer.setBorderColor(None);
            }
            if style.shadow == Some(true) {
                layer.setShadowOpacity(0.22);
                layer.setShadowRadius(4.0);
                layer.setShadowOffset(NSSize::new(0.0, -1.0));
            } else {
                layer.setShadowOpacity(0.0);
                layer.setShadowRadius(0.0);
            }
            CATransaction::commit();
        }
        self.setAlphaValue(f64::from(style.opacity));
    }
    pub(super) fn publish(&self, snapshot: Snapshot, tokens: Tokens) {
        let state = self.ivars();
        let old = state.model.borrow();
        let old_tone = old.toolbar_tone(state.presence_visible.get());
        let tokens_changed = *state.tokens.borrow() != tokens;
        if old.snapshot == snapshot && !tokens_changed {
            return;
        }
        drop(old);
        *state.tokens.borrow_mut() = tokens;
        let mut model = state.model.borrow_mut();
        model.update(snapshot, animation_now());
        let close_menu = model.snapshot.panel_open || model.running_count() == 0;
        let tone_changed = old_tone != model.toolbar_tone(state.presence_visible.get());
        drop(model);
        if close_menu {
            self.dismiss();
        } else {
            self.refresh_tasks();
        }
        if tone_changed || tokens_changed {
            self.paint();
        } else {
            self.update_help();
        }
    }
    fn paint(&self) {
        let state = self.ivars();
        let model = state.model.borrow();
        let tone = model.toolbar_tone(state.presence_visible.get());
        drop(model);
        let tokens = state.tokens.borrow();
        let patch = state.toolbar_mod.borrow();
        let mark = patch.as_ref().and_then(|patch| patch.icon.as_deref())
            .and_then(|icon| extension_toolbar_image(icon, "Agent", &tokens))
            .unwrap_or_else(|| image(tone, &tokens));
        let image_size_changed = self.image().is_none_or(|old| old.size() != mark.size());
        self.setImage(Some(&mark));
        let default = if tone == Tone::Attention { "Needs your answer" } else { "" };
        let title = toolbar_caption(patch.as_ref(), || {
            if default.is_empty() { "Agent".into() } else { default.into() }
        }).unwrap_or_else(|| default.to_owned());
        let title_changed = self.title().to_string() != title;
        if title_changed {
            self.setTitle(&NSString::from_str(&title));
        }
        self.setImagePosition(if title.is_empty() {
            NSCellImagePosition::ImageOnly
        } else {
            NSCellImagePosition::ImageLeft
        });
        if title_changed || image_size_changed {
            self.sizeToFit();
        }

        self.update_help();
        if self.ivars().control_style.borrow().is_some() {
            self.paint_control_style();
        }
    }
    fn update_help(&self) {
        let state = self.ivars();
        let patch = state.toolbar_mod.borrow();
        let default = state.model.borrow().tooltip(now());
        let tip = patch.as_ref().and_then(|patch| patch.tooltip.as_deref()).unwrap_or(&default);
        let label = patch.as_ref().and_then(|patch| patch.label.as_deref()).unwrap_or(tip);
        self.setToolTip(Some(&NSString::from_str(tip)));
        self.setAccessibilityLabel(Some(&NSString::from_str(label)));
    }
    fn refresh_tasks(&self) -> bool {
        let Some(pop) = self
            .ivars()
            .popover
            .borrow()
            .clone()
            .filter(|pop| pop.isShown())
        else {
            return false;
        };
        let rows = self.ivars().model.borrow().popover_rows(now());
        let Some(controller) = pop.contentViewController() else {
            return false;
        };
        let views = controller.view().subviews().to_vec();
        let buttons: Vec<_> = views
            .iter()
            .filter_map(|view| view.downcast_ref::<NSButton>())
            .collect();
        if buttons.len() != rows.len()
            || buttons.iter().zip(&rows).any(|(button, (id, _, _))| {
                button
                    .identifier()
                    .is_none_or(|value| value.to_string() != *id)
            })
        {
            let view = self.tasks_view(rows);
            pop.setContentSize(view.frame().size);
            controller.setView(&view);
        } else {
            for (button, (_, title, step)) in buttons.into_iter().zip(rows) {
                let text = format!("●  {title}\n    {step}");
                if button.title().to_string() != text {
                    button.setTitle(&NSString::from_str(&text));
                }
            }
        }
        true
    }
    fn schedule_leave(&self) {
        if let Some(t) = self.ivars().hover.borrow_mut().take() {
            t.invalidate();
        }
        let weak = objc2::rc::Weak::new(self);
        let block = block2::RcBlock::new(move |_: std::ptr::NonNull<NSTimer>| {
            let Some(button) = weak.load() else {
                return;
            };
            let point = NSEvent::mouseLocation();
            let inside = button
                .ivars()
                .popover
                .borrow()
                .as_ref()
                .and_then(|p| p.contentViewController())
                .and_then(|c| c.view().window())
                .is_some_and(|w| {
                    let r = w.frame();
                    point.x >= r.origin.x
                        && point.y >= r.origin.y
                        && point.x <= r.origin.x + r.size.width
                        && point.y <= r.origin.y + r.size.height
                });
            if !inside {
                button.dismiss();
            }
        });
        *self.ivars().hover.borrow_mut() = Some(timer(0.120, false, &block));
    }
    fn show_tasks(&self) {
        let model = self.ivars().model.borrow();
        if model.snapshot.panel_open
            || model.running_count() == 0
            || self.window().is_none()
            || self
                .ivars()
                .popover
                .borrow()
                .as_ref()
                .is_some_and(|p| p.isShown())
        {
            return;
        }
        let rows = model.popover_rows(now());
        drop(model);
        let view = self.tasks_view(rows);
        let controller = NSViewController::new(self.mtm());
        controller.setView(&view);
        let pop = NSPopover::new(self.mtm());
        pop.setBehavior(NSPopoverBehavior::Transient);
        pop.setContentViewController(Some(&controller));
        pop.setAnimates(!self.ivars().tokens.borrow().accessibility.reduce_motion);
        pop.showRelativeToRect_ofView_preferredEdge(
            self.bounds(),
            self,
            objc2_foundation::NSRectEdge::MinY,
        );
        *self.ivars().popover.borrow_mut() = Some(pop);

        if let Some(t) = self.ivars().task_refresh.borrow_mut().take() {
            t.invalidate();
        }
        let weak = objc2::rc::Weak::new(self);
        let block = block2::RcBlock::new(move |t: std::ptr::NonNull<NSTimer>| {
            if !weak.load().is_some_and(|button| button.refresh_tasks()) {
                unsafe { t.as_ref().invalidate() };
            }
        });
        *self.ivars().task_refresh.borrow_mut() = Some(timer(1., true, &block));
    }
    fn tasks_view(&self, rows: Vec<(String, String, String)>) -> Retained<TaskList> {
        let t = self.ivars().tokens.borrow();
        let view: Retained<TaskList> = unsafe {
            msg_send![super(TaskList::alloc(self.mtm()).set_ivars(objc2::rc::Weak::new(self))), initWithFrame:
            NSRect::new(
                NSPoint::ZERO,
                NSSize::new(260., 30. + rows.len() as f64 * 48.),
            )]
        };
        let head = NSTextField::labelWithString(
            &NSString::from_str(&if rows.len() == 1 {
                "Running".into()
            } else {
                format!("{} running", rows.len())
            }),
            self.mtm(),
        );
        head.setTextColor(Some(&native_color(t.colors.muted)));
        head.setFont(Some(&NSFont::systemFontOfSize(t.typography.minimum as f64)));
        head.setFrame(NSRect::new(
            NSPoint::new(12., view.frame().size.height - 24.),
            NSSize::new(236., 20.),
        ));
        view.addSubview(&head);
        for (i, (id, title, step)) in rows.iter().enumerate() {
            let row = unsafe {
                NSButton::buttonWithTitle_target_action(
                    &NSString::from_str(&format!("●  {title}\n    {step}")),
                    Some(self),
                    Some(sel!(openTask:)),
                    self.mtm(),
                )
            };
            row.setIdentifier(Some(&NSString::from_str(id)));
            row.setBordered(false);
            row.setAlignment(NSTextAlignment::Left);
            row.setFont(Some(&NSFont::systemFontOfSize(t.typography.body as f64)));
            row.setContentTintColor(Some(&native_color(t.colors.text)));
            row.setFrame(NSRect::new(
                NSPoint::new(8., view.frame().size.height - 30. - (i + 1) as f64 * 48.),
                NSSize::new(244., 48.),
            ));
            view.addSubview(&row);
        }
        view
    }
}
pub(super) fn image(tone: Tone, t: &Tokens) -> Retained<NSImage> {
    let t = t.clone();
    let block = block2::RcBlock::new(move |canvas: NSRect| -> objc2::runtime::Bool {
        NSGraphicsContext::saveGraphicsState_class();
        if tone == Tone::Attention {
            native_color(t.colors.warning).setFill();
            NSBezierPath::bezierPathWithOvalInRect(NSRect::new(
                NSPoint::new(8.5, 8.5),
                NSSize::new(7., 7.),
            ))
            .fill();
        } else {
            // The shared toolbar image already includes the glyph's optical padding.
            let sparkle = toolbar_symbol("sparkles", "Agent", &t);
            let size = sparkle.size();
            let rect = NSRect::new(
                NSPoint::new(
                    canvas.origin.x + (canvas.size.width - size.width) / 2.,
                    canvas.origin.y + (canvas.size.height - size.height) / 2.,
                ),
                size,
            );
            sparkle.drawInRect(rect);
        }
        NSGraphicsContext::restoreGraphicsState_class();
        objc2::runtime::Bool::YES
    });
    let image =
        NSImage::imageWithSize_flipped_drawingHandler(NSSize::new(24., 24.), false, &block);
    // Let AppKit supply the same foreground as the other toolbar template images.
    image.setTemplate(tone != Tone::Attention);
    image
}
#[cfg(test)]
#[path = "agent_launcher_glyph_tests.rs"]
mod glyph_tests;

#[cfg(test)]
mod captures {
    use super::*;
    #[test]
    fn agent_launcher_dark_and_light_headless() {
        let Ok(dir) = std::env::var("PM_AGENT_LAUNCHER_CAPTURE") else {
            return;
        };
        std::fs::create_dir_all(&dir).unwrap();
        for (name, scheme) in [("dark", Scheme::Dark), ("light", Scheme::Light)] {
            let t = Tokens::new(scheme, Accessibility::default());
            let task = crate::agent_launcher::Task {
                id: "one".into(),
                title: "Review the edit".into(),
                step: "Checking the timeline".into(),
                started_at: 1000,
                attention: false,
                running: true,
            };
            let mut working = Launcher::default();
            working.update(
                Snapshot {
                    tasks: vec![task.clone()],
                    ..Default::default()
                },
                1000,
            );
            let mut multi = working.clone();
            multi.snapshot.tasks.push(crate::agent_launcher::Task {
                id: "two".into(),
                title: "Prepare captions".into(),
                step: "Working in the background".into(),
                ..task.clone()
            });
            let mut attention = working.clone();
            attention.snapshot.tasks[0].attention = true;
            attention.snapshot.tasks[0].running = false;
            let mut done = working.clone();
            done.update(Snapshot::default(), 2000);
            let states = vec![
                ("Idle", Launcher::default()),
                ("Running", working),
                ("Done · unseen", done),
                ("Needs your answer", attention),
                ("2 tasks running", multi.clone()),
            ];
            let draw = block2::RcBlock::new(move |_: NSRect| -> objc2::runtime::Bool {
                native_color(t.colors.panel).setFill();
                NSRectFill(NSRect::new(NSPoint::ZERO, NSSize::new(600., 260.)));
                let attrs = objc2_foundation::NSDictionary::from_slices(
                    &[unsafe { NSFontAttributeName }, unsafe {
                        NSForegroundColorAttributeName
                    }],
                    &[
                        &*NSFont::systemFontOfSize(12.) as &AnyObject,
                        &*native_color(t.colors.text) as &AnyObject,
                    ],
                );
                for (i, (label, model)) in states.iter().enumerate() {
                    let y = 220. - i as f64 * 42.;
                    image(model.toolbar_tone(false), &t)
                        .drawInRect(NSRect::new(NSPoint::new(20., y), NSSize::new(24., 24.)));
                    unsafe {
                        NSString::from_str(label)
                            .drawAtPoint_withAttributes(NSPoint::new(80., y + 4.), Some(&attrs));
                    }
                }
                unsafe {
                    NSString::from_str("Running")
                        .drawAtPoint_withAttributes(NSPoint::new(300., 220.), Some(&attrs));
                }
                for (i, (_, title, step)) in multi.popover_rows(81000).iter().enumerate() {
                    unsafe {
                        NSString::from_str(&format!("● {title}\n   {step}"))
                            .drawAtPoint_withAttributes(
                                NSPoint::new(300., 170. - i as f64 * 60.),
                                Some(&attrs),
                            );
                    }
                }
                objc2::runtime::Bool::YES
            });
            let sheet = NSImage::imageWithSize_flipped_drawingHandler(
                NSSize::new(600., 260.),
                false,
                &draw,
            );
            let data = sheet.TIFFRepresentation().unwrap();
            let rep = NSBitmapImageRep::imageRepWithData(&data).unwrap();
            let png = unsafe {
                rep.representationUsingType_properties(
                    NSBitmapImageFileType::PNG,
                    &objc2_foundation::NSDictionary::new(),
                )
            }
            .unwrap();
            std::fs::write(format!("{dir}/{name}.png"), png.to_vec()).unwrap();
        }
    }
}
