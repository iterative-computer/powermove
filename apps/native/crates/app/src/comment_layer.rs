//! Comments on the interface itself. The Comment tool takes a click or a
//! drag anywhere in the editor window (`pm_shell`'s `comment_press`); this
//! says which panel and control it was on, finds them again later, and shows
//! the comments' own surface (`comments::Scope::Interface`) in a clear window
//! over the editor's, because AppKit's controls and the toolbar stand above
//! what the editor window draws.
use crate::comments::{CommentsSurface, kept_place};
use crate::session::Controller;
use gpui::{prelude::*, *};
use pm_kernel::CommentPlace;
#[cfg(target_os = "macos")]
use pm_shell::os_window;
use std::time::Duration;

/// How often the layer looks where its window is and whether it is wanted.
const TICK: Duration = Duration::from_millis(100);
/// A control larger than this share of its panel is the panel's ground.
const GROUND: f32 = 0.5;

pub(crate) struct Layer {
    comments: WeakEntity<CommentsSurface>,
    /// It has the pointer and the keyboard: a card is open in it.
    taking: bool,
    _gone: Subscription,
    _changes: Subscription,
    _tick: Task<()>,
}
impl Render for Layer {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().children(self.comments.upgrade())
    }
}
impl Layer {
    /// Over its editor window exactly, and out of the pointer's way unless a
    /// card is open.
    fn follow(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(comments) = self.comments.upgrade() else { return };
        let taking = !comments.read(cx).lets_through();
        #[cfg(not(target_os = "macos"))]
        {
            let _ = window;
            self.taking = taking;
        }
        #[cfg(target_os = "macos")]
        self.follow_parent(taking, window);
    }
    #[cfg(target_os = "macos")]
    fn follow_parent(&mut self, taking: bool, window: &Window) {
        let Some(own) = os_window(window) else { return };
        // A child that hides as its app stops being active takes the editor
        // window with it. This one only ever stands over the editor: it stays.
        if own.hidesOnDeactivate() {
            own.setHidesOnDeactivate(false);
        }
        own.setIgnoresMouseEvents(!taking);
        let Some(parent) = own.parentWindow() else { return };
        if own.frame() != parent.frame() {
            own.setFrame_display(parent.frame(), true);
        }
        if std::mem::replace(&mut self.taking, taking) == taking {
            return;
        }
        // The keyboard goes with the card, within this app only.
        if taking && parent.isKeyWindow() {
            own.makeKeyWindow();
        } else if !taking && own.isKeyWindow() {
            parent.makeKeyWindow();
        }
    }
}

/// Only the visible part of the Comments list owns the pointer's help.
fn comment_list(c: &Controller, cx: &App) -> Option<pm_shell::layout::Rect> {
    let bounds = c.builtins.views.get("inspector")?.read(cx).semantic_bounds("inspector:comments")?;
    let panel = c.shell.as_ref()?.upgrade()?.read(cx).panel_rect("inspector")?;
    Some(panel.intersection(pm_shell::layout::Rect {
        x: bounds.origin.x.into(),
        y: bounds.origin.y.into(),
        w: bounds.size.width.into(),
        h: bounds.size.height.into(),
    }))
}

/// Opens, moves or closes the layer of `controller`'s window, as its tool and
/// its comments want.
fn sync(controller: &WeakEntity<Controller>, cx: &mut App) {
    let Some(controller) = controller.upgrade() else { return };
    let c = controller.read(cx);
    let commenting = c.tool == "toolComment" && !c.home_shown() && c.session.is_some();
    let writing = [&c.builtins.interface_comments, &c.builtins.comments].into_iter().flatten()
        .any(|comments| comments.read(cx).engaged());
    let list = if commenting { comment_list(c, cx) } else { None };
    let (was, tokens) = {
        let host = c.host.borrow();
        let was = host.commenting();
        host.set_commenting(commenting, writing, list);
        (was, host.tokens.clone())
    };
    let (parent, layer, shell) = (c.builtins.comment_parent, c.builtins.comment_layer, c.shell.clone());
    let Some(comments) = c.builtins.interface_comments.clone() else { return };
    if was != commenting
        && let Some(shell) = shell
    {
        // Its pointer changes.
        let _ = shell.update(cx, |_, cx| cx.notify());
    }
    // Nothing stands above what the window draws but its own bar; comments
    // on the interface itself are the Mac's for now.
    let wanted = cfg!(target_os = "macos") && (commenting || comments.read(cx).engaged());
    if let Some(layer) = layer {
        let shown = layer.update(cx, |layer, window, cx| {
            if wanted && layer.comments.upgrade().is_some() {
                layer.follow(window, cx);
                return true;
            }
            layer.follow(window, cx);
            window.remove_window();
            false
        });
        match shown {
            Ok(true) => {
                comments.update(cx, |c, cx| c.set_tokens(tokens, cx));
                return;
            }
            shown => {
                controller.update(cx, |c, _| c.builtins.comment_layer = None);
                comments.update(cx, |c, _| c.layer_closed());
                if shown.is_ok() {
                    return;
                }
            }
        }
    }
    if let (true, Some(parent)) = (wanted, parent) {
        comments.update(cx, |c, cx| c.set_tokens(tokens, cx));
        let opened = open(&controller, &comments, parent, cx);
        if let Some(layer) = opened {
            let _ = layer.update(cx, |layer, window, cx| layer.follow(window, cx));
        }
        controller.update(cx, |c, _| c.builtins.comment_layer = opened);
    }
}

