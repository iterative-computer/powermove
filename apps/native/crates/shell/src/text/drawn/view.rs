use super::*;
use crate::kit;

pub(super) struct Layout {
    text: ShapedText,
    mask: Mask,
    viewport: Bounds<Pixels>,
    line: Pixels,
    offset: Point<Pixels>,
    scroll: Point<Pixels>,
}

impl Layout {
    fn origin(&self) -> Point<Pixels> {
        self.viewport.origin + self.offset - self.scroll
    }
    fn position(&self, caret: CaretPosition) -> Point<Pixels> {
        self.text
            .visual_position_for_caret(self.mask.map(caret, true), self.line)
            .unwrap_or_default()
    }
    pub(super) fn bounds(&self, r: Range<usize>, caret: CaretPosition) -> Bounds<Pixels> {
        if !r.is_empty() {
            let visible = self.mask.map_selection(selection(r.clone()), true);
            if let Some(first) = self
                .text
                .selection_bounds(visible.byte_range(), self.line)
                .first()
            {
                return Bounds::new(self.origin() + first.origin, first.size);
            }
        }
        let pos = if caret.index == r.start {
            caret
        } else {
            CaretPosition::attached_to_next_cluster(r.start)
        };
        Bounds::new(self.origin() + self.position(pos), size(px(1.), self.line))
    }
    pub(super) fn hit(&self, p: Point<Pixels>) -> CaretPosition {
        let hit = self
            .text
            .closest_caret_for_pixel_point(p - self.origin(), self.line)
            .unwrap_or_else(|edge| edge);
        self.mask.map(hit, false)
    }
    fn span(&self, p: Point<Pixels>, kind: TextSelectionKind) -> Range<usize> {
        let r = self
            .text
            .selection_from_pixel_point(p - self.origin(), self.line, kind);
        self.mask.map_selection(selection(r), false).byte_range()
    }
    fn clamp_scroll(&mut self) {
        let limit = self.text.size(self.line);
        self.scroll.x = self.scroll.x.clamp(
            px(0.),
            (limit.width + px(1.) - self.viewport.size.width).max(px(0.)),
        );
        self.scroll.y = self.scroll.y.clamp(
            px(0.),
            (limit.height - self.viewport.size.height).max(px(0.)),
        );
    }
    fn reveal(&mut self, caret: CaretPosition) {
        let p = self.position(caret);
        let size = self.viewport.size;
        self.scroll.x = self.scroll.x.min(p.x).max(p.x + px(1.) - size.width);
        self.scroll.y = self.scroll.y.min(p.y).max(p.y + self.line - size.height);
        self.clamp_scroll();
    }
}

#[derive(Clone)]
pub(super) enum Drag {
    Select {
        initial: Range<usize>,
        kind: Option<TextSelectionKind>,
    },
    Number {
        start: Pixels,
        value: f64,
        moved: bool,
    },
}

impl TextField {
    fn line(&self) -> Pixels {
        px((self.tokens.typography.body
            * if self.kind == TextKind::Composer {
                1.5
            } else {
                1.35
            })
        .ceil())
    }

    fn shape(&self, text: String, width: Pixels, hint: bool, window: &Window) -> ShapedText {
        let t = &self.tokens;
        let mut run = window.text_style().to_run(text.len());
        run.font = font(
            self.code
                .clone()
                .unwrap_or_else(|| pm_design::TEXT_FONT.into()),
        );
        if self.kind.number() {
            run.font.features = figures();
        }
        run.color = rgb_to_hsla(rgb(if hint && self.kind == TextKind::Composer {
            t.colors.faint
        } else if hint {
            t.colors.muted
        } else if self.editing {
            t.colors.text
        } else {
            self.ink.unwrap_or(t.colors.text)
        }));
        window
            .text_system()
            .shape_text(
                text,
                px(t.typography.body),
                &[run],
                self.multiline().then_some((width - px(1.)).max(px(1.))),
                None,
            )
            .expect("shape text")
    }

