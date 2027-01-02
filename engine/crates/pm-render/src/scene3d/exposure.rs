//! Motion blur of a whole Studio stack.
//!
//! The layers of one Studio scene are pictures of a single traced frame. Blur
//! switched on for some of them asks for each separately, at each shutter
//! sample, and then stacks the pictures: every layer costs a full render of
//! the scene, and pixels that several layers share (soft focus, edges) lose
//! light when their partial coverages are drawn over one another.
//!
//! [`expose`] turns such a run of draws into one accumulation whose samples
//! each draw the complete stack, so a sample costs one render. Layers without
//! motion blur stay where they are at the frame's own time
//! ([`super::provider::Still`]).

use std::ops::Range;
use std::sync::Arc;

use super::Render3d;
use super::provider::{SceneRequest, Still};
use crate::composite::{LayerNode, Node};
use crate::plan::{Background, CompPlan, Content, Draw, Source};

/// A Studio layer drawn as it is over the full output at `alpha`.
fn studio(draw: &Draw) -> Option<(&super::Object3dPlan, &SceneRequest, f64)> {
    let Content::Texture { source: Source::Object3d(object), uv, alpha } = &draw.content else {
        return None;
    };
    let Render3d::Studio { request, .. } = &object.kind else {
        return None;
    };
    (*uv == [0.0, 0.0, 1.0, 1.0] && request.still.is_none()).then_some((object, request, *alpha))
}

/// The samples of a layer drawn over the full output with motion blur only.
fn blurred(draw: &Draw) -> Option<&Arc<CompPlan>> {
    let Content::Texture { source: Source::Accumulate(plan), uv, alpha } = &draw.content else {
        return None;
    };
    let share = 1.0 / plan.draws.len().max(1) as f64;
    (*uv == [0.0, 0.0, 1.0, 1.0]
        && *alpha == 1.0
        && plan.background == Background::Transparent
        && plan.draws.iter().all(|d| {
            d.matrix == draw.matrix && studio(d).is_some_and(|(_, _, a)| (a - share).abs() < 1e-9)
        }))
    .then_some(plan)
}

/// The run of Studio layers at the start of `draws`, when some are blurred: how
/// many draws it covers, and the single draw that exposes them together. `None`
/// leaves the draws as they are.
pub(crate) fn expose(draws: &[Draw]) -> Option<(usize, Draw)> {
    let first = draws.first()?;
    let mut shell: Option<&Arc<CompPlan>> = None;
    let mut len = 0;
    for draw in draws {
        if draw.matrix != first.matrix {
            break;
        }
        if let Some(plan) = blurred(draw) {
            if shell.is_some_and(|s| s.draws.len() != plan.draws.len() || s.view != plan.view) {
                break;
            }
            shell = Some(plan);
        } else if studio(draw).is_none_or(|(_, _, alpha)| alpha != 1.0) {
            break;
        }
        len += 1;
    }
    let shell = shell?;
    let run = &draws[..len];
    let samples = shell.draws.len();
    let sharp = run.iter().find_map(|d| studio(d).map(|(_, request, _)| request.ticks));
    // A layer at its in or out point repeats the frame's own time for samples
    // outside its span. Samples lie evenly about that time, so without a sharp
    // layer to name it, it is the middle of the times in use.
    let mut times: Vec<i64> = run
        .iter()
        .filter_map(blurred)
        .flat_map(|plan| plan.draws.iter().filter_map(studio).map(|(_, r, _)| r.ticks))
        .collect();
    times.sort_unstable();
    times.dedup();
    let center = sharp.or_else(|| (times.len() % 2 == 1).then(|| times[times.len() / 2]));

    let full = first.matrix;
    let mut exposed = Vec::with_capacity(samples);
    for sample in 0..samples {
        let taken: Vec<_> = run
            .iter()
            .map(|draw| blurred(draw).map_or(draw, |plan| &plan.draws[sample]))
            .map(|draw| studio(draw).map(|(object, request, _)| (draw, object, request)))
            .collect::<Option<_>>()?;
        let time = taken
            .iter()
            .map(|(_, _, r)| r.ticks)
            .find(|t| Some(*t) != center)
            .or(center)?;
        let moving: Vec<String> = taken
            .iter()
            .filter(|(_, _, r)| r.ticks == time)
            .map(|(_, object, _)| object.layer.clone())
            .collect();
        // Everything else must be at the frame's own time.
        if taken.iter().any(|(_, _, r)| r.ticks != time && Some(r.ticks) != center) {
            return None;
        }
        let still = (moving.len() < taken.len())
            .then(|| center.map(|ticks| Arc::new(Still { ticks, moving })))
            .flatten();
        // Every layer of the sample is one request with one seed.
        let lead = run.iter().find_map(blurred).and_then(|plan| studio(&plan.draws[sample]))?;
        let Render3d::Studio { request, settings, final_output, shutter_samples } = &lead.0.kind else {
            return None;
        };
        let kind = Render3d::Studio {
            request: SceneRequest { ticks: time, still, ..request.clone() },
            settings: *settings,
            final_output: *final_output,
            shutter_samples: *shutter_samples,
        };
        exposed.push(Draw {
            layer: first.layer.clone(),
            matrix: full,
            content: Content::Texture {
                source: Source::Comp(Arc::new(CompPlan {
                    draws: taken
                        .iter()
                        .map(|(draw, object, _)| Draw {
                            layer: draw.layer.clone(),
                            matrix: full,
                            content: Content::Texture {
                                source: Source::Object3d(Box::new(super::Object3dPlan {
                                    layer: object.layer.clone(),
                                    scene: object.scene.clone(),
                                    kind: kind.clone(),
                                })),
                                uv: [0.0, 0.0, 1.0, 1.0],
                                alpha: 1.0,
                            },
                        })
                        .collect(),
                    ..(**shell).clone()
                })),
                uv: [0.0, 0.0, 1.0, 1.0],
                alpha: 1.0 / samples as f64,
            },
        });
    }
    Some((
        len,
        Draw {
            layer: first.layer.clone(),
            matrix: full,
            content: Content::Texture {
                source: Source::Accumulate(Arc::new(CompPlan {
                    draws: exposed,
                    ..(**shell).clone()
                })),
                uv: [0.0, 0.0, 1.0, 1.0],
                alpha: 1.0,
            },
        },
    ))
}

