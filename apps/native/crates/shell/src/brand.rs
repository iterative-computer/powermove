//! Official Forge & Aerolite brand artwork (wordmarks drawn from Geist in the
//! condensed v1 wordmark style, plus the macOS App Icon), rasterised at device scale
//! with `resvg` and cached for both GPUI and AppKit surfaces.
use gpui::{prelude::*, *};
use resvg::{tiny_skia, usvg};
use std::{cell::RefCell, collections::HashMap, sync::Arc};

pub const WORDMARK_SVG: &str = include_str!("../assets/brand/wordmark.svg");
pub const AEROLITE_WORDMARK_SVG: &str = include_str!("../assets/brand/aerolite-wordmark.svg");
pub const APP_ICON_DARK_SVG: &str = include_str!("../assets/brand/app-icon-dark.svg");
pub const APP_ICON_LIGHT_SVG: &str = include_str!("../assets/brand/app-icon-light.svg");

/// Wordmark viewBox dimensions (`assets/brand/wordmark.svg`).
pub const WORDMARK_VB_W: f32 = 155.52;
pub const WORDMARK_VB_H: f32 = 115.20;
/// Playhead head bounds inside `wordmark.svg`'s viewBox:
/// `translate(65.45, 7.96) scale(0.06)` applied to `x ∈ [282, 708], y ∈ [150, 518]`.
pub const PLAYHEAD_HEAD_CX: f32 = 95.15;
pub const PLAYHEAD_HEAD_CY: f32 = 28.00;
pub const PLAYHEAD_HEAD_H: f32 = 22.08;

/// Just the white "Forge" letterforms in the exact `wordmark.svg` viewBox.
const WORDMARK_TEXT_SVG: &str = include_str!("../assets/brand/wordmark-text.svg");

/// Just the orange playhead stem + motion trail in the exact `wordmark.svg` viewBox.
const WORDMARK_STEM_SVG: &str = include_str!("../assets/brand/wordmark-stem.svg");

/// Just the orange playhead head in the exact `wordmark.svg` viewBox.
const WORDMARK_HEAD_SVG: &str = include_str!("../assets/brand/wordmark-head.svg");

/// Pure white ink for brand surfaces.
pub const WHITE: u32 = 0xffffff;

/// Paper `Forge Aerolite` Sky Aurora palette.
pub const AEROLITE_NIGHT: u32 = 0x061322;
pub const AEROLITE_DEEP: u32 = 0x0c2d4d;
pub const AEROLITE_CERULEAN: u32 = 0x0284c7;
pub const AEROLITE_SKY: u32 = 0x38bdf8;
pub const AEROLITE_LIGHT: u32 = 0x7dd3fc;
pub const AEROLITE_TINT: u32 = 0xd6efff;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub enum Asset {
    Wordmark,
    WordmarkText,
    WordmarkStem,
    WordmarkHead,
    AeroliteWordmark,
    AppIconDark,
    AppIconLight,
}

impl Asset {
    pub fn svg(self) -> &'static str {
        match self {
            Self::Wordmark => WORDMARK_SVG,
            Self::WordmarkText => WORDMARK_TEXT_SVG,
            Self::WordmarkStem => WORDMARK_STEM_SVG,
            Self::WordmarkHead => WORDMARK_HEAD_SVG,
            Self::AeroliteWordmark => AEROLITE_WORDMARK_SVG,
            Self::AppIconDark => APP_ICON_DARK_SVG,
            Self::AppIconLight => APP_ICON_LIGHT_SVG,
        }
    }
}