    fn rows(&self, window: &Window) -> f32 {
        let Some(layout) = &self.layout else {
            return self.editor.text.split('\n').count() as f32;
        };
        if self.password {
            return 1.;
        }
        if layout.text.text == self.editor.text {
            return layout.text.line_count().max(1) as f32;
        }
        self.shape(
            self.editing_text(),
            layout.viewport.size.width,
            false,
            window,
        )
        .line_count()
        .max(1) as f32
    }
    pub fn composer_height_capped(&self, window: &mut Window, max_lines: f32) -> f32 {
        (self.rows(window).min(max_lines) * f32::from(self.line()) + 2. * COMPOSER_TEXT_ORIGIN.1)
            .max(self.tokens.metrics.hit)
    }
    pub fn composer_height(&self, window: &mut Window) -> f32 {
        self.composer_height_capped(window, self.tokens.metrics.composer_max_lines)
    }

    fn layout_at(&mut self, viewport: Bounds<Pixels>, window: &Window) {
        let mask = if self.password {
            Mask::new(&self.editor.text)
        } else {
            Mask::default()
        };
        let shown = if self.password {
            mask.display()
        } else {
            self.editing_text()
        };
        let text = self.shape(shown, viewport.size.width, false, window);
        let resized = self
            .layout
            .as_ref()
            .is_none_or(|l| l.viewport.size != viewport.size);
        let scroll = self.layout.as_ref().map(|l| l.scroll).unwrap_or_default();
        let spare = (viewport.size.width - text.width() - px(1.)).max(px(0.));
        let right = self.kind == TextKind::FormNumber
            || (!self.multiline()
                && text
                    .visual_lines()
                    .first()
                    .is_some_and(|line| line.direction.is_rtl()));
        let line = self.line();
        let offset = point(
            if right { spare } else { px(0.) },
            if self.multiline() {
                px(0.)
            } else {
                (viewport.size.height - line) / 2.
            },
        );
        let mut layout = Layout {
            text,
            mask,
            viewport,
            line,
            offset,
            scroll,
        };
        if !self.editing && !self.multiline() {
            layout.scroll = Point::default();
        } else if self.editing && (self.reveal || resized) {
            layout.reveal(self.editor.selection.caret);
        }
        layout.clamp_scroll();
        self.reveal = false;
        self.layout = Some(layout);
    }

    pub(super) fn refresh_layout(&mut self, window: &Window) {
        if let Some(layout) = &self.layout {
            self.layout_at(layout.viewport, window);
        }
    }

    pub(super) fn navigate(
        &mut self,
        movement: TextMovement,
        extend: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        self.refresh_layout(window);
        let Some(layout) = &self.layout else { return };
        let s = layout.mask.map_selection(self.editor.selection, true);
        let moved =
            layout
                .text
                .selection_movement(s, movement, extend, self.vertical_x, layout.line);
        self.editor
            .select(layout.mask.map_selection(moved.result, false));
        self.moved(cx);
        self.vertical_x = moved.vertical_navigation_x;
    }

    fn press(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let was_editing = self.editing;
        cx.stop_propagation();
        let Some(layout) = &self.layout else {
            return;
        };
        let p = event.position;
        let caret = layout.hit(p);
        #[cfg(target_os = "linux")]
        if event.button == MouseButton::Middle {
            // Focusing can publish an old selection. Sample PRIMARY first.
            let paste = cx.read_from_primary().and_then(|i| i.text());
            self.editor.select(caret.into());
            self.focus.focus(window, cx);
            self.start(cx);
            if let Some(text) = paste {
                self.insert(None, &text, false, None, cx);
            } else if was_editing {
                self.moved(cx);
            }
            return;
        }
        if self.kind.number()
            && (!was_editing || p.x < layout.viewport.left())
            && event.click_count == 1
            && !event.modifiers.shift
            && let Ok(value) = self.editor.text.trim().parse::<f64>()
        {
            self.drag = Some(Drag::Number {
                start: p.x,
                value,
                moved: false,
            });
            self.editor.select(selection(0..self.editor.text.len()));
        } else {
            let kind = match event.click_count {
                0 | 1 => None,
                2 => Some(TextSelectionKind::Word),
                _ => Some(TextSelectionKind::HardLine),
            };
            let initial = kind
                .map(|k| layout.span(p, k))
                .unwrap_or(caret.index..caret.index);
            self.editor.select(if event.modifiers.shift {
                self.editor.selection.with_caret(caret)
            } else if kind.is_some() {
                selection(initial.clone())
            } else {
                caret.into()
            });
            self.drag = Some(Drag::Select { initial, kind });
        }
        self.focus.focus(window, cx);
        if was_editing {
            self.moved(cx);
        } else {
            self.start(cx);
        }
    }

