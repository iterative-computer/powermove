//! Snapshot pixel encoding, source fit, and compatibility raster types.

use crate::common::{CompositionId, LayerId, PixelRect, Ticks};
use serde::{Deserialize, Serialize};

/// How the result's pixels are encoded: always RGBA8, rows top-down.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SnapshotPixels {
    /// Premultiplied color over black with alpha 255.
    Opaque,
    /// Premultiplied color and alpha.
    Premultiplied,
    /// Straight (unpremultiplied) color and alpha (canvas `ImageData`).
    Straight,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SourceFit {
    Stretch,
    Contain,
    Cover,
}

/// Pixels of one layer at one frame that only the session's renderer can draw.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompatNeed {
    pub composition: CompositionId,
    pub layer: LayerId,
    pub time: Ticks,
    pub source: CompatSource,
    /// Output pixels per layer pixel the frame draws the layer at.
    pub scale: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub crop: Option<PixelRect>,
}

/// How compatibility pixels are encoded: rows top-down.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CompatFormat {
    /// 8-bit premultiplied RGBA (a canvas or `readPixels` RGBA8 result).
    Rgba8Premultiplied,
    /// 8-bit straight RGBA (canvas `getImageData`).
    Rgba8Straight,
    /// Binary16 premultiplied RGBA, little-endian (a float target).
    Rgba16fPremultiplied,
    /// A complete Canvas2D `toBlob("image/png")` file for a Blender map.
    Png,
}

impl CompatFormat {
    pub const fn bytes_per_pixel(self) -> u64 {
        match self {
            CompatFormat::Rgba8Premultiplied | CompatFormat::Rgba8Straight => 4,
            CompatFormat::Rgba16fPremultiplied => 8,
            CompatFormat::Png => 0,
        }
    }
}

/// What produced compatibility pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CompatSource {
    /// A `services` `raster` override's result for the layer.
    RasterOverride,
    /// An extension's offscreen WebGL2 compatibility context.
    CompatContext,
    /// Chromium's decoded image, drawn into Canvas2D and encoded as PNG.
    BlenderPng,
}
