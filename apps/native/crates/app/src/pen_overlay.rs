//! View-only vector artwork. The tool state and the same evaluated paths
//! drive the pointer hit targets, visible handles, and short keyboard hints.
use super::{
    Ghosts, GizmoSurface, Hover, PathAnimation, PathKey, PenPose, PointChange, PointerEdit, Side,
    Target, Tool, add, length, path_contours, sub, transform,
};
use crate::gizmo::ViewFrame;
use gpui::{prelude::*, *};
use pm_design::{Elevation, Text, Tokens};
use pm_model::schema::{Codec, MorphDirection, MorphMatching, PathMorph};
use pm_shell::kit::Recipes;

fn on_screen(frame: ViewFrame, at: [f64; 2]) -> gpui::Point<Pixels> {
    frame.origin
        + point(
            px((at[0] * frame.scale) as f32),
            px((at[1] * frame.scale) as f32),
        )
}

fn line(
    window: &mut Window,
    points: &[gpui::Point<Pixels>],
    color: Rgba,
    width: f32,
    dash: &[Pixels],
) {
    let Some(first) = points.first() else { return };
    let mut path = PathBuilder::stroke(px(width));
    if !dash.is_empty() {
        path = path.dash_array(dash);
    }
    path.move_to(*first);
    for p in &points[1..] {
        path.line_to(*p);
    }
    if let Ok(path) = path.build() {
        window.paint_path(path, color);
    }
}

fn stroke(
    window: &mut Window,
    frame: ViewFrame,
    target: &Target,
    color: Rgba,
    width: f32,
    dash: &[Pixels],
    segments: impl Iterator<Item = usize>,
) {
    let mut path = PathBuilder::stroke(px(width));
    if !dash.is_empty() {
        path = path.dash_array(dash);
    }
    let mut previous = None;
    for segment in segments {
        let [a, b, c, d] = target
            .cubic(segment)
            .project(&target.matrix)
            .0
            .map(|p| on_screen(frame, p));
        if previous != segment.checked_sub(1) || previous.is_none() {
            path.move_to(a);
        }
        path.cubic_bezier_to(d, b, c);
        previous = Some(segment);
    }
    if previous.is_some()
        && let Ok(path) = path.build()
    {
        window.paint_path(path, color);
    }
}

fn circle(window: &mut Window, center: gpui::Point<Pixels>, diameter: f32, fill: Rgba, edge: Rgba) {
    let r = px(diameter / 2.);
    window.paint_quad(
        PaintQuad::new(Bounds::new(center - point(r, r), size(r * 2., r * 2.)))
            .corner_radii(r)
            .background(fill)
            .border_color(edge)
            .border_widths(1.),
    );
}

fn preview_path(target: &Target, preview: &[PointChange]) -> Target {
    let mut result = target.clone();
    let changes: std::collections::HashMap<_, _> = preview
        .iter()
        .filter(|change| change.path == target.path && change.contour == target.contour)
        .map(|change| (&change.point.id, &change.point))
        .collect();
    for vertex in &mut result.vertices {
        if let Some(point) = changes.get(&vertex.id) {
            *vertex = (*point).clone();
        }
    }
    result
}

