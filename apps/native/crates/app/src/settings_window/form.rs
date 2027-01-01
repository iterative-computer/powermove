//! AppKit presentation of a panel's semantic tree: Settings' page, and the
//! Export sheet's settings (`export_form`). The panel still owns its values,
//! search results, actions and change listeners.
mod agent_app_icons;
mod credits;
mod interfaces;
mod plans;
mod previews;
mod panel_previews;
mod ring;

use crate::{session::Controller, v4_compile::number_facts};
use gpui::Context;
use gpui_macos::native_text::{NativeTextSlot, TextEvent};
use objc2::{
    AllocAnyThread, DefinedClass, MainThreadOnly, Message, define_class, msg_send, rc::Retained,
    runtime::ProtocolObject,
};
use objc2_app_kit::*;
use objc2_foundation::{
    NSArray, NSData, NSEdgeInsets, NSNotification, NSNotificationCenter, NSObject,
    NSObjectProtocol, NSPoint, NSRect, NSSize, NSString, NSURL,
};
use pm_builtins::Publication;
use pm_shell::appkit::{native_color, track_pointer};
use pm_shell::native_control::{ControlSpec, FormControl, Kind};
use pm_surface::{Id, Node, Surface, events::EventDetail, kit::Component};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    rc::Rc,
};

// Every size here is a token (`pm_design::Settings`, `TextSize`, `Space`).
fn st() -> pm_design::Settings {
    pm_shell::scale().settings
}
fn text_size() -> pm_design::TextSize {
    pm_shell::scale().text_size
}
/// The page's side inset (the header's tile starts on the same line).
fn page_inset() -> f64 {
    st().page_inset as f64
}
/// Air above the first card (the header sits in the title bar's band) and
/// under the last.
fn page_top() -> f64 {
    st().page_top as f64
}
fn page_bottom() -> f64 {
    st().page_bottom as f64
}
fn page_max_width() -> f64 {
    st().column as f64
}
fn section_spacing() -> f64 {
    st().section_gap as f64
}
fn row_inset() -> f64 {
    st().row_inset as f64
}
fn row_padding() -> f64 {
    st().row_padding as f64
}
fn row_height() -> f64 {
    st().row as f64
}
fn group_radius() -> f64 {
    st().group_radius as f64
}
/// The air a title's line leaves above its text: (line − text) / 2.
fn title_air() -> f64 {
    st().title_air as f64
}
/// A list's rows stand `metrics.list_gap` apart.
fn list_row_height() -> f64 {
    row_height() + pm_shell::scale().metrics.list_gap as f64
}
fn font(size: f32, weight: f32) -> Retained<NSFont> {
    pm_shell::settings_window::font(size, weight)
}
/// A trailing button (or a stack holding buttons) yields width before the
/// row's title: its compression resistance drops below the title's and it
/// truncates its words at the end.
fn give_way(view: &NSView) {
    if let Some(stack) = view.downcast_ref::<NSStackView>() {
        for child in stack.arrangedSubviews().iter() {
            give_way(&child);
        }
    } else if view.downcast_ref::<SettingsLine>().is_some() {
        for child in view.subviews().iter() {
            give_way(&child);
        }
    }
    // Buttons and pop-ups only: a switch or a field keeps its size.
    let Some(button) = view.downcast_ref::<NSButton>() else {
        return;
    };
    button.setContentCompressionResistancePriority_forOrientation(
        NSLayoutPriorityDefaultLow + 1.,
        NSLayoutConstraintOrientation::Horizontal,
    );
    if let Some(cell) = button.cell() {
        cell.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        cell.setTruncatesLastVisibleLine(true);
    }
}
/// A row whose title wraps keeps its controls whole instead: each holds its
/// own width, and the title takes what is left.
fn hold_width(view: &NSView) {
    if let Some(stack) = view.downcast_ref::<NSStackView>() {
        for child in stack.arrangedSubviews().iter() {
            hold_width(&child);
        }
    } else if view.downcast_ref::<SettingsLine>().is_some() {
        for child in view.subviews().iter() {
            hold_width(&child);
        }
    }
    view.setContentCompressionResistancePriority_forOrientation(
        NSLayoutPriorityRequired,
        NSLayoutConstraintOrientation::Horizontal,
    );
    view.setContentHuggingPriority_forOrientation(
        NSLayoutPriorityDefaultHigh,
        NSLayoutConstraintOrientation::Horizontal,
    );
}
/// The lines a row's title may wrap to (`wrapTitle` on its copy), for a
/// title that is words to read, such as a project note beside its Forget.
fn wrap_title(copy: &Node) -> Option<usize> {
    metadata(copy)["wrapTitle"]
        .as_u64()
        .filter(|lines| *lines > 0)
        .map(|lines| lines.min(6) as usize)
}
/// Fades the ends of a scroll view that has more past them.
pub(crate) fn soften(scroll: &NSScrollView) {
    pm_shell::soft_ends(scroll, pm_design::DOCK_SCROLL_FADE as f64);
}
/// A `Space` step in points.
fn space() -> pm_design::Space {
    pm_shell::scale().space
}
fn regular() -> f32 {
    pm_shell::scale().typography.regular_weight
}
const LIST_ROWS: usize = 40;

/// Whose page a form shows.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Page {
    Settings,
    /// The Export sheet's settings, between its title and its buttons.
    Export,
}
impl Page {
    fn panel(self) -> &'static str {
        match self {
            Self::Settings => "settings",
            Self::Export => "export",
        }
    }
    /// The node whose children the form shows: the sheet marks it.
    fn shows(self, node: &Node) -> bool {
        match self {
            Self::Settings => semantic(node) == Some("settings.detail"),
            Self::Export => crate::v4_compile::is_form(node),
        }
    }
    /// Room above the first card and under the last.
    fn ends(self) -> (f64, f64) {
        match self {
            Self::Settings => (page_top(), page_bottom()),
            // The sheet's own parts stand off it.
            Self::Export => (0., 0.),
        }
    }
    fn top(self) -> f64 {
        self.ends().0
    }
}

pub(crate) struct Form {
    of: Page,
    scroll: Retained<NSScrollView>,
    document: Pile,
    widgets: HashMap<Id, Widget>,
    /// The layout each container was made for.
    layouts: HashMap<Id, String>,
    publication: Option<Publication>,
    reveal: Option<String>,
    recorder: Option<Id>,
    memory_reload: Option<FormControl>,
    control_tx: async_channel::Sender<(u64, Id, Kind, Value)>,
    control_rx: Option<async_channel::Receiver<(u64, Id, Kind, Value)>>,
    scroll_rx: Option<async_channel::Receiver<()>>,
    relayout_tx: async_channel::Sender<()>,
    page: Retained<SettingsPage>,
    scroll_observers: Vec<Retained<ProtocolObject<dyn NSObjectProtocol>>>,
    lazy_groups: Vec<Id>,
    app_icon: agent_app_icons::AppIcon,
    /// The node shown: another one starts at its top.
    shown: Option<Id>,
}

impl Drop for Form {
    fn drop(&mut self) {
        let center = unsafe { NSNotificationCenter::defaultCenter() };
        for observer in &self.scroll_observers {
            unsafe { center.removeObserver(observer.as_ref()) };
        }
    }
}

impl Form {
    pub(crate) fn new(of: Page, scroll: &NSScrollView) -> Self {
        let mtm = scroll.mtm();
        let wrapper: Retained<SettingsPage> = unsafe {
            msg_send![super(SettingsPage::alloc(mtm).set_ivars(PageState::default())), init]
        };
        wrapper.setTranslatesAutoresizingMaskIntoConstraints(false);
        set_document(scroll, &wrapper);
        let document = Pile::new(mtm, false, section_spacing(), 0., 0.);
        document.stack.setEdgeInsets(NSEdgeInsets {
            top: of.top(),
            left: 0.,
            bottom: of.ends().1,
            right: 0.,
        });
        wrapper.addSubview(&document.stack);
        let available = -2. * page_inset();
        let fill = document
            .stack
            .widthAnchor()
            .constraintEqualToAnchor_constant(&wrapper.widthAnchor(), available);
        // Fit the column to the window's size without steering window resizing.
        fill.setPriority(NSLayoutPriorityDragThatCannotResizeWindow);
        constraints(&[
            fill,
            document
                .stack
                .topAnchor()
                .constraintEqualToAnchor(&wrapper.topAnchor()),
            document
                .stack
                .bottomAnchor()
                .constraintEqualToAnchor(&wrapper.bottomAnchor()),
            document
                .stack
                .centerXAnchor()
                .constraintEqualToAnchor(&wrapper.centerXAnchor()),
            document
                .stack
                .widthAnchor()
                .constraintLessThanOrEqualToAnchor_constant(&wrapper.widthAnchor(), available),
            document
                .stack
                .widthAnchor()
                .constraintLessThanOrEqualToConstant(page_max_width()),
        ]);
        let (control_tx, control_rx) = async_channel::unbounded();
        let (scroll_tx, scroll_rx) = async_channel::bounded(1);
        let relayout_tx = scroll_tx.clone();
        let fades = (of == Page::Export).then(|| scroll.retain());
        let clip = scroll.contentView();
        clip.setPostsBoundsChangedNotifications(true);
        clip.setPostsFrameChangedNotifications(true);
        let notify = block2::RcBlock::new(move |_: std::ptr::NonNull<NSNotification>| {
            // Here, in the scroll's own turn: the ends fade as it moves.
            if let Some(scroll) = &fades {
                soften(scroll);
            }
            let _ = scroll_tx.try_send(());
        });
        let center = unsafe { NSNotificationCenter::defaultCenter() };
        let scroll_observers = unsafe {
            vec![
                center.addObserverForName_object_queue_usingBlock(
                    Some(NSViewBoundsDidChangeNotification),
                    Some(&clip),
                    None,
                    &notify,
                ),
                center.addObserverForName_object_queue_usingBlock(
                    Some(NSViewFrameDidChangeNotification),
                    Some(&clip),
                    None,
                    &notify,
                ),
            ]
        };
        Self {
            of,
            scroll: scroll.retain(),
            document,
            widgets: HashMap::new(),
            layouts: HashMap::new(),
            publication: None,
            reveal: None,
            recorder: None,
            memory_reload: None,
            control_tx,
            control_rx: Some(control_rx),
            scroll_rx: Some(scroll_rx),
            relayout_tx,
            page: wrapper.clone(),
            scroll_observers,
            lazy_groups: Vec::new(),
            app_icon: agent_app_icons::installed_app_icon,
            shown: None,
        }
    }

    /// A replacement JS realm can reuse node IDs and its generation counter.
    pub(crate) fn reset(&mut self) {
        self.document.set(&[]);
        self.widgets.clear();
        self.publication = None;
        self.recorder = None;
        self.memory_reload = None;
        self.lazy_groups.clear();
    }

    pub(crate) fn show_memory_status(
        &mut self,
        message: &str,
        retry: bool,
        tokens: &pm_design::Tokens,
        cx: &mut Context<Controller>,
    ) {
        self.reset();
        let label = NSTextField::labelWithString(&NSString::from_str(message), self.scroll.mtm());
        label.setTranslatesAutoresizingMaskIntoConstraints(false);
        let label: &NSView = &label;
        let label = label.retain();
        if !retry {
            self.document.set(&[label]);
            return;
        }
        let (tx, rx) = async_channel::bounded(1);
        let reload = FormControl::new(
            &ControlSpec {
                kind: Kind::Push,
                label: "Reload",
                identifier: "reload-settings",
                value: &Value::Null,
                options: vec![],
                disabled: false,
                default: false,
                destructive: false,
                inline: false,
                quiet: false,
                pull: false,
                tint: None,
                symbol: None,
                glass: false,
                well: false,
            },
            tokens,
            tx,
        );
        reload
            .view()
            .setTranslatesAutoresizingMaskIntoConstraints(false);
        self.document.set(&[label, reload.view().retain()]);
        self.memory_reload = Some(reload);
        cx.spawn(async move |owner, cx| {
            if rx.recv().await.is_ok() {
                let _ = owner.update(cx, |owner, cx| owner.reload_builtin("settings", cx));
            }
        })
        .detach();
    }

    pub(crate) fn take_publication(&mut self) -> Option<Publication> {
        let publication = self.publication.take();
        self.reset();
        publication
    }

    /// How tall all of it is, at the scroll view's width.
    pub(crate) fn height(&self) -> f64 {
        self.scroll.layoutSubtreeIfNeeded();
        self.document.stack.fittingSize().height.ceil()
    }

    pub(crate) fn publish(
        &mut self,
        publication: Publication,
        tokens: &pm_design::Tokens,
        cx: &mut Context<Controller>,
    ) {
        if self
            .publication
            .as_ref()
            .is_some_and(|p| p.generation != publication.generation)
        {
            self.reset();
        }
        self.memory_reload = None;
        let of = self.of;
        if let Some(rx) = self.control_rx.take() {
            cx.spawn(async move |owner, cx| {
                while let Ok((generation, id, kind, value)) = rx.recv().await {
                    if owner
                        .update(cx, |owner, cx| {
                            owner.form_control(of, generation, id, kind, value, cx);
                        })
                        .is_err()
                    {
                        break;
                    }
                }
            })
            .detach();
        }
        if let Some(rx) = self.scroll_rx.take() {
            cx.spawn(async move |owner, cx| {
                while rx.recv().await.is_ok() {
                    if owner
                        .update(cx, |owner, cx| {
                            let tokens =
                                crate::settings_window::base_tokens(&owner.host.borrow().tokens);
                            if let Some(form) = owner.builtins.form_mut(of) {
                                form.sync_visible_rows(&tokens, Some(cx));
                            }
                        })
                        .is_err()
                    {
                        break;
                    }
                }
            })
            .detach();
        }
        let recorder = self.layout(&publication, tokens, Some(cx));
        self.publication = Some(publication);
        self.apply_reveal();
        // A new page can move a lazy card (a filter removes what was above
        // it) without the clip view scrolling: lay out now, and check the
        // mounted rows against the card's real frame.
        if !self.lazy_groups.is_empty() {
            self.document.stack.layoutSubtreeIfNeeded();
            self.sync_visible_rows(tokens, Some(cx));
        }
        if self.recorder != recorder
            && let Some(widget) = recorder.and_then(|id| self.widgets.get(&id))
            && let Some(window) = self.scroll.window().filter(|window| window.isKeyWindow())
        {
            window.makeFirstResponder(Some(widget.view()));
        }
        self.recorder = recorder;
    }

    fn layout(
        &mut self,
        publication: &Publication,
        tokens: &pm_design::Tokens,
        cx: Option<&mut Context<Controller>>,
    ) -> Option<Id> {
        let surface = &publication.surface;
        let detail = surface
            .nodes()
            .values()
            .find(|node| self.of.shows(node));
        if let Some(id) = detail.map(|node| node.id)
            && self.shown.replace(id).is_some_and(|before| before != id)
            && self.of == Page::Export
        {
            self.scroll.contentView().scrollToPoint(NSPoint::new(0., 0.));
        }
        let prev_revision = self
            .publication
            .as_ref()
            .filter(|p| p.generation == publication.generation)
            .map(|p| p.surface.revision());
        let clip_bounds = self.scroll.contentView().bounds();
        let viewport_h = if clip_bounds.size.height > 100. {
            clip_bounds.size.height
        } else {
            870.
        };
        let vis_top = (clip_bounds.origin.y - 500.).max(0.);
        let vis_bottom = clip_bounds.origin.y + viewport_h + 500.;
        let mut render = Render {
            of: self.of,
            surface,
            widgets: &mut self.widgets,
            layouts: &mut self.layouts,
            seen: HashSet::new(),
            scroll: &self.scroll,
            generation: publication.generation,
            prev_revision,
            prev_recorder: self.recorder,
            recorder: None,
            control_tx: self.control_tx.clone(),
            tokens,
            cx,
            app_icon: self.app_icon,
            lazy_groups: Vec::new(),
            estimated_y: self.of.top(),
            vis_top,
            vis_bottom,
        };
        let views = detail
            .map(|node| render.children(&node.children))
            .unwrap_or_default();
        self.document.set(&views);
        let Render {
            seen,
            recorder,
            lazy_groups,
            ..
        } = render;
        self.lazy_groups = lazy_groups;
        self.widgets.retain(|id, _| seen.contains(id));
        self.layouts.retain(|id, _| seen.contains(id));
        self.page
            .ivars()
            .relayout
            .replace((!self.lazy_groups.is_empty()).then(|| self.relayout_tx.clone()));
        recorder
    }

    fn sync_visible_rows(
        &mut self,
        tokens: &pm_design::Tokens,
        mut cx: Option<&mut Context<Controller>>,
    ) {
        if self.lazy_groups.is_empty() {
            return;
        }
        let Some(publication) = self.publication.as_ref() else {
            return;
        };
        let surface = &publication.surface;
        let clip = self.scroll.contentView();
        let vis = clip.bounds();
        if vis.size.height <= 0. {
            return;
        }
        let mount_top = (vis.origin.y - 500.).max(0.);
        let mount_bot = vis.origin.y + vis.size.height + 500.;
        let keep_top = (vis.origin.y - 1100.).max(0.);
        let keep_bot = vis.origin.y + vis.size.height + 1100.;
        let rh = row_height();
        let step = rh + 1.;
        let groups = self.lazy_groups.clone();
        let mut dropped_roots = Vec::new();
        for group_id in groups {
            let Some(group_node) = surface.node(group_id) else {
                continue;
            };
            let Some(Widget::Group(mut group)) = self.widgets.remove(&group_id) else {
                continue;
            };
            let rect = group
                .box_view
                .convertRect_toView(group.box_view.bounds(), Some(&clip));
            let card_top = rect.origin.y;
            let total = group_node.children.len();
            let mut desired: Vec<(usize, Id)> = Vec::new();
            for (i, &row_id) in group_node.children.iter().enumerate() {
                let y0 = card_top + i as f64 * step;
                let y1 = y0 + rh;
                let in_mount = y1 >= mount_top && y0 <= mount_bot;
                let already = group.mounted_ids.contains(&row_id);
                let in_keep = already && y1 >= keep_top && y0 <= keep_bot;
                let has_rec = self
                    .recorder
                    .is_some_and(|rec| subtree_contains(surface, row_id, rec));
                if in_mount || in_keep || has_rec {
                    desired.push((i, row_id));
                }
            }
            let same = desired.len() == group.mounted_ids.len()
                && desired
                    .iter()
                    .all(|(_, id)| group.mounted_ids.contains(id));
            if !same {
                let desired_set: HashSet<Id> = desired.iter().map(|(_, id)| *id).collect();
                for &old_id in &group.mounted_ids {
                    if !desired_set.contains(&old_id) {
                        dropped_roots.push(old_id);
                    }
                }
                let mut render = Render {
                    of: self.of,
                    surface,
                    widgets: &mut self.widgets,
                    layouts: &mut self.layouts,
                    seen: HashSet::new(),
                    scroll: &self.scroll,
                    generation: publication.generation,
                    prev_revision: Some(surface.revision()),
                    prev_recorder: self.recorder,
                    recorder: None,
                    control_tx: self.control_tx.clone(),
                    tokens,
                    cx: cx.as_deref_mut(),
                    app_icon: self.app_icon,
                    lazy_groups: Vec::new(),
                    estimated_y: card_top,
                    vis_top: mount_top,
                    vis_bottom: mount_bot,
                };
                let mut mounted = Vec::with_capacity(desired.len());
                for (index, row_id) in &desired {
                    if let Some(view) = render.node(*row_id) {
                        mounted.push((*index, *row_id, view));
                    }
                }
                group.set_lazy(total, mounted);
            }
            self.widgets.insert(group_id, Widget::Group(group));
        }
        for root_id in dropped_roots {
            let mut stack = vec![root_id];
            while let Some(id) = stack.pop() {
                self.widgets.remove(&id);
                if let Some(node) = surface.node(id) {
                    stack.extend(&node.children);
                }
            }
        }
    }

    pub(crate) fn reveal(&mut self, section: &str) {
        self.reveal = Some(format!("settings.section.{section}"));
        self.apply_reveal();
    }

