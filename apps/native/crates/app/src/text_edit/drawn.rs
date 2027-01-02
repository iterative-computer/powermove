//! A canvas field takes keyboard and IME input. The viewer owns hit testing
//! and draws the selection over the engine's picture.
use super::*;
use pm_shell::text::{TextField, TextKind};
use std::cell::{Cell, RefCell};

enum Request {
    Focus,
    Select(usize, usize),
    Replace(String),
}

struct Canvas {
    field: Entity<TextField>,
    requests: async_channel::Sender<Request>,
    _subscription: Subscription,
    events: RefCell<Vec<TextEvent>>,
    wake: RefCell<Option<Rc<dyn Fn()>>>,
    value: RefCell<String>,
    selection: Cell<(usize, usize)>,
    marked: Cell<Option<(usize, usize)>>,
    focused: Cell<bool>,
    rect: Rc<Cell<Option<Bounds<Pixels>>>>,
}

pub fn native_input(initial: &str, window: &Window, cx: &mut App) -> Option<Rc<dyn TextInput>> {
    let rect = Rc::new(Cell::new(None));
    let field = cx.new(|cx| {
        let mut field = TextField::new(
            TextKind::Canvas,
            "Edit text on canvas",
            initial,
            pm_shell::launch::tokens(),
            window,
            cx,
        );
        field.set_canvas_rect(rect.clone());
        field.set_fill(true);
        field.set_bare(true);
        field.begin_editing(cx);
        field
    });
    // Selection and focus can be requested from the viewer's event callbacks
    // without an App borrow. Apply them in order on the foreground executor.
    let (requests, rx) = async_channel::unbounded();
    let weak = field.downgrade();
    cx.spawn(async move |cx| {
        while let Ok(request) = rx.recv().await {
            if weak
                .update(cx, |field, cx| match request {
                    Request::Focus => field.begin_editing(cx),
                    Request::Select(a, b) => field.select_canvas(a..b, cx),
                    Request::Replace(text) => field.replace_text(&text, cx),
                })
                .is_err()
            {
                break;
            }
        }
    })
    .detach();
    let end = initial.encode_utf16().count();
    let input = Rc::new_cyclic(|weak: &std::rc::Weak<Canvas>| {
        let weak = weak.clone();
        let subscription = cx.subscribe(&field, move |field, event: &TextEvent, cx| {
            let Some(input) = weak.upgrade() else { return };
            let field = field.read(cx);
            input.focused.set(field.has_keyboard());
            input
                .marked
                .set(field.canvas_mark().map(|r| (r.start, r.end)));
            match event {
                TextEvent::Changed(value) => *input.value.borrow_mut() = value.clone(),
                TextEvent::Selection { start, end } => input.selection.set((*start, *end)),
                _ => {}
            }
            input.events.borrow_mut().push(event.clone());
            if let Some(wake) = input.wake.borrow().as_ref() {
                wake();
            }
        });
        Canvas {
            field,
            requests,
            _subscription: subscription,
            events: RefCell::default(),
            wake: RefCell::default(),
            value: RefCell::new(initial.to_owned()),
            selection: Cell::new((end, end)),
            marked: Cell::new(None),
            focused: Cell::new(false),
            rect,
        }
    });
    Some(input)
}

impl TextInput for Canvas {
    fn field(&self) -> Option<Entity<TextField>> {
        Some(self.field.clone())
    }
    fn value(&self) -> String {
        self.value.borrow().clone()
    }
    fn selection(&self) -> (usize, usize) {
        self.selection.get()
    }
    fn set_selection(&self, start: usize, end: usize) {
        if self.composing() {
            return;
        }
        let length = self.value.borrow().encode_utf16().count();
        let end = end.min(length);
        let start = start.min(end);
        self.selection.set((start, end));
        let _ = self.requests.try_send(Request::Select(start, end));
    }
    fn replace_value(&self, value: &str) {
        if !self.composing() {
            self.value.replace(value.into());
            let _ = self.requests.try_send(Request::Replace(value.into()));
        }
    }
    fn composing(&self) -> bool {
        self.marked.get().is_some()
    }
    fn focused(&self) -> bool {
        self.focused.get()
    }
    fn focus(&self) {
        let _ = self.requests.try_send(Request::Focus);
    }
    fn stage_input_rect(&self, rect: Option<Bounds<Pixels>>) {
        self.rect.set(rect);
    }
    fn marked_range(&self) -> Option<(usize, usize)> {
        self.marked.get()
    }
    fn take_events(&self) -> Vec<TextEvent> {
        self.events.take()
    }
    fn on_event(&self, wake: Rc<dyn Fn()>) {
        self.wake.replace(Some(wake));
    }
    // Field events have already updated the value before the next key.
    fn take_pending(&self) {}
    fn set_font(&self, _: &str, _: f64) {}
    fn misspelled(&self) -> Vec<(usize, usize)> {
        vec![]
    }
    fn context_menu(&self, _: (usize, usize)) {}
    fn place(&self, _: Bounds<Pixels>, _: Bounds<Pixels>) {}
    fn stage_caret(&self, _: Option<(Bounds<Pixels>, Bounds<Pixels>)>) {}
}