impl GizmoSurface {
    pub(in crate::gizmo) fn pen_paint(&self, frame: ViewFrame, window: &mut Window, cx: &App) {
        let tool = self.host.tool(cx);
        if !tool.is_vector() {
            if tool == Tool::Select
                && let Some(pair) = self.selected_morph()
            {
                self.paint_morph(frame, window, pair);
            }
            return;
        }
        let tokens = &self.tokens;
        let accent = rgb(tokens.colors.accent);
        let floating = rgb(tokens.colors.floating);
        let selected_edge = rgb(tokens.colors.selected_text);
        let pointer = self.pen_pointer;
        let targets = self
            .pen
            .as_ref()
            .map_or(&[][..], |pose| pose.targets.as_slice());
        let hover = self.pen.as_ref().and_then(|pose| {
            self.pen_drag
                .is_none()
                .then(|| pointer.and_then(|at| self.vector_hover(pose, at, frame.scale, tool)))
                .flatten()
        });
        if tool.edits_points() {
            if let Some(morph) = self.selected_morph() {
                self.paint_morph(frame, window, morph);
            } else {
                self.paint_ghosts(frame, window);
            }
        }
        let preview = self
            .pen_drag
            .as_ref()
            .map_or(&[][..], |d| d.preview.as_slice());
        let placement = self.pen_drag.as_ref().and_then(|drag| {
            let PointerEdit::Draw(drawing) = &drag.edit else {
                return None;
            };
            let vertex = drawing.point(String::new())?;
            let mut target = drawing.target.clone();
            if drawing.drawing.prepend {
                target.vertices.insert(0, vertex);
            } else {
                target.vertices.push(vertex);
            }
            Some(target)
        });
        let replaced = placement
            .as_ref()
            .map(|target| (target.path.clone(), target.contour));
        let paints = targets
            .iter()
            .enumerate()
            .filter(|(_, target)| {
                replaced.as_ref().is_none_or(|(path, contour)| {
                    *path != target.path || *contour != target.contour
                })
            })
            .map(|(i, target)| (Some(i), preview_path(target, preview)))
            .chain(placement.into_iter().map(|target| (None, target)));
        for (index, target) in paints {
            let matrix = &target.matrix;
            let project = |p| on_screen(frame, transform(matrix, p));
            stroke(
                window,
                frame,
                &target,
                accent,
                1.,
                &[],
                0..target.segments(),
            );
            if let Some(Hover::Segment(hit)) = hover
                && Some(hit.target) == index
            {
                stroke(
                    window,
                    frame,
                    &target,
                    accent,
                    2.,
                    &[],
                    std::iter::once(hit.index),
                );
                let at = project(target.cubic(hit.index).at(hit.t));
                circle(window, at, tokens.metrics.gizmo_handle, floating, accent);
            }
            let mut selected = self
                .pen_selection
                .as_ref()
                .map_or_else(std::collections::HashSet::new, |s| s.ids(&target));
            if index.is_none() {
                selected.insert("");
            }
            for (i, vertex) in target.vertices.iter().enumerate() {
                let at = project(vertex.at());
                for side in [Side::In, Side::Out] {
                    let visibility = target.handle_visibility(i, side, &selected);
                    if visibility > 0. && length(vertex.tangent(side)) > 1e-6 {
                        let end = project(vertex.end(side));
                        let ink = accent.opacity(visibility);
                        line(window, &[at, end], ink, 1., &[]);
                        circle(window, end, tokens.metrics.gizmo_handle * 0.65, ink, ink);
                    }
                }
                let (fill, edge) = if selected.contains(vertex.id.as_str()) {
                    (accent, selected_edge)
                } else {
                    (floating, accent)
                };
                circle(window, at, tokens.metrics.gizmo_handle, fill, edge);
            }
            if tool == Tool::Pen
                && self.pen_drag.is_none()
                && let (Some(at), Some(drawing)) = (pointer, self.pen_active.as_ref())
                && drawing.path == target.path
                && drawing.contour == target.contour
                && !target.closed
                && let Some(last) = target.vertices.get(drawing.endpoint(&target, false))
            {
                line(
                    window,
                    &[project(last.at()), on_screen(frame, at)],
                    accent.opacity(0.7),
                    1.,
                    &[px(4.), px(3.)],
                );
                if matches!(self.pen_cursor(at, frame.scale), super::PenCursor::Close)
                    && let Some(first) = target.vertices.get(drawing.endpoint(&target, true))
                {
                    circle(
                        window,
                        project(first.at()),
                        tokens.metrics.keyframe,
                        rgba(0),
                        accent,
                    );
                }
            }
        }
        if let Some(drag) = &self.pen_drag
            && matches!(drag.edit, PointerEdit::Marquee { .. })
            && drag.moved
        {
            let a = on_screen(frame, drag.at);
            let b = on_screen(frame, drag.now);
            let bounds = Bounds::from_corners(
                point(a.x.min(b.x), a.y.min(b.y)),
                point(a.x.max(b.x), a.y.max(b.y)),
            );
            window.paint_quad(
                PaintQuad::new(bounds)
                    .background(accent.opacity(tokens.ink.tint))
                    .border_color(accent)
                    .border_widths(1.),
            );
        }
    }

