//! Both modes show the same time/value graph. Together exposes every
//! eligible segment for individual edits. Only Match All copies easing.
use super::*;

#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum Mode {
    Focus,
    Together,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum Control {
    Mode(Mode),
    Select(usize),
    Page(usize),
    Match,
}

pub(super) struct Track {
    pub name: String,
    pub layer: String,
    pub first: usize,
    pub count: usize,
}

pub(super) struct Button {
    pub bounds: Bounds<Pixels>,
    pub control: Control,
    pub label: String,
    selected: bool,
}

pub(super) struct Layout {
    pub graph: ease::Graph,
    pub buttons: Vec<Button>,
}

impl Layout {
    pub fn control(&self, position: Point<Pixels>) -> Option<Control> {
        self.buttons
            .iter()
            .find(|b| b.bounds.contains(&position))
            .map(|b| b.control)
    }

    pub fn paint(&self, editor: &Editor, t: &Tokens, window: &mut Window, cx: &mut App) {
        for button in &self.buttons {
            let b = button.bounds;
            let hovered = b.contains(&window.mouse_position());
            let c = &t.colors;
            if button.selected || hovered {
                window.paint_quad(
                    PaintQuad::new(b)
                        .corner_radii(px(t.metrics.control_radius))
                        .background(rgb(if button.selected {
                            c.selected_fill
                        } else {
                            c.hover
                        })),
                );
            }
            let color = if button.control == Control::Match {
                c.accent
            } else if button.selected || hovered {
                c.text
            } else {
                c.secondary
            };
            let run = TextRun {
                len: button.label.len(),
                font: window.text_style().font(),
                color: rgb_to_hsla(rgb(color)),
                background_color: None,
                underline: None,
                strikethrough: None,
                letter_spacing: None,
            };
            let text = window.text_system().shape_line(
                button.label.clone().into(),
                px(t.typography.minimum),
                &[run],
            );
            let height = px(t.typography.minimum * t.typography.dense_leading);
            let x = b.center().x - text.width / 2.;
            let left = if let Control::Select(i) = button.control
                && b.size.width > px(100.)
                && text.width < b.size.width - px(40.)
            {
                let thumbnail = Bounds::centered_at(
                    point(b.left() + px(19.), b.center().y),
                    size(px(23.), px(14.)),
                );
                editor.paint_thumbnail(
                    i,
                    thumbnail,
                    if button.selected {
                        c.accent
                    } else {
                        c.secondary
                    },
                    window,
                );
                b.left() + px(37.)
            } else {
                x.max(b.left() + px(3.))
            };
            let origin = point(left, b.center().y - height / 2.);
            window.with_content_mask(
                Some(ContentMask {
                    bounds: b,
                    ..Default::default()
                }),
                |window| {
                    let _ = text.paint(origin, height, TextAlign::Left, None, window, cx);
                },
            );
        }
    }
}

impl Span {
    pub(super) fn unit(&self) -> Option<ease::Curve> {
        let [a, b] = self.ends;
        if self.source.is_none()
            || self.hold
            || self.selected != [true; 2]
            || b.0 <= a.0
            || a.1 == b.1
        {
            return None;
        }
        let [x, y, u, v] = self.curve;
        let mut c = [
            (x - a.0) / (b.0 - a.0),
            (y - a.1) / (b.1 - a.1),
            (u - a.0) / (b.0 - a.0),
            (v - a.1) / (b.1 - a.1),
        ];
        c[0] = c[0].clamp(0., 1.);
        c[2] = c[2].clamp(0., 1.);
        // Don't silently truncate an extreme value tangent on conversion.
        for j in [1, 3] {
            if c[j].abs() > ease::OVERSHOOT + 1e-9 {
                return None;
            }
            c[j] = c[j].clamp(-ease::OVERSHOOT, ease::OVERSHOOT);
        }
        Some(c)
    }

    fn apply_unit(&self, curve: ease::Curve) -> KeyframeCommand {
        KeyframeCommand::SetEasing {
            key_ids: self.keys.clone(),
            curve: EaseSpec::Curve(curve),
        }
    }
}

fn same(a: ease::Curve, b: ease::Curve) -> bool {
    a.into_iter().zip(b).all(|(x, y)| (x - y).abs() < 1e-9)
}

impl Editor {
    pub(super) fn group(&self) -> Vec<(usize, ease::Curve)> {
        self.spans
            .iter()
            .enumerate()
            .filter_map(|(i, s)| Some((i, s.unit()?)))
            .collect()
    }

