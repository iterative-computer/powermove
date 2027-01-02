//! The frame of the windows beside the editors: Settings, Tasks, the log. The
//! editor's corners, edges and shadow, and a bar where the window says it has
//! one. GPUI puts it round every window that brings none
//! (`App::set_window_frame`).
use super::{
    MARGIN, REACH, edges,
    tabs::Inks,
    title_bar::{GAP, SIDE, button_kind, height, press_button},
    window_corners, window_shadow, window_tiling,
};
use crate::{
    kit::{Kit, key},
    motion::Motion,
    symbol::{Weight, symbol},
};
use gpui::{prelude::*, *};
use pm_design::Tokens;

pub fn frame(app_id: &str) -> WindowFrame {
    WindowFrame {
        app_id: app_id.to_owned(),
        margin: px(MARGIN),
        reach: px(REACH[0]),
        build: |titlebar, window, cx| {
            let frame = cx.new(|cx| {
                cx.observe_window_activation(window, |_, _, cx| cx.notify()).detach();
                cx.observe_button_layout_changed(window, |_, _, cx| cx.notify()).detach();
                cx.observe_window_bounds(window, |_, _, cx| cx.notify()).detach();
                Frame { titlebar, motion: Motion::default(), focus: cx.focus_handle(), held: false }
            });
            if window.focused(cx).is_none() {
                let focus = frame.read(cx).focus.clone();
                window.focus(&focus, cx);
            }
            frame.into()
        },
    }
}

struct Frame {
    titlebar: Option<TitlebarOptions>,
    motion: Motion<u64>,
    focus: FocusHandle,
    /// The left button is down where the window can be taken.
    held: bool,
}

fn layout(cx: &App) -> WindowButtonLayout {
    cx.button_layout().unwrap_or_else(WindowButtonLayout::linux_default)
}

/// How far the buttons over a window's content reach in from its left and from
/// its right, with the air of the window's side after them too. 0 where there
/// are none, or the desktop has them on a bar of its own.
pub fn buttons_reach(window: &Window, cx: &App) -> [f32; 2] {
    if window.window_decorations() == Decorations::Server {
        return [0.; 2];
    }
    let sides = layout(cx);
    [sides.left, sides.right].map(|side| {
        let shown = side.into_iter().flatten().filter(|button| button_kind(*button, window).is_some());
        match shown.count() as f32 {
            0. => 0.,
            n => 2. * SIDE + n * crate::tokens().metrics.control + (n - 1.) * GAP,
        }
    })
}

impl Frame {
    fn buttons(
        &self,
        side: &[Option<WindowButton>],
        kit: &Kit,
        inks: &Inks,
        t: &Tokens,
        window: &Window,
    ) -> Div {
        let buttons = side.iter().flatten().filter_map(|button| {
            let (id, glyph, tip) = button_kind(*button, window)?;
            let (button, radius) = (*button, t.metrics.control / 2.);
            let color = if kit.hovered(key(id)) > 0.5 { inks.text } else { inks.secondary };
            let d = div()
                .id(id)
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .size(px(t.metrics.control))
                .rounded(px(radius))
                .role(gpui::Role::Button)
                .aria_label(tip)
                .tooltip(kit.tooltip(tip))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(move |_, window, cx| {
                    if !press_button(button, window) {
                        window.request_close(cx);
                    }
                });
            Some(kit.wash(d, key(id), radius).child(symbol(glyph, 14., Weight::Medium, color, window)))
        });
        div().absolute().top_0().h(px(height(t))).flex().items_center().gap(px(GAP)).children(buttons)
    }
}

/// Ctrl+W closes this window, and Ctrl+Q quits: the Mac has both from its menu
/// bar, whichever window is in front.
fn pressed(event: &KeyDownEvent, window: &mut Window, cx: &mut App) {
    if event.keystroke.modifiers != Modifiers::control() {
        return;
    }
    match event.keystroke.key.as_str() {
        "w" => window.request_close(cx),
        "q" => super::quit(&cx.to_async()),
        _ => return,
    }
    cx.stop_propagation();
}