    fn paint_ghosts(&self, frame: ViewFrame, window: &mut Window) {
        let Some((pose, animation)) = self.active_animation() else {
            return;
        };
        let mode = self
            .pen_ghosts
            .get(&pose.layer)
            .copied()
            .unwrap_or_default();
        if mode == Ghosts::Off {
            return;
        }
        let ink: Rgba = rgb(self.tokens.colors.secondary);
        for key in adjacent_keys(&animation.keys, self.pen_time, mode == Ghosts::Both) {
            for contour in &key.contours {
                stroke(
                    window,
                    frame,
                    contour,
                    ink.opacity(0.65),
                    1.,
                    &[px(4.), px(3.)],
                    0..contour.segments(),
                );
                if let Some(live) = pose
                    .targets
                    .iter()
                    .find(|t| t.path == contour.path && t.contour == contour.contour)
                    && let Some(selection) = &self.pen_selection
                {
                    for id in selection.ids(live) {
                        let a = contour.vertices.iter().find(|p| p.id.as_str() == id);
                        let b = live.vertices.iter().find(|p| p.id.as_str() == id);
                        if let (Some(a), Some(b)) = (a, b) {
                            line(
                                window,
                                &[
                                    on_screen(frame, transform(&contour.matrix, a.at())),
                                    on_screen(frame, transform(&live.matrix, b.at())),
                                ],
                                ink,
                                1.,
                                &[px(1.), px(3.)],
                            );
                        }
                    }
                }
            }
        }
    }

    pub(super) fn active_animation(&self) -> Option<(&PenPose, &PathAnimation)> {
        let pose = self.pen.as_ref()?;
        let selection = self.pen_selection.as_ref()?;
        Some((
            pose,
            pose.animation.iter().find(|a| a.path == selection.path)?,
        ))
    }

