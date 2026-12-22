//! Ordered SVG paint operations for the float GPU painter. Geometry is
//! resolved here, while coverage and colour stay in GPU float storage.

use kurbo::{Affine, BezPath, Cap, Join, Point, Rect, Shape, Stroke};
use std::sync::Arc;

use super::{SvgDocument, affine, bez};
use crate::render::scene::FLATTEN_TOLERANCE;
use crate::render::svg_depth::with_stack;

#[derive(Clone, Debug)]
pub struct FloatStop {
    pub offset: f32,
    /// Straight alpha, sRGB encoded colour. SVG interpolates these before
    /// multiplying by opacity and coverage.
    pub rgba: [f32; 4],
}

#[derive(Clone, Debug)]
pub enum FloatGradient {
    Linear {
        p0: [f32; 2],
        p1: [f32; 2],
        inverse: [f32; 6],
    },
    Radial {
        focus: [f32; 2],
        center: [f32; 2],
        radius: f32,
        focus_radius: f32,
        inverse: [f32; 6],
    },
}

#[derive(Clone, Debug)]
pub enum FloatPaint {
    Solid([f32; 4]),
    Gradient {
        geometry: FloatGradient,
        stops: Vec<FloatStop>,
        spread: usvg::SpreadMethod,
        opacity: f32,
    },
    /// A raster the painter made itself (a filtered group's result), drawn
    /// pixel for pixel: texel `floor(p / rate) - origin` for grid pixel `p`.
    /// The draw's outline is the raster's rectangle on the grid.
    Image {
        index: usize,
        origin: [i32; 2],
        rate: u32,
        opacity: f32,
    },
}

#[derive(Clone, Debug)]
pub struct FloatDraw {
    /// Device coordinates, disjoint contours with nonzero winding.
    pub outline: BezPath,
    pub paint: FloatPaint,
}

#[derive(Clone, Debug)]
pub struct FloatGroup {
    pub children: Vec<FloatNode>,
    pub opacity: f32,
    pub blend: usvg::BlendMode,
    pub clip: Option<Vec<FloatNode>>,
    pub mask: Option<Vec<FloatNode>>,
    pub mask_luminance: bool,
    /// Filters run on the group's source graphic before its clip, mask and opacity.
    pub filters: Vec<FloatFilter>,
}

#[derive(Clone, Debug)]
pub struct FloatFilter {
    /// Resolved filter and primitive regions, input graph and color spaces.
    pub filter: Arc<usvg::filter::Filter>,
    /// Filter user coordinates to device pixels.
    pub transform: Affine,
    /// SVG 1.1 filterRes; `Some(None)` means an invalid or zero grid.
    pub resolution: Option<Option<[u32; 2]>>,
}

fn attach_resolutions(
    nodes: &mut [FloatNode],
    resolutions: &std::collections::HashMap<String, Option<[u32; 2]>>,
) {
    for node in nodes {
        if let FloatNode::Group(group) = node {
            for filter in &mut group.filters {
                filter.resolution = resolutions.get(filter.filter.id()).copied();
            }
            attach_resolutions(&mut group.children, resolutions);
            if let Some(clip) = &mut group.clip {
                attach_resolutions(clip, resolutions);
            }
            if let Some(mask) = &mut group.mask {
                attach_resolutions(mask, resolutions);
            }
        }
    }
}

#[derive(Clone, Debug)]
pub enum FloatNode {
    Draw(FloatDraw),
    Group(FloatGroup),
}

struct OutlineJob {
    path: BezPath,
    transform: Affine,
    rule: usvg::FillRule,
}

fn fill_outlines(nodes: &mut [FloatNode], iter: &mut std::vec::IntoIter<BezPath>) {
    for node in nodes {
        match node {
            FloatNode::Draw(draw) => {
                if let Some(resolved) = iter.next() {
                    draw.outline = resolved;
                }
            }
            FloatNode::Group(group) => {
                fill_outlines(&mut group.children, iter);
                if let Some(clip) = &mut group.clip {
                    fill_outlines(clip, iter);
                }
                if let Some(mask) = &mut group.mask {
                    fill_outlines(mask, iter);
                }
            }
        }
    }
}

