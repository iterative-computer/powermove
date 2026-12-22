//! Powermove P-ASKED: which views draw again when the window's focus, its
//! kind of input or a drag's position changes. Upstream refreshes the whole
//! window for each, so a click, a shortcut or a drag step drew every cached
//! view. A view records here what its drawing asked the window; a change
//! marks only the views whose answer it may have changed.
use crate::{App, EntityId, FocusId, Window};
use collections::FxHashMap;
use std::cell::{Cell, RefCell};
use std::rc::Rc;

#[derive(Default)]
struct Asked {
    /// Whether one of these handles is focused.
    focused: Vec<FocusId>,
    /// Which element is focused, or whether one is around or inside it.
    focus: bool,
    /// Whether the last input was a key, the pointer or a touch.
    input: bool,
    /// What is dragged, or whether it is over an element.
    drag: bool,
}

pub(crate) enum Question {
    Focused(FocusId),
    Focus,
    Input,
    Drag,
}

#[derive(Default)]
pub(crate) struct AskedViews {
    views: RefCell<FxHashMap<EntityId, Asked>>,
    /// Set by [`App::has_active_drag`] and [`App::active_drag`], which know
    /// no window; the view being drawn takes it.
    pub(crate) drag: Rc<Cell<bool>>,
}

impl AskedViews {
    pub(crate) fn new(cx: &App) -> Self {
        Self {
            views: Default::default(),
            drag: cx.drag_asked.clone(),
        }
    }

    pub(crate) fn record(&self, view: EntityId, question: Question) {
        let mut views = self.views.borrow_mut();
        let asked = views.entry(view).or_default();
        match question {
            Question::Focused(id) => {
                if !asked.focused.contains(&id) {
                    asked.focused.push(id);
                }
            }
            Question::Focus => asked.focus = true,
            Question::Input => asked.input = true,
            Question::Drag => asked.drag = true,
        }
    }

    /// The view is about to be rendered: it asks anew.
    pub(crate) fn forget(&self, view: EntityId) {
        self.views.borrow_mut().remove(&view);
    }

    fn views(&self, asked: impl Fn(&Asked) -> bool) -> Vec<EntityId> {
        self.views
            .borrow()
            .iter()
            .filter(|(_, a)| asked(a))
            .map(|(id, _)| *id)
            .collect()
    }
}

impl Window {
    /// Notes what the view being drawn asks; nothing outside a drawing.
    pub(crate) fn asks(&self, question: Question) {
        if let Some(view) = self.rendered_entity_stack.last() {
            self.asked_views.record(*view, question);
        }
    }

    /// Draws a view again, and nothing a cached view shows elsewhere.
    /// Unlike a notify, its observers do not hear of it.
    pub(crate) fn redraw_view(&mut self, view: EntityId) {
        self.redraw_views([view]);
    }

    pub(crate) fn redraw_views(&mut self, views: impl IntoIterator<Item = EntityId>) {
        if self.invalidator.not_drawing() {
            for view in views {
                self.mark_view_dirty(view);
            }
            self.invalidator.set_dirty(true);
        }
    }

    /// The focus left `from`: the views around the old and the new focus draw
    /// again (their elements' focus styles, listeners and text input), and
    /// those that asked about either.
    pub(crate) fn focus_moved(&mut self, from: Option<FocusId>) {
        let moved = [from, self.focus];
        let mut views = self
            .asked_views
            .views(|a| a.focus || moved.iter().flatten().any(|id| a.focused.contains(id)));
        for id in moved.into_iter().flatten() {
            views.extend(self.rendered_frame.dispatch_tree.focus_view_path(id));
        }
        self.redraw_views(views);
    }

    pub(crate) fn input_kind_changed(&mut self) {
        let views = self.asked_views.views(|a| a.input);
        self.redraw_views(views);
    }

    pub(crate) fn drag_moved(&mut self) {
        let views = self.asked_views.views(|a| a.drag);
        self.redraw_views(views);
    }
}