    pub(super) fn selected_morph(&self) -> Option<MorphPair<'_>> {
        let (_, animation) = self.active_animation()?;
        let qualifying = |pair: &&[PathKey]| pair_is_morph(&pair[0], &pair[1]);
        let selected = |k: &PathKey| self.pen_keys.contains(&k.id);
        let pair = animation
            .keys
            .windows(2)
            .filter(qualifying)
            .find(|pair| selected(&pair[0]))
            .or_else(|| {
                animation
                    .keys
                    .windows(2)
                    .filter(qualifying)
                    .find(|pair| selected(&pair[1]))
            })?;
        Some(MorphPair {
            from: &pair[0],
            to: &pair[1],
        })
    }

    fn paint_morph(&self, frame: ViewFrame, window: &mut Window, pair: MorphPair<'_>) {
        let accent: Rgba = rgb(self.tokens.colors.accent);
        let neutral: Rgba = rgb(self.tokens.colors.secondary);
        let mut settings = pair.settings();
        if let Some(index) = self.morph_preview_index() {
            settings.start_point = Some(index as f64);
        }
        for (key, color) in [(pair.from, neutral), (pair.to, accent)] {
            for contour in &key.contours {
                stroke(
                    window,
                    frame,
                    contour,
                    color,
                    1.,
                    &[px(4.), px(3.)],
                    0..contour.segments(),
                );
            }
        }
        for [a, b] in pair.travels(&settings) {
            line(
                window,
                &[on_screen(frame, a), on_screen(frame, b)],
                accent.opacity(0.65),
                1.,
                &[px(1.), px(3.)],
            );
        }
        if let Some(drag) = &self.pen_drag
            && let PointerEdit::MorphMatch {
                source,
                choices,
                preview,
                ..
            } = &drag.edit
            && drag.moved
        {
            let destination = preview
                .and_then(|index| choices.get(index))
                .map_or(drag.now, |anchor| anchor.at);
            line(
                window,
                &[on_screen(frame, source.at), on_screen(frame, destination)],
                accent,
                1.5,
                &[px(2.), px(2.)],
            );
        }
        if let Some(decorations) = pair.decorations(frame.scale, self.morph_preview_index()) {
            let points = decorations.arrow.map(|p| on_screen(frame, p));
            line(window, &points, accent, 1., &[]);
            let tip = points[points.len() - 1];
            let from = points[points.len() - 2];
            let [dx, dy] = [f32::from(tip.x - from.x), f32::from(tip.y - from.y)];
            let len = dx.hypot(dy).max(0.01);
            let back = tip - point(px(dx / len * 6.), px(dy / len * 6.));
            let wing = point(px(-dy / len * 3.), px(dx / len * 3.));
            line(window, &[back + wing, tip, back - wing], accent, 1., &[]);
            line(
                window,
                &[
                    on_screen(frame, decorations.badge),
                    on_screen(frame, decorations.start),
                ],
                accent,
                1.,
                &[px(2.), px(2.)],
            );
        }
    }

    pub(in crate::gizmo) fn vector_chips(&self, cx: &App) -> Vec<AnyElement> {
        let tool = self.host.tool(cx);
        let morph = (tool.edits_points() || tool == Tool::Select)
            .then(|| self.selected_morph())
            .flatten();
        if !tool.is_vector() && morph.is_none() {
            return vec![];
        }
        let tokens = &self.tokens;
        let mut chips = vec![];
        if tool.is_vector() {
            let ghosts =
                self.active_animation()
                    .filter(|_| tool.edits_points())
                    .map(|(pose, _)| {
                        self.pen_ghosts
                            .get(&pose.layer)
                            .copied()
                            .unwrap_or_default()
                    });
            let pen = [
                ("", "Click to add a point"),
                ("", "Drag to curve"),
                ("", "Click the first point to close"),
                ("⌥", "break handle"),
                ("↵", "finish"),
            ];
            let edit = [
                (
                    "",
                    match tool {
                        Tool::Bend => "Drag a segment to bend it",
                        Tool::Cut => "Click a point to cut the path",
                        _ => "Drag points or handles",
                    },
                ),
                ("", "Double-click a point: corner ↔ smooth"),
                ("⇧", "click or marquee to multi-select"),
                ("⌫", "delete"),
                ("esc", "done"),
            ];
            let animated = [
                (
                    "",
                    match ghosts.unwrap_or_default() {
                        Ghosts::Previous => "Dashed line = previous keyframe",
                        Ghosts::Both => "Dashed lines = nearby keyframes",
                        Ghosts::Off => "Move points to add a keyframe",
                    },
                ),
                ("⌥← / ⌥→", "jump between keys"),
                ("⇧G", "cycle ghosts"),
                ("K", "key Path"),
                ("esc", "done"),
            ];
            let morphing = [
                ("", "Scrub to see the morph live"),
                ("", "Drag ① to move the start point"),
                ("", "Click the arrow to flip direction"),
                ("M", "morph to…"),
                ("esc", "done"),
            ];
            let hints = if morph.is_some() {
                &morphing
            } else if ghosts.is_some() {
                &animated
            } else if tool == Tool::Pen {
                &pen
            } else {
                &edit
            };
            let mask = self
                .pen
                .as_ref()
                .filter(|p| {
                    tool == Tool::Pen
                        && !p.locked
                        && p.kind != "shape"
                        && super::MASKABLE.contains(&p.kind.as_str())
                })
                .map(|pose| format!("Drawing a mask on {}", pose.name));
            let mut bar = chip(tokens)
                .h(px(30.))
                .max_w_full()
                .overflow_hidden()
                .gap(px(tokens.space.lg));
            if let Some(mask) = mask {
                bar = bar.child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_color(rgb(tokens.colors.text))
                        .child(mask),
                );
            }
            let narrow = self.bounds.size.width < px(760.);
            if let Some(time) = self
                .pen_added_key
                .filter(|_| ghosts.is_some() && morph.is_none() && !narrow)
            {
                bar = bar.child(
                    div()
                        .flex_shrink_0()
                        .child(format!("◆ Path keyframe added at {}", time_label(time))),
                );
            }
            for (i, (key, label)) in hints.iter().enumerate() {
                if narrow && i != 0 && i < 3 {
                    continue;
                }
                let mut hint = div()
                    .flex()
                    .items_center()
                    .flex_shrink_0()
                    .gap(px(tokens.space.xs));
                if !key.is_empty() {
                    let radius = tokens.radius.nested(tokens.radius.md, tokens.space.hair);
                    hint = hint.child(
                        div()
                            .px(px(tokens.space.xs))
                            .corner(tokens, radius)
                            .bg(rgb(tokens.colors.fill_strong))
                            .text_role(tokens, Text::Caption)
                            .child(*key),
                    );
                }
                bar = bar.child(hint.child(*label));
            }
            chips.push(
                div()
                    .absolute()
                    .left_0()
                    .right_0()
                    .bottom(px(tokens.space.xl))
                    .px(px(tokens.space.lg))
                    .flex()
                    .justify_center()
                    .child(bar)
                    .into_any_element(),
            );
        }
        let Some(frame) = self.host.frame(self.bounds, cx) else {
            return chips;
        };
        if let Some(drag) = &self.pen_drag
            && let PointerEdit::Draw(draw) = &drag.edit
            && drag.moved
        {
            let handle = draw.handle;
            let angle = handle[1].atan2(handle[0]).to_degrees().rem_euclid(360.);
            let value = format!("{:.0} px  {:.0}°", length(handle), angle);
            chips.push(self.pin_chip(frame, add(draw.point, handle), value));
        } else if tool == Tool::EditPoints
            && let (Some(at), Some(pose)) = (self.pen_pointer, &self.pen)
            && matches!(
                self.vector_hover(pose, at, frame.scale, tool),
                Some(Hover::Segment(_))
            )
        {
            chips.push(self.pin_chip(frame, at, "Click to insert · ⌘-drag to bend"));
        }
        if let Some(pair) = morph {
            let from = key_label(pair.from);
            let to = key_label(pair.to);
            let legend = chip(tokens)
                .flex_col()
                .items_start()
                .gap(px(tokens.space.xs))
                .py(px(tokens.space.sm))
                .child(div().child(format!("╌  {from}")))
                .child(
                    div()
                        .text_color(rgb(tokens.colors.accent_text))
                        .child(format!("╌  {to}")),
                )
                .child(
                    div().child(if pair.settings().matching == Some(MorphMatching::Manual) {
                        "···  Drag to pair points"
                    } else {
                        "···  Where each point travels"
                    }),
                );
            let origin = frame.origin - self.bounds.origin;
            chips.push(
                div()
                    .absolute()
                    .left(origin.x.max(px(0.)) + px(tokens.space.lg))
                    .top(origin.y.max(px(0.)) + px(tokens.space.lg))
                    .child(legend)
                    .into_any_element(),
            );
            if let Some(decorations) = pair.decorations(frame.scale, self.morph_preview_index()) {
                let at = on_screen(frame, decorations.badge) - self.bounds.origin;
                let size = px(tokens.metrics.keyframe + 4.);
                chips.push(
                    div()
                        .absolute()
                        .left(at.x - size / 2.)
                        .top(at.y - size / 2.)
                        .size(size)
                        .rounded_full()
                        .flex()
                        .justify_center()
                        .items_center()
                        .text_role(tokens, Text::Caption)
                        .text_color(rgb(tokens.colors.selected_text))
                        .bg(rgb(tokens.colors.accent))
                        .child("1")
                        .into_any_element(),
                );
            }
        }
        chips
    }

    fn pin_chip(
        &self,
        frame: ViewFrame,
        at: [f64; 2],
        value: impl Into<SharedString>,
    ) -> AnyElement {
        let tokens = &self.tokens;
        let pos = on_screen(frame, at) - self.bounds.origin;
        chip(tokens)
            .absolute()
            .left(pos.x + px(tokens.space.md))
            .top(pos.y + px(tokens.space.md))
            .py(px(tokens.space.xs))
            .child(value.into())
            .into_any_element()
    }
}