fn resolve_jobs(jobs: Vec<OutlineJob>) -> Vec<BezPath> {
    use crate::render::scene::{CoverageItem, FillRule, ItemStyle, OutlineScratch};
    let resolve_one = |job: OutlineJob, scratch: &mut OutlineScratch| -> BezPath {
        CoverageItem {
            path: job.path,
            transform: job.transform,
            style: ItemStyle::Fill(match job.rule {
                usvg::FillRule::NonZero => FillRule::NonZero,
                usvg::FillRule::EvenOdd => FillRule::EvenOdd,
            }),
            color: [1.0; 4],
        }
        .device_outline_with(scratch)
    };
    let workers = std::thread::available_parallelism()
        .map(usize::from)
        .unwrap_or(1)
        .min(8);
    if workers < 2 || jobs.len() < 8 {
        let mut scratch = OutlineScratch::default();
        let mut out = Vec::with_capacity(jobs.len());
        for job in jobs {
            out.push(resolve_one(job, &mut scratch));
        }
        return out;
    }
    let threads = workers.min(jobs.len() / 2).max(1);
    let chunk_size = jobs.len().div_ceil(threads);
    let mut chunks: Vec<Vec<OutlineJob>> = Vec::with_capacity(threads);
    let mut iter = jobs.into_iter();
    while iter.len() > 0 {
        chunks.push(iter.by_ref().take(chunk_size).collect());
    }
    let parts: Vec<Vec<BezPath>> = std::thread::scope(|s| {
        let mut handles = Vec::with_capacity(chunks.len());
        for chunk in chunks {
            handles.push(s.spawn(move || {
                let mut scratch = OutlineScratch::default();
                let mut out = Vec::with_capacity(chunk.len());
                for job in chunk {
                    out.push(resolve_one(job, &mut scratch));
                }
                out
            }));
        }
        let mut results = Vec::with_capacity(handles.len());
        for h in handles {
            results.push(
                h.join()
                    .unwrap_or_else(|p| std::panic::resume_unwind(p)),
            );
        }
        results
    });
    let total: usize = parts.iter().map(Vec::len).sum();
    let mut merged = Vec::with_capacity(total);
    for part in parts {
        merged.extend(part);
    }
    merged
}

impl SvgDocument {
    /// The paint tree under the authored transform. `None` selects the
    /// established resvg path for features the float painter cannot draw.
    pub fn float_scene(&self, transform: Affine, clip: &[Point]) -> Option<Vec<FloatNode>> {
        if !self.gpu_paintable() || !transform.as_coeffs().iter().all(|v| v.is_finite()) {
            return None;
        }
        let tree: &usvg::Tree = &self.tree;
        with_stack(self.depth, || {
            let mut jobs = Vec::new();
            let mut nodes = children(tree.root(), transform, &mut jobs)?;
            let resolved = resolve_jobs(jobs);
            fill_outlines(&mut nodes, &mut resolved.into_iter());
            attach_resolutions(&mut nodes, &self.filter_res);
            if !clip.is_empty() {
                let mut outline = BezPath::new();
                for (i, p) in clip.iter().enumerate() {
                    if i == 0 {
                        outline.move_to(*p);
                    } else {
                        outline.line_to(*p);
                    }
                }
                outline.close_path();
                nodes = vec![FloatNode::Group(FloatGroup {
                    children: nodes,
                    opacity: 1.0,
                    blend: usvg::BlendMode::Normal,
                    clip: Some(vec![FloatNode::Draw(FloatDraw {
                        outline,
                        paint: FloatPaint::Solid([1.0; 4]),
                    })]),
                    mask: None,
                    mask_luminance: false,
                    filters: Vec::new(),
                })];
            }
            Some(nodes)
        })
    }
}

fn children(
    group: &usvg::Group,
    transform: Affine,
    jobs: &mut Vec<OutlineJob>,
) -> Option<Vec<FloatNode>> {
    let mut out = Vec::new();
    for node in group.children() {
        match node {
            usvg::Node::Path(p) => path(p, transform, &mut out, jobs)?,
            usvg::Node::Group(g) => out.extend(group_node(g, transform, jobs)?),
            usvg::Node::Text(t) => out.extend(group_node(t.flattened(), transform, jobs)?),
            usvg::Node::Image(_) => return None,
        }
    }
    Some(out)
}

fn group_node(
    g: &usvg::Group,
    parent: Affine,
    jobs: &mut Vec<OutlineJob>,
) -> Option<Vec<FloatNode>> {
    let t = parent * affine(g.transform());
    let mut children = children(g, t, jobs)?;
    if !g.should_isolate() {
        return Some(children);
    }
    // One draw composited normally needs no isolated layer: its group
    // opacity is the draw's own (`<path opacity>` becomes such a group).
    if g.clip_path().is_none()
        && g.mask().is_none()
        && g.filters().is_empty()
        && g.blend_mode() == usvg::BlendMode::Normal
        && let [FloatNode::Draw(draw)] = children.as_mut_slice()
    {
        let o = g.opacity().get();
        match &mut draw.paint {
            FloatPaint::Solid(rgba) => rgba[3] *= o,
            FloatPaint::Gradient { opacity, .. } | FloatPaint::Image { opacity, .. } => {
                *opacity *= o
            }
        }
        return Some(children);
    }
    let clip = if let Some(c) = g.clip_path() {
        Some(clip_path(c, t, jobs)?)
    } else {
        None
    };
    let (mask, mask_luminance) = if let Some(m) = g.mask() {
        (Some(mask(m, t, jobs)?), m.kind() == usvg::MaskType::Luminance)
    } else {
        (None, false)
    };
    Some(vec![FloatNode::Group(FloatGroup {
        children,
        opacity: g.opacity().get(),
        blend: g.blend_mode(),
        clip,
        mask,
        mask_luminance,
        filters: g
            .filters()
            .iter()
            .map(|f| FloatFilter {
                filter: f.clone(),
                transform: t,
                resolution: None,
            })
            .collect(),
    })])
}