    fn apply_reveal(&mut self) {
        let Some(target) = &self.reveal else { return };
        let Some(view) = self
            .publication
            .as_ref()
            .and_then(|p| {
                p.surface
                    .nodes()
                    .values()
                    .find(|node| semantic(node) == Some(target))
            })
            .and_then(|node| self.widgets.get(&node.id))
            .map(Widget::view)
        else {
            return;
        };
        // The document's own height, not only its rows: the clip clamps a
        // scroll to it, and a page just shown still has the last one's.
        self.scroll.layoutSubtreeIfNeeded();
        let clip = self.scroll.contentView();
        let rect = view.convertRect_toView(view.bounds(), Some(&clip));
        clip.scrollToPoint(NSPoint::new(0., (rect.origin.y - self.of.top()).max(0.)));
        self.scroll.reflectScrolledClipView(&clip);
        self.reveal = None;
    }
}

/// Captures the Settings form from synthetic wire publications, offscreen.
#[cfg(debug_assertions)]
pub(crate) fn capture(inputs: &std::path::Path, output: &std::path::Path) -> anyhow::Result<()> {
    use anyhow::Context as _;
    use objc2_foundation::{NSDictionary, NSRect};
    use pm_design::{Accessibility, Scheme, Tokens};

    let mtm = objc2::MainThreadMarker::new().context("Settings capture needs the main thread")?;
    std::fs::create_dir_all(output)?;
    let mut hidden_titles = 0;
    for entry in std::fs::read_dir(inputs)? {
        let file = entry?.path();
        if file.extension().is_none_or(|ext| ext != "json") {
            continue;
        }
        let name = file
            .file_stem()
            .context("Settings fixture name")?
            .to_string_lossy();
        let commits: Vec<pm_surface::Commit> = serde_json::from_slice(&std::fs::read(&file)?)?;
        let mut surface = Surface::default();
        for commit in commits {
            surface
                .apply(commit)
                .map_err(|error| anyhow::anyhow!("{error:?}"))?;
        }
        let publication = Publication {
            panel: "settings".into(),
            generation: 1,
            surface: std::sync::Arc::new(surface),
        };
        for (theme, scheme, appearance_name) in [
            ("light", Scheme::Light, unsafe { NSAppearanceNameAqua }),
            ("dark", Scheme::Dark, unsafe { NSAppearanceNameDarkAqua }),
        ] {
            objc2::rc::autoreleasepool(|_| -> anyhow::Result<()> {
                let appearance = NSAppearance::appearanceNamed(appearance_name)
                    .context("Settings capture appearance")?;
                let bounds = NSRect::new(
                    NSPoint::new(0., 0.),
                    NSSize::new(page_max_width() + 2. * page_inset(), 870.),
                );
                let scroll = NSScrollView::initWithFrame(NSScrollView::alloc(mtm), bounds);
                scroll.setAppearance(Some(&appearance));
                scroll.setDrawsBackground(true);
                scroll.setBackgroundColor(&pm_shell::settings_window::form_background(false));
                let mut form = Form::new(Page::Settings, &scroll);
                if name.ends_with("-apps-installed") {
                    form.app_icon = agent_app_icons::capture_app_icon;
                } else if name.ends_with("-apps-not-installed") {
                    form.app_icon = |_| None;
                }
                let form = std::cell::RefCell::new(form);
                let tokens = Tokens::new(scheme, Accessibility::default());
                appearance.performAsCurrentDrawingAppearance(&block2::StackBlock::new(|| {
                    form.borrow_mut().layout(&publication, &tokens, None);
                    scroll.layoutSubtreeIfNeeded();
                }));
                if let Some(filter) = publication.surface.nodes().values().find(|node| {
                    label(node) == "Extension status"
                        && Component::of(node) == Some(Component::SegmentedControl)
                }) {
                    let form = form.borrow();
                    let control = form
                        .widgets
                        .get(&filter.id)
                        .and_then(|widget| widget.view().downcast_ref::<NSSegmentedControl>())
                        .context("Settings status filter needs the system segmented control")?;
                    let (_, selected, _) = control_value(
                        &publication.surface,
                        filter,
                        Some(Component::SegmentedControl),
                    );
                    anyhow::ensure!(
                        selected.as_i64() == Some(control.selectedSegment() as i64),
                        "Settings status filter lost its selected segment",
                    );
                }
                capture_row_titles(
                    &form.borrow(),
                    &publication.surface,
                    &name,
                    theme,
                    "initial",
                );
                appearance.performAsCurrentDrawingAppearance(&block2::StackBlock::new(|| {
                    scroll.setNeedsLayout(true);
                    scroll.layoutSubtreeIfNeeded();
                    scroll.displayIfNeeded();
                }));
                hidden_titles += capture_row_titles(
                    &form.borrow(),
                    &publication.surface,
                    &name,
                    theme,
                    "settled",
                );
                form.borrow_mut().publication = Some(publication.clone());
                let lazy = std::cell::RefCell::new(Ok(()));
                appearance.performAsCurrentDrawingAppearance(&block2::StackBlock::new(|| {
                    *lazy.borrow_mut() = lazy_rows_follow_their_card(&mut form.borrow_mut(), &tokens);
                }));
                lazy.into_inner()
                    .with_context(|| format!("Settings fixture {name} ({theme})"))?;
                let bitmap = scroll
                    .bitmapImageRepForCachingDisplayInRect(bounds)
                    .context("offscreen Settings bitmap")?;
                appearance.performAsCurrentDrawingAppearance(&block2::StackBlock::new(|| {
                    scroll.cacheDisplayInRect_toBitmapImageRep(bounds, &bitmap);
                }));
                let png = unsafe {
                    bitmap.representationUsingType_properties(
                        NSBitmapImageFileType::PNG,
                        &NSDictionary::new(),
                    )
                }
                .context("encode Settings bitmap")?;
                std::fs::write(
                    output.join(format!("settings-{name}-{theme}.png")),
                    unsafe { png.as_bytes_unchecked() },
                )?;
                Ok(())
            })?;
        }
    }
    recorder_keeps_focus_when_a_footer_appears(mtm)?;
    eprintln!("SETTINGS_RECORDER_FOCUS ok");
    anyhow::ensure!(
        hidden_titles == 0,
        "Settings review found {hidden_titles} unusable row titles"
    );
    Ok(())
}

/// Every lazy Shortcuts card has a mounted row, at its row's place, for each
/// row inside the visible clip: after scrolling into the card, and after the
/// card moves down the page with the clip view standing still (as a filter
/// that changes what is above it does).
#[cfg(debug_assertions)]
fn lazy_rows_follow_their_card(form: &mut Form, tokens: &pm_design::Tokens) -> anyhow::Result<()> {
    use anyhow::Context as _;
    if form.lazy_groups.is_empty() {
        return Ok(());
    }
    let check = |form: &Form, pass: &str| -> anyhow::Result<usize> {
        let surface = &form.publication.as_ref().expect("a laid out form").surface;
        let clip = form.scroll.contentView();
        let visible = clip.bounds();
        let step = row_height() + 1.;
        let mut checked = 0;
        for group_id in &form.lazy_groups {
            let (Some(node), Some(Widget::Group(group))) =
                (surface.node(*group_id), form.widgets.get(group_id))
            else {
                anyhow::bail!("{pass}: a lazy card left the form");
            };
            let card = group
                .box_view
                .convertRect_toView(group.box_view.bounds(), Some(&clip));
            let ordered = group.box_view.ivars().ordered.borrow();
            for (index, row_id) in node.children.iter().enumerate() {
                let top = card.origin.y + index as f64 * step;
                if top + row_height() < visible.origin.y
                    || top > visible.origin.y + visible.size.height
                {
                    continue;
                }
                anyhow::ensure!(
                    group.mounted_ids.contains(row_id),
                    "{pass}: visible Shortcuts row {index} is blank (not mounted)"
                );
                let row = ordered
                    .iter()
                    .find(|(i, _)| *i == index)
                    .map(|(_, row)| row.frame())
                    .with_context(|| format!("{pass}: row {index} has no view"))?;
                anyhow::ensure!(
                    (row.origin.y - index as f64 * step).abs() < 0.5 && row.size.width > 0.,
                    "{pass}: row {index} is at {:?}, not its place in the card",
                    row
                );
                checked += 1;
            }
        }
        Ok(checked)
    };
    // Scroll the last lazy card's bottom into view.
    let clip = form.scroll.contentView();
    let first = *form.lazy_groups.last().expect("a lazy card");
    let card_mid = match form.widgets.get(&first) {
        Some(Widget::Group(group)) => {
            let rect = group
                .box_view
                .convertRect_toView(group.box_view.bounds(), Some(&clip));
            rect.origin.y + rect.size.height - clip.bounds().size.height / 2.
        }
        _ => anyhow::bail!("the lazy card has no view"),
    };
    clip.scrollToPoint(NSPoint::new(0., (card_mid - clip.bounds().size.height / 2.).max(0.)));
    form.scroll.reflectScrolledClipView(&clip);
    form.sync_visible_rows(tokens, None);
    form.scroll.layoutSubtreeIfNeeded();
    anyhow::ensure!(check(form, "scrolled")? > 0, "scrolled: no visible lazy rows to check");

    // Move every card down a screen without scrolling the clip view. Only
    // what the views themselves report (a lazy card's layout pass, the clip
    // view's notifications) may bring the rows back.
    let deliver = |form: &mut Form| {
        let pending = form.scroll_rx.clone();
        for _ in 0..8 {
            if pending.as_ref().is_none_or(|rx| rx.try_recv().is_err()) {
                break;
            }
            form.sync_visible_rows(tokens, None);
            form.scroll.layoutSubtreeIfNeeded();
        }
    };
    deliver(form);
    // Far enough that rows kept from before (1100pt either side of the
    // viewport) can't stand in for the ones now visible.
    let shift = 3. * clip.bounds().size.height;
    let mut insets = form.document.stack.edgeInsets();
    insets.top += shift;
    form.document.stack.setEdgeInsets(insets);
    form.scroll.layoutSubtreeIfNeeded();
    deliver(form);
    let moved = check(form, "moved");
    insets.top -= shift;
    form.document.stack.setEdgeInsets(insets);
    form.scroll.layoutSubtreeIfNeeded();
    form.sync_visible_rows(tokens, None);
    let moved = moved?;
    anyhow::ensure!(moved > 0, "moved: no visible lazy rows to check");
    eprintln!(
        "SETTINGS_LAZY_ROWS {{\"cards\":{},\"moved_rows_checked\":{moved}}}",
        form.lazy_groups.len()
    );
    Ok(())
}

/// A shortcut row's recorder keeps the keyboard when the row gains a
/// conflict footer and when the footer goes: the controls are never moved
/// to another superview.
#[cfg(debug_assertions)]
fn recorder_keeps_focus_when_a_footer_appears(
    mtm: objc2::MainThreadMarker,
) -> anyhow::Result<()> {
    let window = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            NSRect::new(NSPoint::new(0., 0.), NSSize::new(480., 160.)),
            NSWindowStyleMask::Titled,
            NSBackingStoreType::Buffered,
            false,
        )
    };
    unsafe { window.setReleasedWhenClosed(false) };
    let content = window.contentView().expect("a window has a content view");
    let mut row = DirectRow::new(mtm, row_padding(), 12., row_height() - 2. * row_padding());
    content.addSubview(&row.container);
    constraints(&[
        row.container
            .leadingAnchor()
            .constraintEqualToAnchor(&content.leadingAnchor()),
        row.container
            .trailingAnchor()
            .constraintEqualToAnchor(&content.trailingAnchor()),
        row.container
            .topAnchor()
            .constraintEqualToAnchor(&content.topAnchor()),
    ]);
    let title: Retained<NSView> = Retained::into_super(Retained::into_super(
        NSTextField::labelWithString(&NSString::from_str("Split Clip"), mtm),
    ));
    let recorder: Retained<NSView> = Retained::into_super(Retained::into_super(
        unsafe {
            NSButton::buttonWithTitle_target_action(
                &NSString::from_str("Type a shortcut"),
                None,
                None,
                mtm,
            )
        },
    ));
    let conflict: Retained<NSView> = Retained::into_super(Retained::into_super(
        NSTextField::labelWithString(&NSString::from_str("⌘K is used by Cut"), mtm),
    ));
    let container = row.container.clone();
    let focused = |pass: &str| -> anyhow::Result<()> {
        let responder = window.firstResponder();
        anyhow::ensure!(
            responder.is_some_and(|r| std::ptr::eq(
                &*r as *const NSResponder,
                &*recorder as *const NSView as *const NSResponder
            )),
            "{pass}: the recorder lost the keyboard"
        );
        anyhow::ensure!(
            unsafe { recorder.superview() }
                .is_some_and(|s| std::ptr::eq(&*s, &*container as &NSView)),
            "{pass}: the recorder moved out of its row"
        );
        Ok(())
    };
    row.set(Some(title.clone()), vec![recorder.clone()], Vec::new());
    content.layoutSubtreeIfNeeded();
    anyhow::ensure!(
        window.makeFirstResponder(Some(&recorder)),
        "the recorder refused the keyboard"
    );
    focused("recording")?;
    row.set(Some(title.clone()), vec![recorder.clone()], vec![conflict.clone()]);
    content.layoutSubtreeIfNeeded();
    focused("conflict shown")?;
    anyhow::ensure!(
        conflict.frame().origin.y >= recorder.frame().origin.y + recorder.frame().size.height - 0.5,
        "the conflict footer isn't under the recorder's line"
    );
    row.set(Some(title.clone()), vec![recorder.clone()], Vec::new());
    content.layoutSubtreeIfNeeded();
    focused("conflict cleared")?;
    window.close();
    Ok(())
}

/// Regresses the leading labels on the same AppKit view tree the capture paints.
#[cfg(debug_assertions)]
fn capture_row_titles(
    form: &Form,
    surface: &Surface,
    fixture: &str,
    theme: &str,
    pass: &str,
) -> usize {
    let mut unusable = 0;
    for expected in ["Powermove Store"] {
        let field = form.widgets.iter().find_map(|(id, widget)| match widget {
            Widget::Label(field)
                if surface
                    .node(*id)
                    .is_some_and(|node| text(surface, node) == expected) =>
            {
                Some(field)
            }
            _ => None,
        });
        let mut record = json!({
            "fixture":fixture, "theme":theme, "pass":pass, "title":expected,
            "present":field.is_some()
        });
        let visible = field.is_some_and(|field| {
            let value = field.stringValue().to_string();
            let frame = field.frame();
            let reference = NSTextField::labelWithString(&field.stringValue(), field.mtm());
            reference.setFont(field.font().as_deref());
            let required_width = reference.intrinsicContentSize().width;
            let hidden = field.isHiddenOrHasHiddenAncestor();
            let mut alpha = field.alphaValue();
            // The retained view hierarchy stays on AppKit's main thread.
            let mut ancestor = unsafe { field.superview() };
            while let Some(view) = ancestor {
                alpha *= view.alphaValue();
                ancestor = unsafe { view.superview() };
            }
            record["stringValue"] = json!(value);
            record["frame"] = json!([
                frame.origin.x,
                frame.origin.y,
                frame.size.width,
                frame.size.height
            ]);
            record["hidden"] = json!(hidden);
            record["alpha"] = json!(alpha);
            record["requiredWidth"] = json!(required_width);
            value == expected
                && !hidden
                && alpha > 0.
                && frame.size.width + 1. >= required_width
                && frame.size.height > 1.
        });
        record["usable"] = json!(visible);
        eprintln!("SETTINGS_ROW_TITLE {record}");
        unusable += usize::from(!visible);
    }
    unusable
}

pub(super) fn semantic(node: &Node) -> Option<&str> {
    node.props.get("id").and_then(Value::as_str)
}

fn label(node: &Node) -> &str {
    node.props
        .get("label")
        .and_then(Value::as_str)
        .unwrap_or("")
}

fn metadata(node: &Node) -> &Value {
    node.props.get("metadata").unwrap_or(&Value::Null)
}

fn layout(node: &Node) -> &str {
    metadata(node)["settingsLayout"].as_str().unwrap_or("")
}