fn chip(tokens: &Tokens) -> Div {
    div()
        .flex()
        .items_center()
        .gap(px(tokens.space.xs))
        .px(px(tokens.space.md))
        .corner(tokens, tokens.radius.md)
        .elevated(tokens, Elevation::Raised)
        .bg(rgb(tokens.colors.floating))
        .text_color(rgb(tokens.colors.secondary))
        .text_role(tokens, Text::Body)
}

fn adjacent_keys(keys: &[PathKey], time: f64, show_next: bool) -> impl Iterator<Item = &PathKey> {
    let prev = keys.iter().rev().find(|k| k.time < time - 1e-6);
    let next = show_next
        .then(|| keys.iter().find(|k| k.time > time + 1e-6))
        .flatten();
    prev.into_iter().chain(next)
}

fn pair_is_morph(a: &PathKey, b: &PathKey) -> bool {
    a.morph.is_some()
        || a.geometry.name != b.geometry.name
        || a.contours.len() != b.contours.len()
        || a.contours.iter().zip(&b.contours).any(|(a, b)| {
            a.closed != b.closed
                || a.vertices.len() != b.vertices.len()
                || a.vertices
                    .iter()
                    .zip(&b.vertices)
                    .any(|(a, b)| a.id != b.id)
        })
}

fn key_label(key: &PathKey) -> String {
    let time = time_label(key.time);
    key.geometry.name.as_ref().map_or(time.clone(), |name| {
        format!("{time} · {}", name.to_string_lossy())
    })
}