    pub(super) fn validate_mode(&mut self) {
        self.active = self.active.min(self.spans.len() - 1);
        if self.mode == Mode::Together {
            let group = self.group();
            if group.len() < 2 {
                self.mode = Mode::Focus;
            } else if self.spans[self.active].unit().is_none() {
                self.active = group[0].0;
            }
        }
    }

    pub(super) fn activate(&mut self, control: Control) -> Vec<KeyframeCommand> {
        self.hover_x = None;
        match control {
            Control::Mode(mode) => {
                self.mode = mode;
                self.validate_mode();
            }
            Control::Select(index) | Control::Page(index) => self.active = index,
            Control::Match => {
                let Some(reference) = self.spans[self.active].unit() else {
                    return vec![];
                };
                return self
                    .group()
                    .into_iter()
                    .filter(|(_, curve)| !same(*curve, reference))
                    .map(|(i, _)| self.spans[i].apply_unit(reference))
                    .collect();
            }
        }
        vec![]
    }

    pub(super) fn layout(&self, bounds: Bounds<Pixels>, t: &Tokens) -> Layout {
        let m = t.metrics;
        let gap = px(m.gap);
        let content = bounds.inset(gap);
        // paint_grid extends the well by this much on each side.
        let pad = px(m.keyframe / 2. + m.border);
        let mut buttons = vec![];
        let group = self.group();
        if self.tracks.len() < 2 && group.len() < 2 {
            return Layout {
                graph: ease::Graph::new(content.inset(pad), self.range),
                buttons,
            };
        }
        let together = self.mode == Mode::Together;
        let rows: Vec<_> = if together {
            group.iter().map(|&(i, _)| i).collect()
        } else {
            self.tracks.iter().map(|r| r.first).collect()
        };
        let row_height = px(m.row);
        // The mode switch spans the sidebar. The first property and the
        // graph well start on the same line, even with just two properties.
        let width = px(136.).min(content.size.width * 0.45);
        let top = content.top() + row_height + gap;
        let graph_left = content.left() + width + gap;
        let well = Bounds::new(
            point(graph_left, top),
            size(content.right() - graph_left, content.bottom() - top),
        );
        let pitch = row_height + px(t.space.xs);
        let capacity = (f32::from(well.size.height + px(t.space.xs)) / f32::from(pitch))
            .floor()
            .max(1.) as usize;
        let active_row = rows.iter().rposition(|&i| i <= self.active).unwrap_or(0);
        let first = active_row / capacity * capacity;
        let visible = (rows.len() - first).min(capacity);
        let mut header = |control, label, x, width| {
            buttons.push(Button {
                bounds: Bounds::new(point(x, content.top()), size(width, row_height)),
                control,
                label,
                selected: control == Control::Mode(self.mode),
            });
        };
        let focus_width = if group.len() > 1 {
            (width * 0.44).round()
        } else {
            width
        };
        header(
            Control::Mode(Mode::Focus),
            "Focus".into(),
            content.left(),
            focus_width,
        );
        if group.len() > 1 {
            header(
                Control::Mode(Mode::Together),
                "Together".into(),
                content.left() + focus_width,
                width - focus_width,
            );
        }
        let page_width = if rows.len() > capacity {
            let w = px(m.hit).min(well.size.width / 4.);
            let prev = if first == 0 {
                rows.len() - 1
            } else {
                first - 1
            };
            header(
                Control::Page(rows[prev]),
                "‹".into(),
                content.right() - 2. * w,
                w,
            );
            header(
                Control::Page(rows[(first + visible) % rows.len()]),
                "›".into(),
                content.right() - w,
                w,
            );
            2. * w
        } else {
            px(0.)
        };
        if together {
            let matched = group.iter().all(|(_, c)| same(*c, group[0].1));
            header(
                Control::Match,
                if matched {
                    format!("Matched ({})", group.len())
                } else {
                    format!("Match All ({})", group.len())
                },
                graph_left,
                px(m.hit * 4.).min(well.size.width - page_width),
            );
        }
        for (j, &i) in rows[first..first + visible].iter().enumerate() {
            let track = &self.tracks[self.spans[i].track];
            let mut label = if together && track.count > 1 {
                format!("{} · {}", i - track.first + 1, track.name)
            } else {
                track.name.clone()
            };
            if self
                .tracks
                .iter()
                .any(|other| other.first != track.first && other.name == track.name)
            {
                label = format!("{} · {} · {}", self.spans[i].track + 1, label, track.layer);
            }
            let b = Bounds::new(
                point(content.left(), top + pitch * j as f32),
                size(width, row_height),
            );
            buttons.push(Button {
                bounds: b,
                control: Control::Select(i),
                label,
                selected: first + j == active_row,
            });
        }
        Layout {
            graph: ease::Graph::new(well.inset(pad), self.range),
            buttons,
        }
    }