fn disabled(node: &Node) -> bool {
    node.props
        .get("disabled")
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

fn constraints(items: &[Retained<NSLayoutConstraint>]) {
    if !items.is_empty() {
        NSLayoutConstraint::activateConstraints(&NSArray::from_retained_slice(items));
    }
}

fn deactivate_constraints(items: &[Retained<NSLayoutConstraint>]) {
    if !items.is_empty() {
        NSLayoutConstraint::deactivateConstraints(&NSArray::from_retained_slice(items));
    }
}

fn set_document(scroll: &NSScrollView, document: &NSView) {
    scroll.setAutomaticallyAdjustsContentInsets(false);
    scroll.setDocumentView(Some(document));
    let clip = scroll.contentView();
    constraints(&[
        document
            .leadingAnchor()
            .constraintEqualToAnchor(&clip.leadingAnchor()),
        document
            .topAnchor()
            .constraintEqualToAnchor(&clip.topAnchor()),
        document
            .widthAnchor()
            .constraintEqualToAnchor(&clip.widthAnchor()),
    ]);
}

#[derive(Default)]
struct PageState {
    relayout: std::cell::RefCell<Option<async_channel::Sender<()>>>,
}

define_class!(
    /// The form's scroll document. After each of its layout passes it asks
    /// the form to check its lazy Shortcuts rows against the cards' real
    /// frames: content above a card can move it without the clip view
    /// scrolling.
    #[unsafe(super(NSView, NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "PMSettingsPage"]
    #[ivars = PageState]
    struct SettingsPage;

    impl SettingsPage {
        #[unsafe(method(isFlipped))]
        fn flipped(&self) -> bool { true }

        #[unsafe(method(layout))]
        fn layout_subviews(&self) {
            unsafe {
                let _: () = msg_send![super(self), layout];
            }
            if let Some(tx) = self.ivars().relayout.borrow().as_ref() {
                let _ = tx.try_send(());
            }
        }
    }
);

define_class!(
    #[unsafe(super(NSStackView, NSView, NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "PMSettingsStack"]
    struct SettingsStack;

    impl SettingsStack {
        #[unsafe(method(isFlipped))]
        fn flipped(&self) -> bool { true }
    }
);

struct LineState {
    spacing: std::cell::Cell<f64>,
    children: std::cell::RefCell<Vec<(Retained<NSView>, f64)>>,
    /// The child that takes what the line has left, or gives it up where the
    /// line is short (a filter field, a file's name beside its button).
    fill: std::cell::Cell<Option<usize>>,
}

/// The least width of a filter field with no placeholder (`placeholder_least`):
/// a line narrower than its fields' least cuts its last child, as any line does.
const FILTER_LEAST: f64 = 110.;

/// Where a line puts its children, from the leading edge at their own widths.
/// A `fill` child takes the width left over, so the last child ends on the
/// trailing edge (a filter field runs the card's width, a pop-up beside it
/// flush with the card). A line too narrow for them all cuts that child where
/// it has no least width (`cuts_fill`: a file's name), else its last.
fn line_frames(sizes: &[NSSize], fill: Option<usize>, cuts_fill: bool, bounds: NSSize, spacing: f64) -> Vec<NSRect> {
    let gaps = spacing * sizes.len().saturating_sub(1) as f64;
    let total: f64 = sizes.iter().map(|s| s.width).sum::<f64>() + gaps;
    let mut widths: Vec<f64> = sizes.iter().map(|s| s.width).collect();
    let slack = bounds.width - total;
    if slack > 0.
        && let Some(w) = fill.and_then(|i| widths.get_mut(i))
    {
        *w += slack;
    } else if slack < 0.
        && let Some(w) = widths.get_mut(fill.filter(|_| cuts_fill).unwrap_or(sizes.len().saturating_sub(1)))
    {
        *w = (*w + slack).max(0.);
    }
    let mut x = 0.;
    sizes
        .iter()
        .zip(widths)
        .map(|(size, w)| {
            let h = size.height.min(bounds.height);
            let y = ((bounds.height - h) / 2.).round();
            let frame = NSRect::new(NSPoint::new(x, y), NSSize::new(w, h));
            x += w + spacing;
            frame
        })
        .collect()
}

/// A search field's least width: its placeholder, the search and clear
/// buttons either side of it, and their insets.
fn placeholder_least(placeholder: &str, font: &NSFont) -> f64 {
    let attrs = objc2_foundation::NSDictionary::<NSString, objc2::runtime::AnyObject>::from_slices(
        &[unsafe { NSFontAttributeName }],
        &[font.as_ref()],
    );
    let text = unsafe { NSString::from_str(placeholder).sizeWithAttributes(Some(&attrs)) };
    (text.width + 56.).ceil().max(FILTER_LEAST)
}

fn measure_leaf(view: &NSView, min_width: f64) -> NSSize {
    let size = if let Some(line) = view.downcast_ref::<SettingsLine>() {
        line.intrinsicContentSize()
    } else {
        let s = view.intrinsicContentSize();
        if s.width >= 0. && s.height >= 0. {
            s
        } else {
            view.fittingSize()
        }
    };
    NSSize::new(size.width.max(min_width).ceil(), size.height.max(0.).ceil())
}

fn invalidate_manual_ancestors(view: &NSView) {
    let mut cur = unsafe { view.superview() };
    while let Some(parent) = cur {
        if parent.downcast_ref::<SettingsLine>().is_some()
            || parent.downcast_ref::<SettingsFastRow>().is_some()
        {
            parent.invalidateIntrinsicContentSize();
            parent.setNeedsLayout(true);
            cur = unsafe { parent.superview() };
        } else {
            break;
        }
    }
}

define_class!(
    /// Lightweight flipped horizontal container laying out its children directly
    /// in `layout()` with zero per-child AutoLayout constraints.
    #[unsafe(super(NSView, NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "PMSettingsLine"]
    #[ivars = LineState]
    struct SettingsLine;

    impl SettingsLine {
        #[unsafe(method(isFlipped))]
        fn flipped(&self) -> bool { true }

        #[unsafe(method(intrinsicContentSize))]
        fn intrinsic_content_size(&self) -> NSSize {
            let children = self.ivars().children.borrow();
            if children.is_empty() {
                return NSSize::ZERO;
            }
            let spacing = self.ivars().spacing.get();
            let mut width = 0.;
            let mut height: f64 = 0.;
            for (i, (child, min_w)) in children.iter().enumerate() {
                let s = measure_leaf(child, *min_w);
                if i > 0 {
                    width += spacing;
                }
                width += s.width;
                height = height.max(s.height);
            }
            NSSize::new(width, height)
        }

        #[unsafe(method(layout))]
        fn layout_subviews(&self) {
            unsafe {
                let _: () = msg_send![super(self), layout];
            }
            let children = self.ivars().children.borrow();
            if children.is_empty() {
                return;
            }
            let sizes: Vec<NSSize> = children
                .iter()
                .map(|(c, min_w)| measure_leaf(c, *min_w))
                .collect();
            let fill = self.ivars().fill.get();
            let frames = line_frames(
                &sizes,
                fill,
                fill.and_then(|i| children.get(i)).is_some_and(|(_, least)| *least == 0.),
                self.bounds().size,
                self.ivars().spacing.get(),
            );
            for ((child, _), frame) in children.iter().zip(frames) {
                child.setFrame(child.frameForAlignmentRect(frame));
            }
        }
    }
);

struct HorizontalLine {
    view: Retained<SettingsLine>,
    children: Vec<(*const NSView, f64)>,
}

impl HorizontalLine {
    fn new(mtm: objc2::MainThreadMarker, spacing: f64) -> Self {
        let view: Retained<SettingsLine> = unsafe {
            msg_send![
                super(SettingsLine::alloc(mtm).set_ivars(LineState {
                    spacing: std::cell::Cell::new(spacing),
                    children: std::cell::RefCell::new(Vec::new()),
                    fill: std::cell::Cell::new(None),
                })),
                init
            ]
        };
        view.setTranslatesAutoresizingMaskIntoConstraints(false);
        Self {
            view,
            children: Vec::new(),
        }
    }

    fn set(&mut self, views: Vec<(Retained<NSView>, f64)>, fill: Option<usize>) {
        if self.view.ivars().fill.replace(fill) != fill {
            self.view.setNeedsLayout(true);
        }
        if self.children.len() == views.len()
            && self
                .children
                .iter()
                .zip(&views)
                .all(|(&(a, mw_a), (b, mw_b))| std::ptr::eq(a, &**b) && (mw_a - *mw_b).abs() < 0.01)
        {
            return;
        }
        let wanted: HashSet<*const NSView> =
            views.iter().map(|(v, _)| &**v as *const NSView).collect();
        for existing in self.view.subviews().iter() {
            if !wanted.contains(&(&*existing as *const NSView)) {
                existing.removeFromSuperview();
            }
        }
        let existing: HashSet<*const NSView> = self
            .view
            .subviews()
            .iter()
            .map(|v| &*v as *const NSView)
            .collect();
        for (child, _) in &views {
            child.setTranslatesAutoresizingMaskIntoConstraints(true);
            let ptr = &**child as *const NSView;
            if !existing.contains(&ptr) {
                self.view.addSubview(child);
            }
        }
        self.children = views.iter().map(|(v, mw)| (&**v as *const NSView, *mw)).collect();
        *self.view.ivars().children.borrow_mut() = views;
        self.view.invalidateIntrinsicContentSize();
        self.view.setNeedsLayout(true);
    }
}

struct Pile {
    stack: Retained<NSStackView>,
    horizontal: bool,
}

impl Pile {
    fn new(
        mtm: objc2::MainThreadMarker,
        horizontal: bool,
        spacing: f64,
        inset_x: f64,
        inset_y: f64,
    ) -> Self {
        let flipped: Retained<SettingsStack> =
            unsafe { msg_send![SettingsStack::alloc(mtm), init] };
        let stack: Retained<NSStackView> = Retained::into_super(flipped);
        stack.setTranslatesAutoresizingMaskIntoConstraints(false);
        stack.setOrientation(if horizontal {
            NSUserInterfaceLayoutOrientation::Horizontal
        } else {
            NSUserInterfaceLayoutOrientation::Vertical
        });
        stack.setAlignment(if horizontal {
            NSLayoutAttribute::CenterY
        } else {
            NSLayoutAttribute::Leading
        });
        stack.setDistribution(NSStackViewDistribution::Fill);
        stack.setEdgeInsets(NSEdgeInsets {
            top: inset_y,
            left: inset_x,
            bottom: inset_y,
            right: inset_x,
        });
        stack.setSpacing(spacing);
        Self { stack, horizontal }
    }

    fn set(&self, views: &[Retained<NSView>]) {
        let old = self.stack.arrangedSubviews();
        if old.len() == views.len()
            && old.iter().zip(views).all(|(a, b)| std::ptr::eq(&*a, &**b))
        {
            return;
        }
        let wanted: HashSet<*const NSView> = views.iter().map(|v| &**v as *const NSView).collect();
        let mut current: Vec<*const NSView> = Vec::with_capacity(old.len());
        let mut present: HashSet<*const NSView> = HashSet::with_capacity(old.len());
        for previous in old.iter() {
            let ptr = &*previous as *const NSView;
            if !wanted.contains(&ptr) {
                self.stack.removeArrangedSubview(&previous);
                previous.removeFromSuperview();
            } else {
                current.push(ptr);
                present.insert(ptr);
            }
        }
        let inset = if self.horizontal {
            0.
        } else {
            let e = self.stack.edgeInsets();
            -(e.left + e.right)
        };
        let mut new_widths = Vec::new();
        for (index, view) in views.iter().enumerate() {
            let ptr = &**view as *const NSView;
            if current.get(index) == Some(&ptr) {
                continue;
            }
            let already = present.contains(&ptr);
            if already {
                self.stack.removeArrangedSubview(view);
                if let Some(pos) = current.iter().position(|&p| p == ptr) {
                    current.remove(pos);
                }
            }
            self.stack
                .insertArrangedSubview_atIndex(view, index as isize);
            current.insert(index, ptr);
            present.insert(ptr);
            if !self.horizontal && !already {
                new_widths.push(
                    view.widthAnchor()
                        .constraintEqualToAnchor_constant(&self.stack.widthAnchor(), inset),
                );
            }
        }
        constraints(&new_widths);
    }
}

pub(super) struct CardStyle {
    radius: std::cell::Cell<f64>,
    filled: std::cell::Cell<bool>,
    bordered: std::cell::Cell<bool>,
    separators: std::cell::Cell<bool>,
    fast_rows: std::cell::Cell<bool>,
    row_height: std::cell::Cell<f64>,
    row_count: std::cell::Cell<usize>,
    /// Mounted rows paired with their logical row index (`0..row_count`).
    ordered: std::cell::RefCell<Vec<(usize, Retained<NSView>)>>,
}

define_class!(
    /// Settings card container: draws its own rounded surface, 1-device-pixel
    /// inset hairline border (avoiding AppKit `NSBox`'s 9-slice 0.5pt top/left
    /// edge dropout), and optional 1pt row dividers directly without creating
    /// separator subviews or constraints.
    #[unsafe(super(NSView, NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "PMSettingsCard"]
    #[ivars = CardStyle]
    pub(super) struct SettingsCard;

    impl SettingsCard {
        #[unsafe(method(isFlipped))]
        fn flipped(&self) -> bool { true }

        #[unsafe(method(layout))]
        fn layout_subviews(&self) {
            unsafe {
                let _: () = msg_send![super(self), layout];
            }
            if !self.ivars().fast_rows.get() {
                return;
            }
            let width = self.bounds().size.width;
            let rh = self.ivars().row_height.get();
            let step = rh + 1.;
            let ordered = self.ivars().ordered.borrow();
            for (index, row) in ordered.iter() {
                if row.isHidden() {
                    continue;
                }
                let y = *index as f64 * step;
                row.setFrame(NSRect::new(NSPoint::new(0., y), NSSize::new(width, rh)));
            }
        }

        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, dirty: NSRect) {
            let style = self.ivars();
            let bounds = self.bounds();
            if bounds.size.width <= 0. || bounds.size.height <= 0. {
                return;
            }
            if style.filled.get() {
                let radius = style.radius.get();
                let fill = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(
                    bounds, radius, radius,
                );
                pm_shell::settings_window::form_background(true).setFill();
                fill.fill();

                if style.bordered.get() {
                    let scale = self
                        .window()
                        .map(|w| w.backingScaleFactor())
                        .filter(|s| *s >= 1.)
                        .unwrap_or(2.);
                    let stroke = (1. / scale).max(0.5);
                    let half = stroke / 2.;
                    let rect = NSRect::new(
                        NSPoint::new(bounds.origin.x + half, bounds.origin.y + half),
                        NSSize::new(
                            (bounds.size.width - stroke).max(0.),
                            (bounds.size.height - stroke).max(0.),
                        ),
                    );
                    let inner_r = (radius - half).max(0.);
                    let border = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(
                        rect, inner_r, inner_r,
                    );
                    border.setLineWidth(stroke);
                    NSColor::separatorColor().setStroke();
                    border.stroke();
                }
            }
            if style.separators.get() {
                let inset = row_inset();
                let width = (bounds.size.width - 2. * inset).max(0.);
                if width > 0. {
                    let min_y = dirty.origin.y - 1.;
                    let max_y = dirty.origin.y + dirty.size.height + 1.;
                    if style.fast_rows.get() {
                        let count = style.row_count.get();
                        let rh = style.row_height.get();
                        let step = rh + 1.;
                        if count >= 2 && step > 1. {
                            let first = ((min_y / step).floor().max(0.) as usize).min(count - 1);
                            let last = ((max_y / step).ceil().max(0.) as usize).min(count - 1);
                            NSColor::separatorColor().setFill();
                            for i in first..last {
                                let y = i as f64 * step + rh;
                                if y >= min_y && y <= max_y {
                                    NSBezierPath::fillRect(NSRect::new(
                                        NSPoint::new(inset, y),
                                        NSSize::new(width, 1.),
                                    ));
                                }
                            }
                        }
                    } else {
                        let ordered = style.ordered.borrow();
                        if ordered.len() >= 2 {
                            NSColor::separatorColor().setFill();
                            let mut prev_bottom: Option<f64> = None;
                            for (_, sub) in ordered.iter() {
                                if sub.isHidden() {
                                    continue;
                                }
                                let frame = sub.frame();
                                if let Some(y) = prev_bottom
                                    && y >= min_y
                                    && y <= max_y
                                {
                                    NSBezierPath::fillRect(NSRect::new(
                                        NSPoint::new(inset, y),
                                        NSSize::new(width, 1.),
                                    ));
                                }
                                prev_bottom = Some(frame.origin.y + frame.size.height);
                            }
                        }
                    }
                }
            }
        }
    }
);

impl SettingsCard {
    pub(super) fn new(mtm: objc2::MainThreadMarker, radius: f64) -> Retained<Self> {
        let view: Retained<Self> = unsafe {
            msg_send![
                super(Self::alloc(mtm).set_ivars(CardStyle {
                    radius: std::cell::Cell::new(radius),
                    filled: std::cell::Cell::new(true),
                    bordered: std::cell::Cell::new(true),
                    separators: std::cell::Cell::new(false),
                    fast_rows: std::cell::Cell::new(false),
                    row_height: std::cell::Cell::new(0.),
                    row_count: std::cell::Cell::new(0),
                    ordered: std::cell::RefCell::new(Vec::new()),
                })),
                init
            ]
        };
        view.setTranslatesAutoresizingMaskIntoConstraints(false);
        view.setLayerContentsRedrawPolicy(NSViewLayerContentsRedrawPolicy::DuringViewResize);
        view
    }

    pub(super) fn set_chrome(&self, filled: bool, bordered: bool) {
        self.ivars().filled.set(filled);
        self.ivars().bordered.set(bordered);
        self.setNeedsDisplay(true);
    }

    fn set_separators(&self, separators: bool) {
        self.ivars().separators.set(separators);
    }
}

struct Group {
    box_view: Retained<SettingsCard>,
    rows: Vec<*const NSView>,
    mounted_ids: HashSet<Id>,
    total_rows: usize,
    fast_mode: bool,
    lazy: bool,
    layout: Vec<Retained<NSLayoutConstraint>>,
}

impl Group {
    fn new(mtm: objc2::MainThreadMarker) -> Self {
        let box_view = SettingsCard::new(mtm, group_radius());
        box_view.set_chrome(true, false);
        box_view.set_separators(true);
        Self {
            box_view,
            rows: Vec::new(),
            mounted_ids: HashSet::new(),
            total_rows: 0,
            fast_mode: false,
            lazy: false,
            layout: Vec::new(),
        }
    }

    /// Viewport-lazy fixed-height group (used for long shortcut groups): reserves
    /// exact full card height with one constraint while attaching only the rows
    /// near the visible scroll viewport.
    fn set_lazy(&mut self, total: usize, mounted: Vec<(usize, Id, Retained<NSView>)>) {
        let rh = row_height();
        let wanted: HashSet<*const NSView> = mounted
            .iter()
            .map(|(_, _, v)| &**v as *const NSView)
            .collect();
        for existing in self.box_view.subviews().iter() {
            if !wanted.contains(&(&*existing as *const NSView)) {
                existing.removeFromSuperview();
            }
        }
        let existing: HashSet<*const NSView> = self
            .box_view
            .subviews()
            .iter()
            .map(|v| &*v as *const NSView)
            .collect();
        let width = self.box_view.bounds().size.width;
        let step = rh + 1.;
        for (index, _, view) in &mounted {
            view.setTranslatesAutoresizingMaskIntoConstraints(true);
            let ptr = &**view as *const NSView;
            if !existing.contains(&ptr) {
                self.box_view.addSubview(view);
            }
            if width > 0. {
                view.setFrame(NSRect::new(
                    NSPoint::new(0., *index as f64 * step),
                    NSSize::new(width, rh),
                ));
            }
        }
        if !self.fast_mode || self.total_rows != total {
            deactivate_constraints(&self.layout);
            self.layout.clear();
            let total_h = total as f64 * rh + total.saturating_sub(1) as f64;
            let hc = self
                .box_view
                .heightAnchor()
                .constraintEqualToConstant(total_h);
            constraints(&[hc.clone()]);
            self.layout.push(hc);
        }
        self.fast_mode = true;
        self.lazy = true;
        self.total_rows = total;
        self.mounted_ids = mounted.iter().map(|(_, id, _)| *id).collect();
        self.rows = mounted
            .iter()
            .map(|(_, _, v)| &**v as *const NSView)
            .collect();
        self.box_view.ivars().fast_rows.set(true);
        self.box_view.ivars().row_height.set(rh);
        self.box_view.ivars().row_count.set(total);
        *self.box_view.ivars().ordered.borrow_mut() =
            mounted.into_iter().map(|(idx, _, v)| (idx, v)).collect();
        self.box_view.setNeedsLayout(true);
        self.box_view.setNeedsDisplay(true);
    }

    fn set(&mut self, views: Vec<Retained<NSView>>) {
        let all_fast = !views.is_empty()
            && views.iter().all(|v| {
                v.downcast_ref::<SettingsFastRow>()
                    .is_some_and(|r| r.is_fast())
            });
        if self.fast_mode == all_fast
            && self.total_rows == views.len()
            && self.rows.len() == views.len()
            && self
                .rows
                .iter()
                .zip(&views)
                .all(|(&a, b)| std::ptr::eq(a, &**b))
        {
            return;
        }
        deactivate_constraints(&self.layout);
        self.layout.clear();
        let wanted: HashSet<*const NSView> = views.iter().map(|v| &**v as *const NSView).collect();
        for existing in self.box_view.subviews().iter() {
            if !wanted.contains(&(&*existing as *const NSView)) {
                existing.removeFromSuperview();
            }
        }
        let existing: HashSet<*const NSView> = self
            .box_view
            .subviews()
            .iter()
            .map(|v| &*v as *const NSView)
            .collect();
        let mut next = Vec::with_capacity(if all_fast { 1 } else { views.len() * 3 + 2 });
        if all_fast {
            let rh = row_height();
            for view in &views {
                view.setTranslatesAutoresizingMaskIntoConstraints(true);
                let ptr = &**view as *const NSView;
                if !existing.contains(&ptr) {
                    self.box_view.addSubview(view);
                }
            }
            let total_h = views.len() as f64 * rh + views.len().saturating_sub(1) as f64;
            next.push(
                self.box_view
                    .heightAnchor()
                    .constraintEqualToConstant(total_h),
            );
            self.box_view.ivars().fast_rows.set(true);
            self.box_view.ivars().row_height.set(rh);
            self.box_view.ivars().row_count.set(views.len());
        } else {
            self.box_view.ivars().fast_rows.set(false);
            self.box_view.ivars().row_count.set(views.len());
            for (i, view) in views.iter().enumerate() {
                view.setTranslatesAutoresizingMaskIntoConstraints(false);
                let ptr = &**view as *const NSView;
                if !existing.contains(&ptr) {
                    self.box_view.addSubview(view);
                }
                next.push(
                    view.leadingAnchor()
                        .constraintEqualToAnchor(&self.box_view.leadingAnchor()),
                );
                next.push(
                    view.trailingAnchor()
                        .constraintEqualToAnchor(&self.box_view.trailingAnchor()),
                );
                if i == 0 {
                    next.push(
                        view.topAnchor()
                            .constraintEqualToAnchor(&self.box_view.topAnchor()),
                    );
                } else {
                    next.push(
                        view.topAnchor()
                            .constraintEqualToAnchor_constant(&views[i - 1].bottomAnchor(), 1.),
                    );
                }
            }
            if let Some(last) = views.last() {
                next.push(
                    last.bottomAnchor()
                        .constraintEqualToAnchor(&self.box_view.bottomAnchor()),
                );
            }
        }
        constraints(&next);
        self.layout = next;
        self.fast_mode = all_fast;
        self.lazy = false;
        self.total_rows = views.len();
        self.mounted_ids.clear();
        self.rows = views.iter().map(|v| &**v as *const NSView).collect();
        *self.box_view.ivars().ordered.borrow_mut() = views.into_iter().enumerate().collect();
        self.box_view.setNeedsLayout(true);
        self.box_view.setNeedsDisplay(true);
    }
}

fn flexible_space(mtm: objc2::MainThreadMarker) -> Retained<NSView> {
    let space = NSView::new(mtm);
    space.setTranslatesAutoresizingMaskIntoConstraints(false);
    space.setContentHuggingPriority_forOrientation(1., NSLayoutConstraintOrientation::Horizontal);
    space
}