fn open(
    controller: &Entity<Controller>,
    comments: &Entity<CommentsSurface>,
    parent: AnyWindowHandle,
    cx: &mut App,
) -> Option<WindowHandle<Layer>> {
    let bounds = parent.update(cx, |_, window, _| window.bounds()).ok()?;
    let mut options = WindowOptions::new()
        .kind(WindowKind::PopUp)
        .window_bounds(Some(WindowBounds::Windowed(bounds)))
        .titlebar(None);
    options = crate::gpui_system::see_through(options);
    options.parent = Some(parent);
    options.focus = false;
    let (controller, comments) = (controller.downgrade(), comments.clone());
    cx.open_window(options, move |window, cx| {
        #[cfg(target_os = "macos")]
        if let Some(own) = os_window(window) {
            own.setOpaque(false);
            own.setBackgroundColor(Some(&objc2_app_kit::NSColor::clearColor()));
            own.setHasShadow(false);
            own.setIgnoresMouseEvents(true);
        }
        cx.new(|cx| Layer {
            taking: false,
            _gone: cx.observe_release_in(&comments, window, |_, _, window, _| window.remove_window()),
            _changes: {
                let controller = controller.clone();
                cx.observe(&comments, move |_, _, cx| {
                    let controller = controller.clone();
                    cx.defer(move |cx| sync(&controller, cx));
                    cx.notify();
                })
            },
            _tick: cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor().timer(TICK).await;
                    if this.upgrade().is_none() {
                        return;
                    }
                    cx.update(|cx| sync(&controller, cx));
                }
            }),
            comments: comments.downgrade(),
        })
    })
    .ok()
}

impl Controller {
    /// The Comment tool, Home or an interface comment changed.
    pub(crate) fn sync_comment_layer(&self, cx: &mut Context<Self>) {
        let this = cx.entity().downgrade();
        cx.defer(move |cx| sync(&this, cx));
    }
    /// `interfaceComment.drag` and `.mark`, from the window's own monitor.
    #[cfg(target_os = "macos")]
    pub(crate) fn interface_comment(&mut self, name: &str, args: &[serde_json::Value], cx: &mut Context<Self>) {
        let area: Option<Vec<f64>> = args.first().and_then(|v| serde_json::from_value(v.clone()).ok());
        let Some(&[x, y, w, h]) = area.as_deref() else { return };
        let area = [x, y, w, h];
        let Some(comments) = self.builtins.interface_comments.clone() else { return };
        let picture = self.builtins.comments.clone();
        if name == "drag" {
            cx.defer(move |cx| comments.update(cx, |c, cx| c.mark(Some(area), cx)));
            return;
        }
        // AppKit's own control there, by its name and bounds.
        let native = args.get(1).and_then(|v| v.as_str()).map(|label| {
            let area = args.get(2).and_then(|v| serde_json::from_value(v.clone()).ok());
            (label.to_owned(), area.unwrap_or(area_of([x, y])))
        });
        let (window, click) = {
            let host = self.host.borrow();
            (host.window.clone(), host.take_comment_click())
        };
        let this = cx.entity();
        cx.defer(move |cx| {
            if w == 0. && h == 0.
                && let Some(id) = comments.read(cx).pin_at([x, y], cx)
            {
                comments.update(cx, |c, cx| c.show(id, cx));
                return;
            }
            // The list of comments and the button that turns the tool off
            // keep their clicks.
            if let Some(click) = click
                && control_at(&this, area, cx).is_some_and(|(id, ..)| id.is_some_and(|id| own_control(&id)))
            {
                cx.spawn(async move |_| pm_shell::click_through(&window, &click)).detach();
                return;
            }
            // One comment is written at a time.
            if let Some(picture) = picture {
                if picture.read(cx).writing(cx) {
                    comments.update(cx, |c, cx| {
                        c.mark(None, cx);
                        c.unfinished(cx);
                    });
                    return;
                }
                picture.update(cx, |c, cx| c.close(cx));
            }
            comments.update(cx, |c, cx| c.begin_at(area, native, cx));
        });
    }
    #[cfg(not(target_os = "macos"))]
pub(crate) fn interface_comment(&mut self, _: &str, _: &[serde_json::Value], _: &mut Context<Self>) {}
}

/// The comment feature's own controls: the list's rows and buttons, and the
/// Agent's Comment button.
fn own_control(id: &str) -> bool {
    id.starts_with("comment") || id == "agent-comment"
}

