//! Motion-blur samples in the render graph (`renderProject`'s slow path for
//! `mb`).

use pm_eval::{JsResult, Scope};
use pm_model::Node;

use super::{Blur, level_fps, sample_offset};
use crate::js;
use crate::plan::{
    Background, Build, CompPlan, Content, Draw, Source, comp_pass, layer_draw, pop_sample_3d,
    push_sample_3d,
};

fn full(width: u32, height: u32) -> [f64; 6] {
    [f64::from(width), 0.0, 0.0, f64::from(height), 0.0, 0.0]
}

/// When every shutter sample of a blurred layer produces an identical draw
/// (stationary transform and identical content), restore its full `alpha` so
/// the layer draws directly without allocating an accumulation target.
fn restore_full_alpha(content: &mut Content, sample_alpha: f64, alpha: f64) -> bool {
    match content {
        Content::Placed(p) => restore_full_alpha(&mut p.content, sample_alpha, alpha),
        Content::Texture {
            source, alpha: a, ..
        } => {
            if matches!(source, Source::Object3d(_)) || (*a - sample_alpha).abs() > 1e-12 {
                return false;
            }
            *a = alpha;
            true
        }
        Content::Solid(s) => {
            if sample_alpha <= 1e-12 {
                return false;
            }
            let scale = alpha / sample_alpha;
            for c in &mut s.color {
                *c *= scale;
            }
            true
        }
        Content::Composite(_) => false,
    }
}

/// The accumulation target of one blurred layer: transparent, in the
/// parent's pixel space.
fn accumulation(
    scope: &Scope<'_, '_>,
    width: u32,
    height: u32,
    draws: Vec<Draw>,
    view: Option<crate::plan::OutputView>,
) -> CompPlan {
    CompPlan {
        composition: scope.comp.id().to_string_lossy(),
        group: true,
        width,
        height,
        background: Background::Transparent,
        draws,
        view,
    }
}

/// A non-group layer with motion blur: `drawContent(L, T + dt, W, H,
/// alpha / n, undefined, true)` for every sample into the layer's target,
/// then the target over the stack at opacity 1. `None` when no sample
/// draws anything.
#[allow(clippy::too_many_arguments)]
pub(crate) fn blur_layer<'d>(
    scope: &mut Scope<'_, 'd>,
    b: &mut Build<'_>,
    layer: &'d Node,
    time: f64,
    width: u32,
    height: u32,
    scale: (f64, f64),
    alpha: f64,
    blur: Blur,
) -> JsResult<Option<Draw>> {
    let n = blur.samples.max(1);
    let outer_shutters = std::mem::replace(&mut b.studio_shutters, n);
    let outer_sample = b.studio_sample;
    let fps = level_fps(scope.comp);
    let sample_alpha = alpha / f64::from(n);
    let outer_center = b.video_center;
    b.video_center = Some(outer_center.unwrap_or(time));
    let mut draws = Vec::with_capacity(n as usize);
    let mut result = Ok(());
    let studio_3d = b.has_studio() && scope.studio_surface(layer);
    let mut held = b.nested_held();
    for s in 0..n {
        b.studio_sample = outer_sample.wrapping_mul(n).wrapping_add(s);
        let mut t = time + sample_offset(s, n, blur.shutter_frames, fps);
        if studio_3d
            && (pm_eval::evaluator::outside_layer_span(layer, t)
                || !scope.active(layer, t).unwrap_or(false))
        {
            // Studio resolves scene membership at the requested tick; keep
            // shutter samples at the layer's in/out boundary inside its span
            // (matching 2D keyframe clamping) so Studio still produces the layer.
            t = time;
        }
        // A 3D object layer draws its scene at the sample time.
        let pushed = match push_sample_3d(scope, b, layer, t, width, height) {
            Ok(p) => p,
            Err(e) => {
                result = Err(e);
                break;
            }
        };
        let drawn = layer_draw(scope, b, layer, t, width, height, scale, sample_alpha);
        if pushed {
            pop_sample_3d(b);
        }
        if s == 0 {
            held = b.nested_held();
        }
        match drawn {
            Ok(Some(d)) => draws.push(d),
            Ok(None) => {}
            Err(e) => {
                result = Err(e);
                break;
            }
        }
    }
    b.video_center = outer_center;
    b.studio_shutters = outer_shutters;
    b.studio_sample = outer_sample;
    result?;
    if draws.is_empty() {
        return Ok(None);
    }
    if draws.len() == n as usize
        && n > 1
        && draws[1..].iter().all(|d| d == &draws[0])
        && restore_full_alpha(&mut draws[0].content, sample_alpha, alpha)
    {
        // The other samples' nested compositions go with them.
        b.drop_nested_to(held);
        return Ok(Some(draws.swap_remove(0)));
    }
    Ok(Some(Draw {
        layer: js::layer_id(layer),
        matrix: full(width, height),
        content: Content::Texture {
            source: Source::Accumulate(std::sync::Arc::new(accumulation(
                scope,
                width,
                height,
                draws,
                b.level_view(scope, width, height, scale),
            ))),
            uv: [0.0, 0.0, 1.0, 1.0],
            alpha: 1.0,
        },
    }))
}

/// A group with motion blur: its members' compositing pass at every sample
/// time with motion blur off inside (`renderProject(proj, T + dt, …,
/// {groupParent, mblur: false})`), each accumulated at `1/n`, the sum drawn
/// at the group's opacity.
#[allow(clippy::too_many_arguments)]
pub(crate) fn blur_group<'d>(
    scope: &mut Scope<'_, 'd>,
    b: &mut Build<'_>,
    group: &'d Node,
    time: f64,
    width: u32,
    height: u32,
    scale: (f64, f64),
    alpha: f64,
    blur: Blur,
) -> Draw {
    let n = blur.samples.max(1);
    let outer_shutters = std::mem::replace(&mut b.studio_shutters, n);
    let outer_sample = b.studio_sample;
    let fps = level_fps(scope.comp);
    let outer_blur = b.blur.take();
    let outer_center = b.video_center;
    b.video_center = Some(outer_center.unwrap_or(time));
    let mut draws = Vec::with_capacity(n as usize);
    for s in 0..n {
        b.studio_sample = outer_sample.wrapping_mul(n).wrapping_add(s);
        let t = time + sample_offset(s, n, blur.shutter_frames, fps);
        let pass = comp_pass(scope, b, t, width, height, scale, true, Some(group));
        draws.push(Draw {
            layer: js::layer_id(group),
            matrix: full(width, height),
            content: Content::Texture {
                source: Source::Comp(std::sync::Arc::new(pass)),
                uv: [0.0, 0.0, 1.0, 1.0],
                alpha: 1.0 / f64::from(n),
            },
        });
    }
    b.video_center = outer_center;
    b.studio_shutters = outer_shutters;
    b.studio_sample = outer_sample;
    b.blur = outer_blur;
    Draw {
        layer: js::layer_id(group),
        matrix: full(width, height),
        content: Content::Texture {
            source: Source::Accumulate(std::sync::Arc::new(accumulation(
                scope,
                width,
                height,
                draws,
                b.level_view(scope, width, height, scale),
            ))),
            uv: [0.0, 0.0, 1.0, 1.0],
            alpha,
        },
    }
}
