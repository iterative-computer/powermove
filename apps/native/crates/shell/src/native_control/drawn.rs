//! The controls as we draw them.
use super::*;
use pm_design::{ResolvedControlStyle, Tokens};
use std::sync::Arc;

pub struct NativeControl {
    kind: Kind,
    width: f32,
    height: f32,
    /// Fills a slot that may be narrower than `width` (its node has
    /// `flexShrink`); the title then fades out.
    pub fill: bool,
    stretch: bool,
    /// How opaque the control is (a code field drawn by its view is 0: it
    /// keeps the keyboard and pastes).
    pub alpha: f32,
}
impl EventEmitter<Value> for NativeControl {}

impl NativeControl {
    pub fn new(
        spec: ControlSpec<'_>,
        t: &Tokens,
        _window: &Window,
        _cx: &mut Context<Self>,
    ) -> Self {
        let popup = matches!(spec.kind, Kind::Popup | Kind::PopupTrigger);
        Self {
            kind: spec.kind,
            width: t.metrics.value_column,
            height: if spec.well { t.metrics.field } else { t.metrics.control },
            fill: matches!(spec.kind, Kind::Search | Kind::Text),
            stretch: spec.well && popup,
            alpha: 1.,
        }
    }
    pub fn header_search(
        label: &str,
        id: &str,
        value: &str,
        t: &Tokens,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::header_search_with_shortcut(label, id, value, "Ctrl+F", t, window, cx)
    }
    /// The search field in a sidebar whose focus shortcut differs from Find.
    pub fn header_search_with_shortcut(
        label: &str,
        id: &str,
        value: &str,
        _shortcut: &str,
        t: &Tokens,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut control = Self::new(
            ControlSpec {
                kind: Kind::Search,
                label,
                identifier: id,
                value: &Value::String(value.to_owned()),
                options: vec![],
                disabled: false,
                default: false,
                destructive: false,
                inline: false,
                quiet: false,
                pull: false,
                tint: None,
                symbol: None,
                glass: true,
                well: false,
            },
            t,
            window,
            cx,
        );
        control.height = HEADER_SEARCH_HEIGHT;
        control
    }
    pub fn set_build_snapshot(&mut self, _build: Option<BuildSnapshot>) -> bool {
        false
    }
    pub fn snapshot_pending(&self) -> bool {
        false
    }
    /// The width the control fits its title in.
    pub fn width(&self) -> f32 {
        self.width
    }
    /// How far a mark's hit area reaches past what is seen, on each side.
    pub fn overhang(&self) -> f32 {
        0.
    }
    pub fn height(&self) -> f32 {
        self.height
    }
    pub fn apply_look(&mut self, _styles: &pm_design::look::Styles) {}
    pub fn apply_resolved_style(&self, _resolved: &ResolvedControlStyle, _t: &Tokens) {}
    pub fn focus(&self) {}
    pub fn focus_on_paint(&self) {}
    pub fn focused(&self) -> bool {
        false
    }
    pub fn set_tab_index(&mut self, _index: isize) {}
    pub fn host_text(&mut self, _text: &str, _revision: u64) {}
    pub fn clear_search(&self) {}
    pub fn set_height(&mut self, height: f32) {
        self.height = height;
    }
    pub fn borderless(&mut self) {}
    pub fn describe(&self, _label: &str) {}
    pub fn set_busy(&mut self, _busy: bool) {}
    pub fn placeholder(&self, _text: &str) {}
    pub fn is_popup(&self) -> bool {
        matches!(self.kind, Kind::Popup | Kind::PopupTrigger)
    }
    pub fn is_search(&self) -> bool {
        matches!(self.kind, Kind::Search)
    }
    pub fn prominent(&mut self, width: f32) {
        self.width = width;
    }
    pub fn small(&mut self) {}
    pub fn wide(&mut self, width: f32) {
        self.width = width;
    }
    /// A picture before the title (a sign-in provider's mark).
    pub fn set_leading_image(&mut self, _image: Arc<RenderImage>) {}
    pub fn stretches(&self) -> bool {
        self.stretch
    }
    pub fn stretch(&mut self) {
        self.stretch = true;
    }
    pub fn keep(&self) {}
    pub fn key(&self, _key: &str) -> bool {
        false
    }
    pub fn live_slider(&self) {}
    pub fn retitle(&mut self, _title: &str, _cx: &mut Context<Self>) {}
    pub fn popup_width(&mut self, _width: Option<f32>, _minimum: Option<f32>) {}
    pub fn menu_open(&mut self, _open: bool) {}
    pub fn display(&mut self, _title: Option<&str>) {}
    pub fn fill_rows(&mut self, _source: Option<RowSource>) {}
    pub fn update(
        &mut self,
        _value: &Value,
        _options: &[Value],
        _disabled: bool,
        cx: &mut Context<Self>,
    ) {
        cx.notify();
    }
}
impl Render for NativeControl {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let root = div().h(px(self.height));
        if self.stretch || self.fill { root.w_full() } else { root.w(px(self.width)) }
    }
}

/// What is drawn later lies over what is drawn before: nothing to hide.
pub fn occlude_native_overlay(_: Bounds<Pixels>, _: &Window) {}
pub fn keep_shown(_: &Window) {}
pub fn native_occlusion_backdrop() -> AnyElement {
    Empty.into_any_element()
}