/// A level whose Studio layers are several pictures, as one has a target of its
/// own: for an effect, a mask, a matte or a blend mode.
pub(crate) struct Level {
    /// From the bottom: where the draws of each picture start and how many they
    /// are, and which of `layers` it holds.
    pub pictures: Vec<(usize, usize, Range<usize>)>,
    pub layers: Vec<Draw>,
    /// One of them has an effect.
    pub effects: bool,
}

/// What draws a picture of `draws`, out of its node if it has one.
pub(crate) fn picture(draws: &[Draw], first: usize, covered: usize) -> &[Draw] {
    alone(&draws[first]).map_or(&draws[first..first + covered], std::slice::from_ref)
}

/// The one draw of a layer that has a target of its own.
fn alone(draw: &Draw) -> Option<&Draw> {
    match &draw.content {
        Content::Composite(node) => match &**node {
            Node::Layer(LayerNode { content, .. }) => content.first().filter(|_| content.len() == 1),
            _ => None,
        },
        _ => None,
    }
}

/// What a Studio layer renders, at the first moment if it is blurred.
pub(crate) fn traced(draw: &Draw) -> Option<&super::Object3dPlan> {
    match &draw.content {
        Content::Texture { source: Source::Object3d(object), .. } => {
            matches!(object.kind, Render3d::Studio { .. }).then_some(object)
        }
        Content::Texture { source: Source::Accumulate(plan), .. } => plan.draws.first().and_then(traced),
        _ => None,
    }
}

/// The Studio layers of `draws` where they are several pictures.
pub(crate) fn level(draws: &[Draw]) -> Option<Level> {
    let mut level = Level { pictures: Vec::new(), layers: Vec::new(), effects: false };
    let (mut plain, mut apart) = (false, false);
    for (at, draw) in draws.iter().enumerate() {
        let inner = alone(draw);
        if traced(inner.unwrap_or(draw)).is_none() {
            plain = false;
            continue;
        }
        level.layers.push(inner.unwrap_or(draw).clone());
        apart |= inner.is_some();
        level.effects |= matches!(&draw.content, Content::Composite(node) if matches!(&**node, Node::Layer(n) if n.effects.is_some()));
        let end = level.layers.len();
        match level.pictures.last_mut().filter(|_| plain && inner.is_none()) {
            Some((_, covered, held)) => {
                *covered += 1;
                held.end = end;
            }
            None => level.pictures.push((at, 1, end - 1..end)),
        }
        plain = inner.is_none();
    }
    let together = level.layers.iter().all(|draw| draw.matrix == level.layers[0].matrix);
    (together && apart && level.pictures.len() > 1).then_some(level)
}