fn time_label(time: f64) -> String {
    let secs = time.max(0.) as u64;
    format!("{}:{:02}", secs / 60, secs % 60)
}

#[derive(Clone, Copy)]
pub(super) struct MorphPair<'a> {
    pub(super) from: &'a PathKey,
    pub(super) to: &'a PathKey,
}

#[derive(Clone, Copy)]
pub(super) struct MorphAnchor {
    pub(super) contour: usize,
    pub(super) point: usize,
    pub(super) at: [f64; 2],
}

fn anchors(key: &PathKey) -> impl Iterator<Item = MorphAnchor> + '_ {
    key.contours.iter().flat_map(|target| {
        target
            .vertices
            .iter()
            .enumerate()
            .map(|(point, v)| MorphAnchor {
                contour: target.contour,
                point,
                at: transform(&target.matrix, v.at()),
            })
    })
}

pub(super) struct MorphDecor {
    pub(super) badge: [f64; 2],
    pub(super) start: [f64; 2],
    pub(super) arrow: [[f64; 2]; 9],
    pub(super) choices: Vec<[f64; 2]>,
}

fn contours_by_area(key: &PathKey) -> Vec<&Target> {
    let mut contours: Vec<_> = key.contours.iter().collect();
    contours.sort_by(|a, b| b.area().abs().total_cmp(&a.area().abs()));
    contours
}

impl<'a> MorphPair<'a> {
    pub(super) fn settings(self) -> PathMorph {
        self.from
            .morph
            .as_ref()
            .and_then(|value| PathMorph::decode(value.clone()).ok())
            .unwrap_or_default()
    }

    fn travels(self, settings: &PathMorph) -> Vec<[[f64; 2]; 2]> {
        let Some(target) = self
            .to
            .contours
            .first()
            .or_else(|| self.from.contours.first())
        else {
            return vec![];
        };
        let interpolate = |amount| {
            let geometry = pm_vector::edit::interpolate(
                &self.from.geometry,
                &self.to.geometry,
                amount,
                Some(settings),
            );
            path_contours(&geometry.encode(), target)
        };
        let (from, to) = (interpolate(0.), interpolate(1.));
        from.iter()
            .zip(&to)
            .flat_map(|(a, b)| {
                a.vertices
                    .iter()
                    .zip(&b.vertices)
                    .map(move |(p, q)| [transform(&a.matrix, p.at()), transform(&b.matrix, q.at())])
            })
            .collect()
    }