    fn paint_thumbnail(&self, i: usize, area: Bounds<Pixels>, color: u32, window: &mut Window) {
        let track = &self.tracks[self.spans[i].track];
        let together = self.mode == Mode::Together;
        let indices = if together {
            i..i + 1
        } else {
            track.first..track.first + track.count
        };
        let graph = ease::Graph::new(area, (0., 1.));
        let mut path = PathBuilder::stroke(px(1.4));
        for index in indices {
            let span = &self.spans[index];
            let ([a, b], [x, y, u, v]) = if together {
                let Some(unit) = span.unit() else { continue };
                ([(0., 0.), (1., 1.)], unit)
            } else {
                (span.ends, span.curve)
            };
            path.move_to(graph.to_point(a));
            if span.hold {
                path.line_to(graph.to_point((b.0, a.1)));
                path.line_to(graph.to_point(b));
            } else {
                path.cubic_bezier_to(
                    graph.to_point(b),
                    graph.to_point((x, y)),
                    graph.to_point((u, v)),
                );
            }
        }
        if let Ok(path) = path.build() {
            window.with_content_mask(
                Some(ContentMask {
                    bounds: area.dilate(px(2.)),
                    ..Default::default()
                }),
                |window| window.paint_path(path, rgb(color)),
            );
        }
    }

    // Resolve the stroke at the cursor's time. A property row is always
    // available for curves that coincide over the entire segment.
    pub(super) fn curve_at(&self, layout: &Layout, position: Point<Pixels>) -> Option<usize> {
        if !layout.graph.area.contains(&position) {
            return None;
        }
        let graph = layout.graph;
        let mut best = 6.;
        let mut nearest = None;
        for (i, s) in self.spans.iter().enumerate() {
            if self.mode == Mode::Together && s.unit().is_none() {
                continue;
            }
            let [a, b] = s.ends;
            let [x, y, u, v] = s.curve;
            let time = graph.to_value(position).0;
            if time < a.0 || time > b.0 {
                continue;
            }
            let value = if s.hold {
                a.1
            } else {
                let dt = b.0 - a.0;
                let u = pm_eval::temporal::solve_curve_param(
                    (x - a.0) / dt,
                    (u - a.0) / dt,
                    (time - a.0) / dt,
                );
                pm_eval::temporal::cubic(a.1, y, v, b.1, u)
            };
            let distance = f32::from((graph.to_point((time, value)).y - position.y).abs());
            if distance < best {
                best = distance;
                nearest = Some(i)
            }
        }
        nearest
    }