/// A Store extension's tile: the Store's own generated picture for it
/// (`store_window::art` of its id), a diagonal ramp of two hues.
fn store_art_tile(mtm: objc2::MainThreadMarker, seed: &str, radius: f64) -> Retained<NSView> {
    let (from, to) = crate::store_window::art(seed);
    let stop = |rgb: u32| -> Retained<objc2::runtime::AnyObject> {
        let color = native_color(rgb).CGColor();
        unsafe { Retained::retain((&*color as *const _ as *mut objc2::runtime::AnyObject).cast()) }
            .unwrap()
    };
    let gradient = objc2_quartz_core::CAGradientLayer::new();
    unsafe { gradient.setColors(Some(&NSArray::from_retained_slice(&[stop(from), stop(to)]))) };
    // 135°, as the Store draws it: top left to bottom right.
    gradient.setStartPoint(NSPoint::new(0., 1.));
    gradient.setEndPoint(NSPoint::new(1., 0.));
    gradient.setCornerRadius(radius);
    gradient.setMasksToBounds(true);
    let view = NSView::new(mtm);
    view.setLayer(Some(&gradient));
    view.setWantsLayer(true);
    view.setTranslatesAutoresizingMaskIntoConstraints(false);
    view
}

fn extension_badge_container(
    mtm: objc2::MainThreadMarker,
    letter: &str,
    category: &str,
    hero: bool,
    art: Option<&str>,
    body: &NSView,
    inset: f64,
) -> Retained<NSView> {
    let (bg, fg) = pm_design::settings::extension_badge(category);
    let side = if hero { 32. } else { agent_app_icons::size() };
    // A mark's corner is the lit tiles' (6 of 22 points), as the tiles of
    // the kinds above it and the Agents page's marks.
    let radius = if hero {
        pm_shell::scale()
            .radius
            .nested(st().group_radius, st().row_inset) as f64
    } else {
        side * 6. / 22.
    };
    let gap = pm_shell::scale().settings.app_icon_gap as f64;

    let container = NSView::new(mtm);
    container.setTranslatesAutoresizingMaskIntoConstraints(false);
    if let Some(seed) = art {
        let tile = store_art_tile(mtm, seed, radius);
        container.addSubview(&tile);
        container.addSubview(body);
        constraints(&tile_constraints(&tile, &container, body, side, gap, inset));
        return container;
    }

    let tile = NSBox::new(mtm);
    tile.setBoxType(NSBoxType::Custom);
    tile.setTitlePosition(NSTitlePosition::NoTitle);
    tile.setContentViewMargins(NSSize::ZERO);
    tile.setBorderWidth(0.);
    tile.setCornerRadius(radius);
    tile.setFillColor(&native_color(bg));
    tile.setTranslatesAutoresizingMaskIntoConstraints(false);

    let label = NSTextField::labelWithString(&NSString::from_str(letter), mtm);
    label.setTranslatesAutoresizingMaskIntoConstraints(false);
    label.setAlignment(NSTextAlignment::Center);
    label.setFont(Some(&font(
        if hero { 14. } else { 10. },
        if hero {
            st().header_weight
        } else {
            st().heading_weight
        },
    )));
    label.setTextColor(Some(&native_color(fg)));
    label.setAccessibilityElement(false);

    let content = tile.contentView().expect("NSBox has a content view");
    content.addSubview(&label);
    container.addSubview(&tile);
    container.addSubview(body);
    constraints(&[
        label
            .centerXAnchor()
            .constraintEqualToAnchor(&content.centerXAnchor()),
        label
            .centerYAnchor()
            .constraintEqualToAnchor(&content.centerYAnchor()),
    ]);
    constraints(&tile_constraints(&tile, &container, body, side, gap, inset));
    container
}

/// A badge's tile at the row's leading inset, its text after it.
fn tile_constraints(
    tile: &NSView,
    container: &NSView,
    body: &NSView,
    side: f64,
    gap: f64,
    inset: f64,
) -> [Retained<NSLayoutConstraint>; 8] {
    [
        tile.leadingAnchor()
            .constraintEqualToAnchor_constant(&container.leadingAnchor(), inset),
        tile.widthAnchor().constraintEqualToConstant(side),
        tile.heightAnchor().constraintEqualToConstant(side),
        tile.centerYAnchor()
            .constraintEqualToAnchor(&container.centerYAnchor()),
        body.leadingAnchor()
            .constraintEqualToAnchor_constant(&container.leadingAnchor(), side + gap),
        body.trailingAnchor()
            .constraintEqualToAnchor(&container.trailingAnchor()),
        body.topAnchor()
            .constraintEqualToAnchor(&container.topAnchor()),
        body.bottomAnchor()
            .constraintEqualToAnchor(&container.bottomAnchor()),
    ]
}

struct FastRowState {
    fast: std::cell::Cell<bool>,
    gap: std::cell::Cell<f64>,
    height: std::cell::Cell<f64>,
    leading: std::cell::RefCell<Option<Retained<NSView>>>,
    trailing: std::cell::RefCell<Vec<Retained<NSView>>>,
}

fn is_fast_leaf(view: &NSView) -> bool {
    view.downcast_ref::<NSButton>().is_some()
        || view.downcast_ref::<NSTextField>().is_some()
        || view.downcast_ref::<SettingsLine>().is_some()
}

fn is_fast_row(leading: &Option<Retained<NSView>>, trailing: &[Retained<NSView>]) -> bool {
    let lead_ok = leading.as_ref().is_none_or(|v| {
        v.downcast_ref::<NSButton>().is_some() || v.downcast_ref::<NSTextField>().is_some()
    });
    lead_ok && !trailing.is_empty() && trailing.iter().all(|v| is_fast_leaf(v))
}

define_class!(
    /// Settings row container: when holding simple single-line controls (such as
    /// every Shortcuts row), lays out leading and trailing views directly in
    /// `layout()` with zero AutoLayout constraints; falls back seamlessly to
    /// AutoLayout whenever footers or complex controls are present.
    #[unsafe(super(NSView, NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "PMSettingsFastRow"]
    #[ivars = FastRowState]
    struct SettingsFastRow;

    impl SettingsFastRow {
        #[unsafe(method(isFlipped))]
        fn flipped(&self) -> bool { true }

        #[unsafe(method(intrinsicContentSize))]
        fn intrinsic_content_size(&self) -> NSSize {
            let no_metric = unsafe { NSViewNoIntrinsicMetric };
            if self.ivars().fast.get() {
                NSSize::new(no_metric, self.ivars().height.get())
            } else {
                NSSize::new(no_metric, no_metric)
            }
        }

        #[unsafe(method(layout))]
        fn layout_subviews(&self) {
            unsafe {
                let _: () = msg_send![super(self), layout];
            }
            if !self.ivars().fast.get() {
                return;
            }
            let bounds = self.bounds();
            let inset = row_inset();
            let gap = self.ivars().gap.get();
            let h = bounds.size.height;
            let avail = (bounds.size.width - 2. * inset).max(0.);
            let leading = self.ivars().leading.borrow();
            let trailing = self.ivars().trailing.borrow();

            let lead_size = leading.as_ref().map(|v| measure_leaf(v, 0.));
            let trail_sizes: Vec<NSSize> = trailing.iter().map(|v| measure_leaf(v, 0.)).collect();
            let trail_gaps = gap * trailing.len().saturating_sub(1) as f64;
            let total_trail: f64 = trail_sizes.iter().map(|s| s.width).sum::<f64>() + trail_gaps;
            let lead_w = lead_size.map_or(0., |s| s.width);
            let between = if leading.is_some() && !trailing.is_empty() {
                gap
            } else {
                0.
            };

            let (actual_lead_w, trail_budget) = if lead_w + between + total_trail <= avail {
                (lead_w, total_trail)
            } else {
                let min_trail = total_trail.min((avail * 0.35).max(st().value_least as f64));
                let lw = lead_w.min((avail - between - min_trail).max(0.));
                let tw = (avail - between - lw).max(0.).min(total_trail);
                (lw, tw)
            };

            if let (Some(l), Some(ls)) = (leading.as_ref(), lead_size) {
                let lh = ls.height.min(h);
                let y = ((h - lh) / 2.).round();
                // Give leading text labels the full available width before the
                // trailing controls so AppKit never truncates due to subpixel
                // rounding of `sizeToFit` / `fittingSize`.
                let lw = if l.downcast_ref::<NSTextField>().is_some() {
                    (avail - between - trail_budget).max(actual_lead_w)
                } else {
                    actual_lead_w
                };
                // By its alignment rect, as AutoLayout places a row's title:
                // a label's text starts on the inset, as the other rows'.
                l.setFrame(l.frameForAlignmentRect(NSRect::new(
                    NSPoint::new(inset, y),
                    NSSize::new(lw, lh),
                )));
            }

            let excess = (total_trail - trail_budget).max(0.);
            let mut right = bounds.size.width - inset;
            for (i, (t, ts)) in trailing.iter().zip(&trail_sizes).enumerate().rev() {
                let mut tw = ts.width;
                if excess > 0. && i == trailing.len() - 1 {
                    tw = (tw - excess).max(0.);
                }
                let th = ts.height.min(h);
                let y = ((h - th) / 2.).round();
                right -= tw;
                t.setFrame(t.frameForAlignmentRect(NSRect::new(
                    NSPoint::new(right, y),
                    NSSize::new(tw, th),
                )));
                right -= gap;
            }
        }
    }
);

impl SettingsFastRow {
    fn new(mtm: objc2::MainThreadMarker, gap: f64, height: f64) -> Retained<Self> {
        let view: Retained<Self> = unsafe {
            msg_send![
                super(Self::alloc(mtm).set_ivars(FastRowState {
                    fast: std::cell::Cell::new(false),
                    gap: std::cell::Cell::new(gap),
                    height: std::cell::Cell::new(height),
                    leading: std::cell::RefCell::new(None),
                    trailing: std::cell::RefCell::new(Vec::new()),
                })),
                init
            ]
        };
        view.setTranslatesAutoresizingMaskIntoConstraints(false);
        view
    }

    fn is_fast(&self) -> bool {
        self.ivars().fast.get()
    }
}

struct DirectRow {
    container: Retained<SettingsFastRow>,
    /// The row's first line, as a layout guide: the controls stay subviews of
    /// the row in every layout, so a footer appearing (a shortcut conflict)
    /// never detaches the focused recorder.
    band: Option<Retained<NSLayoutGuide>>,
    title_line: Option<(Pile, Retained<NSView>)>,
    /// The title wraps (`wrapTitle`): it fills the line beside the controls
    /// and the first line grows with it.
    wrap: bool,
    padding: f64,
    gap: f64,
    line_height: f64,
    last: (Option<*const NSView>, Vec<*const NSView>, Vec<*const NSView>),
    height_constraint: Option<Retained<NSLayoutConstraint>>,
    layout: Vec<Retained<NSLayoutConstraint>>,
}

impl DirectRow {
    fn new(mtm: objc2::MainThreadMarker, padding: f64, gap: f64, line_height: f64) -> Self {
        let container = SettingsFastRow::new(mtm, gap, line_height + 2. * padding);
        Self {
            container,
            band: None,
            title_line: None,
            wrap: false,
            padding,
            gap,
            line_height,
            last: (None, Vec::new(), Vec::new()),
            height_constraint: None,
            layout: Vec::new(),
        }
    }

    fn set_title_with_help(&mut self, title: Retained<NSView>, help: Vec<Retained<NSView>>) -> Retained<NSView> {
        let mtm = self.container.mtm();
        let (title_line, title_space) = self.title_line.get_or_insert_with(|| {
            let pile = Pile::new(mtm, true, space().xs as f64, 0., 0.);
            pile.stack.setClippingResistancePriority_forOrientation(
                NSLayoutPriorityDefaultLow,
                NSLayoutConstraintOrientation::Horizontal,
            );
            pile.stack.setContentCompressionResistancePriority_forOrientation(
                NSLayoutPriorityDefaultHigh - 1.,
                NSLayoutConstraintOrientation::Horizontal,
            );
            (pile, flexible_space(mtm))
        });
        let line = std::iter::once(title)
            .chain(help)
            .chain([title_space.clone()])
            .collect::<Vec<_>>();
        title_line.set(&line);
        Retained::into_super(title_line.stack.clone())
    }

    fn set_wrap(&mut self, wrap: bool) {
        if self.wrap != wrap {
            self.wrap = wrap;
            // The same views, laid out another way.
            self.last = (None, Vec::new(), Vec::new());
        }
    }

    fn set(
        &mut self,
        leading: Option<Retained<NSView>>,
        trailing: Vec<Retained<NSView>>,
        footers: Vec<Retained<NSView>>,
    ) {
        let key = (
            leading.as_deref().map(|v| v as *const NSView),
            trailing.iter().map(|v| &**v as *const NSView).collect::<Vec<_>>(),
            footers.iter().map(|v| &**v as *const NSView).collect::<Vec<_>>(),
        );
        if self.last == key {
            return;
        }
        deactivate_constraints(&self.layout);
        self.layout.clear();
        let fast = !self.wrap && footers.is_empty() && is_fast_row(&leading, &trailing);

        // Every view of the row is a direct subview in every layout: only
        // views that left the row are removed, so a control keeps its place
        // in the responder chain when the row changes shape.
        let mut wanted: HashSet<*const NSView> = HashSet::new();
        wanted.extend(leading.as_deref().map(|v| v as *const NSView));
        wanted.extend(trailing.iter().map(|v| &**v as *const NSView));
        wanted.extend(footers.iter().map(|v| &**v as *const NSView));
        for sub in self.container.subviews().iter() {
            if !wanted.contains(&(&*sub as *const NSView)) {
                sub.removeFromSuperview();
            }
        }
        let existing: HashSet<*const NSView> = self
            .container
            .subviews()
            .iter()
            .map(|v| &*v as *const NSView)
            .collect();
        for view in leading.iter().chain(&trailing).chain(&footers) {
            view.setTranslatesAutoresizingMaskIntoConstraints(fast);
            if !existing.contains(&(&**view as *const NSView)) {
                self.container.addSubview(view);
            }
        }
        // A row's controls give way before its title: a narrow column
        // truncates a button's words, never the row's name. A wrapping title
        // gives way instead, to more lines.
        for view in &trailing {
            if self.wrap {
                hold_width(view);
            } else {
                give_way(view);
            }
        }

        if fast {
            if let Some(hc) = self.height_constraint.take() {
                hc.setActive(false);
            }
            self.container.ivars().fast.set(true);
            *self.container.ivars().leading.borrow_mut() = leading;
            *self.container.ivars().trailing.borrow_mut() = trailing;
            self.container.invalidateIntrinsicContentSize();
            self.container.setNeedsLayout(true);
            self.last = key;
            return;
        }

        self.container.ivars().fast.set(false);
        *self.container.ivars().leading.borrow_mut() = None;
        self.container.ivars().trailing.borrow_mut().clear();
        self.container.invalidateIntrinsicContentSize();
        if self.height_constraint.is_none() {
            let hc = self
                .container
                .heightAnchor()
                .constraintGreaterThanOrEqualToConstant(self.line_height + 2. * self.padding);
            hc.setActive(true);
            self.height_constraint = Some(hc);
        }
        if let Some(leading) = &leading {
            leading.setContentCompressionResistancePriority_forOrientation(
                if self.wrap {
                    NSLayoutPriorityDefaultLow
                } else {
                    NSLayoutPriorityDefaultHigh - 1.
                },
                NSLayoutConstraintOrientation::Horizontal,
            );
        }
        let band = self
            .band
            .get_or_insert_with(|| {
                let band = NSLayoutGuide::new();
                self.container.addLayoutGuide(&band);
                band
            })
            .clone();
        self.layout = self.constrain(&band, leading.as_deref(), &trailing, &footers);
        constraints(&self.layout);
        self.last = key;
    }

    /// The row's one constraint layout: the title and controls centred in the
    /// first line, and any footers stacked under it.
    fn constrain(
        &self,
        band: &NSLayoutGuide,
        leading: Option<&NSView>,
        trailing: &[Retained<NSView>],
        footers: &[Retained<NSView>],
    ) -> Vec<Retained<NSLayoutConstraint>> {
        let container = &self.container;
        let inset = row_inset();
        let mut next = Vec::with_capacity(8 + (trailing.len() + 1) * 4 + footers.len() * 3);
        next.push(
            band.leadingAnchor()
                .constraintEqualToAnchor_constant(&container.leadingAnchor(), inset),
        );
        next.push(
            band.trailingAnchor()
                .constraintEqualToAnchor_constant(&container.trailingAnchor(), -inset),
        );
        next.push(
            band.topAnchor()
                .constraintEqualToAnchor_constant(&container.topAnchor(), self.padding),
        );
        next.push(
            band.heightAnchor()
                .constraintGreaterThanOrEqualToConstant(self.line_height),
        );
        let wrap = self.wrap;
        let line_middle = self.line_height / 2.;
        let in_band = |view: &NSView, next: &mut Vec<Retained<NSLayoutConstraint>>| {
            // A wrapping title's controls stay beside its first line.
            next.push(if wrap {
                view.centerYAnchor()
                    .constraintEqualToAnchor_constant(&band.topAnchor(), line_middle)
            } else {
                view.centerYAnchor().constraintEqualToAnchor(&band.centerYAnchor())
            });
            next.push(
                view.topAnchor()
                    .constraintGreaterThanOrEqualToAnchor(&band.topAnchor()),
            );
            next.push(
                view.bottomAnchor()
                    .constraintLessThanOrEqualToAnchor(&band.bottomAnchor()),
            );
        };
        if let Some(l) = leading {
            if wrap {
                // Its first line sits where a one-line title's would, and the
                // band grows to hold the rest, with the same air under it.
                let one = NSTextField::labelWithString(&NSString::from_str("X"), container.mtm());
                one.setFont(l.downcast_ref::<NSTextField>().and_then(|l| l.font()).as_deref());
                let air = (self.line_height - one.fittingSize().height) / 2.;
                next.push(
                    l.topAnchor()
                        .constraintEqualToAnchor_constant(&band.topAnchor(), air),
                );
                next.push(
                    band.bottomAnchor()
                        .constraintGreaterThanOrEqualToAnchor_constant(&l.bottomAnchor(), air),
                );
                let snug = band.heightAnchor().constraintEqualToConstant(self.line_height);
                snug.setPriority(NSLayoutPriorityDefaultLow);
                next.push(snug);
            } else {
                in_band(l, &mut next);
            }
            next.push(l.leadingAnchor().constraintEqualToAnchor(&band.leadingAnchor()));
        }
        for (i, t) in trailing.iter().enumerate() {
            in_band(t, &mut next);
            next.push(match trailing.get(i + 1) {
                Some(after) => t
                    .trailingAnchor()
                    .constraintEqualToAnchor_constant(&after.leadingAnchor(), -self.gap),
                None => t.trailingAnchor().constraintEqualToAnchor(&band.trailingAnchor()),
            });
        }
        match (leading, trailing.first()) {
            // A wrapping label has no width of its own: it takes the line.
            (Some(l), Some(first)) if wrap => next.push(
                l.trailingAnchor()
                    .constraintEqualToAnchor_constant(&first.leadingAnchor(), -self.gap),
            ),
            (Some(l), None) if wrap => next.push(
                l.trailingAnchor()
                    .constraintEqualToAnchor(&band.trailingAnchor()),
            ),
            (Some(l), Some(first)) => next.push(
                l.trailingAnchor()
                    .constraintLessThanOrEqualToAnchor_constant(&first.leadingAnchor(), -self.gap),
            ),
            (Some(l), None) => next.push(
                l.trailingAnchor()
                    .constraintLessThanOrEqualToAnchor(&band.trailingAnchor()),
            ),
            (None, Some(first)) => next.push(
                first
                    .leadingAnchor()
                    .constraintGreaterThanOrEqualToAnchor(&band.leadingAnchor()),
            ),
            (None, None) => {}
        }
        let hair = pm_shell::scale().space.hair as f64;
        let mut above = band.bottomAnchor();
        for f in footers {
            next.push(f.leadingAnchor().constraintEqualToAnchor(&band.leadingAnchor()));
            next.push(f.trailingAnchor().constraintEqualToAnchor(&band.trailingAnchor()));
            next.push(f.topAnchor().constraintEqualToAnchor_constant(&above, hair));
            above = f.bottomAnchor();
        }
        // The title is centred in its line, which leaves air above its text;
        // a row with a line under the title gets the same air below it, so
        // its text sits in the middle of the row.
        let below = if footers.is_empty() {
            self.padding
        } else {
            self.padding + title_air()
        };
        next.push(
            above.constraintEqualToAnchor_constant(&container.bottomAnchor(), -below),
        );
        next
    }
}

