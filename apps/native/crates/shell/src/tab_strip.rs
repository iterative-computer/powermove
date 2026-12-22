//! A panel stack's tabs: what one is made of and how its title is drawn, at
//! rest in its header (`view.rs`) and carried by the pointer (`still_drag.rs`).
use gpui::prelude::*;
use gpui::{AbsoluteLength, Div, Edges, FontWeight, Rgba, SharedString, Window, div, px};
use pm_design::{Tokens, tab};

/// From a tab's end to where its title stops while the close button shows.
const CLOSE_ROOM: f32 = tab::CLOSE_PAD + tab::CLOSE + tab::GAP;

#[derive(Clone)]
pub(super) struct TabFace {
    pub id: String,
    pub title: SharedString,
    pub icon: Option<SharedString>,
    pub badge: Option<SharedString>,
    /// Width of the icon, the title and the badge together.
    pub content: f32,
    pub ink: Rgba,
    pub size: f32,
    pub weight: FontWeight,
}
impl TabFace {
    /// The tab's own width: its content with the same room at both ends.
    pub fn width(&self) -> f32 {
        self.content + 2. * tab::PAD
    }
    /// Whether a tab `drawn` wide can't show the whole title.
    pub fn cut(&self, drawn: f32) -> bool {
        self.content > drawn - tab::PAD - tab::CLOSE_PAD
    }
    /// The icon, title and badge in a row, at their own width.
    pub fn content(&self, t: &Tokens, w: &mut Window) -> Div {
        div()
            .flex_none()
            .flex()
            .items_center()
            .gap(px(t.space.xs))
            .whitespace_nowrap()
            .font_family(pm_design::TEXT_FONT)
            .font_weight(self.weight)
            .text_size(px(self.size))
            .text_color(self.ink)
            .children(
                self.icon
                    .as_ref()
                    .map(|icon| super::header_icon(icon, t, w)),
            )
            .child(self.title.clone())
            .children(
                self.badge
                    .as_ref()
                    .map(|badge| super::header_badge(badge, t)),
            )
    }
    /// The content inside a tab `drawn` wide. It never moves: where it has
    /// no room, or the close button shows over its end (`close`, 0 to 1),
    /// the end fades out.
    pub fn inside(&self, drawn: f32, close: f32, t: &Tokens, w: &mut Window) -> Div {
        // A cut title's fade is room enough: it runs on nearly to the end.
        let rest = if self.content > drawn - 2. * tab::PAD {
            tab::CLOSE_PAD
        } else {
            tab::PAD
        };
        let right = rest + (CLOSE_ROOM - rest) * close;
        let hidden = self.content - (drawn - tab::PAD - right);
        div()
            .absolute()
            .top_0()
            .bottom_0()
            .left(px(tab::PAD))
            .right(px(right))
            .flex()
            .items_center()
            .overflow_hidden()
            .when(hidden > 0., |d| {
                d.overflow_fade(fade_right((hidden * 4.).min(tab::FADE)))
            })
            .child(self.content(t, w))
    }
}

pub(super) fn fade_right(by: f32) -> Edges<AbsoluteLength> {
    fade_sides(0., by)
}
pub(super) fn fade_sides(left: f32, right: f32) -> Edges<AbsoluteLength> {
    Edges {
        left: px(left).into(),
        right: px(right).into(),
        top: px(0.).into(),
        bottom: px(0.).into(),
    }
}

/// A header's tabs as last drawn: what a drag picks them up from.
#[derive(Clone)]
pub(super) struct Strip {
    pub tabs: Vec<TabFace>,
    /// Where the first tab starts from the panel's left edge, unscrolled.
    pub left: f32,
    pub viewport: f32,
    /// The part of the viewport no tool of the panel stands in.
    pub free: f32,
    pub offset: f32,
    /// How much of the viewport the tabs, or the lone title, take now.
    pub drawn: f32,
    /// A lone panel's title is no tab yet: where one drawn with its title in
    /// the same place would start.
    pub lone: Option<f32>,
    /// The header's own colour.
    pub ground: u32,
}
