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

use std::sync::Arc;

use super::Render3d;
use super::provider::{SceneRequest, Still};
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