struct IconCopyRow {
    preview: Option<panel_previews::Preview>,
    body: Pile,
    line: Pile,
    title_line: Option<(Pile, Retained<NSView>)>,
    leading_container: Retained<NSView>,
    app_copy: Pile,
    /// The line runs the row's width, so its controls sit at the trailing edge.
    line_fills: bool,
}

impl IconCopyRow {
    fn set_title_with_help(&mut self, title: Retained<NSView>, help: Vec<Retained<NSView>>) -> Retained<NSView> {
        let mtm = self.body.stack.mtm();
        let (title_line, title_space) = self.title_line.get_or_insert_with(|| {
            let pile = Pile::new(mtm, true, space().xs as f64, 0., 0.);
            pile.stack.setClippingResistancePriority_forOrientation(
                NSLayoutPriorityDefaultLow,
                NSLayoutConstraintOrientation::Horizontal,
            );
            pile.stack.setContentCompressionResistancePriority_forOrientation(
                NSLayoutPriorityDefaultHigh - 1.,
                NSLayoutConstraintOrientation::Horizontal,
            );
            (pile, flexible_space(mtm))
        });
        let line = std::iter::once(title)
            .chain(help)
            .chain([title_space.clone()])
            .collect::<Vec<_>>();
        title_line.set(&line);
        Retained::into_super(title_line.stack.clone())
    }
}

enum Row {
    Direct(DirectRow),
    IconCopy(IconCopyRow),
}

impl Row {
    fn new(
        mtm: objc2::MainThreadMarker,
        agent_app: Option<&str>,
        panel: bool,
        extension_badge: Option<(&str, &str, bool, Option<&str>)>,
        app_icon: agent_app_icons::AppIcon,
    ) -> Self {
        let (padding, gap, line_height) = if panel {
            (space().md as f64, space().md as f64, panel_previews::HEIGHT)
        } else if let Some((_, _, hero, _)) = extension_badge {
            let space = pm_shell::scale().space;
            if hero {
                (row_inset(), space.md as f64, 32.)
            } else {
                (space.sm as f64, space.md as f64, 32.)
            }
        } else if agent_app.is_some() {
            // AppKit's button alignment rect excludes part of its frame.
            // Leave room for that inset so the text clears the button by 12 pt.
            let space = pm_shell::scale().space;
            (space.md as f64, space.xl as f64, agent_app_icons::size())
        } else {
            let space = pm_shell::scale().space;
            return Self::Direct(DirectRow::new(
                mtm,
                row_padding(),
                space.md as f64,
                row_height() - 2. * row_padding(),
            ));
        };
        let body = Pile::new(
            mtm,
            false,
            pm_shell::scale().space.hair as f64,
            row_inset(),
            padding,
        );
        let line = Pile::new(mtm, true, gap, 0., 0.);
        line.stack
            .heightAnchor()
            .constraintGreaterThanOrEqualToConstant(line_height)
            .setActive(true);
        let mut preview = None;
        let leading_container = if panel {
            let (container, image) = panel_previews::Preview::new(mtm, &body.stack);
            preview = Some(image);
            container
        } else if let Some((letter, category, hero, art)) = extension_badge {
            extension_badge_container(mtm, letter, category, hero, art, &body.stack, row_inset())
        } else {
            agent_app_icons::LeadingIcon::new(
                mtm,
                agent_app.unwrap(),
                app_icon,
                &body.stack,
                row_inset(),
            )
            .container
        };
        Self::IconCopy(IconCopyRow {
            preview,
            body,
            line,
            title_line: None,
            leading_container,
            app_copy: Pile::new(mtm, false, space().hair as f64, 0., 0.),
            line_fills: false,
        })
    }

    fn view(&self) -> &NSView {
        match self {
            Self::Direct(row) => &row.container,
            Self::IconCopy(row) => &row.leading_container,
        }
    }

    fn set_title_with_help(&mut self, title: Retained<NSView>, help: Vec<Retained<NSView>>) -> Retained<NSView> {
        match self {
            Self::Direct(row) => row.set_title_with_help(title, help),
            Self::IconCopy(row) => row.set_title_with_help(title, help),
        }
    }

    fn set_wrap(&mut self, wrap: bool) {
        if let Self::Direct(row) = self {
            row.set_wrap(wrap);
        }
    }

    fn set(
        &mut self,
        leading: Option<Retained<NSView>>,
        trailing: Vec<Retained<NSView>>,
        footers: Vec<Retained<NSView>>,
    ) {
        match self {
            Self::Direct(row) => row.set(leading, trailing, footers),
            Self::IconCopy(row) => {
                let mut views = Vec::new();
                if let Some(leading) = leading {
                    leading.setContentCompressionResistancePriority_forOrientation(
                        NSLayoutPriorityDefaultHigh - 1.,
                        NSLayoutConstraintOrientation::Horizontal,
                    );
                    views.push(leading);
                }
                views.extend(footers);
                row.app_copy.set(&views);
                let mut views = vec![Retained::into_super(row.app_copy.stack.clone())];
                for view in &trailing {
                    // The controls' holder hugs them too: stretched, it kept
                    // them at its leading edge, against the name.
                    view.setContentHuggingPriority_forOrientation(
                        NSLayoutPriorityDefaultHigh,
                        NSLayoutConstraintOrientation::Horizontal,
                    );
                    if let Some(stack) = view.downcast_ref::<NSStackView>() {
                        for control in stack.arrangedSubviews().iter() {
                            control.setContentHuggingPriority_forOrientation(
                                NSLayoutPriorityDefaultHigh,
                                NSLayoutConstraintOrientation::Horizontal,
                            );
                        }
                    } else {
                        // A line (a switch beside its chevron) keeps its own
                        // width too, so the copy takes the slack and the line
                        // stays on the trailing edge: it lays its children
                        // out from its leading edge.
                        view.setContentHuggingPriority_forOrientation(
                            NSLayoutPriorityDefaultHigh,
                            NSLayoutConstraintOrientation::Horizontal,
                        );
                    }
                }
                views.extend(trailing);
                row.line.set(&views);
                row.body
                    .set(&[Retained::into_super(row.line.stack.clone())]);
                if !row.line_fills {
                    // The copy takes the room between; the controls end the row.
                    row.app_copy.stack.setContentHuggingPriority_forOrientation(
                        NSLayoutPriorityDefaultLow - 1.,
                        NSLayoutConstraintOrientation::Horizontal,
                    );
                    row.line
                        .stack
                        .trailingAnchor()
                        .constraintEqualToAnchor_constant(
                            &row.body.stack.trailingAnchor(),
                            -row.body.stack.edgeInsets().right,
                        )
                        .setActive(true);
                    row.line_fills = true;
                }
            }
        }
    }
}

struct VirtualList {
    scroll: Retained<NSScrollView>,
    rows: Group,
    before_height: Retained<NSLayoutConstraint>,
    after_height: Retained<NSLayoutConstraint>,
    height: Retained<NSLayoutConstraint>,
    observer: Retained<ProtocolObject<dyn NSObjectProtocol>>,
    count: Rc<std::cell::Cell<usize>>,
    row_height: Rc<std::cell::Cell<f64>>,
    anchor: Option<(String, usize)>,
}

impl VirtualList {
    fn new(mtm: objc2::MainThreadMarker, sender: async_channel::Sender<(usize, usize)>) -> Self {
        let scroll = pm_shell::settings_window::extension_list_scroll(mtm);
        scroll.setDrawsBackground(false);
        scroll.setHasVerticalScroller(true);
        scroll.setAutohidesScrollers(true);
        scroll.setScrollerStyle(NSScrollerStyle::Overlay);
        scroll.setTranslatesAutoresizingMaskIntoConstraints(false);
        let document = Pile::new(mtm, false, 0., 0., 0.);
        set_document(&scroll, &document.stack);
        let rows = Group::new(mtm);
        rows.box_view.set_chrome(false, false);
        let before = NSView::new(mtm);
        let after = NSView::new(mtm);
        for view in [&before, &after] {
            view.setTranslatesAutoresizingMaskIntoConstraints(false);
        }
        document.set(&[
            before.clone(),
            Retained::into_super(rows.box_view.clone()),
            after.clone(),
        ]);
        let before_height = before.heightAnchor().constraintEqualToConstant(0.);
        let after_height = after.heightAnchor().constraintEqualToConstant(0.);
        let height = scroll.heightAnchor().constraintEqualToConstant(0.);
        constraints(&[before_height.clone(), after_height.clone(), height.clone()]);
        let clip = scroll.contentView();
        clip.setPostsBoundsChangedNotifications(true);
        let weak = objc2::rc::Weak::from(&*clip);
        let count = Rc::new(std::cell::Cell::new(0));
        let rows_count = count.clone();
        let row_height = Rc::new(std::cell::Cell::new(list_row_height()));
        let rows_height = row_height.clone();
        let sent = std::cell::Cell::new(None);
        let notify = block2::RcBlock::new(move |_: std::ptr::NonNull<NSNotification>| {
            // Bounds notifications of this main-thread clip view run synchronously.
            let Some(clip) = weak.load() else { return };
            let count = rows_count.get();
            if count <= LIST_ROWS {
                return;
            }
            let bounds = clip.bounds();
            let row = (bounds.origin.y.max(0.) / rows_height.get()) as usize;
            let end = (row + LIST_ROWS).min(count);
            let range = (row.min(end), end);
            if sent.replace(Some(range)) != Some(range) {
                let _ = sender.try_send(range);
            }
        });
        let observer = unsafe {
            NSNotificationCenter::defaultCenter().addObserverForName_object_queue_usingBlock(
                Some(NSViewBoundsDidChangeNotification),
                Some(&clip),
                None,
                &notify,
            )
        };
        Self {
            scroll,
            rows,
            before_height,
            after_height,
            height,
            observer,
            count,
            row_height,
            anchor: None,
        }
    }

    fn update(&mut self, node: &Node, surface: &Surface, views: Vec<Retained<NSView>>) {
        let count = node.props.get("count").and_then(Value::as_u64).unwrap_or(0) as usize;
        self.count.set(count);
        let declared = metadata(node)["rowHeight"]
            .as_f64()
            .filter(|h| *h > 0.)
            .map(|h| h + 1.)
            .unwrap_or_else(list_row_height);
        let start = node
            .props
            .get("range")
            .and_then(|v| v[0].as_u64())
            .unwrap_or(0) as usize;
        let visible = views.len();
        self.rows.set(views);
        // Reserve what the mounted rows last laid out at (plus their 1pt
        // divider), not the declared estimate, so the card ends at its last
        // row. Never force a layout here: the rows aren't sized to the card yet.
        let step = self
            .rows
            .box_view
            .ivars()
            .ordered
            .borrow()
            .first()
            .map(|(_, row)| row.frame().size.height)
            .filter(|h| *h > 0.)
            .map(|h| h + 1.)
            .unwrap_or(declared);
        self.row_height.set(step);
        self.height
            .setConstant((count.min(LIST_ROWS) as f64 * step - 1.).max(0.));
        let after = count.saturating_sub(start + visible);
        self.before_height.setConstant(start as f64 * step);
        self.after_height.setConstant(after as f64 * step);
        self.scroll.setHasVerticalScroller(count > LIST_ROWS);

        let anchor = metadata(node)["anchorId"]
            .as_str()
            .filter(|id| !id.is_empty())
            .and_then(|id| {
                let key = format!("settings.extension.{id}");
                node.children
                    .iter()
                    .position(|id| surface.node(*id).and_then(semantic) == Some(&key))
                    .map(|index| (id.to_owned(), start + index))
            });
        let clip = self.scroll.contentView();
        let offset = match (&self.anchor, &anchor) {
            (Some((old_id, old_index)), Some((new_id, new_index)))
                if old_id == new_id && old_index != new_index =>
            {
                Some(clip.bounds().origin.y + (*new_index as f64 - *old_index as f64) * step)
            }
            (Some(_), None) => Some(0.),
            _ => None,
        };
        self.anchor = anchor;
        if let Some(offset) = offset {
            self.scroll.layoutSubtreeIfNeeded();
            clip.scrollToPoint(NSPoint::new(0., offset.max(0.)));
            self.scroll.reflectScrolledClipView(&clip);
        }
    }
}

impl Drop for VirtualList {
    fn drop(&mut self) {
        unsafe { NSNotificationCenter::defaultCenter().removeObserver(self.observer.as_ref()) };
    }
}

struct DisclosureRow {
    container: Retained<NSView>,
    icon: Retained<NSImageView>,
    title: Retained<NSTextField>,
    attention: Retained<NSTextField>,
    count: Retained<NSTextField>,
    chevron: Retained<NSImageView>,
    chevron_width: Retained<NSLayoutConstraint>,
    height: Retained<NSLayoutConstraint>,
    control: FormControl,
    symbol: String,
    expanded: Option<bool>,
}

/// The lit tile standing for a kind of extension, by the symbol the page
/// names it with.
fn kind_tile(symbol: &str) -> &'static str {
    match symbol {
        "rectangle.split.2x1" => "window",
        "wand.and.stars" => "effects",
        "paintpalette" => "appearance",
        "square.3.layers.3d" => "layers",
        "film" => "media",
        "hammer" => "tools",
        "arrow.triangle.branch" => "forks",
        "slider.horizontal.3" => "mods",
        _ => "extensions",
    }
}

impl DisclosureRow {
    fn new(mtm: objc2::MainThreadMarker, control: FormControl) -> Self {
        let container = NSView::new(mtm);
        container.setTranslatesAutoresizingMaskIntoConstraints(false);
        let height = container
            .heightAnchor()
            .constraintGreaterThanOrEqualToConstant(40.);
        height.setActive(true);

        let line = Pile::new(mtm, true, space().md as f64, row_inset(), row_padding());

        // The sidebar's lit tile at a mark's size and gap, as the rows under
        // it: its title starts where theirs do.
        let icon = NSImageView::new(mtm);
        icon.setTranslatesAutoresizingMaskIntoConstraints(false);
        icon.setImageScaling(NSImageScaling::ScaleNone);
        icon.setAccessibilityElement(false);
        let side = agent_app_icons::size();
        constraints(&[
            icon.widthAnchor().constraintEqualToConstant(side),
            icon.heightAnchor().constraintEqualToConstant(side),
        ]);

        let title = NSTextField::labelWithString(&NSString::from_str(""), mtm);
        title.setTranslatesAutoresizingMaskIntoConstraints(false);
        title.setFont(Some(&font(text_size().base, st().heading_weight)));
        title.setTextColor(Some(&NSColor::labelColor()));
        title.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);

        let attention = NSTextField::labelWithString(&NSString::from_str(""), mtm);
        attention.setTranslatesAutoresizingMaskIntoConstraints(false);
        attention.setFont(Some(&font(text_size().xs, regular())));
        attention.setTextColor(Some(&NSColor::systemRedColor()));
        attention.setHidden(true);

        let count = NSTextField::labelWithString(&NSString::from_str(""), mtm);
        count.setTranslatesAutoresizingMaskIntoConstraints(false);
        count.setFont(Some(&font(text_size().xs, regular())));
        count.setTextColor(Some(&NSColor::secondaryLabelColor()));

        // As wide as its glyph, as a row's details chevron (`detailChevron`)
        // is: the two end on the trailing edge, in one column.
        let chevron = NSImageView::new(mtm);
        chevron.setTranslatesAutoresizingMaskIntoConstraints(false);
        chevron.setImageScaling(NSImageScaling::ScaleNone);
        chevron.setContentTintColor(Some(&NSColor::secondaryLabelColor()));
        let chevron_width = chevron
            .widthAnchor()
            .constraintEqualToConstant(text_size().xs as f64);
        constraints(&[
            chevron_width.clone(),
            chevron.heightAnchor().constraintEqualToConstant(20.),
        ]);

        line.set(&[
            (icon.as_ref() as &NSView).retain(),
            (title.as_ref() as &NSView).retain(),
            flexible_space(mtm),
            (attention.as_ref() as &NSView).retain(),
            (count.as_ref() as &NSView).retain(),
            (chevron.as_ref() as &NSView).retain(),
        ]);
        line.stack
            .setCustomSpacing_afterView(pm_shell::scale().settings.app_icon_gap as f64, &icon);

        let hit = control.view();
        hit.setTranslatesAutoresizingMaskIntoConstraints(false);
        if let Some(button) = hit.downcast_ref::<NSButton>() {
            button.setBordered(false);
            button.setTransparent(true);
            button.setTitle(&NSString::from_str(""));
        }

        container.addSubview(&line.stack);
        container.addSubview(hit);
        constraints(&[
            line.stack
                .leadingAnchor()
                .constraintEqualToAnchor(&container.leadingAnchor()),
            line.stack
                .trailingAnchor()
                .constraintEqualToAnchor(&container.trailingAnchor()),
            line.stack
                .topAnchor()
                .constraintEqualToAnchor(&container.topAnchor()),
            line.stack
                .bottomAnchor()
                .constraintEqualToAnchor(&container.bottomAnchor()),
            hit.leadingAnchor()
                .constraintEqualToAnchor(&container.leadingAnchor()),
            hit.trailingAnchor()
                .constraintEqualToAnchor(&container.trailingAnchor()),
            hit.topAnchor()
                .constraintEqualToAnchor(&container.topAnchor()),
            hit.bottomAnchor()
                .constraintEqualToAnchor(&container.bottomAnchor()),
        ]);

        Self {
            container,
            icon,
            title,
            attention,
            count,
            chevron,
            chevron_width,
            height,
            control,
            symbol: String::new(),
            expanded: None,
        }
    }

    fn update(&mut self, node: &Node, surface: &Surface) {
        let meta = metadata(node);
        let title_str = meta["title"]
            .as_str()
            .map(str::to_owned)
            .unwrap_or_else(|| button_title(surface, node));
        let ns_title = NSString::from_str(&title_str);
        if self.title.stringValue() != ns_title {
            self.title.setStringValue(&ns_title);
        }

        let count_str = meta["count"]
            .as_u64()
            .map(|n| n.to_string())
            .unwrap_or_default();
        let ns_count = NSString::from_str(&count_str);
        if self.count.stringValue() != ns_count {
            self.count.setStringValue(&ns_count);
        }

        let attn = meta["attention"].as_u64().unwrap_or(0);
        if attn > 0 {
            let attn_text = NSString::from_str(&format!("{attn} needs attention"));
            if self.attention.stringValue() != attn_text {
                self.attention.setStringValue(&attn_text);
            }
            self.attention.setHidden(false);
        } else {
            self.attention.setHidden(true);
        }

        // One of a page's own rows has no tile, and is as quiet as they are.
        let plain = meta["plain"].as_bool().unwrap_or(false);
        self.icon.setHidden(plain);
        if plain {
            self.height.setConstant(row_height());
            self.title.setFont(Some(&font(text_size().base, regular())));
            self.count.setFont(Some(&font(text_size().base, regular())));
            self.count.setStringValue(&NSString::from_str(meta["value"].as_str().unwrap_or("")));
        }
        let symbol = meta["symbol"].as_str().unwrap_or("puzzlepiece.extension");
        if !plain && self.symbol != symbol {
            self.symbol = symbol.to_owned();
            self.icon
                .setImage(agent_app_icons::tile(kind_tile(symbol)).as_deref());
        }

        let expanded = meta["expanded"].as_bool().unwrap_or(false);
        if self.expanded != Some(expanded) {
            self.expanded = Some(expanded);
            let chevron_name = if expanded {
                "chevron.down"
            } else {
                "chevron.right"
            };
            let image = NSImage::imageWithSystemSymbolName_accessibilityDescription(
                &NSString::from_str(chevron_name),
                None,
            )
            .and_then(|img| {
                // The rows' details chevron's own (`detailChevron`).
                img.imageWithSymbolConfiguration(
                    &NSImageSymbolConfiguration::configurationWithPointSize_weight_scale(
                        text_size().xs as f64,
                        unsafe { NSFontWeightSemibold },
                        NSImageSymbolScale::Small,
                    ),
                )
            });
            if let Some(image) = &image {
                self.chevron_width.setConstant(image.size().width.ceil());
            }
            self.chevron.setImage(image.as_deref());
        }

        self.control.update(&Value::Null, &[], disabled(node));
        let hit = self.control.view();
        hit.setAccessibilityLabel(Some(&NSString::from_str(label(node))));
        hit.setAccessibilityExpanded(expanded);
        if let Some(button) = hit.downcast_ref::<NSButton>() {
            button.setTitle(&NSString::from_str(""));
        }
    }
}