impl Render for Frame {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.motion.frame(window);
        let content = window.framed();
        // A desktop that frames every window itself.
        if window.window_decorations() == Decorations::Server {
            return div().size_full().track_focus(&self.focus).on_key_down(pressed).children(content).into_any_element();
        }
        let t = crate::tokens();
        let inks = Inks::of(&t, window.is_window_active());
        let kit = Kit::new(&t, &self.motion, |frame: &mut Self| &mut frame.motion, window, cx);
        let tiling = window_tiling(window);
        let corners = window_corners(&t, tiling, window);
        let rounded = |mut d: Div| {
            d.style().corner_radii = CornersRefinement {
                top_left: Some(corners.top_left.into()),
                top_right: Some(corners.top_right.into()),
                bottom_right: Some(corners.bottom_right.into()),
                bottom_left: Some(corners.bottom_left.into()),
            };
            d.absolute().inset_0()
        };
        let high = px(height(&t));
        // A bar above the content, or only its buttons over it. None on a full
        // screen.
        let titlebar = self.titlebar.as_ref().filter(|_| !window.is_fullscreen());
        let above = titlebar.filter(|bar| !bar.appears_transparent);
        let title = above.and_then(|bar| bar.title.clone()).map(|title| {
            div()
                .absolute()
                .top_0()
                .w_full()
                .h(high)
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(t.typography.label))
                .font_weight(FontWeight(t.typography.medium_weight as f32))
                .text_color(rgb(inks.text))
                .child(title)
        });
        let sides = titlebar.map(|_| {
            let sides = layout(cx);
            [
                self.buttons(&sides.left, &kit, &inks, &t, window).left(px(SIDE)),
                self.buttons(&sides.right, &kit, &inks, &t, window).right(px(SIDE)),
            ]
        });
        div()
            .relative()
            .size_full()
            .track_focus(&self.focus)
            .on_key_down(pressed)
            .child(
                rounded(div())
                    .bg(rgb(t.colors.window))
                    .when(tiling != Tiling::tiled(), |d| d.shadow(window_shadow(&t, window.is_window_active()))),
            )
            .child(
                // What nothing in the content takes of the top moves the window.
                rounded(div())
                    .overflow_hidden()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, e: &MouseDownEvent, window, _| {
                            let on = e.position.y < high && !window.default_prevented();
                            this.held = on && e.click_count == 1;
                            if on && e.click_count == 2 && window.is_resizable() {
                                window.zoom_window();
                            }
                        }),
                    )
                    .on_mouse_move(cx.listener(|this, e: &MouseMoveEvent, window, _| {
                        if std::mem::take(&mut this.held) && e.dragging() {
                            window.start_window_move();
                        }
                    }))
                    .children(title)
                    .child(
                        div()
                            .absolute()
                            .inset_0()
                            .when(above.is_some(), |d| d.top(high))
                            .children(content),
                    )
                    .children(sides.into_iter().flatten()),
            )
            .children(edges(tiling, window))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::frame;
    use gpui::{Context, IntoElement, Render, TestAppContext, Window, div};

    struct Page;
    impl Render for Page {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
        }
    }
    #[gpui::test]
    fn quit_is_heard_in_a_window_beside_the_editors(cx: &mut TestAppContext) {
        let quits = std::rc::Rc::new(std::cell::Cell::new(0));
        let seen = quits.clone();
        crate::set_quit_hook(move || seen.set(seen.get() + 1));
        cx.update(|cx| cx.set_window_frame(frame("test")));
        let window = cx.add_window(|_, _| Page);
        cx.run_until_parked();
        cx.simulate_keystrokes(window.into(), "q shift-ctrl-q ctrl-q");
        assert_eq!(quits.get(), 1);
    }
}
