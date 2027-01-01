//! Run with `cargo run -p pm-shell --example fields -- [light|dark]`.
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
    use pm_shell::text::{FieldPrefix, TextEvent, TextField, TextKind};

    actions!(fields, [ProjectUndo]);

    struct Fields {
        project_undos: usize,
        tokens: Tokens,
        rows: Vec<(&'static str, Entity<TextField>)>,
    }

    impl Fields {
        fn new(window: &Window, cx: &mut Context<Self>) -> Self {
            use TextKind::*;
            let scheme = if std::env::args().nth(1).as_deref() == Some("light") {
                Scheme::Light
            } else {
                Scheme::Dark
            };
            let tokens = Tokens::new(scheme, Default::default());
            let mut rows = Vec::new();
            for (kind, label, value) in [
                (Primary, "Project", "Northern lights"),
                (Form, "Search", ""),
                (DenseText, "Layer", "夜空 · 하늘 · café · 🌙"),
                (DenseNumber, "Position", "64"),
                (FormNumber, "Frame rate", "24"),
                (
                    Multiline,
                    "Notes",
                    "A wrapped line keeps the caret next to the letter you typed, even when words cross the edge.\nمرحباً بالعالم · שלום עולם 2026",
                ),
                (
                    Composer,
                    "Message",
                    "Use Shift + Enter for a new line.\nReturn sends the message.",
                ),
                (Form, "Password", "eight 🔒"),
                (Form, "Disabled", "Read only"),
                (Form, "Error", "Invalid value"),
                (Canvas, "Canvas", "Text painted by the host"),
            ] {
                let field = cx.new(|cx| {
                    let mut field = TextField::new(kind, label, value, tokens.clone(), window, cx);
                    match label {
                        "Project" => field.begin_editing(cx),
                        "Search" => field.set_placeholder("Find a layer"),
                        "Position" => {
                            field.set_prefix(Some(FieldPrefix::Text("X".into())));
                            field.set_level(Some((0., 100.)));
                            field.set_unit(Some("px".into()));
                        }
                        "Frame rate" => {
                            field.set_unit(Some("fps".into()));
                            field.set_stepper(true);
                        }
                        "Password" => field.set_password(true),
                        "Disabled" => field.set_disabled(true),
                        "Error" => field.set_error(true),
                        _ => {}
                    }
                    field
                });
                if kind == Canvas {
                    cx.observe(&field, |_, _, cx| cx.notify()).detach();
                }
                cx.subscribe_in(&field, window, |_, field, event, window, cx| match event {
                    TextEvent::Key("tab") => window.focus_next(cx),
                    TextEvent::Key("backtab") => window.focus_prev(cx),
                    TextEvent::Submitted(_) => {
                        field.update(cx, |field, cx| field.replace_text("", cx))
                    }
                    _ => {}
                })
                .detach();
                rows.push((label, field));
            }
            Self {
                tokens,
                rows,
                project_undos: 0,
            }
        }
    }

    impl Render for Fields {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let t = &self.tokens;
            let mut panel = div()
                .on_action(cx.listener(|this, _: &ProjectUndo, _, cx| {
                    this.project_undos += 1;
                    cx.notify();
                }))
                .size_full()
                .flex()
                .flex_col()
                .justify_center()
                .bg(rgb(t.colors.panel))
                .text_color(rgb(t.colors.text))
                .font_family(pm_design::TEXT_FONT)
                .text_size(px(t.typography.body))
                .px(px(36.))
                .gap(px(12.))
                .child(
                    div()
                        .mb(px(6.))
                        .text_size(px(18.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child("Text fields")
                        .when(self.project_undos != 0, |d| {
                            d.child(format!(" · Project undo × {}", self.project_undos))
                        }),
                );
            for (label, field) in &self.rows {
                let element = if *label == "Canvas" {
                    let text = field.read(cx).editing_text();
                    let target = field.clone();
                    div()
                        .relative()
                        .h(px(t.metrics.field))
                        .flex()
                        .items_center()
                        .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                            target.update(cx, |f, cx| f.begin_editing_selecting_all(cx));
                        })
                        .child(text)
                        .child(div().absolute().inset_0().child(field.clone()))
                } else {
                    div().child(field.clone())
                };
                panel = panel.child(
                    div()
                        .flex()
                        .items_center()
                        .child(
                            div()
                                .w(px(108.))
                                .text_color(rgb(t.colors.muted))
                                .child(*label),
                        )
                        .child(element.flex_1().min_w_0()),
                );
            }
            panel
        }
    }

    pub fn run() {
        Application::with_platform(gpui_linux::current_platform(false)).run(|cx| {
            // A field must consume Ctrl+Z even with an empty undo stack.
            cx.bind_keys([KeyBinding::new("ctrl-z", ProjectUndo, None)]);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                    Point::default(),
                    size(px(556.), px(596.)),
                ))),
                app_id: Some("powermove-fields".into()),
                ..Default::default()
            };
            cx.open_window(options, |window, cx| {
                if let Some(gpu) = window.gpu_specs() {
                    println!("{} at {}×", gpu.device_name, window.scale_factor());
                }
                cx.new(|cx| Fields::new(window, cx))
            })
            .expect("open the fields example");
        });
    }
}