enum Widget {
    Pile(Pile),
    Line(HorizontalLine),
    Group(Group),
    Header {
        body: Pile,
        line: Pile,
        space: Retained<NSView>,
        leading: usize,
        always_trail: bool,
    },
    Row(Row),
    DisclosureRow(DisclosureRow),
    Virtual(VirtualList),
    Control(FormControl),
    Text {
        slot: Rc<NativeTextSlot>,
        container: Retained<NSView>,
    },
    Label(Retained<NSTextField>),
    Path(Retained<NSPathControl>),
    Progress(Retained<NSProgressIndicator>),
    Image {
        container: Retained<NSView>,
        view: Retained<NSImageView>,
        resource: Rc<std::cell::RefCell<Option<String>>>,
    },
    Secure(Retained<NSSecureTextField>),
    /// ⓘ beside a row's title: its explanation as a help tag and, clicked,
    /// in a popover.
    Help(Retained<NSButton>),
    Picker(Picker),
    /// Settings › Account's plan cards (Free).
    Plans(plans::Plans),
    /// Settings › Account's credits: the meter and the daily chart.
    Meter(Retained<credits::Meter>),
    Chart(Retained<credits::Chart>),
    /// Settings › Mods & Extensions' interfaces.
    Interfaces(interfaces::Interfaces),
}

impl Widget {
    fn view(&self) -> &NSView {
        match self {
            Self::Pile(value) => &value.stack,
            Self::Line(value) => &value.view,
            Self::Header { body, .. } => &body.stack,
            Self::Group(value) => &value.box_view,
            Self::Row(value) => value.view(),
            Self::DisclosureRow(value) => &value.container,
            Self::Virtual(value) => &value.scroll,
            Self::Control(value) => value.view(),
            Self::Text { container, .. } => container,
            Self::Label(value) => value,
            Self::Path(value) => value,
            Self::Progress(value) => value,
            Self::Image { container, .. } => container,
            Self::Secure(value) => value,
            Self::Help(value) => value,
            Self::Picker(value) => &value.stack,
            Self::Plans(value) => &value.stack,
            Self::Meter(value) => value,
            Self::Chart(value) => value,
            Self::Interfaces(value) => &value.view,
        }
    }
}

fn subtree_contains(surface: &Surface, root: Id, target: Id) -> bool {
    let mut stack = vec![root];
    while let Some(id) = stack.pop() {
        if id == target {
            return true;
        }
        if let Some(node) = surface.node(id) {
            stack.extend(&node.children);
        }
    }
    false
}

fn subtree_has_recorder(surface: &Surface, root: Id) -> bool {
    let mut stack = vec![root];
    while let Some(id) = stack.pop() {
        if let Some(node) = surface.node(id) {
            if layout(node) == "shortcutRecorder" {
                return true;
            }
            stack.extend(&node.children);
        }
    }
    false
}

/// Whether `group_node` is a long fixed-height Shortcuts card whose off-screen
/// rows can be materialized lazily as the user scrolls.
fn is_lazy_shortcut_group(surface: &Surface, group_node: &Node) -> bool {
    if group_node.children.len() < 12 {
        return false;
    }
    group_node.children.iter().all(|&row_id| {
        let Some(row) = surface.node(row_id) else {
            return false;
        };
        if !semantic(row).is_some_and(|s| s.starts_with("settings.shortcut.")) {
            return false;
        }
        row.children.iter().all(|&cid| {
            surface
                .node(cid)
                .is_some_and(|c| matches!(layout(c), "copy" | "nameButton" | "line"))
        })
    })
}

struct Render<'a, 'cx> {
    of: Page,
    surface: &'a Surface,
    widgets: &'a mut HashMap<Id, Widget>,
    layouts: &'a mut HashMap<Id, String>,
    seen: HashSet<Id>,
    scroll: &'a NSScrollView,
    generation: u64,
    prev_revision: Option<u64>,
    prev_recorder: Option<Id>,
    recorder: Option<Id>,
    control_tx: async_channel::Sender<(u64, Id, Kind, Value)>,
    tokens: &'a pm_design::Tokens,
    cx: Option<&'a mut Context<'cx, Controller>>,
    app_icon: agent_app_icons::AppIcon,
    lazy_groups: Vec<Id>,
    estimated_y: f64,
    vis_top: f64,
    vis_bottom: f64,
}

impl Render<'_, '_> {
    fn children(&mut self, ids: &[Id]) -> Vec<Retained<NSView>> {
        ids.iter().filter_map(|&id| self.node(id)).collect()
    }

    fn mark_seen_subtree(&mut self, id: Id) {
        let mut stack = vec![id];
        while let Some(next) = stack.pop() {
            self.seen.insert(next);
            if self.prev_recorder == Some(next) {
                self.recorder = Some(next);
            }
            if matches!(self.widgets.get(&next), Some(Widget::Group(g)) if g.lazy) {
                self.lazy_groups.push(next);
            }
            if let Some(node) = self.surface.node(next) {
                stack.extend(&node.children);
            }
        }
    }

    fn node(&mut self, id: Id) -> Option<Retained<NSView>> {
        let node = self.surface.node(id)?;
        let component = Component::of(node);
        let layout = layout(node);
        if node.r#type == "text" && node.text.is_empty() && node.children.is_empty() {
            return None;
        }
        if let Some(prev) = self.prev_revision
            && self.surface.unchanged_since(id, prev)
            && let Some(widget) = self.widgets.get(&id)
        {
            let view = widget.view().retain();
            self.mark_seen_subtree(id);
            return Some(view);
        }
        // A page that takes another's place keeps its nodes: a container made
        // to stack one page's parts can be the next one's line.
        if self.layouts.get(&id).is_none_or(|made| made != layout) {
            self.layouts.insert(id, layout.to_owned());
            if matches!(self.widgets.get(&id), Some(Widget::Pile(_) | Widget::Line(_) | Widget::Header { .. } | Widget::Row(_))) {
                self.widgets.remove(&id);
            }
        }
        let created = !self.widgets.contains_key(&id);
        let mut widget = self
            .widgets
            .remove(&id)
            .unwrap_or_else(|| self.create(node, component));
        match &mut widget {
            Widget::Group(group) => {
                if is_lazy_shortcut_group(self.surface, node) {
                    let total = node.children.len();
                    let rh = row_height();
                    let step = rh + 1.;
                    let card_h = total as f64 * rh + total.saturating_sub(1) as f64;
                    let card_top = if !created && group.box_view.bounds().size.height > 0. {
                        let clip = self.scroll.contentView();
                        group
                            .box_view
                            .convertRect_toView(group.box_view.bounds(), Some(&clip))
                            .origin
                            .y
                    } else {
                        self.estimated_y
                    };
                    let mut mounted = Vec::new();
                    for (i, &row_id) in node.children.iter().enumerate() {
                        let y0 = card_top + i as f64 * step;
                        let y1 = y0 + rh;
                        if (y1 >= self.vis_top && y0 <= self.vis_bottom)
                            || subtree_has_recorder(self.surface, row_id)
                        {
                            if let Some(view) = self.node(row_id) {
                                mounted.push((i, row_id, view));
                            }
                        }
                    }
                    group.set_lazy(total, mounted);
                    self.lazy_groups.push(id);
                    self.estimated_y = card_top + card_h + section_spacing() + 28.;
                } else {
                    let children = self.children(&node.children);
                    self.estimated_y +=
                        children.len() as f64 * (row_height() + 1.) + section_spacing() + 28.;
                    group.set(children);
                }
            }
            Widget::Line(line) => {
                let mut fill = None;
                let mut items: Vec<(Retained<NSView>, f64)> = Vec::new();
                for &cid in &node.children {
                    let child = self.surface.node(cid);
                    let kind = child.map(self::layout).unwrap_or("");
                    let Some(view) = self.node(cid) else { continue };
                    let min_w = match kind {
                        "shortcutButton" | "shortcutRecorder" => st().value_least as f64,
                        // Its whole placeholder beside the search and clear
                        // buttons; it takes what the line has left over that.
                        "filterField" => child
                            .and_then(|n| metadata(n)["placeholder"].as_str())
                            .zip(view.downcast_ref::<NSTextField>().and_then(|f| f.font()))
                            .map_or(FILTER_LEAST, |(placeholder, font)| {
                                placeholder_least(placeholder, &font)
                            }),
                        _ => 0.,
                    };
                    if matches!(kind, "filterField" | "value") {
                        fill = Some(items.len());
                    }
                    items.push((view, min_w));
                }
                line.set(items, fill);
            }
            Widget::DisclosureRow(row) => row.update(node, self.surface),
            Widget::Virtual(list) => list.update(node, self.surface, self.children(&node.children)),
            Widget::Row(row) => {
                let mut leading = None;
                let mut footers = Vec::new();
                let mut trailing = Vec::new();
                let mut wrap = false;
                for child in node.children.iter().filter_map(|id| self.surface.node(*id)) {
                    let picker = picker_in(self.surface, child);
                    match self::layout(child) {
                        "copy" => {
                            wrap = wrap_title(child).is_some();
                            let mut title = None;
                            let mut help = vec![];
                            for (i, &part) in child.children.iter().enumerate() {
                                let help_part = self
                                    .surface
                                    .node(part)
                                    .is_some_and(|n| matches!(self::layout(n), "help" | "tweakMenu"));
                                let Some(view) = self.node(part) else {
                                    continue;
                                };
                                if i == 0 {
                                    title = Some(view);
                                } else if help_part {
                                    help.push(view);
                                } else {
                                    footers.push(view);
                                }
                            }
                            leading = match title {
                                Some(title) if !help.is_empty() => {
                                    Some(row.set_title_with_help(title, help))
                                }
                                title => title,
                            };
                        }
                        // A visual picker runs the card's width under the
                        // title, out of the holder a trailing control has.
                        _ if picker.is_some() => {
                            footers.extend(picker.and_then(|id| self.node(id)))
                        }
                        "nameButton" => leading = self.node(child.id),
                        "error" | "meter" | "chart" | "secondary" => {
                            footers.extend(self.node(child.id))
                        }
                        _ => trailing.extend(self.node(child.id)),
                    }
                }
                row.set_wrap(wrap);
                row.set(leading, trailing, footers);
            }
            Widget::Pile(pile) => pile.set(&self.children(&node.children)),
            Widget::Header {
                line,
                space,
                leading,
                always_trail,
                ..
            } => {
                let mut views = self.children(&node.children);
                if *always_trail {
                    views.push(space.clone());
                } else if views.len() > *leading {
                    views.insert(*leading, space.clone());
                }
                line.set(&views);
            }
            Widget::Control(control) => {
                let (kind, value, options) = control_value(self.surface, node, component);
                control.update(&value, &options, disabled(node));
                if matches!(kind, Some(Kind::Push)) && !matches!(layout, "detailChevron" | "rowAction") {
                    let title = button_title(self.surface, node);
                    control.set_title(&title);
                    if !created {
                        invalidate_manual_ancestors(control.view());
                    }
                }
                if matches!(layout, "shortcutButton" | "shortcutRecorder") {
                    if !created {
                        let desired = NSString::from_str(label(node));
                        if control.view().accessibilityLabel().as_deref() != Some(&*desired) {
                            control.view().setAccessibilityLabel(Some(&desired));
                        }
                    }
                    if layout == "shortcutRecorder" {
                        self.recorder = Some(id);
                    }
                }
            }
            Widget::Text { slot: field, .. } => {
                let value = field_value(node);
                if field.value() != value {
                    field.set_value(&value);
                }
                if let Some(native) = field.native_view().downcast_ref::<NSTextField>() {
                    native.setEnabled(!disabled(node));
                }
            }
            Widget::Label(field) => {
                let title = text(self.surface, node);
                let title = NSString::from_str(&title);
                if field.stringValue() != title {
                    field.setStringValue(&title);
                    if !created {
                        invalidate_manual_ancestors(field);
                    }
                }
            }
            Widget::Path(path) => {
                let value = text(self.surface, node);
                let value = NSString::from_str(&value);
                let expanded = value.stringByExpandingTildeInPath();
                if path.URL().and_then(|url| url.path()).as_deref() != Some(&*expanded) {
                    path.setURL(Some(&NSURL::fileURLWithPath(&expanded)));
                    path.setToolTip(Some(&expanded));
                }
            }
            Widget::Progress(progress) => {
                let value = node.props.get("aria-valuenow").and_then(Value::as_f64);
                progress.setIndeterminate(value.is_none());
                if let Some(value) = value {
                    progress.setDoubleValue(value);
                } else {
                    unsafe { progress.startAnimation(None) };
                }
            }
            Widget::Secure(field) => field.setEnabled(!disabled(node)),
            Widget::Help(button) => {
                let help = NSString::from_str(&text(self.surface, node));
                if button.accessibilityHelp().as_deref() != Some(&*help) {
                    button.setAccessibilityHelp(Some(&help));
                }
            }
            Widget::Picker(picker) => {
                let (_, value, _) = control_value(self.surface, node, component);
                picker.update(value.as_u64().map(|v| v as usize), disabled(node));
            }
            Widget::Plans(plans) => plans.update(disabled(node)),
            Widget::Meter(meter) => {
                let m = metadata(node);
                let count = |k: &str| m[k].as_u64().unwrap_or(0);
                meter.set(count("used"), count("included"), label(node));
            }
            Widget::Chart(chart) => {
                let m = metadata(node);
                let days = m["days"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|d| Some((d[0].as_str()?.to_owned(), d[1].as_u64()?)))
                    .collect();
                let slots = m["slots"].as_u64().unwrap_or(0) as usize;
                chart.set(days, slots, label(node));
            }
            Widget::Interfaces(grid) => grid.update(node, self.surface),
            Widget::Image { view, resource, .. } => {
                let key = node.props.get("resource").and_then(Value::as_str);
                if let Some(key) = key.filter(|key| resource.borrow().as_deref() != Some(*key))
                    && let Some(cx) = self.cx.as_deref_mut()
                {
                    *resource.borrow_mut() = Some(key.to_owned());
                    load_poster(view, resource.clone(), key.to_owned(), cx);
                }
            }
        }
        let view = widget.view().retain();
        if self.of == Page::Export {
            let tip = node.props.get("title").and_then(Value::as_str).filter(|tip| !tip.is_empty());
            view.setToolTip(tip.map(NSString::from_str).as_deref());
        }
        if let Some(id) = semantic(node) {
            let desired = NSString::from_str(id);
            if created
                || NSAccessibility::accessibilityIdentifier(&*view).as_deref() != Some(&*desired)
            {
                view.setAccessibilityIdentifier(Some(&desired));
            }
        }
        if layout == "section" {
            let desired = NSString::from_str(label(node));
            if created || view.accessibilityLabel().as_deref() != Some(&*desired) {
                view.setAccessibilityLabel(Some(&desired));
            }
        }
        self.seen.insert(id);
        self.widgets.insert(id, widget);
        Some(view)
    }

    fn create(&mut self, node: &Node, component: Option<Component>) -> Widget {
        let mtm = self.scroll.mtm();
        if node.r#type == "virtual-list" {
            let (tx, rx) = async_channel::unbounded();
            let (of, id, generation) = (self.of, node.id, self.generation);
            if let Some(cx) = self.cx.as_deref_mut() {
                cx.spawn(async move |owner, cx| {
                    while let Ok(mut range) = rx.recv().await {
                        while let Ok(latest) = rx.try_recv() {
                            range = latest;
                        }
                        if owner
                            .update(cx, |owner, cx| {
                                if owner.form_node(of, generation, id).is_some() {
                                    owner.form_event(
                                        of,
                                        id,
                                        "rangechange",
                                        EventDetail {
                                            range: Some(range),
                                            ..Default::default()
                                        },
                                        cx,
                                    );
                                }
                            })
                            .is_err()
                        {
                            break;
                        }
                    }
                })
                .detach();
            }
            return Widget::Virtual(VirtualList::new(mtm, tx));
        }
        if layout(node) == "disclosureRow" {
            let (tx, rx) = async_channel::unbounded();
            let name = label(node);
            let identifier = semantic(node).unwrap_or(name);
            let control = FormControl::new(
                &ControlSpec {
                    kind: Kind::Push,
                    label: "",
                    identifier,
                    value: &Value::Null,
                    options: Vec::new(),
                    disabled: disabled(node),
                    default: false,
                    destructive: false,
                    inline: false,
                    quiet: true,
                    pull: false,
                    tint: None,
                    symbol: None,
                    glass: false,
                    well: false,
                },
                self.tokens,
                tx,
            );
            let (of, id, generation) = (self.of, node.id, self.generation);
            if let Some(cx) = self.cx.as_deref_mut() {
                cx.spawn(async move |owner, cx| {
                    while let Ok(value) = rx.recv().await {
                        if owner
                            .update(cx, |owner, cx| {
                                owner.form_control(of, generation, id, Kind::Push, value, cx);
                            })
                            .is_err()
                        {
                            break;
                        }
                    }
                })
                .detach();
            }
            return Widget::DisclosureRow(DisclosureRow::new(mtm, control));
        }
        if layout(node) == "help" {
            return Widget::Help(help_button(mtm, &text(self.surface, node)));
        }
        if component == Some(Component::SegmentedControl)
            && let Some(kind) = metadata(node)["picker"].as_str()
        {
            return self.picker(node, kind);
        }
        match component {
            Some(Component::FormGroup) => return Widget::Group(Group::new(mtm)),
            Some(Component::NumberField | Component::TextField)
                if !metadata(node)["search"].as_bool().unwrap_or(false) =>
            {
                return self.text_field(node, component == Some(Component::NumberField));
            }
            Some(Component::SecureField) => {
                let field = NSSecureTextField::new(mtm);
                field.setControlSize(NSControlSize::Regular);
                field.setFocusRingType(NSFocusRingType::None);
                field.setFont(Some(&font(text_size().base, regular())));
                field.setAccessibilityLabel(Some(&NSString::from_str(label(node))));
                field.setTranslatesAutoresizingMaskIntoConstraints(false);
                field
                    .widthAnchor()
                    .constraintEqualToConstant(st().secure_width as f64)
                    .setActive(true);
                return Widget::Secure(field);
            }
            Some(Component::ProgressRow) => {
                let progress = NSProgressIndicator::new(mtm);
                progress.setTranslatesAutoresizingMaskIntoConstraints(false);
                progress.setControlSize(NSControlSize::Regular);
                progress.setStyle(NSProgressIndicatorStyle::Bar);
                progress.setMinValue(0.);
                progress.setMaxValue(1.);
                progress.setAccessibilityLabel(Some(&NSString::from_str(label(node))));
                progress
                    .widthAnchor()
                    .constraintEqualToConstant(st().progress_width as f64)
                    .setActive(true);
                return Widget::Progress(progress);
            }
            _ => {}
        }
        let (kind, value, options) = control_value(self.surface, node, component);
        if let Some(kind) = kind {
            return self.control(node, kind, &value, options);
        }
        match layout(node) {
            "meter" => Widget::Meter(credits::Meter::new(mtm)),
            "chart" => Widget::Chart(credits::Chart::new(mtm)),
            "interfaces" => Widget::Interfaces(interfaces::Interfaces::new(
                mtm, label(node), self.generation, self.control_tx.clone(),
            )),
            "row" => {
                let meta = metadata(node);
                let badge = meta["extensionBadge"].as_str().map(|letter| {
                    (
                        letter,
                        meta["extensionCategory"].as_str().unwrap_or(""),
                        meta["extensionHero"].as_bool().unwrap_or(false),
                        meta["extensionArt"].as_str(),
                    )
                });
                Widget::Row(Row::new(
                    mtm,
                    meta["agentApp"].as_str(),
                    meta["panelPreview"].is_string() && !meta["extensionArt"].is_string(),
                    badge,
                    self.app_icon,
                ))
            }
            "backBar" => {
                let body = Pile::new(mtm, false, 0., 0., 0.);
                let line = Pile::new(mtm, true, space().sm as f64, 0., 0.);
                let line_view: Retained<NSView> = Retained::into_super(line.stack.retain());
                body.set(&[line_view]);
                Widget::Header {
                    body,
                    line,
                    space: flexible_space(mtm),
                    leading: 1,
                    always_trail: true,
                }
            }
            "header" => {
                let body = Pile::new(mtm, false, 0., row_inset(), row_inset());
                let line = Pile::new(mtm, true, row_inset(), 0., 0.);
                let line_view: Retained<NSView> = Retained::into_super(line.stack.retain());
                body.set(&[line_view]);
                Widget::Header {
                    body,
                    line,
                    space: flexible_space(mtm),
                    leading: 2,
                    always_trail: false,
                }
            }
            "headingLine" => {
                let body = Pile::new(mtm, false, 0., row_inset(), 0.);
                let line = Pile::new(mtm, true, row_inset(), 0., 0.);
                let line_view: Retained<NSView> = Retained::into_super(line.stack.retain());
                body.set(&[line_view]);
                Widget::Header {
                    body,
                    line,
                    space: flexible_space(mtm),
                    leading: 1,
                    always_trail: false,
                }
            }
            "line" => Widget::Line(HorizontalLine::new(mtm, space().sm as f64)),
            "group" => Widget::Pile(Pile::new(mtm, false, space().md as f64, 0., 0.)),
            "section" => Widget::Pile(Pile::new(mtm, false, section_spacing(), 0., 0.)),
            "note" => Widget::Pile(Pile::new(
                mtm,
                false,
                space().hair as f64,
                row_inset(),
                space().md as f64,
            )),
            "path" => {
                let path = NSPathControl::new(mtm);
                path.setFocusRingType(NSFocusRingType::None);
                path.setTranslatesAutoresizingMaskIntoConstraints(false);
                path.setPathStyle(NSPathStyle::PopUp);
                path.setEditable(false);
                path.setControlSize(NSControlSize::Regular);
                path.setAccessibilityLabel(Some(&NSString::from_str("Location")));
                path.widthAnchor()
                    .constraintLessThanOrEqualToConstant(st().path_width as f64)
                    .setActive(true);
                Widget::Path(path)
            }
            _ if layout(node) == "poster" || node.r#type == "img" => {
                let (container, view) = settings_image(mtm, node);
                Widget::Image {
                    container,
                    view,
                    resource: Rc::default(),
                }
            }
            _ if node.r#type == "text"
                || node.props.get("role").and_then(Value::as_str) == Some("status") =>
            {
                Widget::Label(text_label(mtm, self.surface, node))
            }
            _ => {
                let inset = if component == Some(Component::EmptyState) {
                    row_inset()
                } else {
                    0.
                };
                Widget::Pile(Pile::new(mtm, false, space().xs as f64, inset, inset))
            }
        }
    }

    fn control(&mut self, node: &Node, kind: Kind, value: &Value, options: Vec<Value>) -> Widget {
        let name = label(node);
        let title = if matches!(kind, Kind::Push) {
            button_title(self.surface, node)
        } else {
            name.to_owned()
        };
        let identifier = semantic(node).unwrap_or(name);
        let meta = metadata(node);
        let button_role = meta["pmKit"]["buttonRole"].as_str();
        let (of, id, generation) = (self.of, node.id, self.generation);
        let tx = self.control_tx.clone();
        let control = FormControl::new_callback(
            &ControlSpec {
                kind,
                label: if title.is_empty() { name } else { &title },
                identifier,
                value,
                options,
                disabled: disabled(node),
                default: button_role == Some("default"),
                destructive: button_role == Some("destructive"),
                inline: false,
                quiet: false,
                pull: node.props.get("data-pm-variant").and_then(Value::as_str) == Some("pulldown"),
                tint: None,
                symbol: meta["symbol"].as_str(),
                glass: false,
                well: false,
            },
            self.tokens,
            move |value| {
                let _ = tx.try_send((generation, id, kind, value));
            },
        );
        let view = control.view();
        view.setTranslatesAutoresizingMaskIntoConstraints(false);
        view.setAccessibilityLabel(Some(&NSString::from_str(name)));
        if let Some(help) = node
            .props
            .get("aria-description")
            .and_then(Value::as_str)
            .filter(|help| !help.is_empty())
        {
            view.setAccessibilityHelp(Some(&NSString::from_str(help)));
        }
        if let Some(placeholder) = meta["placeholder"].as_str() {
            control.set_placeholder(placeholder);
        }
        if layout(node) == "nameButton"
            && let Some(button) = view.downcast_ref::<NSButton>()
        {
            button.setBordered(false);
            button.setAlignment(NSTextAlignment::Left);
            button.setRefusesFirstResponder(true);
            // A name, not a dimmed control: the row's title in label ink.
            button.setContentTintColor(Some(&NSColor::labelColor()));
        }
        if layout(node) == "tweakMenu"
            && let Some(menu) = view.downcast_ref::<NSPopUpButton>()
        {
            menu.setBordered(false);
            if let Some(cell) = menu.cell().and_then(|cell| cell.downcast::<NSPopUpButtonCell>().ok()) {
                cell.setArrowPosition(NSPopUpArrowPosition::NoArrow);
            }
            menu.setToolTip(Some(&NSString::from_str(name)));
            menu.setControlSize(NSControlSize::Small);
            menu.setContentTintColor(Some(&NSColor::secondaryLabelColor()));
            if let Some(face) = menu.itemAtIndex(0)
                && let Some(image) = NSImage::imageWithSystemSymbolName_accessibilityDescription(
                    &NSString::from_str("ellipsis"),
                    Some(&NSString::from_str(name)),
                )
            {
                let cfg = unsafe {
                    NSImageSymbolConfiguration::configurationWithPointSize_weight_scale(
                        text_size().xs as f64,
                        NSFontWeightSemibold,
                        NSImageSymbolScale::Small,
                    )
                };
                face.setImage(image.imageWithSymbolConfiguration(&cfg).as_deref());
                menu.setImagePosition(NSCellImagePosition::ImageOnly);
            }
            constraints(&[
                menu.widthAnchor().constraintEqualToConstant(20.),
                menu.heightAnchor().constraintEqualToConstant(20.),
            ]);
        }
        if layout(node) == "detailChevron"
            && let Some(button) = view.downcast_ref::<NSButton>()
        {
            button.setBordered(false);
            button.setTitle(&NSString::from_str(""));
            button.setImagePosition(NSCellImagePosition::ImageOnly);
            if let Some(image) = NSImage::imageWithSystemSymbolName_accessibilityDescription(
                &NSString::from_str("chevron.right"),
                Some(&NSString::from_str(name)),
            ) {
                let cfg = unsafe {
                    NSImageSymbolConfiguration::configurationWithPointSize_weight_scale(
                        text_size().xs as f64,
                        NSFontWeightSemibold,
                        NSImageSymbolScale::Small,
                    )
                };
                button.setImage(image.imageWithSymbolConfiguration(&cfg).as_deref());
            }
            button.setContentTintColor(Some(&NSColor::tertiaryLabelColor()));
            constraints(&[
                button.widthAnchor().constraintEqualToConstant(20.),
                button.heightAnchor().constraintEqualToConstant(20.),
            ]);
        }
        // What a row does, as its symbol alone: its tip and its name say it.
        if layout(node) == "rowAction"
            && let Some(button) = view.downcast_ref::<NSButton>()
        {
            button.setBordered(false);
            button.setTitle(&NSString::from_str(""));
            button.setImagePosition(NSCellImagePosition::ImageOnly);
            button.setContentTintColor(Some(&NSColor::secondaryLabelColor()));
            let side = pm_shell::scale().metrics.hit as f64;
            constraints(&[
                button.widthAnchor().constraintEqualToConstant(side),
                button.heightAnchor().constraintEqualToConstant(side),
            ]);
        }
        // A filter field's width is its line's (`line_frames`).
        if layout(node) != "filterField" && matches!(kind, Kind::Search | Kind::Slider) {
            view.widthAnchor()
                .constraintEqualToConstant(st().filter_width as f64)
                .setActive(true);
        }
        Widget::Control(control)
    }

    fn text_field(&mut self, node: &Node, number: bool) -> Widget {
        let slot = Rc::new(NativeTextSlot::new_form(
            self.scroll,
            label(node),
            &field_value(node),
            number,
            metadata(node)["stepper"].as_bool().unwrap_or(false),
        ));
        if let Some(placeholder) = metadata(node)["placeholder"].as_str() {
            slot.set_placeholder(placeholder);
        }
        // Its panel hears Return in it (a preset's name): the sheet's own
        // button must not.
        let keys = node.listeners.contains_key("keydown");
        slot.set_host_navigation(keys);
        let field = slot.form_view();
        field.setTranslatesAutoresizingMaskIntoConstraints(false);
        field
            .widthAnchor()
            .constraintEqualToConstant(if number { 98. } else { 190. })
            .setActive(true);
        let (tx, rx) = async_channel::unbounded();
        slot.on_event(Rc::new(move || {
            let _ = tx.try_send(());
        }));
        let weak = Rc::downgrade(&slot);
        let (of, id, generation) = (self.of, node.id, self.generation);
        if let Some(cx) = self.cx.as_deref_mut() {
            cx.spawn(async move |owner, cx| {
                while rx.recv().await.is_ok() {
                    let Some(slot) = weak.upgrade() else { break };
                    for event in slot.take_events() {
                        if owner
                            .update(cx, |owner, cx| {
                                owner.form_text(of, generation, id, &slot, event, cx);
                            })
                            .is_err()
                        {
                            return;
                        }
                    }
                }
            })
            .detach();
        }
        let container = if let Some(unit) = node.props.get("unit").and_then(Value::as_str) {
            let label = NSTextField::labelWithString(&NSString::from_str(unit), field.mtm());
            label.setTranslatesAutoresizingMaskIntoConstraints(false);
            label.setFont(Some(&font(text_size().xs, regular())));
            label.setTextColor(Some(&NSColor::secondaryLabelColor()));
            let with_unit = Pile::new(field.mtm(), true, space().xs as f64, 0., 0.);
            with_unit.set(&[field.retain(), (label.as_ref() as &NSView).retain()]);
            Retained::into_super(with_unit.stack)
        } else {
            field.retain()
        };
        Widget::Text { slot, container }
    }
}