    fn largest_destination(self) -> Option<&'a Target> {
        self.to
            .contours
            .iter()
            .filter(|target| !target.vertices.is_empty())
            .max_by(|a, b| {
                a.area().abs().total_cmp(&b.area().abs()).then_with(|| {
                    let area =
                        |target: &Target| target.bounds().map_or(0., |b| b.width() * b.height());
                    area(a).total_cmp(&area(b))
                })
            })
    }

    pub(super) fn direction(self) -> MorphDirection {
        match self.settings().direction {
            Some(MorphDirection::Clockwise) => MorphDirection::Clockwise,
            Some(MorphDirection::Counter) => MorphDirection::Counter,
            _ if self
                .largest_destination()
                .is_some_and(|target| target.area() < 0.) =>
            {
                MorphDirection::Counter
            }
            _ => MorphDirection::Clockwise,
        }
    }

    pub(super) fn manual_wire(
        self,
        at: [f64; 2],
        scale: f64,
    ) -> Option<(MorphAnchor, Vec<MorphAnchor>)> {
        let settings = self.settings();
        if settings.matching != Some(MorphMatching::Manual) {
            return None;
        }
        let reach = 6. / scale.max(0.02);
        let travels = self.travels(&settings);
        let nearest = travels
            .iter()
            .filter_map(|[a, b]| {
                let delta = sub(*b, *a);
                if length(delta) < 2. * reach {
                    return None;
                }
                let mix = |t| add(*a, [delta[0] * t, delta[1] * t]);
                let distance = super::geometry::distance_to_line(at, mix(0.2), mix(0.8));
                (distance < reach).then_some((distance, *a))
            })
            .min_by(|a, b| a.0.total_cmp(&b.0))?;
        let source = anchors(self.from).find(|source| length(sub(source.at, nearest.1)) < 1e-6)?;
        let from = contours_by_area(self.from);
        let to = contours_by_area(self.to);
        let rank = from.iter().position(|c| c.contour == source.contour)?;
        let destination = to.get(rank)?.contour;
        let choices = anchors(self.to)
            .filter(|anchor| anchor.contour == destination)
            .collect();
        Some((source, choices))
    }

    pub(super) fn decorations(self, scale: f64, preview: Option<usize>) -> Option<MorphDecor> {
        let target = self.largest_destination()?;
        let choices: Vec<_> = target
            .vertices
            .iter()
            .map(|v| transform(&target.matrix, v.at()))
            .collect();
        let settings = self.settings();
        let index = preview.unwrap_or(settings.start_point.unwrap_or(0.) as usize);
        let start = choices[index % choices.len()];
        let offset = 18. / scale.max(0.02);
        let badge = [start[0], start[1] - offset];
        let right = choices
            .iter()
            .map(|p| p[0])
            .fold(f64::NEG_INFINITY, f64::max);
        let center = transform(&target.matrix, target.bounds_center());
        let clockwise = self.direction() == MorphDirection::Clockwise;
        let arrow = std::array::from_fn(|i| {
            let p = i as f64 / 8.;
            [
                right + offset * (1.3 + (p * std::f64::consts::PI * 0.7).sin()),
                center[1] + offset * if clockwise { 4. * p - 2. } else { 2. - 4. * p },
            ]
        });
        Some(MorphDecor {
            badge,
            start,
            arrow,
            choices,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::{PathKey, adjacent_keys};

    fn key(id: &str, time: f64) -> PathKey {
        PathKey {
            id: id.to_owned(),
            time,
            contours: vec![],
            geometry: Default::default(),
            morph: None,
        }
    }

    #[test]
    fn vector_ghosts_use_the_keys_on_either_side_of_the_playhead() {
        let keys = [key("a", 0.), key("b", 1.), key("c", 2.)];
        let ids = |time, both| {
            adjacent_keys(&keys, time, both)
                .map(|key| key.id.as_str())
                .collect::<Vec<_>>()
        };
        assert_eq!(ids(1., false), ["a"]);
        assert_eq!(ids(1., true), ["a", "c"]);
        assert_eq!(ids(0.5, true), ["a", "b"]);
        assert!(ids(0., false).is_empty());
        assert_eq!(ids(2., true), ["b"]);
    }
}