    pub(super) fn editable(&self, i: usize) -> bool {
        let s = &self.spans[i];
        match self.mode {
            Mode::Together => s.unit().is_some(),
            Mode::Focus => s.track == self.spans[self.active].track,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        Control, EaseSpec, Editor, KeyframeCommand, Layout, Mode, Scale, Span, Track, same,
    };
    use crate::timeline_tests::{Stage, stage};
    use crate::v4_view_tests::PROJECT;
    use gpui::{Bounds, Modifiers, TestAppContext, point, px, size};
    use pm_design::Tokens;
    use pm_kernel::{Call, Caller, Request};

    fn editor_state<R>(s: &Stage, inspect: impl FnOnce(&Editor, &Layout) -> R) -> R {
        s.surface.read_with(&s.vcx, |surface, _| {
            let q = &surface.quick_ease;
            let editor = q.editor.as_ref().unwrap();
            inspect(editor, q.layout.as_ref().unwrap())
        })
    }

    fn click(s: &mut Stage, cx: &mut TestAppContext, control: Control) {
        let pos = editor_state(s, |_, l| {
            l.buttons
                .iter()
                .find(|b| b.control == control)
                .unwrap()
                .bounds
                .center()
        });
        s.vcx.simulate_mouse_move(pos, None, Modifiers::none());
        s.vcx.simulate_click(pos, Modifiers::none());
        s.idle(cx);
    }

    #[::core::prelude::v1::test]
    fn quick_easing_identical_targets_and_excluded_segments() {
        let mut spans: Vec<_> = (0..7)
            .map(|i| Span {
                keys: vec![format!("a{i}"), format!("b{i}")],
                track: i,
                selected: [true; 2],
                ends: [(0., 0.), (1., 1.)],
                curve: [0.25, 0.2, 0.75, 1.],
                hold: false,
                source: Some(Scale {
                    numeric: true,
                    time: 0.,
                    duration: 1.,
                    value: 0.,
                    height: 1.,
                }),
            })
            .collect();
        spans[4].hold = true;
        spans[5].selected[0] = false;
        spans[6].ends[1].1 = 0.;
        let mut e = Editor {
            tracks: spans
                .iter()
                .map(|s| Track {
                    name: format!("Curve {}", s.track),
                    layer: "Layer".into(),
                    first: s.track,
                    count: 1,
                })
                .collect(),
            spans,
            active: 0,
            mode: Mode::Focus,
            selection: Default::default(),
            document: 1,
            revision: 0,
            pressed: None,
            scales: Default::default(),
            time_axis: (0., 1.),
            key_range: [0., 1.],
            playing: false,
            hover_x: None,
            transport_pressed: false,
            range: (-0.15, 1.15),
            pinned: None,
            drag: None,
            dismiss: None,
        };
        let t = Tokens::new(pm_design::Scheme::Dark, Default::default());
        let bounds = Bounds::new(point(px(0.), px(0.)), size(px(520.), px(232.)));
        for mode in [Mode::Together, Mode::Focus] {
            e.activate(Control::Mode(mode));
            for i in 0..4 {
                e.activate(Control::Select(i));
                let l = e.layout(bounds, &t);
                let at = l.graph.to_point((0.75, 1.));
                let (hit, side, _) = e.hit(&l, at, 12.).unwrap();
                assert_eq!((hit, side), (i, 1));
            }
        }
        // A short popup pages through compact rows without moving the header.
        let short = Bounds::new(bounds.origin, size(px(480.), px(146.)));
        let l = e.layout(short, &t);
        let button = |l: &Layout, control| {
            l.buttons
                .iter()
                .find(|b| b.control == control)
                .map(|b| b.bounds)
        };
        let focus = button(&l, Control::Mode(Mode::Focus)).unwrap();
        let together = button(&l, Control::Mode(Mode::Together)).unwrap();
        let row = button(&l, Control::Select(3)).unwrap();
        assert_eq!(focus.left(), row.left());
        assert_eq!(together.right(), row.right());
        assert_eq!(focus.size.height, row.size.height);
        assert_eq!(row.top(), focus.bottom() + px(t.metrics.gap));
        assert_eq!(
            row.top(),
            l.graph.area.top() - px(t.metrics.keyframe / 2. + t.metrics.border)
        );
        assert!(button(&l, Control::Select(0)).is_none());
        let next = l.buttons.iter().find(|b| b.label == "›").unwrap().control;
        e.activate(next);
        let last = e.layout(short, &t);
        assert_eq!(button(&last, Control::Select(6)), Some(row));
        e.activate(Control::Mode(Mode::Together));
        assert_eq!(e.active, 0);
        let originals = e.group();
        assert_eq!(originals.len(), 4);
        assert!(e.activate(Control::Match).is_empty());
        e.spans[1].curve[0] = 0.8;
        let commands = e.activate(Control::Match);
        assert_eq!(commands.len(), 1);
        assert!(
            matches!(&commands[0], KeyframeCommand::SetEasing { key_ids, .. }
            if key_ids == &e.spans[1].keys)
        );
    }

    #[gpui::test]
    fn quick_easing_together_drags_only_the_chosen_overlapping_scale_handle(
        cx: &mut TestAppContext,
    ) {
        let mut project: serde_json::Value =
            serde_json::from_str(&crate::v4_view_tests::project_json(1)).unwrap();
        let mut ids = Vec::new();
        for axis in ["sx", "sy"] {
            let keys: Vec<_> = [50., 80., 150.]
                .into_iter()
                .enumerate()
                .map(|(i, value)| {
                    let id = format!("{axis}{i}");
                    ids.push(id.clone());
                    serde_json::json!({"i": id, "t": 0.5 + 0.5 * i as f64, "v": value})
                })
                .collect();
            project["layers"][0]["p"][axis]["kf"] = keys.into();
        }
        let mut s = crate::timeline_tests::stage_project(cx, project.to_string());
        s.rig
            .kernel
            .call(
                PROJECT,
                Request::new(Caller::native(), pm_kernel::SelectionCall::Keys(ids)),
            )
            .wait()
            .unwrap()
            .unwrap();
        s.surface.update(&mut s.vcx, |t, cx| {
            t.published(cx);
            t.reveal("l0".into(), vec!["sx".into(), "sy".into()], cx);
        });
        s.idle(cx);
        s.surface.update(&mut s.vcx, |t, cx| t.open_easing(cx));
        s.idle(cx);
        click(&mut s, cx, Control::Mode(Mode::Together));
        click(&mut s, cx, Control::Select(2));
        let (before, from) = editor_state(&s, |e, l| {
            assert_eq!(e.group().len(), 4);
            assert_eq!(e.spans[0].curve, e.spans[2].curve);
            let [_, _, x, y] = e.spans[2].curve;
            (e.group(), l.graph.to_point((x, y)))
        });
        s.drag(cx, from, from + point(px(-12.), px(-8.)), Modifiers::none());
        let after = editor_state(&s, |e, _| e.group());
        assert_eq!(after[..2], before[..2]);
        assert_eq!(after[2].1[..2], before[2].1[..2]);
        assert_ne!(after[2].1[2..], before[2].1[2..]);
        assert_eq!(after[3], before[3]);
        s.undo(cx);
        assert_eq!(editor_state(&s, |e, _| e.group()), before);
    }

    #[gpui::test]
    fn quick_easing_individual_handles_in_together_and_match_all_undo(cx: &mut TestAppContext) {
        let mut s = stage(cx, 2);
        let mut commands = Vec::new();
        for (id, channel, time, value) in [
            ("a", "opacity", 0.5, 10.),
            ("b", "opacity", 1.5, 90.),
            ("c", "r", 0.5, 180.),
            ("d", "r", 1., 0.),
            ("e", "r", 1.2, 120.),
            ("f", "r", 1.5, 60.),
        ] {
            commands.push(
                KeyframeCommand::Add {
                    layer_id: "l0".into(),
                    channel: channel.into(),
                    time,
                    key_id: id.into(),
                    value: Some(pm_model::Value::from(value)),
                }
                .into(),
            );
        }
        for (pair, curve) in [
            (["a", "b"], [0.25, 0.1, 0.75, 1.]),
            (["c", "d"], [0.4, 0.2, 0.6, 0.8]),
            (["d", "e"], [0.3, 0.4, 0.8, 0.9]),
            (["e", "f"], [0.2, 0.3, 0.7, 0.6]),
        ] {
            commands.push(
                KeyframeCommand::SetEasing {
                    key_ids: pair.map(str::to_string).to_vec(),
                    curve: EaseSpec::Curve(curve),
                }
                .into(),
            );
        }
        s.rig
            .kernel
            .call(
                PROJECT,
                Request::new(
                    Caller::native(),
                    Call::Transact {
                        label: None,
                        expected_revision: None,
                        body: pm_kernel::WriteBody::Commands(commands),
                    },
                ),
            )
            .wait()
            .unwrap()
            .unwrap();
        s.surface.update(&mut s.vcx, |t, cx| t.published(cx));
        s.idle(cx);
        s.surface.update(&mut s.vcx, |t, cx| {
            t.reveal("l0".into(), vec!["opacity".into(), "r".into()], cx)
        });
        s.idle(cx);
        // Select both tracks via the timeline, including ownership of the keys.
        let origin = s.origin();
        let frame = s.surface.read_with(&s.vcx, |t, _| t.frame().unwrap());
        let ys: Vec<_> = frame
            .ops
            .iter()
            .filter(|o| o.id.starts_with("key:") && !o.decorative)
            .map(|o| origin.y + px((o.bounds.y + o.bounds.height / 2.) as f32))
            .collect();
        assert_eq!(ys.len(), 6, "both animated property rows are visible");
        let from = point(s.at(0, 3.).x, *ys.iter().min().unwrap());
        let to = point(s.at(0, 0.5).x - px(12.), *ys.iter().max().unwrap());
        s.drag(cx, from, to, Modifiers::none());
        let pos = s.surface.read_with(&s.vcx, |t, _| {
            assert_eq!(t.model.selection.keys().len(), 6);
            t.easing_button()
                .expect("Quick Ease beside selected keys")
                .center()
        });
        s.vcx.simulate_mouse_move(pos, None, Modifiers::none());
        s.idle(cx);
        s.vcx
            .executor()
            .advance_clock(std::time::Duration::from_millis(310));
        s.idle(cx);
        let group = |s: &Stage| editor_state(s, |e, _| e.group());
        let before = group(&s);
        assert_eq!(before.len(), 4);
        assert!(!same(before[0].1, before[1].1));
        editor_state(&s, |e, l| {
            assert_eq!(e.mode, Mode::Focus);
            assert!(!e.editable(1));
            let p = e.spans[1].curve;
            assert!(e.hit(l, l.graph.to_point((p[0], p[1])), 10.).is_none());
        });
        click(&mut s, cx, Control::Select(1));
        let handle = |s: &Stage, i| {
            editor_state(s, |e, l| {
                assert!(e.editable(i));
                let c = e.spans[i].curve;
                l.graph.to_point((c[0], c[1]))
            })
        };
        let from = handle(&s, 1);
        s.drag(cx, from, from + point(px(14.), px(3.)), Modifiers::none());
        let focused = group(&s);
        assert_eq!(focused[0], before[0]);
        assert_ne!(focused[1], before[1]);
        s.undo(cx);
        assert_eq!(group(&s), before);
        click(&mut s, cx, Control::Select(0));
        let from = handle(&s, 0);
        s.drag(cx, from, from + point(px(15.), px(-3.)), Modifiers::none());
        let focused = group(&s);
        assert_eq!(focused[1], before[1]);
        assert_ne!(focused[0], before[0]);
        s.undo(cx);
        click(&mut s, cx, Control::Select(1));
        let positions = |s: &Stage| {
            editor_state(s, |e, l| {
                e.spans
                    .iter()
                    .map(|span| span.ends.map(|p| l.graph.to_point(p)))
                    .collect::<Vec<_>>()
            })
        };
        let focus = positions(&s);
        click(&mut s, cx, Control::Mode(Mode::Together));
        assert_eq!(before, group(&s));
        assert_eq!(positions(&s), focus);
        // All three legs of the rotation track remain individually pickable.
        editor_state(&s, |e, l| {
            for (i, span) in e.spans.iter().enumerate() {
                let [x, y, u, v] = span.curve;
                for (side, h) in [(0, (x, y)), (1, (u, v))] {
                    let hit = e.hit(l, l.graph.to_point(h), 10.).unwrap();
                    assert_eq!((hit.0, hit.1), (i, side));
                }
            }
        });
        // Hover past the active segment still follows composition time.
        s.vcx
            .simulate_mouse_move(focus[2][1], None, Modifiers::none());
        s.idle(cx);
        let time = s
            .surface
            .read_with(&s.vcx, |t, _| t.easing_hover_time().unwrap());
        assert!((time - 1.2).abs() < 1e-5);
        let drag = |s: &mut Stage, cx: &mut TestAppContext| {
            let at = handle(s, 1);
            let to = at + point(px(12.), px(-7.));
            s.drag(cx, at, to, Modifiers::none());
            assert!((handle(s, 1) - to).magnitude() < 0.5);
        };
        drag(&mut s, cx);
        let shifted = group(&s);
        assert_eq!(positions(&s), focus);
        assert_eq!(shifted.len(), before.len());
        let dx = shifted[1].1[0] - before[1].1[0];
        let dy = shifted[1].1[1] - before[1].1[1];
        assert!(dx > 0. && dy < 0., "dragging up on a falling segment");
        assert_eq!(shifted[0], before[0]);
        assert_eq!(shifted[1].1[2..], before[1].1[2..]);
        assert_eq!(shifted[2..], before[2..]);
        s.undo(cx);
        assert_eq!(group(&s), before);
        click(&mut s, cx, Control::Match);
        let matched = group(&s);
        assert!(matched.iter().all(|(_, curve)| same(*curve, before[1].1)));
        drag(&mut s, cx);
        let after = group(&s);
        // Match All copies the curve once. It does not link subsequent drags.
        assert_ne!(after[1], matched[1]);
        assert_eq!(after[0], matched[0]);
        assert_eq!(after[2..], matched[2..]);
        s.surface.read_with(&s.vcx, |t, _| {
            for (id, time, value) in [
                ("a", 0.5, 10.),
                ("b", 1.5, 90.),
                ("c", 0.5, 180.),
                ("d", 1., 0.),
                ("e", 1.2, 120.),
                ("f", 1.5, 60.),
            ] {
                let (_, _, key) = t.model.index.key(id).unwrap();
                assert_eq!((key.time, key.value_f64()), (time, Some(value)));
            }
        });
        s.undo(cx);
        assert_eq!(group(&s), matched);
        s.undo(cx);
        assert_eq!(group(&s), before);
    }
}
