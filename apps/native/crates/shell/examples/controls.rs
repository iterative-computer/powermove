//! Every control in every state it stands in, and the symbols by name. Point
//! at one, press it, or walk them with Tab; the line at the foot says what it
//! said last.
//! Run with `cargo run -p pm-shell --example controls -- [light|dark] [plain] [symbols|bars]`.
#[cfg(target_os = "linux")]
fn main() {
    linux::run();
}

#[cfg(not(target_os = "linux"))]
fn main() {}

#[cfg(target_os = "linux")]
mod linux {
    use gpui::{prelude::*, *};
    use pm_design::{Scheme, Tokens};
    use pm_shell::{
        avatar::Avatar,
        glass_bar::{GlassBar, Item, Lead},
        kit,
        native_control::{ControlSpec, Kind, NativeControl},
        symbol::{Weight, symbol},
    };
    use serde_json::{Value, json};

    /// Inter, which the app registers from the same files.
    const INTER: &[u8] = include_bytes!("../../../../../engine/crates/pm-text/fonts/inter/InterVariable.ttf");

    struct Row {
        name: &'static str,
        controls: Vec<Entity<NativeControl>>,
    }
    struct Page {
        t: Tokens,
        rows: [Vec<Row>; 2],
        said: String,
        bars: Vec<Entity<GlassBar>>,
        about: About,
        began: std::time::Instant,
    }
    /// What the page shows.
    #[derive(PartialEq)]
    enum About {
        Controls,
        Symbols,
        Bars,
    }