    fn drag_to(&mut self, p: Point<Pixels>, cx: &mut Context<Self>) {
        let (Some(drag), Some(layout)) = (&mut self.drag, &self.layout) else {
            return;
        };
        match drag {
            Drag::Number {
                start,
                value,
                moved,
            } => {
                let dx = f32::from(p.x - *start);
                if !*moved && dx.abs() < 3. {
                    return;
                }
                let n = *value + (dx / 3.).round() as f64;
                let continuing = *moved;
                if self.number(n, continuing, cx)
                    && let Some(Drag::Number { moved, .. }) = &mut self.drag
                {
                    *moved = true;
                }
            }
            Drag::Select { initial, kind } => {
                let next = if let Some(kind) = kind {
                    let r = layout.span(p, *kind);
                    if r.start < initial.start {
                        CaretSelection::from(r.start..initial.end)
                    } else {
                        selection(initial.start..r.end.max(initial.end))
                    }
                } else {
                    self.editor.selection.with_caret(layout.hit(p))
                };
                if next != self.editor.selection {
                    self.editor.select(next);
                    self.moved(cx);
                }
            }
        }
    }

    fn release(&mut self, _: &MouseUpEvent, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(self.drag.take(), Some(Drag::Number { moved: true, .. })) {
            self.finish(false, cx);
            window.blur(cx);
        }
    }

    fn wheel(&mut self, event: &ScrollWheelEvent, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(layout) = &mut self.layout {
            let before = layout.scroll;
            layout.scroll = before - event.delta.pixel_delta(layout.line);
            layout.clamp_scroll();
            if before != layout.scroll {
                self.reveal = false;
                cx.notify();
                cx.stop_propagation();
            }
        }
    }

    fn autoscroll(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !matches!(self.drag, Some(Drag::Select { .. })) {
            return;
        }
        let p = window.mouse_position();
        let Some(l) = &mut self.layout else { return };
        let b = l.viewport;
        let distance = |x: Pixels, start: Pixels, end: Pixels| {
            (x - x.clamp(start, end)).clamp(-px(36.), px(36.))
        };
        let before = l.scroll;
        l.scroll = before
            + point(
                distance(p.x, b.left(), b.right()),
                distance(p.y, b.top(), b.bottom()),
            );
        l.clamp_scroll();
        if l.scroll != before {
            self.drag_to(p, cx);
            self.reveal = false;
            window.request_animation_frame();
        }
    }

