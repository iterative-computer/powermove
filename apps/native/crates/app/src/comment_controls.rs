//! A comment recording's controls: how long it has run, how loud the
//! microphone hears, and Clear Drawing, Discard and Done. In a window of its
//! own at the viewer's foot, so none of it is in the recording.
use crate::comments::CommentsSurface;
use gpui::{prelude::*, *};
use pm_design::{Text, Tokens};
use pm_shell::kit::{Button, Kit, Recipes, ink};
use pm_shell::motion::Motion;

const SIZE: Size<f32> = Size { width: 324., height: 44. };
/// Above the viewer's lower edge.
const FOOT: f32 = 12.;
const BARS: usize = 28;

struct Controls {
    comments: WeakEntity<CommentsSurface>,
    motion: Motion<u64>,
    tokens: Tokens,
    _gone: [Subscription; 2],
}

/// Opens them over `parent`, whose viewer is `viewer` in the screen's points.
/// They go by themselves when the recording ends.
pub(crate) fn open(
    comments: &Entity<CommentsSurface>,
    parent: AnyWindowHandle,
    viewer: Bounds<Pixels>,
    tokens: Tokens,
    cx: &mut App,
) {
    let comments = comments.clone();
    cx.defer(move |cx| {
        let at = point(
            viewer.center().x - px(SIZE.width / 2.),
            viewer.bottom() - px(SIZE.height + FOOT),
        );
        let mut options = WindowOptions::new()
            .kind(WindowKind::PopUp)
            .window_bounds(Some(WindowBounds::Windowed(Bounds::new(at, size(px(SIZE.width), px(SIZE.height))))))
            .titlebar(None);
        options = crate::gpui_system::see_through(options);
        options.parent = Some(parent);
        // Wayland places a popup by an anchor on its parent surface.
        // A plain popup would be a second top-level window behind the editor.
        #[cfg(target_os = "linux")]
        if let Ok(Some(anchor)) = parent.update(cx, |_, window, _| {
            use raw_window_handle::{HasWindowHandle, RawWindowHandle};
            let handle = HasWindowHandle::window_handle(window).ok()?;
            if !matches!(handle.as_raw(), RawWindowHandle::Wayland(_)) {
                return None;
            }
            let margin = window.outer_margin();
            let local = viewer.origin - window.bounds().origin + point(margin.left, margin.top);
            Some(Bounds::new(local, viewer.size))
        }) {
            use gpui::popup::{PopupAnchor, PopupGravity, PopupOptions};
            let popup = PopupOptions::new(parent, anchor)
                .anchor(PopupAnchor::Bottom)
                .gravity(PopupGravity::Top)
                .offset(point(px(0.), px(-FOOT)));
            options = options.kind(WindowKind::AnchoredPopup(popup));
        }
        // Space, the arrows and the rest stay the editor's.
        options.focus = false;
        let _ = cx.open_window(options, move |window, cx| {
            pm_shell::popover_frame(window, &tokens);
            // The same review runs behind other apps, where a pop-up hides.
            #[cfg(all(debug_assertions, target_os = "macos"))]
            if crate::comment_recording::silent() {
                let over = move |cx: &mut App| {
                    let window = parent.update(cx, |_, w, _| pm_shell::os_window(w)).ok()??;
                    Some(window.windowNumber())
                };
                window.defer(cx, move |window, cx| {
                    let own = pm_shell::os_window(window);
                    if let (Some(own), Some(over)) = (own, over(cx)) {
                        own.setHidesOnDeactivate(false);
                        own.orderWindow_relativeTo(objc2_app_kit::NSWindowOrderingMode::Above, over);
                    }
                });
            }
            cx.new(|cx| Controls {
                _gone: [
                    cx.observe_in(&comments, window, |_, comments, window, cx| {
                        if comments.read(cx).recording().is_none() {
                            window.remove_window();
                        }
                        cx.notify();
                    }),
                    cx.observe_release_in(&comments, window, |_, _, window, _| window.remove_window()),
                ],
                comments: comments.downgrade(),
                motion: Motion::default(),
                tokens,
            })
        });
    });
}

/// `0:07`, `1:05`.
pub(crate) fn clock(seconds: f64) -> String {
    let s = seconds.max(0.) as u64;
    format!("{}:{:02}", s / 60, s % 60)
}

impl Render for Controls {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.motion.frame(window);
        let t = self.tokens.clone();
        let kit = Kit::new(&t, &self.motion, |s: &mut Self| &mut s.motion, window, cx);
        let comments = self.comments.clone();
        let act = move |f: fn(&mut CommentsSurface, &mut Context<CommentsSurface>)| {
            let comments = comments.clone();
            move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
                let _ = comments.update(cx, f);
            }
        };
        let (seconds, levels, drawn) = self
            .comments
            .upgrade()
            .and_then(|c| c.read(cx).recording().map(|(s, l, d)| (s, l.to_vec(), d)))
            .unwrap_or_default();
        let quiet = BARS.saturating_sub(levels.len());
        let bars = (0..BARS).map(|i| {
            let level = if i < quiet { 0. } else { levels[levels.len() + i - BARS] };
            div()
                .w(px(2.))
                .h(px(2. + 18. * level))
                .rounded_full()
                .bg(ink(t.colors.text, 0.35 + 0.5 * level))
        });
        div()
            .id("comment-recording")
            .when(cfg!(target_os = "linux"), |d| {
                d.bg(rgb(t.colors.floating))
                    .rounded(px(t.radius.md + t.space.sm))
                    .border_1()
                    .border_color(rgb(t.colors.separator))
            })
            .debug_selector(|| "comment.recording".into())
            .role(Role::Dialog)
            .aria_label("Recording")
            .size_full()
            .flex()
            .items_center()
            .gap(px(t.space.sm))
            .pl(px(t.space.lg))
            .pr(px(t.space.sm))
            .font_family(pm_design::TEXT_FONT)
            .text_color(rgb(t.colors.text))
            .child(div().flex_none().size(px(8.)).rounded_full().bg(rgb(t.colors.danger)))
            .child(div().flex_none().w(px(34.)).text_role(&t, Text::Label).child(clock(seconds)))
            .child(
                div().flex_1().min_w_0().h(px(22.)).flex().items_center().justify_center().gap(px(2.)).children(bars),
            )
            .when(drawn, |d| {
                d.child(
                    kit.icon_button("recording-clear", "eraser", "Clear Drawing", false)
                        .on_click(act(|c, cx| c.clear_ink(cx))),
                )
            })
            .child(
                kit.destructive_icon_button("recording-discard", "trash", "Discard Recording")
                    .on_click(act(CommentsSurface::ask_discard_recording)),
            )
            .child(
                kit.button("recording-done", "Done", Button::Primary, None, None)
                    .on_click(act(CommentsSurface::finish_recording)),
            )
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_recordings_time_is_minutes_and_seconds() {
        assert_eq!([0., 7.9, 65., 300.].map(super::clock), ["0:00", "0:07", "1:05", "5:00"]);
    }
}
