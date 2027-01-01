//! Where in the window the Comment tool marks, and where it lets go.
use crate::layout::Rect;
use std::cell::{Cell, RefCell};

#[derive(Default)]
pub(super) struct CommentGround {
    pub agent: Cell<Option<Rect>>,
    pub list: Cell<Option<Rect>>,
    pub pins: RefCell<Vec<Rect>>,
}
impl CommentGround {
    /// The crosshair and its Escape hint go together. The Comments list and
    /// the docked Agent have their own pointers and help tags.
    pub fn crosshair(&self, x: f32, y: f32, option: bool) -> bool {
        !self.list.get().is_some_and(|r| r.contains(x, y)) && !self.agent_takes(x, y, option)
    }

    /// Route the whole gesture at mouse-down. A pin above the Agent panel
    /// still opens its thread without pressing the control underneath.
    /// `option`: ⌥ is held, which marks the panel itself.
    pub fn agent_takes(&self, x: f32, y: f32, option: bool) -> bool {
        self.agent.get().is_some_and(|r| r.contains(x, y))
            && !option
            && !self.pins.borrow().iter().any(|pin| pin.contains(x, y))
    }

    /// The tool is put down.
    pub fn clear(&self) {
        self.agent.set(None);
        self.pins.borrow_mut().clear();
    }
}

impl super::Host {
    pub(crate) fn set_comment_agent(&self, bounds: Option<Rect>) {
        self.comment_ground.agent.set(bounds);
    }
    pub fn set_comment_pins(&self, pins: Vec<Rect>) {
        *self.comment_ground.pins.borrow_mut() = pins;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn comment_list_owns_hover_only_inside_its_visible_bounds() {
        let tool = CommentGround::default();
        let list = Rect { x: 200., y: 110., w: 300., h: 340. };
        let inspector = Rect { x: 200., y: 80., w: 300., h: 220. };
        tool.list.set(Some(inspector.intersection(list)));
        assert!(tool.crosshair(230., 90., false));
        assert!(!tool.crosshair(200., 110., false));
        assert!(!tool.crosshair(499., 299., false));
        assert!(tool.crosshair(230., 300., false));
        assert!(tool.crosshair(500., 140., false));
        tool.list.set(None);
        assert!(tool.crosshair(230., 140., false));
    }

    #[test]
    fn the_docked_agent_keeps_presses_unless_option_marks_it() {
        let tool = CommentGround::default();
        tool.agent.set(Some(Rect { x: 200., y: 80., w: 300., h: 500. }));
        assert!(tool.agent_takes(200., 80., false));
        assert!(tool.agent_takes(490., 570., false));
        assert!(!tool.agent_takes(490., 570., true));
        assert!(!tool.agent_takes(500., 570., false));
        tool.pins.borrow_mut().push(Rect { x: 480., y: 560., w: 24., h: 24. });
        assert!(!tool.agent_takes(490., 570., false));
        tool.agent.set(None);
        assert!(!tool.agent_takes(200., 80., false));
    }
}