    fn paint(&mut self, viewport: Bounds<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let reflow = self.multiline()
            && !self.fill
            && self
                .layout
                .as_ref()
                .is_none_or(|l| l.viewport.size.width != viewport.size.width);
        self.layout_at(viewport, window);
        if reflow {
            window.request_animation_frame();
        }
        if self.enabled() {
            window.handle_input(
                &self.focus,
                ElementInputHandler::new(viewport, cx.entity()),
                cx,
            );
        }
        self.autoscroll(window, cx);
        if self.kind == TextKind::Canvas {
            return;
        }
        let layout = self.layout.as_ref().unwrap();
        let origin = layout.origin();
        let line = layout.line;
        let s = layout.mask.map_selection(self.editor.selection, true);
        let t = &self.tokens;
        let scale = window.scale_factor();
        let pixel = px(1. / scale);
        let hint = (layout.text.text.is_empty() && !self.placeholder.is_empty()).then(|| {
            self.shape(self.placeholder.to_string(), viewport.size.width, true, window)
        });
        // One line that runs past its room fades there, until it is written in.
        let end = match &hint {
            Some(hint) => viewport.left() + hint.width(),
            None => origin.x + layout.text.width(),
        };
        let mut mask = ContentMask { bounds: viewport, ..Default::default() };
        if !self.multiline() && (hint.is_some() || !self.editing) && end > viewport.right() {
            mask.fade_out.right = px(t.space.xl);
        }
        window.with_content_mask(
            Some(mask),
            |window| {
                if self.editing {
                    for mut rect in layout.text.selection_bounds(s.byte_range(), line) {
                        rect.origin = rect.origin + origin;
                        window.paint_quad(
                            PaintQuad::new(rect).background(kit::ink(t.colors.text, 0.20)),
                        );
                    }
                }
                // Parley has already positioned RTL rows at the trailing edge.
                // Paint at those offsets without applying direction a second time.
                if let Some(hint) = &hint {
                    let _ = hint.paint(
                        point(viewport.left(), origin.y),
                        line,
                        TextAlign::Left,
                        None,
                        window,
                        cx,
                    );
                } else {
                    let _ = layout
                        .text
                        .paint(origin, line, TextAlign::Left, None, window, cx);
                }
                // An inspector's unit belongs beside the digits at rest.
                // It never participates in selection or scrolling.
                if self.kind.dense()
                    && !self.editing
                    && !layout.text.text.is_empty()
                    && let Some(unit) = self.unit.as_ref()
                {
                    let x = origin.x + layout.text.width() + px(unit_gap(unit, t.space.hair));
                    let unit = self.shape(unit.to_string(), viewport.size.width, true, window);
                    let _ = unit.paint(point(x, origin.y), line, TextAlign::Left, None, window, cx);
                }
                if let Some(mark) = self.editor.marked.clone() {
                    let range = layout
                        .mask
                        .map_selection(selection(mark), true)
                        .byte_range();
                    for rect in layout.text.selection_bounds(range, line) {
                        let start = origin + point(rect.left(), rect.bottom() - pixel);
                        window.paint_quad(
                            PaintQuad::new(Bounds::new(start, size(rect.size.width, pixel)))
                                .background(rgb(t.colors.text)),
                        );
                    }
                }
                if self.editing && s.is_empty() && self.caret_visible {
                    let p = origin + layout.position(self.editor.selection.caret);
                    let x = (p.x * scale).round() / scale;
                    let rect = Bounds::new(point(x, p.y + px(1.)), size(pixel, line - px(2.)));
                    window.paint_quad(PaintQuad::new(rect).background(rgb(t.colors.text)));
                }
            },
        );
    }
}

