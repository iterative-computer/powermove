//! Anchored v2 colour editor. Pointer work stays native; no JS round trip.
use crate::colour_model::Color;
const SETTINGS_STOP: usize = 3;
const NOTATION_STOP: usize = 21;
const VALUE_STOP: usize = 22;
const VALUE_COPY_STOP: usize = 23;
const STOP_COUNT: usize = 24;
thread_local! {static PREFERENCES: std::cell::Cell<(bool, &'static str, u8)> = const { std::cell::Cell::new((false,"Hex",0)) };}
use gpui::{prelude::*, *};
use pm_shell::{
    kit::{Button, Kit, Recipes},
    text::{TextEvent, TextField, TextKind},
};

pub type SampleSource = std::rc::Rc<
    dyn Fn(
        Point<Pixels>,
        &App,
    ) -> Result<async_channel::Receiver<Result<[f32; 4], String>>, String>,
>;

/// macOS's own colour sampler: the pointer becomes the system's magnifying
/// eyedropper over the whole screen (v1's Electron EyeDropper did the same).
/// The receiver gets the picked colour in extended sRGB, or an error when the
/// person cancels (Esc). `None` when the system has no sampler.
#[cfg(target_os = "macos")]
fn screen_sampler() -> Option<async_channel::Receiver<Result<[f32; 4], String>>> {
    use objc2_app_kit::{NSColor, NSColorSampler, NSColorSpace};
    objc2::runtime::AnyClass::get(c"NSColorSampler")?;
    let (tx, rx) = async_channel::bounded(1);
    let handler = block2::RcBlock::new(move |color: *mut NSColor| {
        // SAFETY: AppKit passes a valid colour, or nil on cancel.
        let picked = unsafe { color.as_ref() }
            .and_then(|c| c.colorUsingColorSpace(&NSColorSpace::extendedSRGBColorSpace()))
            .map(|c| {
                [
                    c.redComponent() as f32,
                    c.greenComponent() as f32,
                    c.blueComponent() as f32,
                    c.alphaComponent() as f32,
                ]
            })
            .ok_or_else(|| String::new());
        let _ = tx.try_send(picked);
    });
    let sampler = NSColorSampler::new();
    // SAFETY: the handler is called once, on the main thread; the sampler
    // retains itself until the session ends.
    unsafe { sampler.showSamplerWithSelectionHandler(&handler) };
    Some(rx)
}
#[cfg(not(target_os = "macos"))]
fn screen_sampler() -> Option<async_channel::Receiver<Result<[f32; 4], String>>> {
    None
}

#[derive(Clone, Debug)]
pub enum Edit {
    Begin,
    Value(String),
    Finish(bool),
    CancelDrag,
    Sample,
}
#[derive(Clone, Copy)]
enum Track {
    Plane,
    Alpha,
    Hue,
}
#[derive(Clone, Copy)]
struct Drag {
    track: Track,
    bounds: Bounds<Pixels>,
    color: Color,
    hue: f32,
    was_active: bool,
}

pub struct Picker {
    /// Full precision picker state. Read this on `Edit::Value` when a caller
    /// stores normalized RGBA rather than the document hex representation.
    pub color: Color,
    previous: Color,
    hue: f32,
    pub sampling: bool,
    /// The system sampler owns the pointer: clicks don't sample the viewer.
    screen_sampling: bool,
    sample_source: Option<SampleSource>,
    generation: u64,
    status: String,
    stops: Vec<FocusHandle>,
    focus_index: usize,
    draft: Option<(usize, String)>,
    window: AnyWindowHandle,
    menu: Option<bool>,
    menu_anchors: std::rc::Rc<std::cell::RefCell<[Option<Bounds<Pixels>>; 2]>>,
    active: bool,
    p3: bool,
    notation: &'static str,
    hue_mode: u8,
    drag: Option<Drag>,
    cancelled_press: bool,
    focus: FocusHandle,
    fields: Vec<Entity<TextField>>,
    subscriptions: Vec<Subscription>,
    tokens: pm_design::Tokens,
    motion: pm_shell::motion::Motion<u64>,
    #[cfg(test)]
    renders: usize,
}
impl EventEmitter<Edit> for Picker {}
impl Picker {
    pub fn new(
        color: Color,
        tokens: pm_design::Tokens,
        window: &mut Window,
        sample_source: Option<SampleSource>,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus = cx.focus_handle();
        let (p3, notation, hue_mode) = PREFERENCES.get();
        let mut p = Self {
            color,
            previous: color,
            hue: if p3 {
                color.p3().hsv()[0]
            } else {
                color.clipped().hsv()[0]
            },
            sampling: false,
            screen_sampling: false,
            sample_source,
            generation: 0,
            status: String::new(),
            stops: (0..STOP_COUNT)
                .map(|_| cx.focus_handle().tab_stop(true))
                .collect(),
            focus_index: VALUE_STOP,
            draft: None,
            window: window.window_handle(),
            menu: None,
            menu_anchors: Default::default(),
            active: false,
            p3,
            notation,
            hue_mode,
            drag: None,
            cancelled_press: false,
            focus,
            fields: vec![],
            subscriptions: vec![],
            tokens,
            motion: Default::default(),
            #[cfg(test)]
            renders: 0,
        };
        if pm_shell::text::available(window) {
            for i in 0..10 {
                let value = p.channel_text(i);
                let t = p.tokens.clone();
                let field = cx.new(|cx| {
                    TextField::new(
                        if i == 9 {
                            TextKind::DenseText
                        } else {
                            TextKind::DenseNumber
                        },
                        &p.channel_label(i),
                        &value,
                        t,
                        window,
                        cx,
                    )
                });
                field.update(cx, |f, _| f.set_host_navigation(true));
                p.subscriptions
                    .push(cx.subscribe(&field, move |p, _, event, cx| match event {
                        TextEvent::Key("focus") => p.focus_index = Self::field_stop(i),
                        TextEvent::Changed(text) => {
                            p.focus_index = Self::field_stop(i);
                            p.draft = Some((i, text.clone()));
                        }
                        TextEvent::Key(key @ ("up" | "down" | "shiftUp" | "shiftDown"))
                            if i < 9 =>
                        {
                            let n = p.fields[i]
                                .read(cx)
                                .editing_text()
                                .parse::<f32>()
                                .unwrap_or(p.row_values(i / 3)[i % 3]);
                            let step = if i == 1 {
                                0.001
                            } else if p.p3 && i >= 3 {
                                0.01
                            } else {
                                1.
                            };
                            let d = if matches!(*key, "up" | "shiftUp") {
                                1.
                            } else {
                                -1.
                            } * if key.starts_with("shift") { 10. } else { 1. };
                            p.input(i, &format!("{}", n + d * step), cx);
                        }
                        TextEvent::Key("tab") => {
                            let text = p.fields[i].read(cx).editing_text();
                            p.input(i, &text, cx);
                            p.navigate(1, cx);
                        }
                        TextEvent::Key("backtab") => {
                            let text = p.fields[i].read(cx).editing_text();
                            p.input(i, &text, cx);
                            p.navigate(-1, cx);
                        }
                        TextEvent::Key("escape") | TextEvent::Cancelled => {
                            if p.sampling {
                                p.cancel_sample(cx);
                            } else {
                                p.finish(false, cx);
                            }
                        }
                        TextEvent::Submitted(s) => {
                            p.input(i, s, cx);
                            if p.status.is_empty() {
                                if i == 9 {
                                    p.finish(true, cx);
                                } else {
                                    p.navigate(1, cx);
                                }
                            }
                        }
                        TextEvent::Committed(s)
                            if p.draft.as_ref().is_some_and(|(index, _)| *index == i) =>
                        {
                            p.input(i, s, cx);
                            if !p.status.is_empty() {
                                p.status.clear();
                                p.draft = None;
                                p.sync_fields(cx);
                            }
                        }
                        _ => {}
                    }));
                p.fields.push(field);
            }
        }
        for index in 0..p.stops.len() {
            let stop = p.stops[index].clone();
            p.subscriptions
                .push(cx.on_focus(&stop, window, move |p, _, cx| {
                    p.focus_index = index;
                    if let Some(i) = (0..10).find(|i| Self::field_stop(*i) == index) {
                        if let Some(f) = p.fields.get(i) {
                            f.update(cx, |f, cx| f.begin_editing_selecting_all(cx));
                        }
                    }
                }));
        }
        p.focus.focus(window, cx);
        if let Some(f) = p.fields.get(9) {
            f.update(cx, |f, cx| f.begin_editing_selecting_all(cx));
        }
        p
    }
    fn focus_value(&mut self, cx: &mut Context<Self>) {
        self.focus_index = VALUE_STOP;
        let handle = self.stops[VALUE_STOP].clone();
        let field = self.fields.get(9).cloned();
        let window = self.window;
        let generation = self.generation;
        let weak = cx.entity().downgrade();
        cx.defer(move |cx| {
            if !weak
                .read_with(cx, |p, _| {
                    p.generation == generation && p.focus_index == VALUE_STOP
                })
                .unwrap_or(false)
            {
                return;
            }
            let _ = window.update(cx, |_, w, cx| {
                handle.focus(w, cx);
                if let Some(field) = field {
                    field.update(cx, |f, cx| f.begin_editing_selecting_all(cx));
                }
            });
        });
    }
    /// The eyedropper: the system sampler where there is one (any pixel on
    /// screen, the pointer turned into a loupe); else the next click on the
    /// composition viewer.
    fn start_sampling(&mut self, cx: &mut Context<Self>) {
        self.sampling = true;
        self.generation += 1;
        self.status.clear();
        self.screen_sampling = false;
        if cfg!(test) {
            return;
        }
        if let Some(rx) = screen_sampler() {
            self.screen_sampling = true;
            let generation = self.generation;
            cx.spawn(async move |this, cx| {
                let result = rx.recv().await;
                let _ = this.update(cx, |p, cx| {
                    if !p.sampling || p.generation != generation {
                        return;
                    }
                    match result {
                        // Esc: the sampler is gone; nothing changes.
                        Ok(Err(e)) if e.is_empty() => p.cancel_sample(cx),
                        other => p.resolve_sample(generation, other, cx),
                    }
                });
            })
            .detach();
        }
    }
    fn cancel_sample(&mut self, cx: &mut Context<Self>) {
        self.sampling = false;
        self.screen_sampling = false;
        self.status.clear();
        self.generation += 1;
        self.focus_value(cx);
        cx.notify();
    }
    fn request_sample(&mut self, at: Point<Pixels>, cx: &mut Context<Self>) {
        let result = self
            .sample_source
            .as_ref()
            .ok_or_else(|| "Composition viewer unavailable".to_owned())
            .and_then(|source| source(at, cx));
        let generation = self.generation;
        match result {
            Ok(rx) => {
                cx.spawn(async move |this, cx| {
                    let result = rx.recv().await;
                    let _ = this.update(cx, |p, cx| p.resolve_sample(generation, result, cx));
                })
                .detach();
            }
            Err(error) => self.resolve_sample(generation, Ok(Err(error)), cx),
        }
    }
    fn resolve_sample(
        &mut self,
        generation: u64,
        result: Result<Result<[f32; 4], String>, async_channel::RecvError>,
        cx: &mut Context<Self>,
    ) {
        if !self.sampling || self.generation != generation {
            return;
        }
        self.sampling = false;
        self.screen_sampling = false;
        match result {
            Ok(Ok(mut c)) => {
                // Electron's eyedropper changes RGB, retaining the chosen opacity.
                c[3] = self.color.0[3];
                self.set(Color(c), cx);
            }
            Ok(Err(e)) => self.status = e,
            Err(_) => self.status = "Could not sample that color".into(),
        }
        self.focus_value(cx);
        cx.notify();
    }
    fn copy_value(&mut self, cx: &mut Context<Self>) {
        self.apply_active(cx);
        let text = match self.notation {
            "Hex" => self.color.hex(),
            "Display P3" => format!("color(display-p3 {})", self.color.draft("Display P3")),
            mode => format!("{}({})", mode.to_lowercase(), self.color.draft(mode)),
        };
        cx.write_to_clipboard(ClipboardItem::new_string(text));
    }
    fn copy_row(&mut self, row: usize, cx: &mut Context<Self>) {
        self.apply_active(cx);
        let mode = if self.p3 {
            ["OKLCH", "OKLab", "P3"][row]
        } else {
            ["OKLCH", "HSL", "RGB"][row]
        };
        let text = match mode {
            "P3" => format!("color(display-p3 {})", self.color.format("Display P3")),
            "OKLab" => {
                let [l, a, b] = self.color.oklab();
                format!("oklab({:.1}% {a:.3} {b:.3})", l * 100.)
            }
            _ => format!("{}({})", mode.to_lowercase(), self.color.format(mode)),
        };
        cx.write_to_clipboard(ClipboardItem::new_string(text));
    }
    fn apply_active(&mut self, cx: &mut Context<Self>) {
        let pending = self.draft.clone().or_else(|| {
            let i = (0..10).find(|i| Self::field_stop(*i) == self.focus_index)?;
            self.fields.get(i).map(|f| (i, f.read(cx).editing_text()))
        });
        if let Some((i, text)) = pending {
            if text != self.channel_text(i) {
                self.input(i, &text, cx);
            }
        }
    }
    fn modes(&self) -> &'static [&'static str] {
        if self.menu == Some(true) {
            &[
                "Find closest color",
                "Maintain chroma",
                "Maintain lightness",
            ]
        } else if self.p3 {
            &["OKLCH", "Display P3"]
        } else {
            &["OKLCH", "HSL", "RGB", "Hex"]
        }
    }
    /// The notation menu (opening upward from its button) or the picker
    /// settings menu (below its button): the system's, the current choice
    /// checked.
    fn open_menu(&mut self, settings: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.apply_active(cx);
        self.blur_fields(cx);
        let Some(control) = self.menu_anchors.borrow()[usize::from(settings)] else {
            return;
        };
        self.menu = Some(settings);
        let options: Vec<serde_json::Value> = self
            .modes()
            .iter()
            .enumerate()
            .map(|(i, &name)| {
                let checked = if settings {
                    self.hue_mode == i as u8
                } else {
                    self.notation == name
                };
                serde_json::json!({"label": name, "checked": checked})
            })
            .collect();
        cx.notify();
        let place = if settings {
            crate::v4_native::Place::Below(control)
        } else {
            crate::v4_native::Place::Above(control)
        };
        let this = cx.entity();
        crate::v4_native::menu_at(window, &options, place, cx, move |index, cx| {
            this.update(cx, |p, cx| match index {
                Some(index) => p.choose_menu(index, cx),
                None => {
                    p.menu = None;
                    cx.notify();
                }
            });
        });
    }
    fn choose_menu(&mut self, index: usize, cx: &mut Context<Self>) {
        if self.menu == Some(true) {
            self.hue_mode = index as u8;
        } else {
            self.notation = self.modes()[index];
            self.sync_fields(cx);
        }
        self.menu = None;
        PREFERENCES.set((self.p3, self.notation, self.hue_mode));
        cx.notify();
    }
    fn field_stop(i: usize) -> usize {
        if i == 9 {
            VALUE_STOP
        } else {
            9 + (i / 3) * 4 + i % 3
        }
    }
    fn blur_fields(&self, cx: &mut Context<Self>) {
        for f in &self.fields {
            if f.read(cx).is_editing() {
                f.update(cx, |f, cx| f.blur(cx));
            }
        }
    }
    fn navigate(&mut self, d: isize, cx: &mut Context<Self>) {
        let index = (self.focus_index as isize + d).rem_euclid(STOP_COUNT as isize) as usize;
        self.focus_index = index;
        self.blur_fields(cx);
        let handle = self.stops[index].clone();
        let window = self.window;
        cx.defer(move |cx| {
            let _ = window.update(cx, |_, w, cx| handle.focus(w, cx));
        });
    }
    fn channel_label(&self, i: usize) -> String {
        if i == 9 {
            return format!("{} value", self.notation);
        }
        let (mode, labels) = match i / 3 {
            0 => ("OKLCH", ["L", "C", "H"]),
            1 => {
                if self.p3 {
                    ("OKLab", ["L", "A", "B"])
                } else {
                    ("HSL", ["H", "S", "L"])
                }
            }
            _ => {
                if self.p3 {
                    ("P3", ["R", "G", "B"])
                } else {
                    ("RGB", ["R", "G", "B"])
                }
            }
        };
        format!("{mode} {}", labels[i % 3])
    }
    fn channel_text(&self, i: usize) -> String {
        if i == 9 {
            return self.color.draft(self.notation);
        }
        let row = self.row_values(i / 3);
        if i == 1 {
            format!("{:.3}", row[i % 3])
        } else if self.p3 && i >= 3 {
            format!("{:.3}", row[i % 3])
        } else if i >= 6 {
            format!("{:.0}", row[i % 3])
        } else {
            format!("{:.1}", row[i % 3])
        }
    }
    fn row_values(&self, row: usize) -> [f32; 3] {
        match row {
            0 => {
                let [l, c, h] = self.color.oklch();
                [l * 100., c, h]
            }
            1 => {
                if self.p3 {
                    let [l, a, b] = self.color.oklab();
                    [l * 100., a, b]
                } else {
                    let [h, s, l] = self.color.hsl();
                    [h, s * 100., l * 100.]
                }
            }
            _ => {
                let c = if self.p3 {
                    self.color.p3()
                } else {
                    self.color.clipped()
                };
                let k = if self.p3 { 1. } else { 255. };
                [c.0[0] * k, c.0[1] * k, c.0[2] * k]
            }
        }
    }
    fn sync_fields(&self, cx: &mut Context<Self>) {
        PREFERENCES.set((self.p3, self.notation, self.hue_mode));
        for (i, f) in self.fields.iter().enumerate() {
            let text = self.channel_text(i);
            f.update(cx, |f, cx| {
                f.set_label(&self.channel_label(i));
                f.set_value(&text, cx);
            });
        }
    }
    fn input(&mut self, i: usize, value: &str, cx: &mut Context<Self>) {
        let next = if i == 9 {
            Color::parse_draft(value, self.notation, self.color.0[3])
        } else if let Ok(n) = value.parse::<f32>() {
            if !n.is_finite() {
                return;
            }
            let mut row = self.row_values(i / 3);
            row[i % 3] = n;
            let [a, b, c] = row;
            let alpha = self.color.0[3];
            Some(match i / 3 {
                0 => Color::from_oklch((a / 100.).clamp(0., 1.), b.clamp(0., 0.4), c, alpha),
                1 => {
                    if self.p3 {
                        Color::from_oklab((a / 100.).clamp(0., 1.), b, c, alpha)
                    } else {
                        Color::from_hsl(
                            a,
                            (b / 100.).clamp(0., 1.),
                            (c / 100.).clamp(0., 1.),
                            alpha,
                        )
                    }
                }
                _ => {
                    if self.p3 {
                        Color::from_p3(Color([
                            a.clamp(0., 1.),
                            b.clamp(0., 1.),
                            c.clamp(0., 1.),
                            alpha,
                        ]))
                    } else {
                        Color([
                            (a / 255.).clamp(0., 1.),
                            (b / 255.).clamp(0., 1.),
                            (c / 255.).clamp(0., 1.),
                            alpha,
                        ])
                    }
                }
            })
        } else {
            None
        };
        if let Some(c) = next {
            self.draft = None;
            if i == 9 {
                let text = value.trim().to_lowercase();
                let inferred = if text.starts_with("color(display-p3") {
                    Some("Display P3")
                } else if text.starts_with("oklch(") {
                    Some("OKLCH")
                } else if text.starts_with("hsl(") || text.starts_with("hsla(") {
                    Some("HSL")
                } else if text.starts_with("rgb(") || text.starts_with("rgba(") {
                    Some("RGB")
                } else if text.starts_with('#') {
                    Some("Hex")
                } else {
                    None
                };
                if let Some(mode) = inferred {
                    self.notation = if self.p3 && !matches!(mode, "Display P3" | "OKLCH")
                        || !self.p3 && mode == "Display P3"
                    {
                        "OKLCH"
                    } else {
                        mode
                    };
                    PREFERENCES.set((self.p3, self.notation, self.hue_mode));
                }
            }
            self.status.clear();
            if c == self.color {
                self.sync_fields(cx);
                cx.notify();
            } else {
                self.set(c, cx);
            }
        } else {
            self.status = "Enter a valid color".into();
            cx.notify();
        }
    }
    fn hsv(&self) -> [f32; 3] {
        if self.p3 {
            self.color.p3().hsv()
        } else {
            self.color.clipped().hsv()
        }
    }
    fn plane(&self, h: f32, s: f32, v: f32, a: f32) -> Color {
        let c = Color::from_hsv(h, s, v, a);
        if self.p3 { Color::from_p3(c) } else { c }
    }
    fn change_hue(&mut self, h: f32, cx: &mut Context<Self>) {
        let [_, s, v] = self.hsv();
        let a = self.color.0[3];
        let next = if self.hue_mode == 0 || s == 0. {
            self.plane(h, s, v, a)
        } else {
            let [l, c, old] = self.color.oklch();
            let h = (old + h - self.hue).rem_euclid(360.);
            let mut next = Color::from_oklch(l, c, h, a);
            if self.hue_mode == 1 && next.outside() {
                for step in 0..=200 {
                    let distance = step as f32 * 0.005;
                    for l in [l - distance, l + distance] {
                        if !(0. ..=1.).contains(&l) {
                            continue;
                        }
                        let trial = Color::from_oklch(l, c, h, a);
                        if !trial.outside() {
                            next = trial;
                            break;
                        }
                    }
                    if !next.outside() {
                        break;
                    }
                }
            }
            if next.outside() {
                let (mut low, mut high) = (0., c);
                for _ in 0..24 {
                    let mid = (low + high) / 2.;
                    if Color::from_oklch(l, mid, h, a).outside() {
                        high = mid;
                    } else {
                        low = mid;
                    }
                }
                next = Color::from_oklch(l, low, h, a);
            }
            next
        };
        self.hue = h;
        self.set(next, cx);
        self.hue = h;
        cx.notify();
    }
    /// Precise normalized RGBA entry point for shared hosts and headless tests.
    /// Emits the same Begin/Value events as numeric entry; no byte quantization.
    pub fn edit_rgba(&mut self, rgba: [f32; 4], cx: &mut Context<Self>) {
        if rgba.iter().all(|v| v.is_finite()) {
            self.set(Color(rgba.map(|v| v.clamp(0., 1.))), cx);
        }
    }
    /// Numeric field pathway. sRGB fields: OKLCH 0..2, HSL 3..5,
    /// RGB 6..8 (0..255, fractional values accepted), value/opacity text 9.
    pub fn input_numeric(&mut self, index: usize, text: &str, cx: &mut Context<Self>) {
        if index <= 9 {
            self.input(index, text, cx);
        }
    }
    pub fn set(&mut self, c: Color, cx: &mut Context<Self>) {
        let typed = self.draft.take().is_some();
        if c == self.color {
            if typed {
                self.sync_fields(cx);
                cx.notify();
            }
            return;
        }
        if !self.active {
            self.active = true;
            cx.emit(Edit::Begin);
        }
        self.color = c;
        if self.hsv()[1] > 0.00001 {
            self.hue = self.hsv()[0];
        }
        for (i, field) in self.fields.iter().enumerate() {
            let text = self.channel_text(i);
            field.update(cx, |f, cx| {
                if f.is_editing() && !f.has_keyboard() {
                    f.blur(cx);
                }
                f.set_value(&text, cx);
            });
        }
        cx.emit(Edit::Value(c.hex()));
        cx.notify();
    }
    /// Invalidate pending sampling before a host removes this view.
    pub fn cancel_pending(&mut self) {
        self.draft = None;
        self.drag = None;
        self.generation += 1;
        self.sampling = false;
    }
    /// Re-stage this picker's native text fields on frames where the enclosing
    /// cached panel view replayed without repainting the picker.
    pub fn keep_native_slots(&self, window: &Window, cx: &App) {
        for field in &self.fields {
            field.read(cx).keep(window);
        }
    }
    /// Close the transaction. True commits; false cancels all live preview.
    pub fn finish(&mut self, commit: bool, cx: &mut Context<Self>) {
        if commit {
            self.apply_active(cx);
        }
        self.cancel_pending();
        cx.emit(Edit::Finish(commit));
    }
    fn cancel_drag(&mut self, cx: &mut Context<Self>) {
        let Some(drag) = self.drag.take() else {
            return;
        };
        let changed = self.color != drag.color;
        self.color = drag.color;
        self.hue = drag.hue;
        if !drag.was_active && self.active {
            self.active = false;
            cx.emit(Edit::CancelDrag);
        } else if changed {
            cx.emit(Edit::Value(self.color.hex()));
        }
        self.sync_fields(cx);
        cx.notify();
    }

    fn pick(&mut self, at: Point<Pixels>, kind: Track, b: Bounds<Pixels>, cx: &mut Context<Self>) {
        let x = (f32::from(at.x - b.origin.x) / f32::from(b.size.width)).clamp(0., 1.);
        let y = (f32::from(at.y - b.origin.y) / f32::from(b.size.height)).clamp(0., 1.);
        let a = self.color.0[3];
        let next = match kind {
            Track::Plane => self.plane(self.hue, x, 1. - y, a),
            Track::Hue => {
                self.change_hue(y * 360., cx);
                return;
            }
            Track::Alpha => Color([self.color.0[0], self.color.0[1], self.color.0[2], 1. - y]),
        };
        self.set(next, cx);
    }
    fn nudge(&mut self, kind: Track, key: &str, shift: bool, cx: &mut Context<Self>) {
        let d = if matches!(key, "up" | "right") {
            1.
        } else {
            -1.
        } * if shift { 10. } else { 1. };
        let [_, mut s, mut v] = self.hsv();
        let mut a = self.color.0[3];
        match kind {
            Track::Hue => {
                self.change_hue((self.hue + d).rem_euclid(360.), cx);
                return;
            }
            Track::Alpha => a = (a + d / 100.).clamp(0., 1.),
            Track::Plane => {
                if matches!(key, "left" | "right") {
                    s = (s + d / 100.).clamp(0., 1.)
                } else {
                    v = (v + d / 100.).clamp(0., 1.)
                }
            }
        }
        self.set(self.plane(self.hue, s, v, a), cx);
    }
    fn track(&self, kind: Track, cx: &mut Context<Self>) -> AnyElement {
        let (width, label) = match kind {
            Track::Plane => (
                self.tokens.metrics.color_picker_plane_width,
                "Saturation and brightness",
            ),
            Track::Alpha => (self.tokens.metrics.color_picker_track, "Opacity"),
            Track::Hue => (self.tokens.metrics.color_picker_track, "Hue"),
        };
        let color = if self.p3 {
            self.color.p3()
        } else {
            self.color.clipped()
        };
        let hue = self.hue;
        let p3 = self.p3;
        let t = self.tokens.clone();
        let focus_color = t.colors.focus;
        let focus_width = t.metrics.border;
        let weak = cx.entity().downgrade();
        div()
            .id(label)
            .relative()
            .w(px(width))
            .h(px(self.tokens.metrics.color_picker_plane_height))
            .track_focus(
                &self.stops[match kind {
                    Track::Plane => 5,
                    Track::Alpha => 6,
                    Track::Hue => 7,
                }],
            )
            .focus_visible_style(move |s| s.border(px(focus_width)).border_color(rgb(focus_color)))
            .tab_index(0)
            .role(Role::Slider)
            .aria_label(label)
            .aria_value(match kind {
                Track::Plane => format!(
                    "{:.0}% saturation, {:.0}% brightness",
                    self.hsv()[1] * 100.,
                    self.hsv()[2] * 100.
                ),
                Track::Alpha => format!("{:.0}%", self.color.0[3] * 100.),
                Track::Hue => format!("{:.0} degrees", self.hue),
            })
            .on_key_down(cx.listener(move |p, e: &KeyDownEvent, _, cx| {
                let key = e.keystroke.key.as_str();
                if matches!(key, "up" | "down" | "left" | "right") {
                    cx.stop_propagation();
                    p.nudge(kind, key, e.keystroke.modifiers.shift, cx);
                }
            }))
            .child(
                canvas(
                    |_, _, _| {},
                    move |bounds, _, window, _| {
                        let weak = weak.clone();
                        window.on_mouse_event(move |e: &MouseDownEvent, phase, window, cx| {
                            if phase == DispatchPhase::Bubble
                                && e.button == MouseButton::Left
                                && bounds.contains(&e.position)
                            {
                                let _ = weak.update(cx, |p, cx| {
                                    let i = match kind {
                                        Track::Plane => 5,
                                        Track::Alpha => 6,
                                        Track::Hue => 7,
                                    };
                                    p.apply_active(cx);
                                    p.blur_fields(cx);
                                    p.stops[i].focus(window, cx);
                                    p.focus_index = i;
                                    p.drag = Some(Drag {
                                        track: kind,
                                        bounds,
                                        color: p.color,
                                        hue: p.hue,
                                        was_active: p.active,
                                    });
                                    p.pick(e.position, kind, bounds, cx);
                                });
                            }
                        });
                        let opaque = |c: Color| {
                            let c = if p3 { Color::from_p3(c) } else { c };
                            Rgba::new(c.0[0], c.0[1], c.0[2], 1.)
                        };
                        let gradient = |angle, from: Rgba, to: Rgba| {
                            let bg = linear_gradient(
                                angle,
                                linear_color_stop(from, 0.),
                                linear_color_stop(to, 1.),
                            );
                            bg.color_space(ColorSpace::Srgb)
                        };
                        match kind {
                            Track::Plane => {
                                window.paint_quad(fill(
                                    bounds,
                                    gradient(
                                        90.,
                                        rgb(0xffffff),
                                        opaque(Color::from_hsv(hue, 1., 1., 1.)),
                                    ),
                                ));
                                window.paint_quad(fill(bounds, gradient(180., rgba(0), rgb(0))));
                            }
                            Track::Hue => {
                                for i in 0..6 {
                                    let b = Bounds::new(
                                        bounds.origin
                                            + point(px(0.), bounds.size.height * i as f32 / 6.),
                                        size(bounds.size.width, bounds.size.height / 6. + px(0.5)),
                                    );
                                    window.paint_quad(fill(
                                        b,
                                        gradient(
                                            180.,
                                            opaque(Color::from_hsv(i as f32 * 60., 1., 1., 1.)),
                                            opaque(Color::from_hsv(
                                                (i + 1) as f32 * 60.,
                                                1.,
                                                1.,
                                                1.,
                                            )),
                                        ),
                                    ));
                                }
                            }
                            Track::Alpha => {
                                let cell = t.space.xs.max(1.);
                                for y in 0..(f32::from(bounds.size.height) / cell).ceil() as u32 {
                                    for x in 0..(f32::from(bounds.size.width) / cell).ceil() as u32
                                    {
                                        let b = Bounds::new(
                                            bounds.origin
                                                + point(px(x as f32 * cell), px(y as f32 * cell)),
                                            size(
                                                px(cell.min(
                                                    f32::from(bounds.size.width) - x as f32 * cell,
                                                )),
                                                px(cell.min(
                                                    f32::from(bounds.size.height) - y as f32 * cell,
                                                )),
                                            ),
                                        );
                                        window.paint_quad(fill(
                                            b,
                                            rgb(if (x + y) % 2 == 0 {
                                                t.colors.field
                                            } else {
                                                t.colors.muted
                                            }),
                                        ));
                                    }
                                }
                                let c = opaque(color);
                                let mut transparent = c;
                                transparent.alpha = 0.;
                                window.paint_quad(fill(bounds, gradient(180., c, transparent)));
                            }
                        }
                        let [_, s, v] = color.hsv();
                        let knob = t.metrics.color_picker_track + 2. * t.metrics.border;
                        let mark = t.space.xs + t.metrics.border;
                        let (x, y, w, h) = match kind {
                            Track::Plane => (s, 1. - v, knob, knob),
                            Track::Hue => (0., hue / 360., t.metrics.color_picker_track, mark),
                            Track::Alpha => {
                                (0., 1. - color.0[3], t.metrics.color_picker_track, mark)
                            }
                        };
                        let b = Bounds::new(
                            bounds.origin
                                + point(
                                    bounds.size.width * x
                                        - px(if matches!(kind, Track::Plane) {
                                            w / 2.
                                        } else {
                                            0.
                                        }),
                                    bounds.size.height * y - px(h / 2.),
                                ),
                            size(px(w), px(h)),
                        );
                        window.paint_quad(
                            outline(b, rgb(t.graph_handle_selected()), BorderStyle::Solid)
                                .border_widths(px(t.metrics.border))
                                .corner_radii(Corners::all(px(if matches!(kind, Track::Plane) {
                                    w / 2.
                                } else {
                                    t.radius.xs
                                }))),
                        );
                    },
                )
                .size_full(),
            )
            .into_any_element()
    }
}
impl Render for Picker {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        #[cfg(test)]
        {
            self.renders += 1;
        }
        self.motion.frame(window);
        let t = self.tokens.clone();
        let focus_color = t.colors.focus;
        let focus_width = t.metrics.border;
        let kit = Kit::new(&t, &self.motion, |p| &mut p.motion, window, cx);
        let menu_anchor = |settings: bool| {
            let anchors = self.menu_anchors.clone();
            canvas(
                move |bounds, _, _| anchors.borrow_mut()[usize::from(settings)] = Some(bounds),
                |_, _, _, _| {},
            )
            .absolute()
            .inset_0()
            .size_full()
        };
        let weak = cx.entity().downgrade();
        let tracking = canvas(
            |_, _, _| {},
            move |_, _, window, _| {
                let sample = weak.clone();
                window.on_mouse_event(move |e: &MouseDownEvent, phase, _, cx| {
                    if phase != DispatchPhase::Capture {
                        return;
                    }
                    let _ = sample.update(cx, |p, cx| match e.button {
                        MouseButton::Right if p.drag.is_some() || p.cancelled_press => {
                            p.cancel_drag(cx);
                            p.cancelled_press = true;
                            cx.stop_propagation();
                        }
                        MouseButton::Left => {
                            p.cancelled_press = false;
                            if p.sampling && !p.screen_sampling {
                                cx.stop_propagation();
                                p.request_sample(e.position, cx);
                            }
                        }
                        _ => {}
                    });
                });
                let moved = weak.clone();
                window.on_mouse_event(move |e: &MouseMoveEvent, phase, _, cx| {
                    if phase == DispatchPhase::Capture {
                        let _ = moved.update(cx, |p, cx| {
                            if p.cancelled_press && e.pressed_button.is_some() {
                                cx.stop_propagation();
                                return;
                            }
                            if e.pressed_button != Some(MouseButton::Left) {
                                p.drag = None;
                                return;
                            }
                            if let Some(drag) = p.drag {
                                p.pick(e.position, drag.track, drag.bounds, cx);
                            }
                        });
                    }
                });
                let up = weak.clone();
                window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
                    if phase != DispatchPhase::Capture {
                        return;
                    }
                    let _ = up.update(cx, |p, cx| match event.button {
                        MouseButton::Right if p.cancelled_press => cx.stop_propagation(),
                        MouseButton::Left => {
                            if std::mem::take(&mut p.cancelled_press) {
                                cx.stop_propagation();
                            }
                            p.drag = None;
                        }
                        _ => {}
                    });
                });
            },
        )
        .absolute()
        .inset_0();
        let mut details = div().flex().flex_col().gap(px(t.space.sm)).flex_1();
        let swatch = |c: Color| {
            let ink = Rgba::new(c.0[0], c.0[1], c.0[2], c.0[3]);
            let t = t.clone();
            div()
                .relative()
                .w_full()
                .h(px(t.metrics.control))
                .rounded(px(t.metrics.control_radius))
                .overflow_hidden()
                .child(
                    canvas(
                        |_, _, _| {},
                        move |b, _, w, _| {
                            let cell = t.space.xs.max(1.);
                            for y in 0..(f32::from(b.size.height) / cell).ceil() as u32 {
                                for x in 0..(f32::from(b.size.width) / cell).ceil() as u32 {
                                    let b2 = Bounds::new(
                                        b.origin + point(px(x as f32 * cell), px(y as f32 * cell)),
                                        size(
                                            px(cell.min(f32::from(b.size.width) - x as f32 * cell)),
                                            px(cell
                                                .min(f32::from(b.size.height) - y as f32 * cell)),
                                        ),
                                    );
                                    w.paint_quad(fill(
                                        b2,
                                        rgb(if (x + y) % 2 == 0 {
                                            t.colors.field
                                        } else {
                                            t.colors.muted
                                        }),
                                    ));
                                }
                            }
                            w.paint_quad(fill(b, ink));
                        },
                    )
                    .size_full(),
                )
        };
        details = details.child(
            div()
                .flex()
                .gap(px(t.space.xs))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .flex()
                        .flex_col()
                        .gap(px(t.space.xs))
                        .track_focus(&self.stops[8])
                        .focus_visible_style(move |s| {
                            s.border(px(focus_width)).border_color(rgb(focus_color))
                        })
                        .id("previous")
                        .role(Role::Button)
                        .aria_label("Restore previous color")
                        .child(swatch(self.previous))
                        .child(div().text_center().child("Previous"))
                        .on_click(cx.listener(|p, _, _, cx| {
                            p.blur_fields(cx);
                            p.set(p.previous, cx);
                        })),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .flex()
                        .flex_col()
                        .gap(px(t.space.xs))
                        .child(swatch(self.color))
                        .child(div().text_center().child("New")),
                ),
        );
        for row in 0..3 {
            let mut channels = div().flex().gap(px(t.space.xs));
            for i in row * 3..row * 3 + 3 {
                channels = channels.child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .track_focus(&self.stops[Self::field_stop(i)])
                        .focus_visible_style(move |s| {
                            s.border(px(focus_width)).border_color(rgb(focus_color))
                        })
                        .child(if let Some(f) = self.fields.get(i) {
                            f.clone().into_any_element()
                        } else {
                            div()
                                .h(px(t.metrics.field))
                                .px(px(t.space.sm))
                                .rounded(px(t.metrics.control_radius))
                                .bg(rgb(t.colors.field))
                                .child(self.channel_text(i))
                                .into_any_element()
                        }),
                );
            }
            let copy_mode = if self.p3 {
                ["OKLCH", "OKLab", "P3"][row]
            } else {
                ["OKLCH", "HSL", "RGB"][row]
            };
            channels = channels.child(
                kit.icon_button(
                    format!("color-copy-{row}"),
                    "doc.on.doc",
                    format!("Copy {copy_mode}"),
                    false,
                )
                .track_focus(&self.stops[12 + row * 4])
                .focus_visible_style(move |s| {
                    s.border(px(focus_width)).border_color(rgb(focus_color))
                })
                .on_click(cx.listener(move |p, _, _, cx| {
                    p.apply_active(cx);
                    p.copy_row(row, cx);
                })),
            );
            details = details.child(
                div()
                    .child(if self.p3 {
                        ["OKLCH", "OKLab", "P3"][row]
                    } else {
                        ["OKLCH", "HSL", "RGB"][row]
                    })
                    .child(channels),
            );
        }
        details = details.child(
            div()
                .flex()
                .flex_col()
                .child(
                    kit.button("color-notation", self.notation, Button::Quiet, None, None)
                        .justify_start()
                        .px(px(0.))
                        .text_size(px(t.typography.body))
                        .text_color(rgb(t.colors.text))
                        .track_focus(&self.stops[NOTATION_STOP])
                        .focus_visible_style(move |s| {
                            s.border(px(focus_width)).border_color(rgb(focus_color))
                        })
                        .relative()
                        .child(menu_anchor(false))
                        .on_click(cx.listener(|p, _, window, cx| p.open_menu(false, window, cx))),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(t.space.xs))
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.))
                                .track_focus(&self.stops[VALUE_STOP])
                                .focus_visible_style(move |s| {
                                    s.border(px(focus_width)).border_color(rgb(focus_color))
                                })
                                .child(if let Some(f) = self.fields.get(9) {
                                    f.clone().into_any_element()
                                } else {
                                    div()
                                        .h(px(t.metrics.field))
                                        .px(px(t.space.sm))
                                        .rounded(px(t.metrics.control_radius))
                                        .bg(rgb(t.colors.field))
                                        .child(self.color.draft(self.notation))
                                        .into_any_element()
                                }),
                        )
                        .child(
                            kit.icon_button(
                                "color-copy-value",
                                "doc.on.doc",
                                format!("Copy {}", self.notation),
                                false,
                            )
                            .track_focus(&self.stops[VALUE_COPY_STOP])
                            .focus_visible_style(move |s| {
                                s.border(px(focus_width)).border_color(rgb(focus_color))
                            })
                            .on_click(cx.listener(|p, _, _, cx| p.copy_value(cx))),
                        ),
                ),
        );
        if self.color.outside() {
            details = details.child("Clipped to sRGB when saved");
        }
        div()
            .id("colour-picker")
            .role(Role::Dialog)
            .aria_label("Color")
            .relative()
            .occlude()
            .track_focus(&self.focus)
            .key_context("ColorPicker")
            .w(px(t.metrics.color_picker_width))
            .p(px(t.space.md))
            .bg(rgb(t.colors.floating))
            .font_family(pm_design::TEXT_FONT)
            .text_color(rgb(t.colors.text))
            .text_size(px(t.typography.body))
            .corner(&t, t.metrics.popover_radius)
            .elevated(&t, pm_design::Elevation::Menu)
            .on_key_down(cx.listener(|p, e: &KeyDownEvent, window, cx| {
                let key = e.keystroke.key.as_str();
                if matches!(key, "enter" | "space")
                    && (p.stops[NOTATION_STOP].is_focused(window) || p.stops[SETTINGS_STOP].is_focused(window))
                {
                    return;
                }
                cx.stop_propagation();
                match key {
                    "tab" => {
                        p.navigate(if e.keystroke.modifiers.shift { -1 } else { 1 }, cx);
                    }
                    "escape" => {
                        if p.sampling {
                            p.cancel_sample(cx);
                        } else {
                            p.finish(false, cx);
                        }
                    }
                    "enter" if p.focus_index == VALUE_COPY_STOP => p.copy_value(cx),
                    "enter" if matches!(p.focus_index, 12 | 16 | 20) => {
                        p.copy_row((p.focus_index - 12) / 4, cx)
                    }
                    "enter" if p.focus_index == 8 => p.set(p.previous, cx),
                    "enter" if p.focus_index == 0 || p.focus_index == 1 => {
                        p.p3 = p.focus_index == 1;
                        p.notation = "OKLCH";
                        p.hue = p.hsv()[0];
                        p.sync_fields(cx);
                        cx.notify();
                    }
                    "enter" if p.focus_index == 2 => {
                        p.start_sampling(cx);
                        cx.notify();
                    }
                    "enter" => {
                        p.apply_active(cx);
                        if p.status.is_empty() {
                            p.finish(true, cx);
                        }
                    }
                    _ => {}
                }
            }))
            .on_mouse_down_out(cx.listener(|p, e: &MouseDownEvent, _, cx| {
                if e.button == MouseButton::Right && (p.drag.is_some() || p.cancelled_press) {
                    return;
                }
                if !p.sampling {
                    p.finish(true, cx);
                }
            }))
            .child(pm_shell::native_control::native_occlusion_backdrop())
            .child(
                div()
                    .flex()
                    .justify_between()
                    .mb(px(t.space.sm))
                    .child(
                        div()
                            .flex()
                            .child(
                                kit.button("color-srgb", "sRGB", Button::Quiet, None, None)
                                    .track_focus(&self.stops[0])
                                    .focus_visible_style(move |s| {
                                        s.border(px(focus_width)).border_color(rgb(focus_color))
                                    })
                                    .when(!self.p3, |d| d.bg(rgb(t.colors.selected_fill)))
                                    .on_click(cx.listener(|p, _, _, cx| {
                                        p.apply_active(cx);
                                        p.blur_fields(cx);
                                        p.p3 = false;
                                        p.notation = "OKLCH";
                                        p.hue = p.hsv()[0];
                                        p.sync_fields(cx);
                                        cx.notify();
                                    })),
                            )
                            .child(
                                kit.button("color-p3", "Display P3", Button::Quiet, None, None)
                                    .track_focus(&self.stops[1])
                                    .focus_visible_style(move |s| {
                                        s.border(px(focus_width)).border_color(rgb(focus_color))
                                    })
                                    .when(self.p3, |d| d.bg(rgb(t.colors.selected_fill)))
                                    .on_click(cx.listener(|p, _, _, cx| {
                                        p.apply_active(cx);
                                        p.blur_fields(cx);
                                        p.p3 = true;
                                        p.notation = "OKLCH";
                                        p.hue = p.hsv()[0];
                                        p.sync_fields(cx);
                                        cx.notify();
                                    })),
                            ),
                    )
                    .child(
                        kit.icon_button(
                            "sample-comp",
                            "eyedropper",
                            "Sample composition color",
                            self.sampling,
                        )
                        .track_focus(&self.stops[2])
                        .focus_visible_style(move |s| {
                            s.border(px(focus_width)).border_color(rgb(focus_color))
                        })
                        .on_click(cx.listener(|p, _, _, cx| {
                            p.apply_active(cx);
                            p.blur_fields(cx);
                            p.start_sampling(cx);
                            cx.emit(Edit::Sample);
                            cx.notify();
                        })),
                    )
                    .child(
                        kit.icon_button(
                            "color-hue-settings",
                            "line.3.horizontal",
                            "Picker settings",
                            self.menu == Some(true),
                        )
                        .track_focus(&self.stops[SETTINGS_STOP])
                        .focus_visible_style(move |s| {
                            s.border(px(focus_width)).border_color(rgb(focus_color))
                        })
                        .relative()
                        .child(menu_anchor(true))
                        .on_click(cx.listener(|p, _, window, cx| p.open_menu(true, window, cx))),
                    )
                    .child(
                        kit.icon_button("close-color", "xmark", "Close", false)
                            .track_focus(&self.stops[4])
                            .focus_visible_style(move |s| {
                                s.border(px(focus_width)).border_color(rgb(focus_color))
                            })
                            .on_click(cx.listener(|p, _, _, cx| p.finish(true, cx))),
                    ),
            )
            .when(self.sampling, |d| {
                d.child(if self.screen_sampling {
                    "Click any pixel on screen · Esc to cancel"
                } else {
                    "Click a composition pixel · Esc to cancel"
                })
            })
            .child(
                div()
                    .flex()
                    .gap(px(t.space.md))
                    .child(self.track(Track::Plane, cx))
                    .child(self.track(Track::Alpha, cx))
                    .child(self.track(Track::Hue, cx))
                    .child(details),
            )
            .when(!self.status.is_empty(), |d| d.child(self.status.clone()))
            .child(tracking)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;
    #[gpui::test]
    fn colour_drag_alpha_and_keyboard_are_one_gesture(cx: &mut TestAppContext) {
        let (picker, vcx) = cx.add_window_view(|w, cx| {
            Picker::new(
                Color::parse("#FF0000").unwrap(),
                pm_design::Tokens::new(pm_design::Scheme::Dark, Default::default()),
                w,
                None,
                cx,
            )
        });
        vcx.simulate_resize(size(px(600.), px(400.)));
        let events = std::rc::Rc::new(std::cell::RefCell::new(vec![]));
        let saved = events.clone();
        let _sub = vcx.update(|_, cx| {
            cx.subscribe(&picker, move |_, e, _| saved.borrow_mut().push(e.clone()))
        });
        vcx.update(|_, cx| {
            picker.update(cx, |p, cx| {
                let b = Bounds::new(point(px(0.), px(0.)), size(px(100.), px(100.)));
                p.pick(point(px(50.), px(25.)), Track::Plane, b, cx);
                assert_eq!(p.color.hex(), "#BF6060");
                p.pick(point(px(75.), px(50.)), Track::Plane, b, cx);
                assert_eq!(p.color.hex(), "#802020");
                p.nudge(Track::Alpha, "down", true, cx);
                assert!((p.color.0[3] - 0.9).abs() < 0.0001);
                p.edit_rgba([0.5, 0.25, 0.75, 0.5], cx);
                assert_eq!(p.color.0, [0.5, 0.25, 0.75, 0.5]);
                p.input_numeric(6, "127.5", cx);
                assert_eq!(p.color.0[0], 0.5);
                p.finish(true, cx);
            })
        });
        vcx.run_until_parked();
        let renders = picker.read_with(vcx, |p, _| p.renders);
        assert!(renders > 0, "picker rendered before checking idle frames");
        vcx.run_until_parked();
        assert_eq!(
            picker.read_with(vcx, |p, _| p.renders),
            renders,
            "idle picker schedules no redraw"
        );
        assert_eq!(
            events
                .borrow()
                .iter()
                .filter(|e| matches!(e, Edit::Begin))
                .count(),
            1
        );
        assert_eq!(
            events
                .borrow()
                .iter()
                .filter(|e| matches!(e, Edit::Finish(true)))
                .count(),
            1
        );
    }
    #[gpui::test]
    fn colour_focus_and_pending_sample_are_scoped_to_picker(cx: &mut TestAppContext) {
        let (picker, vcx) = cx.add_window_view(|w, cx| {
            Picker::new(
                Color::parse("#FF6B1A").unwrap(),
                pm_design::Tokens::new(pm_design::Scheme::Dark, Default::default()),
                w,
                None,
                cx,
            )
        });
        vcx.run_until_parked();
        vcx.update(|w, _| w.activate());
        for result in [
            Ok([0.04, 0.52, 1., 1.]),
            Err("Native sampling failed".into()),
        ] {
            vcx.update(|_, cx| {
                picker.update(cx, |p, cx| {
                    p.edit_rgba([1., 0.4, 0.1, 0.5], cx);
                    p.sampling = true;
                    p.generation += 1;
                    let generation = p.generation;
                    p.resolve_sample(generation, Ok(result), cx);
                    assert!(!p.sampling);
                    assert_eq!(p.color.0[3], 0.5, "sampling retains picker opacity");
                })
            });
            vcx.run_until_parked();
            vcx.update(|w, cx| {
                picker.read_with(cx, |p, cx| {
                    assert_eq!(p.focus_index, VALUE_STOP);
                    assert!(p.stops[VALUE_STOP].is_focused(w));
                    assert!(p.focus.contains_focused(w, cx));
                })
            });
        }
        for source in [
            None,
            Some(std::rc::Rc::new(|_, _: &App| Err("No viewer pixel".into())) as SampleSource),
        ] {
            picker.update(vcx, |p, cx| {
                p.sample_source = source;
                p.sampling = true;
                p.request_sample(point(px(0.), px(0.)), cx);
                assert!(!p.sampling);
                assert!(!p.status.is_empty());
            });
            vcx.run_until_parked();
            assert_eq!(picker.read_with(vcx, |p, _| p.focus_index), VALUE_STOP);
        }
        picker.update(vcx, |p, cx| {
            p.sampling = true;
            p.cancel_sample(cx);
            assert!(!p.sampling);
            assert!(p.status.is_empty());
        });
        vcx.run_until_parked();
        assert_eq!(picker.read_with(vcx, |p, _| p.focus_index), VALUE_STOP);
        vcx.update(|_, cx| {
            picker.update(cx, |p, cx| {
                p.sampling = true;
                p.generation += 1;
                let old = p.generation;
                p.finish(false, cx);
                p.cancel_pending();
                let kept = p.color;
                p.resolve_sample(old, Ok(Ok([0., 1., 0., 1.])), cx);
                assert_eq!(p.color, kept);
                p.sampling = true;
                p.generation += 1;
                p.resolve_sample(old, Ok(Ok([0., 1., 0., 1.])), cx);
                assert_eq!(p.color, kept);
                assert!(p.sampling);
                p.focus_index = VALUE_COPY_STOP;
                p.navigate(1, cx);
                assert_eq!(p.focus_index, 0);
                p.navigate(-1, cx);
                assert_eq!(p.focus_index, VALUE_COPY_STOP);
            })
        });
    }
    #[gpui::test]
    fn colour_close_applies_typed_draft_after_focus_moves(cx: &mut TestAppContext) {
        let (picker, vcx) = cx.add_window_view(|w, cx| {
            Picker::new(
                Color::parse("#FF0000").unwrap(),
                pm_design::Tokens::new(pm_design::Scheme::Dark, Default::default()),
                w,
                None,
                cx,
            )
        });
        picker.update(vcx, |p, cx| {
            p.draft = Some((9, "#34C759 / 50%".into()));
            p.focus_index = 4;
            p.finish(true, cx);
            assert_eq!(p.color.hex(), "#34C75980");
        });
    }
    #[gpui::test]
    fn colour_keyboard_nudges_and_wraps_focus(cx: &mut TestAppContext) {
        let (picker, vcx) = cx.add_window_view(|w, cx| {
            Picker::new(
                Color::parse("#FF0000").unwrap(),
                pm_design::Tokens::new(pm_design::Scheme::Dark, Default::default()),
                w,
                None,
                cx,
            )
        });
        vcx.simulate_resize(size(px(600.), px(400.)));
        vcx.update(|w, cx| {
            w.activate();
            picker.update(cx, |p, cx| p.stops[5].focus(w, cx));
        });
        vcx.simulate_keystrokes("left shift-left");
        assert!((picker.read_with(vcx, |p, _| p.hsv()[1]) - 0.89).abs() < 0.0001);
        vcx.update(|w, cx| picker.update(cx, |p, cx| p.stops[6].focus(w, cx)));
        vcx.simulate_keystrokes("shift-down");
        assert!((picker.read_with(vcx, |p, _| p.color.0[3]) - 0.9).abs() < 0.0001);
        vcx.update(|w, cx| picker.update(cx, |p, cx| p.stops[7].focus(w, cx)));
        vcx.simulate_keystrokes("right");
        assert!((picker.read_with(vcx, |p, _| p.hue) - 1.).abs() < 0.0001);
        picker.update(vcx, |p, cx| p.edit_rgba([1., 1., 1., 1.], cx));
        vcx.simulate_keystrokes("right");
        assert!((picker.read_with(vcx, |p, _| p.hue) - 2.).abs() < 0.0001);
        assert_eq!(picker.read_with(vcx, |p, _| p.color.hex()), "#FFFFFF");
        vcx.update(|w, cx| picker.update(cx, |p, cx| p.stops[VALUE_COPY_STOP].focus(w, cx)));
        vcx.simulate_keystrokes("tab");
        vcx.run_until_parked();
        assert_eq!(picker.read_with(vcx, |p, _| p.focus_index), 0);
        vcx.simulate_keystrokes("shift-tab");
        vcx.run_until_parked();
        assert_eq!(picker.read_with(vcx, |p, _| p.focus_index), VALUE_COPY_STOP);
    }
    struct CaptureRoot {
        picker: Entity<Picker>,
        tokens: pm_design::Tokens,
    }
    impl Render for CaptureRoot {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .size_full()
                .p(px(self.tokens.space.xl))
                .bg(rgb(self.tokens.colors.window))
                .child(self.picker.clone())
        }
    }
    #[test]
    fn colour_picker_headless_captures() {
        let Ok(dir) = std::env::var("PM_COLOR_PICKER_CAPTURE") else {
            return;
        };
        std::fs::create_dir_all(&dir).unwrap();
        for scheme in [pm_design::Scheme::Dark, pm_design::Scheme::Light] {
            for sampling in [false, true] {
                let mut cx = HeadlessAppContext::with_platform(
                    std::sync::Arc::new(
                        gpui_parley::ParleyTextSystem::new(gpui_parley::SystemFonts::Load)
                            .with_automatic_optical_sizing(),
                    ),
                    std::sync::Arc::new(()),
                    || {
                        Some(Box::new(
                            gpui_apple::metal_renderer::MetalHeadlessRenderer::new(),
                        ))
                    },
                );
                let tokens = pm_design::Tokens::new(scheme, Default::default());
                let dimensions = size(
                    px(tokens.metrics.color_picker_width + tokens.space.xl * 2.),
                    px(tokens.metrics.color_picker_plane_height
                        + tokens.metrics.control * 4.
                        + tokens.space.xl * 2.),
                );
                let window = cx
                    .open_window(dimensions, |w, cx| {
                        let picker = cx.new(|cx| {
                            let mut p = Picker::new(
                                Color::parse("#FF6B1ACC").unwrap(),
                                tokens.clone(),
                                w,
                                None,
                                cx,
                            );
                            p.previous = Color::parse("#0A84FFCC").unwrap();
                            p.sampling = sampling;
                            p
                        });
                        cx.new(|_| CaptureRoot { picker, tokens })
                    })
                    .unwrap();
                cx.run_until_parked();
                cx.capture_screenshot(window.into())
                    .unwrap()
                    .save(format!(
                        "{dir}/picker-{}-{}.png",
                        if scheme == pm_design::Scheme::Dark {
                            "dark"
                        } else {
                            "light"
                        },
                        if sampling { "eyedropper" } else { "open" }
                    ))
                    .unwrap();
            }
        }
    }
}
