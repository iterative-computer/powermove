//! Where the project and page tabs stand when they have more or less room
//! than they need, on both platforms.
use super::shared::{TAB_CLEAR, TAB_GAP, TAB_LEADING, TAB_TOOLS};

const EDGE_FADE: f64 = 18.;
pub(super) const DRAG_EDGE: f64 = 24.;
const DRAG_STEP: f64 = 10.;
pub(super) const WHEEL_STEP: f64 = 18.;

#[derive(Clone, Copy, Debug)]
pub(super) struct TabLayout {
    pub document: f64,
    pub viewport: f64,
    pub menu: bool,
}

impl TabLayout {
    pub fn room(window: f64, tools: f64, leading: f64, control: f64) -> f64 {
        (window / 2.
            - tools.max(TAB_TOOLS) / 2.
            - TAB_CLEAR
            - leading.max(TAB_LEADING)
            - 2. * (control + TAB_GAP))
            .max(0.)
            .floor()
    }

    pub fn new(widths: impl Iterator<Item = f64>, room: f64, control: f64) -> Self {
        let document = (widths.map(|width| width + TAB_GAP).sum::<f64>() - TAB_GAP).max(0.);
        let menu = document > room && room > control + TAB_GAP;
        let viewport = if menu { room - control - TAB_GAP } else { room };
        Self {
            document,
            viewport: viewport.min(document),
            menu,
        }
    }

    pub fn limit(self) -> f64 {
        (self.document - self.viewport).max(0.)
    }

    pub fn fade(self, offset: f64) -> (f64, f64) {
        let edge = EDGE_FADE.min(self.viewport / 2.);
        (
            offset.clamp(0., edge),
            (self.limit() - offset).clamp(0., edge),
        )
    }

    /// The offset that shows the tab `width` wide at `left`.
    pub fn reveal(self, offset: f64, left: f64, width: f64) -> f64 {
        let right = left + width;
        let inset = EDGE_FADE.min(((self.viewport - width) / 2.).max(0.));
        let offset = if left < offset + inset {
            left - inset
        } else if right > offset + self.viewport - inset {
            right - self.viewport + inset
        } else {
            offset
        };
        offset.clamp(0., self.limit())
    }

    pub fn drag_step(self, x: f64) -> f64 {
        let edge = DRAG_EDGE.min(self.viewport / 2.);
        if edge <= 0. || self.limit() <= 0. {
            return 0.;
        }
        if x < edge {
            -DRAG_STEP * ((edge - x) / edge).clamp(0., 1.)
        } else {
            DRAG_STEP * ((x - (self.viewport - edge)) / edge).clamp(0., 1.)
        }
    }
}

pub(super) fn wheel_delta(precise: bool, x: f64, y: f64) -> f64 {
    let delta = if x != 0. { x } else { y };
    delta * if precise { 1. } else { WHEEL_STEP }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn three_tabs_fit_at_their_own_widths() {
        let room = TabLayout::room(1512., 300., 92., 28.);
        let layout = TabLayout::new([80., 100., 140.].into_iter(), room, 28.);
        assert_eq!(layout.viewport, 328.);
        assert_eq!(layout.document, layout.viewport);
        assert!(!layout.menu);
        assert_eq!(layout.fade(0.), (0., 0.));
    }

    #[test]
    fn twelve_tabs_fade_only_where_the_list_continues() {
        let room = TabLayout::room(1512., 300., 92., 28.);
        let layout = TabLayout::new([100.; 12].into_iter(), room, 28.);
        assert!(layout.menu);
        assert_eq!(
            layout.viewport + 28. + TAB_GAP,
            room,
            "leave room for the pinned menu"
        );
        assert_eq!(layout.document, 1244.);
        assert_eq!(layout.fade(0.), (0., EDGE_FADE));
        let offset = layout.reveal(0., 5. * 104., 100.);
        assert_eq!(layout.fade(offset), (EDGE_FADE, EDGE_FADE));
        assert_eq!(layout.reveal(offset, 4. * 104., 100.), offset);
    }

    #[test]
    fn thirty_tabs_can_reach_the_last_active_tab_under_the_same_width_limit() {
        let room = TabLayout::room(1512., 300., 92., 28.);
        let layout = TabLayout::new([100.; 30].into_iter(), room, 28.);
        let offset = layout.reveal(0., 29. * 104., 100.);
        assert_eq!(layout.document, 3116.);
        assert_eq!(offset + layout.viewport, layout.document);
        assert_eq!(layout.fade(offset), (EDGE_FADE, 0.));
        assert_eq!(layout.reveal(offset, 0., 100.), 0.);
        let far_edge = 92. + 2. * (28. + TAB_GAP) + layout.viewport + 28. + TAB_GAP;
        assert_eq!(far_edge, 1512. / 2. - 300. / 2. - TAB_CLEAR);
    }

    #[test]
    fn wheel_reuses_precise_deltas_and_scales_mouse_steps() {
        assert_eq!(wheel_delta(true, -0.25, 0.), -0.25);
        assert_eq!(wheel_delta(true, 1.25, -3.), 1.25);
        assert_eq!(wheel_delta(false, 0., -2.), -2. * WHEEL_STEP);
    }

    #[test]
    fn edge_drag_speed_ramps_toward_both_edges() {
        let layout = TabLayout::new([100.; 12].into_iter(), 360., 28.);
        assert_eq!(layout.drag_step(layout.viewport / 2.), 0.);
        assert_eq!(layout.drag_step(DRAG_EDGE / 2.), -DRAG_STEP / 2.);
        assert_eq!(
            layout.drag_step(layout.viewport - DRAG_EDGE / 2.),
            DRAG_STEP / 2.
        );
    }
}
