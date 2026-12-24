//! Anchored v2 colour editor. Pointer work stays native; no JS round trip.
use crate::colour_model::Color;
const SETTINGS_STOP: usize = 3;
const PREVIOUS_STOP: usize = 8;
const NOTATION_STOP: usize = 20;
const VALUE_STOP: usize = 18;
const VALUE_COPY_STOP: usize = 19;
const STOP_COUNT: usize = 21;
/// The most colours of the project offered: one line of the picker.
const PALETTE_MOST: usize = 22;
thread_local! {static PREFERENCES: std::cell::Cell<(bool, &'static str, u8)> = const { std::cell::Cell::new((false,"Hex",0)) };}
use gpui::{prelude::*, *};
use pm_shell::{
    kit::{Kit, Recipes},
    text::{FieldPrefix, TextEvent, TextField, TextKind},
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

/// The colours a project is made of, the most used first: what its layers and
/// effects are drawn with, not the labels its layers are told apart by.
pub fn project_colours(published: &pm_kernel::Published) -> Vec<Color> {
    fn walk(node: &pm_model::Node, found: &mut Vec<(String, usize)>) {
        match node.kind() {
            pm_model::NodeKind::String(text) => {
                let text = text.to_string_lossy();
                let Some(color) = (text.starts_with('#')).then(|| Color::parse(&text)).flatten()
                else {
                    return;
                };
                let hex = Color([color.0[0], color.0[1], color.0[2], 1.]).hex();
                match found.iter_mut().find(|(seen, _)| *seen == hex) {
                    Some((_, times)) => *times += 1,
                    None => found.push((hex, 1)),
                }
            }
            pm_model::NodeKind::Array(items) => items.iter().for_each(|item| walk(item, found)),
            pm_model::NodeKind::Object(map) => {
                let layer = node.get("dur").is_some();
                for (key, value) in map.iter() {
                    if !(layer && key.to_string_lossy() == "color") {
                        walk(value, found);
                    }
                }
            }
            _ => {}
        }
    }
    let mut found = Vec::new();
    if let Some(root) = published.snapshot.root() {
        walk(root, &mut found);
    }
    found.sort_by_key(|(_, times)| std::cmp::Reverse(*times));
    found.iter().filter_map(|(hex, _)| Color::parse(hex)).take(PALETTE_MOST).collect()
}

/// What stands behind a colour that lets something through: two quiet greys,
/// with the corners of the shape they fill.
fn paint_checker(
    window: &mut Window,
    t: &pm_design::Tokens,
    b: Bounds<Pixels>,
    cell: f32,
    corners: Corners<Pixels>,
) {
    let mix = |amount| rgb(pm_design::mix(t.colors.floating, t.colors.text, amount));
    window.paint_quad(fill(b, mix(0.22)).corner_radii(corners));
    let across = (f32::from(b.size.width) / cell).round().max(1.) as usize;
    let down = (f32::from(b.size.height) / cell).round().max(1.) as usize;
    let step = size(b.size.width / across as f32, b.size.height / down as f32);
    for y in 0..down {
        for x in (y % 2..across).step_by(2) {
            let at = b.origin + point(step.width * x as f32, step.height * y as f32);
            // The whole shape seen through each cell: a cell of its own would
            // hold no corner wider than half of it.
            let mask = ContentMask { bounds: Bounds::new(at, step), ..Default::default() };
            window.with_content_mask(Some(mask), |window| {
                window.paint_quad(fill(b, mix(0.4)).corner_radii(corners));
            });
        }
    }
}

/// The hairline inside a colour's edge, so one near the ground it stands on
/// keeps its shape.
fn rim(t: &pm_design::Tokens, radius: f32) -> Div {
    div()
        .absolute()
        .inset_0()
        .rounded(px(radius))
        .border(px(t.metrics.border))
        .border_color(pm_shell::kit::ink(t.colors.text, t.translucency.selected))
}

/// The handle on a plane or a track: the colour it stands on, in a white
/// ring that a soft dark edge keeps visible on white.
fn paint_handle(window: &mut Window, b: Bounds<Pixels>, color: Rgba) {
    let radius = b.size.height / 2.;
    let grown = |by: f32| b.dilate(px(by));
    window.paint_quad(fill(grown(1.), rgba(0x00000059)).corner_radii(radius + px(1.)));
    window.paint_quad(fill(b, rgb(0xffffff)).corner_radii(radius));
    window.paint_quad(fill(grown(-2.), color).corner_radii(radius - px(2.)));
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
    /// A channel's own mark, dragged sideways.
    Channel(usize),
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
    /// The project's own colours, along the foot.
    palette: Vec<Color>,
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
            palette: vec![],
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
                field.update(cx, |f, _| {
                    f.set_host_navigation(true);
                    // Escape closes the picker, not only the field in it.
                    f.set_escape_cancels(true);
                    if i < 9 {
                        f.set_prefix(Some(p.channel_mark(i)));
                    }
                    // Its line's well is around it (`Picker::joined`).
                    f.set_segment(true);
                    if i < 9 {
                        f.set_number_reader(crate::v4_view::number_reader());
                    }
                });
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
                        // Left as it was, by a press that changed how it is
                        // written: not what the field held.
                        TextEvent::Committed(s) if *s != p.channel_text(i) => p.sync_fields(cx),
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
    /// The colours offered along the picker's foot.
    pub fn with_palette(mut self, palette: Vec<Color>) -> Self {
        self.palette = palette;
        self
    }
    /// How tall the picker stands, for its host to place it.
    pub fn height(&self) -> f32 {
        let (t, m) = (&self.tokens, &self.tokens.metrics);
        let foot = if self.palette.is_empty() {
            0.
        } else {
            2. * t.space.lg + m.color_picker_colour
        };
        Self::header_height(t) + 2. * t.space.lg + m.color_picker_plane_height + foot
    }
    fn header_height(t: &pm_design::Tokens) -> f32 {
        t.metrics.field + 2. * t.space.sm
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
            9 + i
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
    /// A channel's letter, in its well.
    fn channel_mark(&self, i: usize) -> FieldPrefix {
        let label = self.channel_label(i);
        FieldPrefix::Text(label[label.len() - 1..].to_owned().into())
    }
    fn channel_text(&self, i: usize) -> String {
        if i == 9 {
            return self.color.draft(self.notation);
        }
        let row = self.row_values(i / 3);
        if i == 1 {
            format!("{:.3}", row[i % 3])
        } else if self.p3 && i > 3 {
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
                if i < 9 {
                    f.set_prefix(Some(self.channel_mark(i)));
                }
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
            Some(self.with_channel(i, n))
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
    /// The colour with channel `i` at `n`, the other two of its row kept.
    fn with_channel(&self, i: usize, n: f32) -> Color {
        let mut row = self.row_values(i / 3);
        row[i % 3] = n;
        let [a, b, c] = row;
        let alpha = self.color.0[3];
        match i / 3 {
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
    /// Numeric field pathway. sRGB fields: OKLCH 0..2, HSL 3..5,
    /// RGB 6..8 (0..255, fractional values accepted), value/opacity text 9.
    #[cfg(test)]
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
    pub fn keep_native_slots(&self, cx: &App) {
        for field in &self.fields {
            field.read(cx).keep();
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
            Track::Channel(i) => {
                let Some(drag) = self.drag else { return };
                // A point is a step; the marks of a row span about its range.
                let step = match (i, self.p3) {
                    (1, _) => 0.002,
                    (3.., true) => 0.005,
                    _ => 1.,
                };
                let was = std::mem::replace(&mut self.color, drag.color);
                let start = self.row_values(i / 3)[i % 3];
                let next = self.with_channel(i, start + f32::from(at.x - b.origin.x) * step);
                self.color = was;
                next
            }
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
            Track::Channel(_) => return,
        }
        self.set(self.plane(self.hue, s, v, a), cx);
    }
    /// Starts dragging `track` from a press at `at`.
    fn begin_drag(
        &mut self,
        track: Track,
        at: Point<Pixels>,
        bounds: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let stop = match track {
            Track::Plane => 5,
            Track::Alpha => 6,
            Track::Hue => 7,
            Track::Channel(i) => Self::field_stop(i),
        };
        self.apply_active(cx);
        self.blur_fields(cx);
        // A channel's stop opens its editor; its mark only drags.
        if !matches!(track, Track::Channel(_)) {
            self.stops[stop].focus(window, cx);
        }
        self.focus_index = stop;
        self.drag = Some(Drag {
            track,
            bounds,
            color: self.color,
            hue: self.hue,
            was_active: self.active,
        });
        self.pick(at, track, bounds, cx);
    }
    fn track(&self, kind: Track, cx: &mut Context<Self>) -> AnyElement {
        let t = self.tokens.clone();
        let (width, label, stop) = match kind {
            Track::Plane => {
                (t.metrics.color_picker_plane_width, "Saturation and brightness", 5)
            }
            Track::Alpha => (t.metrics.color_picker_track, "Opacity", 6),
            _ => (t.metrics.color_picker_track, "Hue", 7),
        };
        let shown = if self.p3 { self.color.p3() } else { self.color.clipped() };
        let (hue, p3) = (self.hue, self.p3);
        let (focus_color, focus_width) = (t.colors.focus, t.metrics.border);
        let radius = t.radius.nested(t.metrics.popover_radius, t.space.lg);
        let weak = cx.entity().downgrade();
        div()
            .id(label)
            .relative()
            .flex_none()
            .w(px(width))
            .h(px(t.metrics.color_picker_plane_height))
            .rounded(px(radius))
            .track_focus(&self.stops[stop])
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
                _ => format!("{:.0} degrees", self.hue),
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
                                    p.begin_drag(kind, e.position, bounds, window, cx)
                                });
                            }
                        });
                        let opaque = |c: Color| {
                            let c = if p3 { Color::from_p3(c) } else { c };
                            Rgba::new(c.0[0], c.0[1], c.0[2], 1.)
                        };
                        let pure = |hue: f32| opaque(Color::from_hsv(hue, 1., 1., 1.));
                        let gradient = |angle, from: Rgba, to: Rgba| {
                            linear_gradient(
                                angle,
                                linear_color_stop(from, 0.),
                                linear_color_stop(to, 1.),
                            )
                            .color_space(ColorSpace::Srgb)
                        };
                        let round = Corners::all(px(radius));
                        match kind {
                            Track::Plane => {
                                let across = gradient(90., rgb(0xffffff), pure(hue));
                                window.paint_quad(fill(bounds, across).corner_radii(round));
                                let down = gradient(180., rgba(0), rgb(0));
                                // A tighter corner covers the white under its edge.
                                let over = Corners::all(px(radius - 1.));
                                window.paint_quad(fill(bounds, down).corner_radii(over));
                            }
                            Track::Alpha => {
                                let cell = f32::from(bounds.size.width) / 2.;
                                paint_checker(window, &t, bounds, cell, round);
                                let ink = opaque(shown);
                                let clear = Rgba { alpha: 0., ..ink };
                                let down = gradient(180., ink, clear);
                                window.paint_quad(fill(bounds, down).corner_radii(round));
                            }
                            _ => {
                                let part = bounds.size.height / 6.;
                                for i in 0..6 {
                                    let at = bounds.origin + point(px(0.), part * i as f32);
                                    // Each laps the next, so no seam shows.
                                    let lap = px(if i < 5 { 0.5 } else { 0. });
                                    let band = size(bounds.size.width, part + lap);
                                    let end = |here| if here { px(radius) } else { px(0.) };
                                    window.paint_quad(
                                        fill(
                                            Bounds::new(at, band),
                                            gradient(
                                                180.,
                                                pure(i as f32 * 60.),
                                                pure((i + 1) as f32 * 60.),
                                            ),
                                        )
                                        .corner_radii(Corners {
                                            top_left: end(i == 0),
                                            top_right: end(i == 0),
                                            bottom_right: end(i == 5),
                                            bottom_left: end(i == 5),
                                        }),
                                    );
                                }
                            }
                        }
                        let [_, s, v] = shown.hsv();
                        let track = t.metrics.color_picker_track;
                        let (x, y, handle) = match kind {
                            Track::Plane => (s, 1. - v, size(px(track + 2.), px(track + 2.))),
                            Track::Alpha => (0.5, 1. - shown.0[3], size(px(track + 4.), px(8.))),
                            _ => (0.5, hue / 360., size(px(track + 4.), px(8.))),
                        };
                        // On a track it stops where the track does.
                        let reach = match kind {
                            Track::Plane => bounds,
                            _ => bounds.inset(px(0.)).extend(Edges {
                                top: -handle.height / 2.,
                                bottom: -handle.height / 2.,
                                ..Default::default()
                            }),
                        };
                        let at = reach.origin
                            + point(reach.size.width * x, reach.size.height * y)
                            - point(handle.width / 2., handle.height / 2.);
                        paint_handle(
                            window,
                            Bounds::new(at, handle),
                            match kind {
                                Track::Plane | Track::Alpha => opaque(shown),
                                _ => pure(hue),
                            },
                        );
                    },
                )
                .size_full(),
            )
            .into_any_element()
    }
    /// A value: its native field, or as it reads where there is none (tests).
    fn value_well(&self, i: usize, window: &Window, cx: &mut Context<Self>) -> Div {
        let t = &self.tokens;
        let (focus_color, focus_width) = (t.colors.focus, t.metrics.border);
        let well = div()
            .relative()
            .flex_1()
            .min_w(px(0.))
            .h_full()
            .rounded(px(t.metrics.inner_radius))
            .track_focus(&self.stops[Self::field_stop(i)])
            .focus_visible_style(move |s| s.border(px(focus_width)).border_color(rgb(focus_color)))
            .child(if let Some(field) = self.fields.get(i) {
                field.clone().into_any_element()
            } else {
                div()
                    .relative()
                    .h_full()
                    .flex()
                    .items_center()
                    .pl(px(if i < 9 { t.metrics.field } else { t.metrics.gap }))
                    .children((i < 9).then(|| self.channel_mark(i).element(t, window)))
                    .child(self.channel_text(i))
                    .into_any_element()
            });
        if i == 9 {
            return well;
        }
        // Its mark scrubs, over the field that would open its editor.
        well.child(
            div()
                .absolute()
                .left_0()
                .top_0()
                .size(px(t.metrics.field))
                .cursor(CursorStyle::ResizeLeftRight)
                .occlude()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |p, e: &MouseDownEvent, window, cx| {
                        cx.stop_propagation();
                        let from = Bounds::new(e.position, size(px(1.), px(1.)));
                        p.begin_drag(Track::Channel(i), e.position, from, window, cx);
                    }),
                ),
        )
    }
    /// The well every value of the picker stands in, as a panel's do.
    fn well(&self) -> Div {
        let t = &self.tokens;
        div()
            .h(px(t.metrics.field))
            .flex()
            .items_center()
            .rounded(px(t.metrics.inner_radius))
            .bg(crate::v4_compile::well(t))
            .shadow(pm_shell::kit::well_edge(t))
    }
    /// Values that are one thing, in one well: a line between each two.
    fn joined(&self, cells: impl IntoIterator<Item = AnyElement>) -> Div {
        let t = &self.tokens;
        let line = pm_shell::kit::ink(t.colors.text, t.translucency.hover);
        let mut well = self.well();
        for (i, cell) in cells.into_iter().enumerate() {
            if i > 0 {
                well = well.child(div().flex_none().w(px(t.metrics.border)).h_full().bg(line));
            }
            well = well.child(cell);
        }
        well
    }
    /// Which colours the plane and the channels speak in.
    fn choose_space(&mut self, p3: bool, cx: &mut Context<Self>) {
        self.apply_active(cx);
        self.blur_fields(cx);
        if self.p3 != p3 {
            self.p3 = p3;
            self.notation = "OKLCH";
            self.hue = self.hsv()[0];
            self.sync_fields(cx);
        }
        cx.notify();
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
        let ring = move |s: StyleRefinement| s.border(px(focus_width)).border_color(rgb(focus_color));
        let corner = t.radius.nested(t.metrics.popover_radius, t.space.lg);
        // One swatch cut in two: what it was, and what it is now.
        let swatch = |c: Color, leading: bool| {
            let t = t.clone();
            let ink = Rgba::new(c.0[0], c.0[1], c.0[2], c.0[3]);
            canvas(
                |_, _, _| {},
                move |b, _, window, _| {
                    let end = |here: bool| px(if here { corner } else { 0. });
                    let corners = Corners {
                        top_left: end(leading),
                        bottom_left: end(leading),
                        top_right: end(!leading),
                        bottom_right: end(!leading),
                    };
                    if ink.alpha < 1. {
                        paint_checker(window, &t, b, t.space.md, corners);
                    }
                    window.paint_quad(fill(b, ink).corner_radii(corners));
                },
            )
            .size_full()
        };
        let half = || div().flex_1().min_w(px(0.)).h_full();
        let compare = div()
            .relative()
            .flex_1()
            .min_h(px(0.))
            .flex()
            .child(
                half()
                    .id("previous")
                    .track_focus(&self.stops[PREVIOUS_STOP])
                    .focus_visible_style(ring)
                    .role(Role::Button)
                    .aria_label("Restore previous color")
                    .tooltip(kit.tooltip("Previous Color"))
                    .child(swatch(self.previous, true))
                    .on_click(cx.listener(|p, _, _, cx| {
                        p.blur_fields(cx);
                        p.set(p.previous, cx);
                    })),
            )
            .child(half().child(swatch(self.color, false)))
            .child(rim(&t, corner));
        let mut lines = Vec::new();
        for row in 0..3 {
            let mut cells = Vec::new();
            for i in row * 3..row * 3 + 3 {
                cells.push(self.value_well(i, window, cx).into_any_element());
            }
            lines.push(self.joined(cells));
        }
        let copy = kit
            .icon_button("color-copy-value", "value.copy", format!("Copy {}", self.notation), false)
            .size(px(t.metrics.field))
            .track_focus(&self.stops[VALUE_COPY_STOP])
            .focus_visible_style(ring)
            .on_click(cx.listener(|p, _, _, cx| p.copy_value(cx)));
        // A pop-up's own mark, at the end of the value it writes differently.
        let notation = div()
            .id("color-notation")
            .flex_none()
            .size(px(t.metrics.field))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(t.metrics.inner_radius))
            .role(Role::Button)
            .aria_label(format!("Notation, {}", self.notation))
            .tooltip(kit.tooltip(self.notation))
            .track_focus(&self.stops[NOTATION_STOP])
            .focus_visible_style(ring)
            .child(kit.symbol(
                "chevron.up.chevron.down",
                t.metrics.symbol_panel,
                pm_shell::symbol::Weight::Medium,
                t.colors.text,
            ))
            .on_click(cx.listener(|p, _, window, cx| p.open_menu(false, window, cx)));
        lines.push(
            self.well()
                .relative()
                .child(self.value_well(9, window, cx))
                .child(copy)
                .child(notation)
                .child(menu_anchor(false)),
        );
        // As tall as the plane: the swatch takes what the values leave.
        let details = div()
            .flex_1()
            .min_w(px(0.))
            .h(px(t.metrics.color_picker_plane_height))
            .flex()
            .flex_col()
            .gap(px(t.space.md))
            .child(compare)
            .children(lines);
        // What it has to say stands in the header, so nothing below moves.
        let word: SharedString = if self.sampling {
            if self.screen_sampling {
                "Click any pixel on screen · Esc to cancel".into()
            } else {
                "Click a composition pixel · Esc to cancel".into()
            }
        } else if !self.status.is_empty() {
            self.status.clone().into()
        } else if self.color.outside() {
            "Clipped to sRGB when saved".into()
        } else {
            SharedString::default()
        };
        let inset = t.space.hair;
        let space = |id: &'static str, name: &'static str, p3: bool, stop: usize| {
            let on = self.p3 == p3;
            div()
                .id(id)
                .h(px(t.metrics.field - 2. * inset))
                .px(px(t.space.md))
                .flex()
                .items_center()
                .rounded(px(t.metrics.inner_radius - inset))
                .role(Role::Button)
                .aria_label(name)
                .aria_selected(on)
                .text_role(&t, pm_design::Text::Label)
                .text_color(rgb(if on { t.colors.text } else { t.colors.secondary }))
                .when(on, |d| d.bg(pm_shell::kit::ink(t.colors.text, t.translucency.selected)))
                .track_focus(&self.stops[stop])
                .focus_visible_style(ring)
                .child(name)
                .on_click(cx.listener(move |p, _, _, cx| p.choose_space(p3, cx)))
        };
        let header = div()
            .flex_none()
            .h(px(Self::header_height(&t)))
            .px(px(t.space.lg))
            .flex()
            .items_center()
            .gap(px(t.space.xs))
            .child(
                self.well()
                    .px(px(inset))
                    .child(space("color-srgb", "sRGB", false, 0))
                    .child(space("color-p3", "Display P3", true, 1)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .pl(px(t.space.md))
                    .text_role(&t, pm_design::Text::Label)
                    .text_color(rgb(t.colors.secondary))
                    .child(word),
            )
            .child(
                kit.icon_button("sample-comp", "eyedropper", "Pick a Color on Screen", self.sampling)
                    .size(px(t.metrics.field))
                    .track_focus(&self.stops[2])
                    .focus_visible_style(ring)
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
                    "ellipsis",
                    "Picker Settings",
                    self.menu == Some(true),
                )
                .size(px(t.metrics.field))
                .track_focus(&self.stops[SETTINGS_STOP])
                .focus_visible_style(ring)
                .relative()
                .child(menu_anchor(true))
                .on_click(cx.listener(|p, _, window, cx| p.open_menu(true, window, cx))),
            )
            .child(
                kit.icon_button("close-color", "xmark", "Close", false)
                    .size(px(t.metrics.field))
                    .track_focus(&self.stops[4])
                    .focus_visible_style(ring)
                    .on_click(cx.listener(|p, _, _, cx| p.finish(true, cx))),
            );
        let palette = (!self.palette.is_empty()).then(|| {
            let radius = t.radius.xs;
            div()
                .id("project-colours")
                .role(Role::Group)
                .aria_label("Colors in this project")
                .p(px(t.space.lg))
                .flex()
                .gap(px(t.space.sm))
                .children(self.palette.iter().enumerate().map(|(i, &c)| {
                    let hex = c.hex();
                    div()
                        .id(("project-colour", i))
                        .relative()
                        .flex_none()
                        .size(px(t.metrics.color_picker_colour))
                        .rounded(px(radius))
                        .bg(Rgba::new(c.0[0], c.0[1], c.0[2], 1.))
                        .child(rim(&t, radius))
                        .role(Role::Button)
                        .aria_label(hex.clone())
                        .tooltip(kit.tooltip(hex))
                        .on_click(cx.listener(move |p, _, _, cx| {
                            p.blur_fields(cx);
                            // The colour, not how much shows through it.
                            p.set(Color([c.0[0], c.0[1], c.0[2], p.color.0[3]]), cx);
                        }))
                }))
        });
        div()
            .id("colour-picker")
            .role(Role::Dialog)
            .aria_label("Color")
            .relative()
            .occlude()
            .track_focus(&self.focus)
            .key_context("ColorPicker")
            .w(px(t.metrics.color_picker_width))
            .flex()
            .flex_col()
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
                    "enter" if p.focus_index == PREVIOUS_STOP => p.set(p.previous, cx),
                    "enter" if p.focus_index == 0 || p.focus_index == 1 => {
                        p.choose_space(p.focus_index == 1, cx);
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
            .child(header)
            .child(kit.separator())
            .child(
                div()
                    .flex()
                    .p(px(t.space.lg))
                    .gap(px(t.space.lg))
                    .child(self.track(Track::Plane, cx))
                    .child(
                        div()
                            .flex()
                            .gap(px(t.space.md))
                            .child(self.track(Track::Alpha, cx))
                            .child(self.track(Track::Hue, cx)),
                    )
                    .child(details),
            )
            .when_some(palette, |d, palette| d.child(kit.separator()).child(palette))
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
                p.set(Color([0.5, 0.25, 0.75, 0.5]), cx);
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
    fn a_channel_s_mark_scrubs_it_from_where_the_drag_began(cx: &mut TestAppContext) {
        let (picker, vcx) = cx.add_window_view(|w, cx| {
            Picker::new(
                Color::parse("#64320080").unwrap(),
                pm_design::Tokens::new(pm_design::Scheme::Dark, Default::default()),
                w,
                None,
                cx,
            )
        });
        vcx.simulate_resize(size(px(600.), px(400.)));
        vcx.update(|window, cx| {
            picker.update(cx, |p, cx| {
                let from = Bounds::new(point(px(10.), px(10.)), size(px(1.), px(1.)));
                let to = |x: f32| point(px(x), px(40.));
                p.begin_drag(Track::Channel(6), from.origin, from, window, cx);
                assert_eq!(p.color.hex(), "#64320080", "a press changes nothing");
                p.pick(to(60.), Track::Channel(6), from, cx);
                assert_eq!(p.color.hex(), "#96320080");
                p.pick(to(20.), Track::Channel(6), from, cx);
                assert_eq!(p.color.hex(), "#6E320080", "measured from the press");
                p.cancel_drag(cx);
                assert_eq!(p.color.hex(), "#64320080");
            })
        });
    }
    #[test]
    fn a_project_s_colours_come_most_used_first_and_leave_labels_out() {
        use pm_kernel::{
            KernelActor,
            session::{SessionSource, ShellCall},
        };
        let dir = tempfile::tempdir().unwrap();
        let actor = KernelActor::spawn(pm_kernel::KernelConfig {
            journal_root: Some(dir.path().join("journals")),
            ..Default::default()
        });
        let kernel = actor.handle();
        crate::mcp::attach(&kernel, dir.path()).unwrap();
        let layer = |id: &str, fill: &str| {
            serde_json::json!({"id":id,"name":id,"type":"solid","from":0,"dur":1,"on":true,
                "color":"#123456","p":{},"fx":[],"masks":[],"d":{"w":10,"h":10,"color":fill}})
        };
        let project = serde_json::json!({"id":"colours","name":"T","compId":"c","w":16,"h":16,
            "fps":30,"dur":1,"bg":"#101010","comps":{},"assets":{},"layers":[
                layer("a", "#ff0000"), layer("b", "#00FF0080"), layer("c", "#00ff00")]});
        kernel
            .shell(ShellCall::Open {
                id: "colours".into(),
                source: SessionSource::New(pm_model::json::parse(&project.to_string()).unwrap()),
                electron_profile: None,
            })
            .wait()
            .unwrap()
            .unwrap();
        let found: Vec<String> = project_colours(&kernel.published("colours").unwrap())
            .into_iter()
            .map(Color::hex)
            .collect();
        assert_eq!(found[0], "#00FF00", "{found:?}");
        assert!(found.contains(&"#FF0000".into()) && found.contains(&"#101010".into()));
        assert!(!found.contains(&"#123456".into()), "a label is no colour of the picture");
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
                    p.set(Color([1., 0.4, 0.1, 0.5]), cx);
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
                p.focus_index = NOTATION_STOP;
                p.navigate(1, cx);
                assert_eq!(p.focus_index, 0);
                p.navigate(-1, cx);
                assert_eq!(p.focus_index, NOTATION_STOP);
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
        picker.update(vcx, |p, cx| p.set(Color([1., 1., 1., 1.]), cx));
        vcx.simulate_keystrokes("right");
        assert!((picker.read_with(vcx, |p, _| p.hue) - 2.).abs() < 0.0001);
        assert_eq!(picker.read_with(vcx, |p, _| p.color.hex()), "#FFFFFF");
        vcx.update(|w, cx| picker.update(cx, |p, cx| p.stops[NOTATION_STOP].focus(w, cx)));
        vcx.simulate_keystrokes("tab");
        vcx.run_until_parked();
        assert_eq!(picker.read_with(vcx, |p, _| p.focus_index), 0);
        vcx.simulate_keystrokes("shift-tab");
        vcx.run_until_parked();
        assert_eq!(picker.read_with(vcx, |p, _| p.focus_index), NOTATION_STOP);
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
                        + tokens.metrics.control * 5.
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
                            p.palette = ["#FF6B1A", "#FFFFFF", "#000000", "#171412", "#0A84FF", "#E8E2CF"]
                                .iter()
                                .filter_map(|hex| Color::parse(hex))
                                .collect();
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