fn button_title(surface: &Surface, node: &Node) -> String {
    let content = text(surface, node);
    if content.is_empty() {
        label(node).to_owned()
    } else {
        content
    }
}

fn text(surface: &Surface, node: &Node) -> String {
    if node.children.is_empty() {
        return node.text.clone();
    }
    node.children
        .iter()
        .filter_map(|id| surface.node(*id))
        .map(|child| text(surface, child))
        .collect()
}

fn control_value(
    surface: &Surface,
    node: &Node,
    component: Option<Component>,
) -> (Option<Kind>, Value, Vec<Value>) {
    let mut value = node.props.get("value").cloned().unwrap_or(Value::Null);
    let mut options = Vec::new();
    let kind = match component {
        Some(Component::PopUpButton) => {
            options = metadata(node)["pmKit"]["menu"]
                .as_array()
                .or_else(|| node.props.get("options").and_then(Value::as_array))
                .cloned()
                .unwrap_or_default();
            Kind::Popup
        }
        Some(Component::SegmentedControl) => {
            for (index, child) in node
                .children
                .iter()
                .filter_map(|id| surface.node(*id))
                .enumerate()
            {
                options.push(json!({"label": label(child), "v": index}));
                if child.props.get("aria-checked") == Some(&Value::Bool(true)) {
                    value = json!(index);
                }
            }
            Kind::Segmented
        }
        Some(Component::Switch) => Kind::Switch,
        Some(Component::ColourWell) => Kind::Well,
        Some(Component::Slider) => {
            options.push(json!({
                "min": node.props.get("min"),
                "max": node.props.get("max"),
                "step": node.props.get("step"),
            }));
            Kind::Slider
        }
        Some(Component::TextField) if metadata(node)["search"] == Value::Bool(true) => Kind::Search,
        Some(Component::PushButton) => Kind::Push,
        _ if node.r#type == "button" => Kind::Push,
        _ => return (None, value, options),
    };
    (Some(kind), value, options)
}

fn text_label(
    mtm: objc2::MainThreadMarker,
    surface: &Surface,
    node: &Node,
) -> Retained<NSTextField> {
    let heading = node.props.get("role").and_then(Value::as_str) == Some("heading");
    let style = layout(node);
    let title = NSString::from_str(&node.text);
    let nowrap = node
        .props
        .get("style")
        .and_then(|style| style.get("whiteSpace"))
        .and_then(Value::as_str)
        == Some("nowrap");
    // Row titles sit beside controls. A wrapping label has no intrinsic
    // width, so the spacer can take all its drawable width on a later pass.
    let row_copy = node.parent.and_then(|id| surface.node(id)).filter(|copy| {
        layout(copy) == "copy"
            && copy.children.first() == Some(&node.id)
            && copy
                .parent
                .and_then(|id| surface.node(id))
                .is_some_and(|row| layout(row) == "row")
    });
    let row_title = row_copy.is_some();
    // A row title that is words to read (`wrapTitle`) wraps, at most so many
    // lines, and its last line ends in an ellipsis; it yields width to the
    // row's controls, which keep theirs (`hold_width`).
    let field = if let Some(lines) = row_copy.and_then(wrap_title).filter(|_| !heading) {
        let field = NSTextField::wrappingLabelWithString(&title, mtm);
        field.setSelectable(false);
        field.setMaximumNumberOfLines(lines as isize);
        field.setLineBreakMode(NSLineBreakMode::ByWordWrapping);
        if let Some(cell) = field.cell() {
            cell.setTruncatesLastVisibleLine(true);
        }
        field.setContentCompressionResistancePriority_forOrientation(
            NSLayoutPriorityDefaultLow,
            NSLayoutConstraintOrientation::Horizontal,
        );
        field
    } else if nowrap || row_title || heading || style == "value" {
        let field = NSTextField::labelWithString(&title, mtm);
        field.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        // An error keeps its words; a row's title holds against its
        // controls, which give way first (`give_way`).
        field.setContentCompressionResistancePriority_forOrientation(
            if style == "error" {
                NSLayoutPriorityDefaultHigh + 1.
            } else {
                NSLayoutPriorityDefaultHigh - 1.
            },
            NSLayoutConstraintOrientation::Horizontal,
        );
        field
    } else {
        NSTextField::wrappingLabelWithString(&title, mtm)
    };
    field.setTranslatesAutoresizingMaskIntoConstraints(false);
    if heading {
        field.setFont(Some(&font(text_size().base, st().heading_weight)));
    } else {
        let size = if matches!(style, "footer" | "secondary" | "error") {
            text_size().xs
        } else {
            text_size().base
        };
        field.setFont(Some(&font(size, regular())));
    }
    if style == "value" {
        // A row's own value, beside its button: a long file name keeps both
        // its ends.
        field.setTextColor(Some(&NSColor::secondaryLabelColor()));
        field.setAlignment(NSTextAlignment::Right);
        field.setLineBreakMode(NSLineBreakMode::ByTruncatingMiddle);
    } else if style == "error" {
        field.setTextColor(Some(&NSColor::systemRedColor()));
    } else if heading || matches!(style, "footer" | "secondary" | "mutedHeading") {
        // A group's name over its card stays quiet: the rows carry the page.
        field.setTextColor(Some(&NSColor::secondaryLabelColor()));
    }
    field
}

fn settings_image(
    mtm: objc2::MainThreadMarker,
    node: &Node,
) -> (Retained<NSView>, Retained<NSImageView>) {
    let image_view = NSImageView::new(mtm);
    image_view.setTranslatesAutoresizingMaskIntoConstraints(false);
    let glyph = layout(node) == "glyph";
    let symbol = metadata(node)["symbol"].as_str().unwrap_or("film");
    let image = NSImage::imageWithSystemSymbolName_accessibilityDescription(
        &NSString::from_str(symbol),
        node.props
            .get("alt")
            .and_then(Value::as_str)
            .map(NSString::from_str)
            .as_deref(),
    );
    if glyph {
        image_view.setImage(image.as_deref());
        image_view.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
        constraints(&[
            image_view
                .widthAnchor()
                .constraintEqualToConstant(text_size().base as f64),
            image_view
                .heightAnchor()
                .constraintEqualToConstant(text_size().base as f64),
        ]);
        let container: Retained<NSView> = (image_view.as_ref() as &NSView).retain();
        return (container, image_view);
    }

    framed_image(mtm, image_view, image, 100., 56.)
}

fn framed_image(
    mtm: objc2::MainThreadMarker,
    image_view: Retained<NSImageView>,
    image: Option<Retained<NSImage>>,
    width: f64,
    height: f64,
) -> (Retained<NSView>, Retained<NSImageView>) {
    // Shared frame for project posters and installed panels
    // (`Outer R = Inner R + Padding` via `Radii::nested`), dynamic hairline
    // border via `SettingsCard`, and a clean placeholder glyph until loaded.
    let radius = pm_shell::scale()
        .radius
        .nested(st().group_radius, st().row_inset) as f64;
    let frame = SettingsCard::new(mtm, radius);

    let configured = image.and_then(|img| {
        let cfg = unsafe {
            NSImageSymbolConfiguration::configurationWithPointSize_weight_scale(
                st().poster_symbol as f64,
                NSFontWeightRegular,
                NSImageSymbolScale::Medium,
            )
        };
        img.imageWithSymbolConfiguration(&cfg)
    });
    image_view.setImage(configured.as_deref());
    image_view.setContentTintColor(Some(&NSColor::tertiaryLabelColor()));
    image_view.setImageScaling(NSImageScaling::ScaleNone);
    image_view.setWantsLayer(true);
    if let Some(layer) = image_view.layer() {
        layer.setCornerRadius((radius - 0.5).max(0.));
        layer.setMasksToBounds(true);
    }

    frame.addSubview(&image_view);
    constraints(&[
        frame.widthAnchor().constraintEqualToConstant(width),
        frame.heightAnchor().constraintEqualToConstant(height),
        image_view
            .leadingAnchor()
            .constraintEqualToAnchor_constant(&frame.leadingAnchor(), 0.5),
        image_view
            .trailingAnchor()
            .constraintEqualToAnchor_constant(&frame.trailingAnchor(), -0.5),
        image_view
            .topAnchor()
            .constraintEqualToAnchor_constant(&frame.topAnchor(), 0.5),
        image_view
            .bottomAnchor()
            .constraintEqualToAnchor_constant(&frame.bottomAnchor(), -0.5),
    ]);
    let container: Retained<NSView> = Retained::into_super(frame);
    (container, image_view)
}

fn load_poster(
    view: &NSImageView,
    resource: Rc<std::cell::RefCell<Option<String>>>,
    key: String,
    cx: &mut Context<Controller>,
) {
    let view = objc2::rc::Weak::from(view);
    cx.spawn(async move |_, cx| {
        let requested = key.clone();
        let bytes = cx
            .background_executor()
            .spawn(async move { std::fs::read(crate::media_thumbs::resolve(&requested)?).ok() })
            .await;
        if resource.borrow().as_deref() == Some(&key)
            && let (Some(view), Some(bytes)) = (view.load(), bytes)
        {
            let data = NSData::with_bytes(&bytes);
            if let Some(image) = NSImage::initWithData(NSImage::alloc(), &data) {
                view.setContentTintColor(None);
                view.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
                view.setImage(Some(&image));
            }
        }
    })
    .detach();
}

fn field_value(node: &Node) -> String {
    match node.props.get("value") {
        Some(Value::String(value)) => value.clone(),
        Some(Value::Number(value)) => number_facts(node).text(value.as_f64().unwrap_or_default()),
        _ => String::new(),
    }
}