fn clip_path(c: &usvg::ClipPath, t: Affine, jobs: &mut Vec<OutlineJob>) -> Option<Vec<FloatNode>> {
    // The clip's geometry is painted opaque white. Its own clip path is an
    // intersection, represented by a nested isolated group.
    let parent = t;
    let t = t * affine(c.transform());
    let children = clip_children(c.root(), t, jobs)?;
    if let Some(outer) = c.clip_path() {
        Some(vec![FloatNode::Group(FloatGroup {
            children,
            opacity: 1.0,
            blend: usvg::BlendMode::Normal,
            clip: Some(clip_path(outer, parent, jobs)?),
            mask: None,
            mask_luminance: false,
            filters: Vec::new(),
        })])
    } else {
        Some(children)
    }
}

fn clip_children(
    group: &usvg::Group,
    t: Affine,
    jobs: &mut Vec<OutlineJob>,
) -> Option<Vec<FloatNode>> {
    let mut out = Vec::new();
    for node in group.children() {
        match node {
            usvg::Node::Path(p) if p.is_visible() => {
                if let Some(f) = p.fill() {
                    let rule = f.rule();
                    let outline = push_outline(bez(p.data()), t, rule, jobs);
                    out.push(FloatNode::Draw(FloatDraw {
                        outline,
                        paint: FloatPaint::Solid([1.0; 4]),
                    }));
                }
            }
            usvg::Node::Group(g) => {
                let gt = t * affine(g.transform());
                let mut nested = clip_children(g, gt, jobs)?;
                if let Some(c) = g.clip_path() {
                    nested = vec![FloatNode::Group(FloatGroup {
                        children: nested,
                        opacity: 1.0,
                        blend: usvg::BlendMode::Normal,
                        clip: Some(clip_path(c, gt, jobs)?),
                        mask: None,
                        mask_luminance: false,
                        filters: Vec::new(),
                    })];
                }
                out.extend(nested);
            }
            usvg::Node::Text(text) => out.extend(clip_children(text.flattened(), t, jobs)?),
            _ => {}
        }
    }
    Some(out)
}

fn mask(m: &usvg::Mask, t: Affine, jobs: &mut Vec<OutlineJob>) -> Option<Vec<FloatNode>> {
    let mut nodes = children(m.root(), t, jobs)?;
    let r = m.rect();
    let region = Rect::new(
        f64::from(r.left()),
        f64::from(r.top()),
        f64::from(r.right()),
        f64::from(r.bottom()),
    );
    nodes = vec![FloatNode::Group(FloatGroup {
        children: nodes,
        opacity: 1.0,
        blend: usvg::BlendMode::Normal,
        clip: Some(vec![FloatNode::Draw(FloatDraw {
            outline: push_outline(
                region.to_path(FLATTEN_TOLERANCE),
                t,
                usvg::FillRule::NonZero,
                jobs,
            ),
            paint: FloatPaint::Solid([1.0; 4]),
        })]),
        mask: None,
        mask_luminance: false,
        filters: Vec::new(),
    })];
    if let Some(inner) = m.mask() {
        nodes = vec![FloatNode::Group(FloatGroup {
            children: nodes,
            opacity: 1.0,
            blend: usvg::BlendMode::Normal,
            clip: None,
            mask: Some(mask(inner, t, jobs)?),
            mask_luminance: inner.kind() == usvg::MaskType::Luminance,
            filters: Vec::new(),
        })];
    }
    Some(nodes)
}