/// The control in a panel at a click, by its id, name and bounds.
fn control_at(
    controller: &Entity<Controller>,
    area: [f64; 4],
    cx: &App,
) -> Option<(Option<String>, String, Bounds<Pixels>)> {
    let c = controller.read(cx);
    let at = [(area[0] + area[2] / 2.) as f32, (area[1] + area[3] / 2.) as f32];
    let (panel, _, rect) = c.shell.as_ref()?.upgrade()?.read(cx).region_at(at, cx)?;
    let (id, name, bounds) = c.builtins.views.get(&panel)?.read(cx).comment_target(point(px(at[0]), px(at[1])))?;
    let share = f32::from(bounds.size.width) * f32::from(bounds.size.height) / (rect.w * rect.h).max(1.);
    (share <= GROUND).then_some((id, name, bounds))
}
fn area_of(at: [f64; 2]) -> [f64; 4] {
    [at[0], at[1], 0., 0.]
}
fn numbers(b: Bounds<Pixels>) -> [f64; 4] {
    [b.origin.x, b.origin.y, b.size.width, b.size.height].map(|v| f64::from(f32::from(v)))
}

/// `gizmo::Host::place_at` for a controller.
pub(crate) fn place_at(
    controller: &Entity<Controller>,
    area: [f64; 4],
    native: Option<(String, [f64; 4])>,
    cx: &App,
) -> Option<(CommentPlace, [f64; 4])> {
    let at = [(area[0] + area[2] / 2.) as f32, (area[1] + area[3] / 2.) as f32];
    let (panel, panel_name, rect) = controller.read(cx).shell.as_ref()?.upgrade()?.read(cx).region_at(at, cx)?;
    let clicked = area[2] == 0. && area[3] == 0.;
    let (control, control_name, marked) = match control_at(controller, area, cx).filter(|_| clicked) {
        Some((id, name, bounds)) => {
            let name = Some(name).filter(|n| !n.trim().is_empty()).or(native.map(|(label, _)| label));
            (id, name, numbers(bounds))
        }
        None => match native.filter(|_| clicked) {
            Some((label, bounds)) => (None, Some(label), bounds),
            None => (None, None, area),
        },
    };
    let size = [f64::from(rect.w), f64::from(rect.h)];
    let place = CommentPlace {
        panel,
        panel_name,
        control,
        control_name,
        area: [marked[0] - f64::from(rect.x), marked[1] - f64::from(rect.y), marked[2], marked[3]],
        size,
    };
    Some((place, marked))
}
/// `gizmo::Host::placed` for a controller: the control where it is now, else
/// its place in the panel.
pub(crate) fn placed(controller: &Entity<Controller>, place: &CommentPlace, cx: &App) -> Option<[f64; 4]> {
    let c = controller.read(cx);
    let rect = c.shell.as_ref()?.upgrade()?.read(cx).region(&place.panel)?;
    let panel = [rect.x, rect.y, rect.w, rect.h].map(f64::from);
    let control = place.control.as_deref().and_then(|id| {
        let bounds = numbers(c.builtins.views.get(&place.panel)?.read(cx).control_bounds(id)?);
        // Scrolled out of its panel it is nowhere to point at.
        let [x, y] = [bounds[0] + bounds[2] / 2., bounds[1] + bounds[3] / 2.];
        ((panel[0]..panel[0] + panel[2]).contains(&x) && (panel[1]..panel[1] + panel[3]).contains(&y))
            .then_some(bounds)
    });
    Some(control.unwrap_or_else(|| kept_place(place, panel)))
}
/// `gizmo::Host::window_still` for a controller: the window server's picture
/// of its window, whose pixels are read later, off the main thread.
#[cfg(target_os = "macos")]
pub(crate) fn still(controller: &Entity<Controller>, cx: &App) -> Option<crate::gizmo::Still> {
    let number = u32::try_from(controller.read(cx).host.borrow().window.windowNumber()).ok()?;
    let picture = pm_shell::window_capture::picture(number, None, false)?;
    Some(std::sync::Arc::new(move || {
        let full = pm_shell::window_capture::pixels(&picture)?;
        let most = crate::comment_attach::STILL_WIDTH * 2;
        if full.width() <= most {
            return Some(full);
        }
        let height = (u64::from(full.height()) * u64::from(most) / u64::from(full.width())).max(1) as u32;
        Some(image::imageops::resize(&full, most, height, image::imageops::FilterType::Triangle))
    }))
}
#[cfg(not(target_os = "macos"))]
pub(crate) fn still(_: &Entity<Controller>, _: &App) -> Option<crate::gizmo::Still> {
    None
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_comments_own_controls_keep_their_clicks() {
        for id in ["comment:abc", "comment-status:abc", "comments:agent", "agent-comment"] {
            assert!(super::own_control(id), "{id}");
        }
        assert!(!super::own_control("agent-send"));
    }
}