impl Render for TextField {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.subscriptions.is_empty() {
            self.subscriptions
                .push(cx.on_focus(&self.focus, window, |field, _, cx| field.start(cx)));
            self.subscriptions
                .push(cx.on_blur(&self.focus, window, |field, _, cx| field.finish(false, cx)));
        }
        let enabled = self.enabled();
        let request = self.request_focus.take();
        if enabled && request == Some(true) {
            self.focus.focus(window, cx);
        }
        if (!enabled || request == Some(false)) && self.focus.is_focused(window) {
            window.blur(cx);
        }
        if self.focus.is_focused(window) {
            self.start(cx);
        } else if self.editing {
            self.finish(false, cx);
        }
        let t = &self.tokens;
        let composer = self.kind == TextKind::Composer;
        let multiline = self.multiline();
        let well = !self.bare && !self.segment && self.kind != TextKind::Canvas;
        let y = if composer {
            COMPOSER_TEXT_ORIGIN.1
        } else if multiline && !self.bare {
            ((t.metrics.field - f32::from(self.line())) / 2.).max(t.space.xs)
        } else {
            0.
        };
        let gap = if composer {
            COMPOSER_TEXT_ORIGIN.0
        } else if self.bare {
            0.
        } else {
            t.metrics.gap
        };
        let left = if self.prefix.is_some() {
            FieldPrefix::lead(t, self.slim)
        } else {
            gap
        };
        let right = if self.bare {
            0.
        } else if self.slim || self.segment {
            t.space.hair
        } else if self.unit.is_some() {
            t.space.xs
        } else {
            gap
        };
        let height = if composer {
            self.composer_height(window)
        } else if multiline {
            (self.rows(window).min(6.) * f32::from(self.line()) + 2. * y).max(t.metrics.field)
        } else if self.inline_name {
            window.line_height().into()
        } else if self.bare {
            self.line().into()
        } else {
            t.metrics.field
        };
        let level = self
            .level
            .filter(|(min, max)| max > min)
            .and_then(|(min, max)| {
                let n = self.value.trim().parse::<f64>().ok()?;
                Some(((n - min) / (max - min)).clamp(0., 1.) as f32)
            });
        let radius = if multiline {
            t.metrics.control_radius
        } else {
            t.metrics.inner_radius
        };
        let (filter, alpha) = crate::native_control::reveal_paint(self.build);
        let field = cx.entity();
        let drag = field.downgrade();
        let mut root = div()
            .id("text-field")
            .relative()
            .w_full()
            .min_w_0()
            .filter(filter)
            .opacity(if self.disabled { 0.45 } else { alpha })
            .flex()
            .items_center()
            .pl(px(left))
            .pr(px(right))
            .py(px(y))
            .text_size(px(t.typography.body))
            .font_family(pm_design::TEXT_FONT)
            .text_color(rgb(t.colors.muted))
            .aria_label(self.label.borrow().clone())
            .when(self.fill, |d| d.h_full())
            .when(!self.fill, |d| d.h(px(height)))
            .when(well, |d| {
                let edge = if self.error {
                    vec![kit::shadow(
                        rgb(t.colors.danger),
                        0.,
                        0.,
                        t.metrics.border,
                        true,
                    )]
                } else if self.editing {
                    kit::editing_edge(t)
                } else if self.level.is_some() {
                    kit::level_edge(t)
                } else {
                    kit::well_edge(t)
                };
                d.rounded(px(radius))
                    .bg(kit::well_fill(t))
                    .shadow(edge)
                    .when(enabled && !self.editing, |d| {
                        let over = kit::ink(t.colors.text, t.translucency.selected);
                        d.hover_style(move |s| s.bg(over))
                    })
            })
            .children(
                level
                    .filter(|_| !self.editing)
                    .map(|f| kit::level_bar(t, f)),
            )
            .children(
                self.prefix
                    .as_ref()
                    .map(|p| p.element(t, self.slim, window)),
            )
            .child(
                canvas(
                    |_, _, _| (),
                    move |bounds, _, window, cx| {
                        field.update(cx, |field, cx| field.paint(bounds, window, cx));
                    },
                )
                .flex_1()
                .min_w_0()
                .h_full(),
            )
            .children(
                self.unit
                    .as_ref()
                    .filter(|_| !self.kind.dense())
                    .map(|unit| {
                        div()
                            .flex_none()
                            .ml(px(unit_gap(unit, t.space.hair)))
                            .child(unit.clone())
                    }),
            );
        if self.stepper && self.kind.number() {
            let mut stepper = div()
                .flex_none()
                .flex()
                .flex_col()
                .h_full()
                .w(px(t.metrics.field * 0.75));
            for up in [true, false] {
                let name = if up { "chevron.up" } else { "chevron.down" };
                stepper = stepper.child(
                    div()
                        .flex_1()
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(crate::symbol::symbol(
                            name,
                            t.typography.minimum,
                            crate::symbol::Weight::Regular,
                            t.colors.muted,
                            window,
                        ))
                        .when(enabled, |d| {
                            d.on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |field, e: &MouseDownEvent, window, cx| {
                                    field.focus.focus(window, cx);
                                    field.start(cx);
                                    field.step(up, e.modifiers.shift, cx);
                                    cx.stop_propagation();
                                }),
                            )
                        }),
                );
            }
            root = root.child(stepper);
        }
        if enabled {
            root = root
                .track_focus(&self.focus)
                .key_context("TextField")
                .on_key_down(cx.listener(Self::key))
                .when(self.kind != TextKind::Canvas, |d| {
                    d.cursor(CursorStyle::IBeam)
                        .on_mouse_down(MouseButton::Left, cx.listener(Self::press))
                        .when(cfg!(target_os = "linux"), |d| {
                            d.on_mouse_down(MouseButton::Middle, cx.listener(Self::press))
                        })
                        .on_mouse_down_out(cx.listener(|field, _, window, cx| {
                            if field.focus.is_focused(window) {
                                window.blur(cx);
                            }
                        }))
                        .on_mouse_move_all(move |e, phase, _, _, cx| {
                            if phase == DispatchPhase::Capture
                                && e.pressed_button == Some(MouseButton::Left)
                            {
                                let _ = drag.update(cx, |field, cx| field.drag_to(e.position, cx));
                            }
                        })
                        .on_mouse_up(MouseButton::Left, cx.listener(Self::release))
                        .on_mouse_up_out(MouseButton::Left, cx.listener(Self::release))
                        .on_scroll_wheel(cx.listener(Self::wheel))
                });
        }
        root
    }
}