fn path(
    p: &usvg::Path,
    t: Affine,
    out: &mut Vec<FloatNode>,
    jobs: &mut Vec<OutlineJob>,
) -> Option<()> {
    if !p.is_visible() {
        return Some(());
    }
    let fill = |out: &mut Vec<FloatNode>, jobs: &mut Vec<OutlineJob>| -> Option<()> {
        let Some(f) = p.fill() else {
            return Some(());
        };
        let b = p.data().bounds();
        if b.width() == 0.0 || b.height() == 0.0 {
            return Some(());
        }
        let paint = paint(f.paint(), f.opacity().get(), t)?;
        out.push(FloatNode::Draw(FloatDraw {
            outline: push_outline(bez(p.data()), t, f.rule(), jobs),
            paint,
        }));
        Some(())
    };
    let stroke = |out: &mut Vec<FloatNode>, jobs: &mut Vec<OutlineJob>| -> Option<()> {
        let Some(s) = p.stroke() else {
            return Some(());
        };
        let paint = paint(s.paint(), s.opacity().get(), t)?;
        let join = match s.linejoin() {
            usvg::LineJoin::Miter | usvg::LineJoin::MiterClip => Join::Miter,
            usvg::LineJoin::Round => Join::Round,
            usvg::LineJoin::Bevel => Join::Bevel,
        };
        let cap = match s.linecap() {
            usvg::LineCap::Butt => Cap::Butt,
            usvg::LineCap::Round => Cap::Round,
            usvg::LineCap::Square => Cap::Square,
        };
        let mut style = Stroke::new(f64::from(s.width().get()))
            .with_join(join)
            .with_caps(cap)
            .with_miter_limit(f64::from(s.miterlimit().get()));
        if let Some(dashes) = s.dasharray() {
            style = style.with_dashes(
                f64::from(s.dashoffset()),
                dashes.iter().map(|d| f64::from(*d)),
            );
        }
        let c = t.as_coeffs();
        let scale = c[0].hypot(c[1]).max(c[2].hypot(c[3])).max(1e-9);
        let expanded = kurbo::stroke(
            bez(p.data()).iter(),
            &style,
            &kurbo::StrokeOpts::default(),
            FLATTEN_TOLERANCE / scale / 4.0,
        );
        out.push(FloatNode::Draw(FloatDraw {
            outline: push_outline(expanded, t, usvg::FillRule::NonZero, jobs),
            paint,
        }));
        Some(())
    };
    match p.paint_order() {
        usvg::PaintOrder::FillAndStroke => {
            fill(out, jobs)?;
            stroke(out, jobs)?;
        }
        usvg::PaintOrder::StrokeAndFill => {
            stroke(out, jobs)?;
            fill(out, jobs)?;
        }
    }
    Some(())
}

fn paint(p: &usvg::Paint, opacity: f32, t: Affine) -> Option<FloatPaint> {
    let solid = |c: usvg::Color| {
        FloatPaint::Solid([
            f32::from(c.red) / 255.0,
            f32::from(c.green) / 255.0,
            f32::from(c.blue) / 255.0,
            opacity,
        ])
    };
    let gradient = |base: &usvg::BaseGradient, geometry: FloatGradient| FloatPaint::Gradient {
        geometry,
        spread: base.spread_method(),
        opacity,
        stops: base
            .stops()
            .iter()
            .map(|s| FloatStop {
                offset: s.offset().get(),
                rgba: [
                    f32::from(s.color().red) / 255.0,
                    f32::from(s.color().green) / 255.0,
                    f32::from(s.color().blue) / 255.0,
                    s.opacity().get(),
                ],
            })
            .collect(),
    };
    Some(match p {
        usvg::Paint::Color(c) => solid(*c),
        usvg::Paint::LinearGradient(g) => {
            let inv = (t * affine(g.transform())).inverse();
            if !inv.as_coeffs().iter().all(|x| x.is_finite()) {
                return None;
            }
            gradient(
                g,
                FloatGradient::Linear {
                    p0: [g.x1(), g.y1()],
                    p1: [g.x2(), g.y2()],
                    inverse: inv.as_coeffs().map(|x| x as f32),
                },
            )
        }
        usvg::Paint::RadialGradient(g) => {
            let inv = (t * affine(g.transform())).inverse();
            if !inv.as_coeffs().iter().all(|x| x.is_finite()) {
                return None;
            }
            gradient(
                g,
                FloatGradient::Radial {
                    focus: [g.fx(), g.fy()],
                    center: [g.cx(), g.cy()],
                    radius: g.r().get(),
                    focus_radius: g.fr().get(),
                    inverse: inv.as_coeffs().map(|x| x as f32),
                },
            )
        }
        usvg::Paint::Pattern(_) => return None,
    })
}

fn push_outline(
    path: BezPath,
    transform: Affine,
    rule: usvg::FillRule,
    jobs: &mut Vec<OutlineJob>,
) -> BezPath {
    jobs.push(OutlineJob {
        path,
        transform,
        rule,
    });
    BezPath::new()
}