impl Controller {
    fn form_node(&self, of: Page, generation: u64, id: Id) -> Option<&Node> {
        let publication = self.builtins.form(of)?.publication.as_ref()?;
        (publication.generation == generation).then_some(())?;
        publication.surface.node(id)
    }

    fn form_control(
        &mut self,
        of: Page,
        generation: u64,
        id: Id,
        kind: Kind,
        value: Value,
        cx: &mut Context<Self>,
    ) {
        let Some(node) = self.form_node(of, generation, id) else {
            return;
        };
        match kind {
            Kind::Push => self.form_event(of, id, "click", EventDetail::default(), cx),
            Kind::Segmented => {
                if let Some(&child) = value
                    .as_u64()
                    .and_then(|index| node.children.get(index as usize))
                {
                    self.form_event(of, child, "click", EventDetail::default(), cx);
                }
            }
            Kind::Search => self.form_event(of, id,
                "input",
                EventDetail {
                    value: Some(value),
                    ..Default::default()
                },
                cx,
            ),
            _ => self.form_event(of, id,
                "change",
                EventDetail {
                    value: Some(value),
                    ..Default::default()
                },
                cx,
            ),
        }
    }

    fn form_text(
        &mut self,
        of: Page,
        generation: u64,
        id: Id,
        slot: &NativeTextSlot,
        event: TextEvent,
        cx: &mut Context<Self>,
    ) {
        let Some(node) = self.form_node(of, generation, id) else {
            return;
        };
        let number = Component::of(node) == Some(Component::NumberField);
        let (event, value) = match event {
            TextEvent::Changed(value) => ("input", json!(value)),
            TextEvent::Committed(value) if number => {
                let Ok(value) = value.trim().parse::<f64>() else {
                    return;
                };
                ("change", json!(value))
            }
            TextEvent::Committed(value) => ("change", json!(value)),
            TextEvent::Submitted(_) => {
                let key = EventDetail { key: Some("Enter".into()), ..Default::default() };
                return self.form_event(of, id, "keydown", key, cx);
            }
            TextEvent::Key(key @ ("tab" | "backtab")) => {
                if let Some(window) = slot.native_view().window() {
                    if key == "tab" {
                        window.selectNextKeyView(None);
                    } else {
                        window.selectPreviousKeyView(None);
                    }
                }
                return;
            }
            TextEvent::Key(key @ ("up" | "down" | "shiftUp" | "shiftDown")) if number => {
                let facts = number_facts(node);
                let value = crate::v4_view::arrow_step(&slot.value(), facts, key);
                slot.replace_value(&facts.text(value));
                ("change", json!(value))
            }
            _ => return,
        };
        self.form_event(of, id,
            event,
            EventDetail {
                value: Some(value),
                ..Default::default()
            },
            cx,
        );
    }

    pub(super) fn form_event(
        &mut self,
        of: Page,
        id: Id,
        event: &str,
        detail: EventDetail,
        cx: &mut Context<Self>,
    ) {
        let Some(runtime) = self.builtins.runtime.clone() else {
            return;
        };
        let Some(p) = self
            .builtins
            .form(of)
            .and_then(|form| form.publication.as_ref())
        else {
            return;
        };
        let Some(node) = p.surface.node(id).filter(|node| !disabled(node)) else {
            return;
        };
        let (generation, revision, semantic) = (p.generation, p.surface.revision(), semantic(node));
        let listen = node.listeners.contains_key(event);
        let binding = node
            .props
            .get("binding")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let ticket = if listen {
            runtime.queue_activation(
                of.panel(), generation, revision, id, semantic, event, detail, false,
            )
        } else if event == "change"
            && let (Some(binding), Some(value)) = (binding, detail.value)
        {
            runtime.write(of.panel(), &binding, value)
        } else {
            return;
        };
        cx.spawn(async move |this, cx| {
            if let Ok(ticket) = ticket {
                if let Err(error) = ticket.await {
                    eprintln!("{}: {error}", of.panel());
                }
                let _ = this.update(cx, |owner, cx| owner.drain_builtins(cx));
            }
        })
        .detach();
    }
}

/// The visual picker in `node` (a row's trailing part).
fn picker_in(surface: &Surface, node: &Node) -> Option<pm_surface::Id> {
    if metadata(node)["picker"].is_string() {
        return Some(node.id);
    }
    node.children
        .iter()
        .filter_map(|id| surface.node(*id))
        .find_map(|child| picker_in(surface, child))
}

define_class!(
    /// ⓘ beside a row's title: hovering it opens the row's explanation after
    /// a beat, with the lightest trackpad tick (as Radian's tips do), and
    /// leaving closes it; a click opens or closes it too. The explanation is
    /// the button's accessibility help.
    #[unsafe(super(NSButton))]
    #[thread_kind = MainThreadOnly]
    #[name = "PMSettingsHelpButton"]
    #[ivars = HelpState]
    struct HelpButton;

    impl HelpButton {
        #[unsafe(method(mouseEntered:))]
        fn entered(&self, _: &NSEvent) {
            self.schedule();
        }
        /// Movement over ⓘ also counts as arriving (an event that entered
        /// without an entry, as a window coming forward under a still pointer).
        #[unsafe(method(mouseMoved:))]
        fn moved(&self, _: &NSEvent) {
            if !self.ivars().waiting.get() && !self.shown() {
                self.schedule();
            }
        }
        #[unsafe(method(mouseExited:))]
        fn exited(&self, _: &NSEvent) {
            self.ivars().waiting.set(false);
            unsafe {
                let _: () = msg_send![objc2::class!(NSObject), cancelPreviousPerformRequestsWithTarget: self, selector: objc2::sel!(reveal:), object: std::ptr::null::<objc2::runtime::AnyObject>()];
            }
            if self.ivars().hovered.replace(false) {
                self.close();
            }
        }
        /// The pointer rested on ⓘ.
        #[unsafe(method(reveal:))]
        fn reveal(&self, _: *mut objc2::runtime::AnyObject) {
            self.ivars().waiting.set(false);
            if self.shown() {
                return;
            }
            self.ivars().hovered.set(true);
            self.open();
            NSHapticFeedbackManager::defaultPerformer().performFeedbackPattern_performanceTime(
                NSHapticFeedbackPattern::Alignment,
                NSHapticFeedbackPerformanceTime::Now,
            );
        }
        #[unsafe(method(toggle:))]
        fn toggle(&self, _: *mut objc2::runtime::AnyObject) {
            self.ivars().hovered.set(false);
            if self.shown() { self.close() } else { self.open() }
        }
    }
);

#[derive(Default)]
struct HelpState {
    popover: std::cell::RefCell<Option<Retained<NSPopover>>>,
    /// The popover was opened by hovering, so leaving closes it.
    hovered: std::cell::Cell<bool>,
    /// A reveal is scheduled.
    waiting: std::cell::Cell<bool>,
}

/// How long the pointer rests on ⓘ before its explanation opens.
const HELP_DELAY: f64 = 0.3;

impl HelpButton {
    /// The explanation opens once the pointer has rested on ⓘ.
    fn schedule(&self) {
        self.ivars().waiting.set(true);
        unsafe {
            let _: () = msg_send![self, performSelector: objc2::sel!(reveal:), withObject: std::ptr::null::<objc2::runtime::AnyObject>(), afterDelay: HELP_DELAY];
        }
    }
    fn shown(&self) -> bool {
        self.ivars()
            .popover
            .borrow()
            .as_ref()
            .is_some_and(|p| p.isShown())
    }
    fn open(&self) {
        if let Some(text) = self.accessibilityHelp() {
            *self.ivars().popover.borrow_mut() = Some(show_help(self, &text));
        }
    }
    fn close(&self) {
        if let Some(popover) = self.ivars().popover.borrow_mut().take() {
            // Closing a popover this button opened, from its own handler.
            unsafe { popover.performClose(None) };
        }
    }
}

/// ⓘ: a borderless button with the system's info symbol (AppKit draws it in
/// a real control) that shows the row's explanation.
pub(crate) fn help_button(mtm: objc2::MainThreadMarker, help: &str) -> Retained<NSButton> {
    let image = NSImage::imageWithSystemSymbolName_accessibilityDescription(
        &NSString::from_str("info.circle"),
        Some(&NSString::from_str("More Info")),
    )
    .and_then(|image| {
        image.imageWithSymbolConfiguration(
            &NSImageSymbolConfiguration::configurationWithPointSize_weight_scale(
                text_size().sm as f64,
                unsafe { NSFontWeightRegular },
                NSImageSymbolScale::Medium,
            ),
        )
    });
    let button: Retained<HelpButton> = unsafe {
        msg_send![super(HelpButton::alloc(mtm).set_ivars(HelpState::default())), initWithFrame: objc2_foundation::NSRect::ZERO]
    };
    let button: Retained<NSButton> = Retained::into_super(button);
    button.setImage(image.as_deref());
    button.setImagePosition(NSCellImagePosition::ImageOnly);
    button.setBordered(false);
    unsafe {
        button.setTarget(Some(&button));
        button.setAction(Some(objc2::sel!(toggle:)));
    }
    button.setContentTintColor(Some(&NSColor::tertiaryLabelColor()));
    button.setTranslatesAutoresizingMaskIntoConstraints(false);
    button.setAccessibilityLabel(Some(&NSString::from_str("More Info")));
    button.setAccessibilityHelp(Some(&NSString::from_str(help)));
    track_pointer(&button, NSTrackingAreaOptions::MouseMoved | NSTrackingAreaOptions::ActiveAlways);
    button
}

/// The explanation in a transient popover under its ⓘ. The text is
/// measured at its width up front (a wrapping label has no size of its own
/// until it is laid out, and the popover would open empty).
fn show_help(anchor: &NSButton, text: &NSString) -> Retained<NSPopover> {
    let width = st().help_width as f64;
    let pad = pm_shell::scale().space.lg as f64;
    let mtm = anchor.mtm();
    let label = NSTextField::wrappingLabelWithString(text, mtm);
    label.setFont(Some(&font(text_size().sm, regular())));
    let size = label.cell().map_or(NSSize::new(width, 20.), |cell| {
        cell.cellSizeForBounds(objc2_foundation::NSRect::new(
            NSPoint::new(0., 0.),
            NSSize::new(width, 10_000.),
        ))
    });
    let size = NSSize::new(size.width.min(width).ceil(), size.height.ceil());
    label.setFrame(objc2_foundation::NSRect::new(NSPoint::new(pad, pad), size));
    // The system's popover material under the text: the glass alone lets
    // the row beneath read through it.
    let content = NSVisualEffectView::initWithFrame(
        NSVisualEffectView::alloc(mtm),
        objc2_foundation::NSRect::new(
            NSPoint::new(0., 0.),
            NSSize::new(size.width + 2. * pad, size.height + 2. * pad),
        ),
    );
    content.setMaterial(NSVisualEffectMaterial::Popover);
    content.setBlendingMode(NSVisualEffectBlendingMode::BehindWindow);
    content.setState(NSVisualEffectState::Active);
    content.addSubview(&label);
    let controller = NSViewController::new(mtm);
    controller.setView(&content);
    let popover = NSPopover::new(mtm);
    popover.setBehavior(NSPopoverBehavior::Transient);
    popover.setContentSize(content.frame().size);
    popover.setContentViewController(Some(&controller));
    popover.showRelativeToRect_ofView_preferredEdge(
        anchor.bounds(),
        anchor,
        objc2_foundation::NSRectEdge::MaxY,
    );
    popover
}

define_class!(
    /// Sends the picked option's index.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "PMSettingsPicker"]
    #[ivars = async_channel::Sender<Value>]
    struct PickerTarget;

    impl PickerTarget {
        #[unsafe(method(choose:))]
        fn choose(&self, sender: &NSButton) {
            let _ = self.ivars().try_send(json!(sender.tag()));
        }
    }
);

/// A visual picker: each option its picture over its name; the chosen one
/// ringed, its name in the label colour.
struct Picker {
    stack: Retained<NSStackView>,
    buttons: Vec<Retained<NSButton>>,
    kind: String,
    options: Vec<String>,
    names: Vec<String>,
    selected: Option<Option<usize>>,
    _target: Retained<PickerTarget>,
}

impl Picker {
    fn update(&mut self, selected: Option<usize>, disabled: bool) {
        for button in &self.buttons {
            button.setEnabled(!disabled);
        }
        if self.selected == Some(selected) {
            return;
        }
        self.selected = Some(selected);
        for (i, button) in self.buttons.iter().enumerate() {
            let on = selected == Some(i);
            button.setImage(previews::image(&self.kind, &self.options[i], on).as_deref());
            let font = if on {
                font(text_size().xs, st().heading_weight)
            } else {
                font(text_size().xs, regular())
            };
            let colour = if on {
                NSColor::labelColor()
            } else {
                NSColor::secondaryLabelColor()
            };
            let attributes =
                objc2_foundation::NSDictionary::<NSString, objc2::runtime::AnyObject>::from_slices(
                    &[unsafe { NSFontAttributeName }, unsafe {
                        NSForegroundColorAttributeName
                    }],
                    &[font.as_ref(), colour.as_ref()],
                );
            // The attributes are a font and a colour, as AppKit expects.
            let title = unsafe {
                objc2_foundation::NSAttributedString::new_with_attributes(
                    &NSString::from_str(&self.names[i]),
                    &attributes,
                )
            };
            button.setAttributedTitle(&title);
            // A radio button's value is a number: 1 chosen, 0 not.
            unsafe {
                button.setAccessibilityValue(Some(&objc2_foundation::NSNumber::new_bool(on)))
            };
        }
    }
}

impl Render<'_, '_> {
    fn picker(&mut self, node: &Node, kind: &str) -> Widget {
        let mtm = self.scroll.mtm();
        let (tx, rx) = async_channel::unbounded();
        let (of, id, generation) = (self.of, node.id, self.generation);
        let forward = |rx: async_channel::Receiver<Value>, cx: &mut Context<Controller>| {
            cx.spawn(async move |owner, cx| {
                while let Ok(value) = rx.recv().await {
                    if owner
                        .update(cx, |owner, cx| {
                            owner.form_control(of, generation, id, Kind::Segmented, value, cx);
                        })
                        .is_err()
                    {
                        break;
                    }
                }
            })
            .detach();
        };
        // Plans are cards in the Settings card anatomy, not picture tiles.
        if kind == "plans" {
            let options = node
                .children
                .iter()
                .filter_map(|id| self.surface.node(*id))
                .map(|child| label(child).to_owned())
                .collect();
            // Nested inside the group card by the row's inset.
            let radius = self.tokens.radius.nested(st().group_radius, st().row_inset) as f64;
            let plans = plans::Plans::new(mtm, label(node), options, radius, tx);
            if let Some(cx) = self.cx.as_deref_mut() {
                forward(rx, cx);
            }
            plans.update(disabled(node));
            return Widget::Plans(plans);
        }
        let target: Retained<PickerTarget> =
            unsafe { msg_send![super(PickerTarget::alloc(mtm).set_ivars(tx)), init] };
        let stack = NSStackView::new(mtm);
        stack.setOrientation(NSUserInterfaceLayoutOrientation::Horizontal);
        stack.setAlignment(NSLayoutAttribute::Top);
        // The options share the row's width in equal columns, each picture
        // centred in its own: as much air on the left as on the right.
        stack.setDistribution(NSStackViewDistribution::FillEqually);
        stack.setSpacing(space().lg as f64);
        stack.setEdgeInsets(NSEdgeInsets {
            top: space().sm as f64,
            left: 0.,
            bottom: space().hair as f64,
            right: 0.,
        });
        stack.setTranslatesAutoresizingMaskIntoConstraints(false);
        stack.setAccessibilityRole(Some(unsafe { NSAccessibilityRadioGroupRole }));
        stack.setAccessibilityLabel(Some(&NSString::from_str(label(node))));
        let mut buttons = vec![];
        let mut options = vec![];
        let mut names = vec![];
        for (i, child) in node
            .children
            .iter()
            .filter_map(|id| self.surface.node(*id))
            .enumerate()
        {
            // A segment's id ends with its option's ("…:dark").
            let option = semantic(child)
                .and_then(|id| id.rsplit(':').next())
                .unwrap_or_default();
            let name = label(child).to_owned();
            let button = unsafe {
                NSButton::buttonWithTitle_target_action(
                    &NSString::from_str(&name),
                    Some(&target),
                    Some(objc2::sel!(choose:)),
                    mtm,
                )
            };
            button.setBordered(false);
            button.setImagePosition(NSCellImagePosition::ImageAbove);
            button.setImageScaling(NSImageScaling::ScaleNone);
            button.setTag(i as isize);
            button.setAccessibilityRole(Some(unsafe { NSAccessibilityRadioButtonRole }));
            button.setAccessibilityLabel(Some(&NSString::from_str(&name)));
            stack.addArrangedSubview(&button);
            buttons.push(button);
            options.push(option.to_owned());
            names.push(name);
        }
        if let Some(cx) = self.cx.as_deref_mut() {
            forward(rx, cx);
        }
        let mut picker = Picker {
            stack,
            buttons,
            kind: kind.to_owned(),
            options,
            names,
            selected: None,
            _target: target,
        };
        let (_, value, _) = control_value(self.surface, node, Some(Component::SegmentedControl));
        picker.update(value.as_u64().map(|v| v as usize), disabled(node));
        Widget::Picker(picker)
    }
}

/// A filter field fits its whole placeholder: "Search panels & effects"
/// was cut to "Search mods" at the old fixed least width.
#[cfg(test)]
#[::core::prelude::v1::test]
fn a_search_field_fits_its_placeholder() {
    let font = NSFont::systemFontOfSize(NSFont::systemFontSize());
    let long = placeholder_least("Search panels & effects", &font);
    assert!(long > 180., "{long}");
    assert!(long > placeholder_least("Search", &font));
    assert_eq!(placeholder_least("", &font), FILTER_LEAST);
}

#[cfg(test)]
mod tests {
    use super::{FILTER_LEAST, line_frames};
    use objc2_foundation::NSSize;

    /// Settings › Mods & Extensions: the search runs the card's width (its
    /// line is pinned to the page column, as the cards are), and the Type
    /// pop-up beside it ends flush with the card's trailing edge.
    #[test]
    fn a_settings_filter_field_runs_the_card_width() {
        let card = 560.;
        let (field, popup, gap) = (NSSize::new(FILTER_LEAST, 22.), NSSize::new(112., 20.), 8.);
        let alone = line_frames(&[field], Some(0), false, NSSize::new(card, 22.), gap);
        assert_eq!((alone[0].origin.x, alone[0].size.width), (0., card));

        let both = line_frames(&[field, popup], Some(0), false, NSSize::new(card, 22.), gap);
        assert_eq!(both[0].origin.x, 0.);
        assert_eq!(both[0].size.width, card - gap - popup.width);
        assert_eq!(both[1].origin.x + both[1].size.width, card);
        assert_eq!(both[1].size.width, popup.width);
        // Each centred on the line.
        assert_eq!((both[0].origin.y, both[1].origin.y), (0., 1.));

        // Narrower than both at their least: the field keeps its least and
        // the pop-up, last, gives way; it never runs past the card.
        let narrow = line_frames(&[field, popup], Some(0), false, NSSize::new(200., 22.), gap);
        assert_eq!(narrow[0].size.width, FILTER_LEAST);
        assert_eq!(narrow[1].origin.x + narrow[1].size.width, 200.);

        // A file's name beside its button (Export's Save As) has no least
        // width: a long one is cut and the button stays whole.
        let name = NSSize::new(400., 16.);
        let saved = line_frames(&[name, popup], Some(0), true, NSSize::new(300., 22.), gap);
        assert_eq!(saved[0].size.width, 300. - gap - popup.width);
        assert_eq!(saved[1].size.width, popup.width);
    }

    /// A line without a filter keeps its children at their own widths from
    /// the leading edge (a button beside its size).
    #[test]
    fn a_settings_line_without_a_filter_keeps_its_widths() {
        let sizes = [NSSize::new(60., 16.), NSSize::new(90., 22.)];
        let frames = line_frames(&sizes, None, false, NSSize::new(400., 22.), 8.);
        assert_eq!((frames[0].origin.x, frames[0].size.width), (0., 60.));
        assert_eq!((frames[1].origin.x, frames[1].size.width), (68., 90.));
    }
}