impl Level {
    /// Every layer at every moment, at its part of the exposure, where some have
    /// motion blur: where a layer was seen for half of it, the one behind has the
    /// other half, and drawn over one another they lose light. `None` where none
    /// has any, or a layer fades.
    pub fn moments(&self) -> Option<Vec<Vec<Draw>>> {
        let (covered, exposed) = expose(&self.layers)?;
        if covered < self.layers.len() {
            return None;
        }
        let Content::Texture { source: Source::Accumulate(plan), .. } = &exposed.content else {
            return None;
        };
        let share = 1.0 / plan.draws.len() as f64;
        plan.draws
            .iter()
            .map(|moment| match &moment.content {
                Content::Texture { source: Source::Comp(stack), .. } => {
                    let mut draws = stack.draws.clone();
                    for draw in &mut draws {
                        if let Content::Texture { alpha, .. } = &mut draw.content {
                            *alpha = share;
                        }
                    }
                    Some(draws)
                }
                _ => None,
            })
            .collect()
    }
}

/// The layers of an [`expose`]d draw, and what each of its samples renders.
pub(crate) fn samples(draw: &Draw) -> Option<(Vec<&str>, Vec<&Render3d>)> {
    fn object(draw: &Draw) -> Option<&super::Object3dPlan> {
        match &draw.content {
            Content::Texture { source: Source::Object3d(object), .. } => Some(object),
            _ => None,
        }
    }
    let Content::Texture { source: Source::Accumulate(plan), .. } = &draw.content else {
        return None;
    };
    let stacks = plan
        .draws
        .iter()
        .map(|d| match &d.content {
            Content::Texture { source: Source::Comp(stack), .. } => Some(stack),
            _ => None,
        })
        .collect::<Option<Vec<_>>>()?;
    let layers = stacks.first()?.draws.iter().filter_map(object).map(|o| o.layer.as_str()).collect();
    let kinds = stacks.iter().map(|s| object(s.draws.first()?).map(|o| &o.kind)).collect::<Option<_>>()?;
    Some((layers, kinds))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scene3d::provider::{Denoise, Settings, Tier};
    use crate::scene3d::{Object3dPlan, Scene3d};

    const FULL: [f64; 6] = [64., 0., 0., 64., 0., 0.];

    fn layer(id: &str, ticks: i64, alpha: f64) -> Draw {
        Draw {
            layer: id.into(),
            matrix: FULL,
            content: Content::Texture {
                source: Source::Object3d(Box::new(Object3dPlan {
                    layer: id.into(),
                    scene: Arc::new(Scene3d::empty(64, 64)),
                    kind: Render3d::Studio {
                        request: SceneRequest {
                            composition: "comp".into(),
                            revision: 1,
                            ticks,
                            width: 64,
                            height: 64,
                            still: None,
                        },
                        settings: Settings {
                            revision: 1,
                            preview: Tier::Fast,
                            seed: 1,
                            denoise: Denoise::Oidn,
                        },
                        final_output: true,
                        shutter_samples: 1,
                    },
                })),
                uv: [0., 0., 1., 1.],
                alpha,
            },
        }
    }

    fn blur(id: &str, ticks: &[i64]) -> Draw {
        let draws: Vec<_> = ticks.iter().map(|t| layer(id, *t, 1. / ticks.len() as f64)).collect();
        Draw {
            layer: id.into(),
            matrix: FULL,
            content: Content::Texture {
                source: Source::Accumulate(Arc::new(CompPlan {
                    composition: "comp".into(),
                    group: false,
                    width: 64,
                    height: 64,
                    background: Background::Transparent,
                    draws,
                    view: None,
                })),
                uv: [0., 0., 1., 1.],
                alpha: 1.,
            },
        }
    }

    fn requests(draw: &Draw) -> Vec<SceneRequest> {
        samples(draw)
            .unwrap()
            .1
            .iter()
            .map(|kind| match kind {
                Render3d::Studio { request, .. } => request.clone(),
                _ => unreachable!(),
            })
            .collect()
    }

    #[test]
    fn a_stack_with_some_blurred_layers_is_traced_once_a_sample() {
        let draws = [layer("floor", 100, 1.), blur("ball", &[90, 110]), layer("wall", 100, 1.)];
        let (covered, draw) = expose(&draws).unwrap();
        assert_eq!(covered, 3);
        assert_eq!(samples(&draw).unwrap().0, ["floor", "ball", "wall"]);
        let taken = requests(&draw);
        assert_eq!(taken.iter().map(|r| r.ticks).collect::<Vec<_>>(), [90, 110]);
        for request in taken {
            let still = request.still.unwrap();
            assert_eq!((still.ticks, still.moving.as_slice()), (100, &["ball".to_owned()][..]));
        }
    }

    #[test]
    fn layers_that_all_blur_leave_nothing_still() {
        let draws = [blur("a", &[90, 110]), blur("b", &[90, 110])];
        let (covered, draw) = expose(&draws).unwrap();
        assert_eq!(covered, 2);
        assert!(requests(&draw).iter().all(|r| r.still.is_none()));
        // One layer by itself is no different.
        assert_eq!(expose(&draws[..1]).unwrap().0, 1);
    }

    #[test]
    fn a_layer_at_its_end_holds_the_time_of_the_frame() {
        let draws = [blur("a", &[90, 100]), blur("b", &[90, 110])];
        let (_, draw) = expose(&draws).unwrap();
        let taken = requests(&draw);
        assert_eq!(taken[0].still, None);
        let still = taken[1].still.as_ref().unwrap();
        assert_eq!((still.ticks, still.moving.as_slice()), (100, &["b".to_owned()][..]));
    }

    /// `content` in a target of its own, with an effect or without.
    fn apart(content: Draw, effect: bool) -> Draw {
        struct Nothing;
        impl crate::composite::EffectPasses for Nothing {
            fn key(&self) -> Vec<u8> {
                Vec::new()
            }
            fn record(
                &self,
                _: &mut crate::composite::effects::EffectContext<'_>,
                _: crate::composite::effects::Covered<'_>,
                _: Option<crate::composite::effects::Covered<'_>>,
            ) -> Result<Option<pm_gpu::Target>, String> {
                Ok(None)
            }
        }
        let effects = effect.then(|| crate::composite::PreparedEffects {
            padding: crate::composite::Padding::NONE,
            backdrop: false,
            passes: Arc::new(Nothing),
        });
        let node = LayerNode {
            layer: content.layer.clone(),
            content: vec![content],
            masks: None,
            effects,
            matte: None,
            blend: pm_protocol::color::BlendMode::Normal,
            alpha: 1.,
            transition: None,
            dof: None,
        };
        Draw { layer: node.layer.clone(), matrix: FULL, content: Content::Composite(Box::new(Node::Layer(node))) }
    }

    #[test]
    fn layers_an_effect_keeps_apart_are_exposed_together() {
        let draws = [
            layer("sky", 100, 1.),
            layer("floor", 100, 1.),
            apart(blur("ball", &[90, 110]), true),
            layer("wall", 100, 1.),
        ];
        let level = level(&draws).unwrap();
        assert_eq!(level.pictures, [(0, 2, 0..2), (2, 1, 2..3), (3, 1, 3..4)]);
        assert_eq!(picture(&draws, 0, 2), &draws[..2]);
        assert_eq!(picture(&draws, 2, 1), &[blur("ball", &[90, 110])]);
        let moments = level.moments().unwrap();
        assert_eq!(moments.len(), 2);
        for (moment, ticks) in moments.iter().zip([90, 110]) {
            assert_eq!(moment.iter().map(|d| d.layer.as_str()).collect::<Vec<_>>(), ["sky", "floor", "ball", "wall"]);
            for draw in moment {
                let Content::Texture { alpha, .. } = &draw.content else { unreachable!() };
                let Render3d::Studio { request, .. } = &traced(draw).unwrap().kind else { unreachable!() };
                assert_eq!((*alpha, request.ticks), (0.5, ticks));
                assert_eq!(request.still.as_ref().unwrap().ticks, 100);
            }
        }
    }

    #[test]
    fn only_blur_beside_a_layer_of_its_own_needs_moments() {
        let (ball, wall) = (|| blur("ball", &[90, 110]), || layer("wall", 100, 1.));
        let moments = |draws: &[Draw]| level(draws).map(|l| l.moments().is_some());
        assert_eq!(moments(&[ball(), wall()]), None);
        assert_eq!(moments(&[apart(ball(), false), wall()]), Some(true));
        assert_eq!(moments(&[apart(layer("ball", 100, 1.), false), wall()]), Some(false));
        assert_eq!(moments(&[apart(ball(), true)]), None);
        assert_eq!(moments(&[apart(layer("ball", 100, 1.), true), wall()]), Some(false));
        assert_eq!(moments(&[apart(ball(), true), layer("wall", 100, 0.5)]), Some(false));
        assert_eq!(moments(&[ball(), apart(wall(), true)]), Some(true));
    }

    #[test]
    fn other_draws_are_left_as_they_are() {
        assert!(expose(&[layer("a", 100, 1.), layer("b", 100, 1.)]).is_none());
        assert!(expose(&[layer("a", 100, 0.5), blur("b", &[90, 110])]).is_none());
        // The run ends before a layer that fades.
        let draws = [blur("a", &[90, 110]), layer("b", 100, 0.5)];
        assert_eq!(expose(&draws).unwrap().0, 1);
        let mut moved = blur("b", &[90, 110]);
        moved.matrix[4] = 5.;
        assert_eq!(expose(&[blur("a", &[90, 110]), moved]).unwrap().0, 1);
    }
}