/// Rasterises `asset` to exact `height` points (preserving aspect ratio) at
/// `scale` device pixels per point, returning `(image, width_pt, height_pt)`.
pub fn render_image(asset: Asset, height: f32, scale: f32) -> Option<(Arc<RenderImage>, f32, f32)> {
    thread_local! {
        static CACHE: RefCell<HashMap<(Asset, u32, u32), Option<(Arc<RenderImage>, f32, f32)>>> =
            RefCell::default();
    }
    let key = (
        asset,
        (height * 10.).round() as u32,
        (scale * 100.).round() as u32,
    );
    if let Some(hit) = CACHE.with(|c| c.borrow().get(&key).cloned()) {
        return hit;
    }
    let built = (|| {
        let tree = usvg::Tree::from_str(asset.svg(), &usvg::Options::default()).ok()?;
        let size = tree.size();
        let aspect = size.width() / size.height().max(1.);
        let width_pt = height * aspect;
        let pw = (width_pt * scale).round().max(1.) as u32;
        let ph = (height * scale).round().max(1.) as u32;
        let mut pixmap = tiny_skia::Pixmap::new(pw, ph)?;
        let transform =
            tiny_skia::Transform::from_scale(pw as f32 / size.width(), ph as f32 / size.height());
        resvg::render(&tree, transform, &mut pixmap.as_mut());
        // GPUI RenderImage expects straight BGRA bytes in RgbaImage.
        let mut bgra = Vec::with_capacity(pixmap.data().len());
        for p in pixmap.pixels() {
            let c = p.demultiply();
            bgra.extend_from_slice(&[c.blue(), c.green(), c.red(), c.alpha()]);
        }
        let buffer = image::RgbaImage::from_raw(pw, ph, bgra)?;
        Some((
            Arc::new(RenderImage::new([image::Frame::new(buffer)])),
            width_pt,
            height,
        ))
    })();
    CACHE.with(|c| c.borrow_mut().insert(key, built.clone()));
    built
}

/// Official Forge wordmark at `height` points.
pub fn wordmark(height: f32, scale: f32) -> AnyElement {
    render_asset(Asset::Wordmark, height, scale)
}

/// Just the white "Forge" letterforms in the wordmark's viewBox.
pub fn wordmark_text(height: f32, scale: f32) -> AnyElement {
    render_asset(Asset::WordmarkText, height, scale)
}

/// Just the orange playhead stem + trail in the wordmark's viewBox.
pub fn wordmark_stem(height: f32, scale: f32) -> AnyElement {
    render_asset(Asset::WordmarkStem, height, scale)
}

/// Just the orange playhead head in the wordmark's viewBox.
pub fn wordmark_head(height: f32, scale: f32) -> AnyElement {
    render_asset(Asset::WordmarkHead, height, scale)
}

fn render_asset(asset: Asset, height: f32, scale: f32) -> AnyElement {
    if let Some((image, w, h)) = render_image(asset, height, scale) {
        img(ImageSource::Render(image))
            .w(px(w))
            .h(px(h))
            .into_any_element()
    } else {
        div().into_any_element()
    }
}

/// Official Forge Aerolite wordmark at `height` points.
pub fn aerolite_wordmark(height: f32, scale: f32) -> AnyElement {
    if let Some((image, w, h)) = render_image(Asset::AeroliteWordmark, height, scale) {
        img(ImageSource::Render(image))
            .w(px(w))
            .h(px(h))
            .into_any_element()
    } else {
        div().into_any_element()
    }
}

/// Official Forge App Icon at `side` × `side` points.
pub fn app_icon(side: f32, dark: bool, scale: f32) -> AnyElement {
    let asset = if dark {
        Asset::AppIconDark
    } else {
        Asset::AppIconLight
    };
    if let Some((image, w, h)) = render_image(asset, side, scale) {
        img(ImageSource::Render(image))
            .w(px(w))
            .h(px(h))
            .into_any_element()
    } else {
        div().into_any_element()
    }
}

/// Official Forge Aerolite wordmark as a cached AppKit `NSImage` at
/// `height` points (1× and 2× representations), for Settings › Account cards.
pub fn aerolite_wordmark_ns(
    height: f64,
) -> Option<(objc2::rc::Retained<objc2_app_kit::NSImage>, f64)> {
    thread_local! {
        static CACHE: RefCell<HashMap<u32, Option<(objc2::rc::Retained<objc2_app_kit::NSImage>, f64)>>> =
            RefCell::default();
    }
    let key = (height * 10.).round() as u32;
    if let Some(hit) = CACHE.with(|c| c.borrow().get(&key).cloned()) {
        return hit;
    }
    let built = (|| {
        let tree = usvg::Tree::from_str(AEROLITE_WORDMARK_SVG, &usvg::Options::default()).ok()?;
        let size = tree.size();
        let width = height * (size.width() as f64 / size.height().max(1.) as f64);
        let image = crate::settings_window::svg_image(
            AEROLITE_WORDMARK_SVG,
            objc2_foundation::NSSize::new(width, height),
        )?;
        Some((image, width))
    })();
    CACHE.with(|c| c.borrow_mut().insert(key, built.clone()));
    built
}