    struct Made<'a> {
        t: &'a Tokens,
        window: &'a Window,
    }
    impl Made<'_> {
        fn spec<'a>(kind: Kind, label: &'a str, id: &'a str, value: &'a Value, options: Value) -> ControlSpec<'a> {
            ControlSpec {
                kind,
                label,
                identifier: id,
                value,
                options: options.as_array().cloned().unwrap_or_default(),
                disabled: false,
                default: false,
                destructive: false,
                inline: false,
                quiet: false,
                pull: false,
                tint: None,
                symbol: None,
                glass: false,
                well: false,
            }
        }
        /// One control; what it says goes to the foot of the page and back
        /// into it, as a panel does.
        fn one(
            &self,
            spec: ControlSpec<'_>,
            also: impl FnOnce(&mut NativeControl),
            cx: &mut Context<Page>,
        ) -> Entity<NativeControl> {
            let (id, kind) = (spec.identifier.to_owned(), spec.kind);
            let (options, disabled) = (spec.options.clone(), spec.disabled);
            let control = cx.new(|cx| {
                let mut control = NativeControl::new(spec, self.t, self.window, cx);
                also(&mut control);
                control
            });
            cx.subscribe(&control, move |page, control, value: &Value, cx| {
                println!("{id}: {value}");
                page.said = format!("{id}: {value}");
                let keeps = !matches!(kind, Kind::Push | Kind::PopupTrigger) && !value.is_object();
                if keeps {
                    control.update(cx, |c, cx| {
                        c.update(value, &options, disabled, cx);
                    });
                }
                cx.notify();
            })
            .detach();
            control
        }
    }

    impl Page {
        fn new(window: &Window, cx: &mut Context<Self>) -> Self {
            let light = std::env::args().any(|a| a == "light");
            let scheme = if light { Scheme::Light } else { Scheme::Dark };
            // The editor's own materials, or those of every other window.
            let plain = std::env::args().any(|a| a == "plain");
            let t = if plain { Tokens::new(scheme, Default::default()) } else { Tokens::editor(scheme, Default::default()) };
            let m = Made { t: &t, window };
            let as_is = |_: &mut NativeControl| {};
            let spec = Made::spec;
            let null = Value::Null;
            let (yes, no, some) = (json!(true), json!(false), json!("mixed"));
            let mut left = vec![];
            let mut right = vec![];

            left.push(Row {
                name: "Push",
                controls: vec![
                    m.one(spec(Kind::Push, "Duplicate", "push", &null, json!([])), as_is, cx),
                    m.one(ControlSpec { default: true, ..spec(Kind::Push, "Export", "push-default", &null, json!([])) }, as_is, cx),
                    m.one(ControlSpec { destructive: true, ..spec(Kind::Push, "Delete", "push-danger", &null, json!([])) }, as_is, cx),
                    m.one(ControlSpec { disabled: true, ..spec(Kind::Push, "Duplicate", "push-off", &null, json!([])) }, as_is, cx),
                ],
            });
            left.push(Row {
                name: "With a symbol",
                controls: vec![
                    m.one(ControlSpec { symbol: Some("plus"), ..spec(Kind::Push, "Add effect", "push-symbol", &null, json!([])) }, as_is, cx),
                    m.one(ControlSpec { symbol: Some("link"), ..spec(Kind::Push, "", "push-link", &null, json!([])) }, |c| c.describe("Keep proportions"), cx),
                    m.one(ControlSpec { symbol: Some("link"), tint: Some(t.colors.accent), ..spec(Kind::Push, "", "push-link-on", &null, json!([])) }, |c| c.describe("Keep proportions"), cx),
                    m.one(ControlSpec { inline: true, ..spec(Kind::Push, "Borderless", "push-inline", &null, json!([])) }, as_is, cx),
                ],
            });
            left.push(Row {
                name: "Small, large",
                controls: vec![
                    m.one(spec(Kind::Push, "Reset", "push-small", &null, json!([])), |c| c.small(), cx),
                    m.one(ControlSpec { default: true, ..spec(Kind::Push, "Continue", "push-large", &null, json!([])) }, |c| c.prominent(150.), cx),
                    m.one(spec(Kind::Push, "Share", "push-capsule", &null, json!([])), |c| c.glass_capsule(None, 30., false), cx),
                    m.one(ControlSpec { symbol: Some("plus"), ..spec(Kind::Push, "", "push-circle", &null, json!([])) }, |c| c.glass_circle(30., "Add"), cx),
                ],
            });
            for (name, kind, k) in [("Checkbox", Kind::Checkbox, "check"), ("Radio", Kind::Radio, "radio"), ("Switch", Kind::Switch, "switch")] {
                let mut controls = vec![
                    m.one(spec(kind, name, &format!("{k}-no"), &no, json!([])), as_is, cx),
                    m.one(spec(kind, name, &format!("{k}-yes"), &yes, json!([])), as_is, cx),
                ];
                if matches!(kind, Kind::Checkbox) {
                    controls.push(m.one(spec(kind, name, "check-some", &some, json!([])), as_is, cx));
                }
                for (i, value) in [&no, &yes].into_iter().enumerate() {
                    controls.push(m.one(
                        ControlSpec { disabled: true, ..spec(kind, name, &format!("{k}-off{i}"), value, json!([])) },
                        as_is,
                        cx,
                    ));
                }
                left.push(Row { name, controls });
            }
            let (half, db) = (json!(0.5), json!(-12));
            left.push(Row {
                name: "Slider",
                controls: vec![
                    m.one(spec(Kind::Slider, "Opacity", "slider", &half, json!([])), as_is, cx),
                    m.one(spec(Kind::Slider, "Volume", "slider-steps", &db, json!([{"min": -60, "max": 12, "step": 6}])), |c| c.live_slider(), cx),
                    m.one(ControlSpec { disabled: true, ..spec(Kind::Slider, "Opacity", "slider-off", &half, json!([])) }, as_is, cx),
                ],
            });
            let (orange, teal) = (json!("#f86a19"), json!("#1f9e8f"));
            left.push(Row {
                name: "Colour",
                controls: vec![
                    m.one(spec(Kind::Well, "Fill", "well", &orange, json!([])), as_is, cx),
                    m.one(ControlSpec { disabled: true, ..spec(Kind::Well, "Fill", "well-off", &teal, json!([])) }, as_is, cx),
                ],
            });

            let blends = json!([
                {"label": "Normal", "v": "normal"}, {"separator": true},
                {"label": "Darken", "v": "darken"}, {"label": "Multiply", "v": "multiply"},
                {"label": "Colour burn", "v": "burn"}, {"separator": true},
                {"label": "Lighten", "v": "lighten"}, {"label": "Screen", "v": "screen"},
                {"label": "Linear dodge with a name too long for its well", "v": "dodge"},
                {"label": "Not here", "v": "none", "disabled": true},
            ]);
            let (multiply, dodge, zoom) = (json!("multiply"), json!("dodge"), json!("100%"));
            let zooms = json!(["Fit", "50%", "100%", "200%"]);
            right.push(Row {
                name: "Pop-up",
                controls: vec![
                    m.one(spec(Kind::Popup, "Blend", "popup", &multiply, blends.clone()), |c| c.popup_width(Some(148.), None), cx),
                    m.one(ControlSpec { disabled: true, ..spec(Kind::Popup, "Blend", "popup-off", &multiply, blends.clone()) }, |c| c.popup_width(Some(148.), None), cx),
                ],
            });
            right.push(Row {
                name: "In a well, long",
                controls: vec![
                    m.one(ControlSpec { well: true, ..spec(Kind::Popup, "Blend", "popup-well", &multiply, blends.clone()) }, |c| c.popup_width(Some(148.), None), cx),
                    m.one(spec(Kind::Popup, "Blend", "popup-long", &dodge, blends.clone()), |c| c.popup_width(Some(148.), None), cx),
                ],
            });
            right.push(Row {
                name: "In a bar",
                controls: vec![
                    m.one(ControlSpec { inline: true, ..spec(Kind::Popup, "Zoom", "popup-inline", &zoom, zooms.clone()) }, as_is, cx),
                    m.one(ControlSpec { inline: true, quiet: true, pull: true, ..spec(Kind::Popup, "Zoom", "popup-quiet", &zoom, zooms.clone()) }, as_is, cx),
                    m.one(spec(Kind::PopupTrigger, "Font", "trigger", &null, json!([])), |c| c.display(Some("Inter Display")), cx),
                ],
            });
            let (first, second) = (json!(0), json!(1));
            let align = json!([
                {"symbol": "text.alignleft", "label": "Left"}, {"symbol": "text.aligncenter", "label": "Centre"},
                {"symbol": "text.alignright", "label": "Right"},
            ]);
            right.push(Row {
                name: "Segments",
                controls: vec![
                    m.one(spec(Kind::Segmented, "Unit", "segments", &first, json!([{"label": "Frames"}, {"label": "Seconds"}, {"label": "Beats"}])), as_is, cx),
                    m.one(spec(Kind::Segmented, "Align", "segments-symbols", &second, align.clone()), as_is, cx),
                ],
            });
            right.push(Row {
                name: "In a well, off",
                controls: vec![
                    m.one(ControlSpec { well: true, ..spec(Kind::Segmented, "Unit", "segments-well", &second, json!([{"label": "Hold"}, {"label": "Loop"}])) }, as_is, cx),
                    m.one(ControlSpec { disabled: true, ..spec(Kind::Segmented, "Align", "segments-off", &second, align) }, as_is, cx),
                ],
            });
            right.push(Row {
                name: "Header's switch",
                controls: vec![m.one(
                    ControlSpec { glass: true, ..spec(Kind::Segmented, "Mode", "segments-header", &first, json!([{"label": "Design"}, {"label": "Code"}])) },
                    as_is,
                    cx,
                )],
            });
            let (empty, words) = (json!(""), json!("blur"));
            right.push(Row {
                name: "Search",
                controls: vec![
                    m.one(spec(Kind::Search, "Search effects", "search", &empty, json!([])), as_is, cx),
                    m.one(spec(Kind::Search, "Search effects", "search-words", &words, json!([])), as_is, cx),
                ],
            });
            right.push(Row {
                name: "Header's search",
                controls: vec![{
                    let id = "search-header";
                    let search = cx.new(|cx| NativeControl::header_search("Search media", id, "", &t, window, cx));
                    cx.subscribe(&search, move |page, _, value: &Value, cx| {
                        println!("{id}: {value}");
                        page.said = format!("{id}: {value}");
                        cx.notify();
                    })
                    .detach();
                    search
                }],
            });
            let mail = json!("name@example.com");
            right.push(Row {
                name: "Text, code",
                controls: vec![
                    m.one(ControlSpec { symbol: Some("email"), ..spec(Kind::Text, "Email", "text", &mail, json!([])) }, as_is, cx),
                    m.one(ControlSpec { symbol: Some("code"), ..spec(Kind::Text, "Code", "text-code", &empty, json!([])) }, as_is, cx),
                ],
            });
            let asked = |what: &str| std::env::args().any(|a| a == what);
            let about = if asked("symbols") { About::Symbols } else if asked("bars") { About::Bars } else { About::Controls };
            let bars = Self::bars(&t, window, cx);
            Self { t, rows: [left, right], said: String::new(), bars, about, began: std::time::Instant::now() }
        }
        /// The floating bar as each of its callers has it.
        fn bars(t: &Tokens, window: &Window, cx: &mut Context<Self>) -> Vec<Entity<GlassBar>> {
            let face = |face: &str, colour: &str| Avatar::Face { face: face.into(), colour: colour.into() };
            let faces = vec![face("pip", "blue"), face("dizzy", "yellow"), face("curl", "red"), face("nova", "green")];
            let steps = [Item::Symbol("chevron.left", "Previous change"), Item::Symbol("chevron.right", "Next change"), Item::Text("Keep"), Item::Text("Undo")];
            let sides = [Item::Text("Before"), Item::Text("After"), Item::Text("Restore"), Item::Text("Keep")];
            let waits = [Item::Text("Keep waiting"), Item::Titled("arrow.clockwise", "Restart turn")];
            let mut bar = |label: &str, items: &[Item<'_>], id: &str, also: &dyn Fn(&mut GlassBar)| {
                let bar = cx.new(|cx| {
                    let mut bar = GlassBar::new(label, items, id, t, window, cx);
                    also(&mut bar);
                    bar
                });
                let id = id.to_owned();
                cx.subscribe(&bar, move |page, _, index: &usize, cx| {
                    println!("{id}: {index}");
                    page.said = format!("{id}: {index}");
                    cx.notify();
                })
                .detach();
                bar
            };
            let quiet = t.colors.secondary;
            let warning = t.colors.warning;
            vec![
                bar("Working · 34s", &[], "working", &|b| b.set_status(Lead::Spinner, None, false)),
                bar("4 people changed 12 things", &steps, "changes", &|b| {
                    b.set_status(Lead::Faces(faces.clone()), None, false);
                    b.set_tail("1 of 5", quiet);
                    b.hold(vec![(4, "4 people changed 12 things".into(), "1 of 5".into())], 700., 400.);
                }),
                bar("", &sides, "cut", &|b| b.set_lines("Pause, 1.4 s", "Nothing is said here", None)),
                bar("", &sides, "cut-long", &|b| {
                    b.set_text_room(160.);
                    b.set_lines("Um, so what I wanted to say is", "Check this one: the sentence goes on after it", Some(warning));
                }),
                bar("", &waits, "card", &|b| {
                    b.set_status(Lead::Symbol("clock".into()), Some(warning), true);
                    b.set_text_room(300.);
                    b.set_lines("No reply for 32s", "Your edits so far are safe. You can wait for it or begin this turn again from where it was.", None);
                }),
                bar("", &[Item::Symbol("plus", "Add")], "lone", &|_| {}),
            ]
        }
        /// Every name `icons.rs` and `symbol` have a glyph for, as they write it.
        fn symbols(&self, window: &Window) -> Div {
            let t = &self.t;
            let sources = [include_str!("../src/icons.rs"), include_str!("../src/symbol/elsewhere.rs")];
            let names = sources.iter().flat_map(|source| {
                let table = &source[source.find("match name {").unwrap()..];
                let table = &table[..table.find("_ => ").unwrap()];
                table.lines().filter_map(|line| line.trim_start().split_once("\" => "))
            });
            let names = names.flat_map(|(names, _)| names.split('"').filter(|n| !n.is_empty() && *n != " | "));
            div().flex().flex_wrap().gap_x(px(t.space.md)).children(names.map(|name| {
                div()
                    .w(px(58.))
                    .h(px(38.))
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(t.space.xs))
                    .child(symbol(name, 16., Weight::Regular, t.colors.text, window))
                    .child(
                        div()
                            .w_full()
                            .whitespace_nowrap()
                            .text_fade(px(10.))
                            .text_size(px(9.))
                            .text_color(rgb(t.colors.muted))
                            .child(name),
                    )
            }))
        }
    }

    impl Render for Page {
        fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            if self.about == About::Bars {
                // A clock that goes on: its last digit rolls over.
                let label = format!("Working · {}s", 34 + self.began.elapsed().as_secs());
                self.bars[0].update(cx, |bar, _| bar.set_label(&label));
            }
            let t = &self.t;
            let column = |rows: &[Row], cx: &App| {
                div().flex_1().min_w(px(0.)).flex().flex_col().gap(px(t.space.xl)).children(rows.iter().map(|row| {
                    div()
                        .h(px(40.))
                        .flex()
                        .items_center()
                        .gap(px(t.space.lg))
                        .child(div().w(px(104.)).flex_none().text_color(rgb(t.colors.muted)).child(row.name))
                        .children(row.controls.iter().map(|control| {
                            // As the panel's rows give it room, and the well.
                            let (width, height) = control.read_with(cx, |c, _| (c.width(), c.height()));
                            let slot = div().w(px(width)).flex_none().rounded(px(t.metrics.inner_radius));
                            let slot = match control.read(cx) {
                                c if c.is_search() && row.name == "Search" && t.aqua() => {
                                    slot.bg(rgb(t.colors.panel)).shadow(kit::well_edge(t))
                                }
                                c if c.is_popup() && height == t.metrics.field => {
                                    slot.bg(kit::value_fill(t)).shadow(kit::value_edge(t))
                                }
                                _ => slot,
                            };
                            slot.child(control.clone())
                        }))
                }))
            };
            div()
                .id("page")
                .on_key_down(cx.listener(|_, event: &KeyDownEvent, window, cx| {
                    if event.keystroke.key == "tab" {
                        if event.keystroke.modifiers.shift { window.focus_prev(cx) } else { window.focus_next(cx) }
                    }
                }))
                .relative()
                .size_full()
                .bg(rgb(t.colors.panel))
                .text_color(rgb(t.colors.text))
                .font_family(pm_design::TEXT_FONT)
                .text_size(px(t.typography.body))
                .p(px(if self.about == About::Symbols { 12. } else { 28. }))
                .flex()
                .flex_col()
                .gap(px(t.space.xl))
                .map(|page| match self.about {
                    About::Controls => {
                        page.child(div().flex().gap(px(28.)).child(column(&self.rows[0], cx)).child(column(&self.rows[1], cx)))
                    }
                    About::Symbols => page.child(self.symbols(window)),
                    About::Bars => page.children(self.bars.clone()),
                })
                .child(div().text_color(rgb(t.colors.secondary)).child(self.said.clone()))
                .child(pm_shell::menu_overlay(window, cx))
        }
    }

    pub fn run() {
        Application::with_platform(gpui_linux::current_platform(false)).run(|cx| {
            cx.text_system().add_fonts(vec![INTER.into()]).expect("Inter");
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::new(Point::default(), size(px(1120.), px(620.))))),
                app_id: Some("powermove-controls".into()),
                ..Default::default()
            };
            cx.open_window(options, |window, cx| {
                if let Some(gpu) = window.gpu_specs() {
                    println!("{} at {}×", gpu.device_name, window.scale_factor());
                }
                cx.new(|cx| Page::new(window, cx))
            })
            .expect("a window");
        });
    }
}
