//! The `pm-gpu` interop trait (contract 3, section 8 "Device").
//!
//! One trait owns every place pixels cross between the GPU device and
//! something else: decoder output import, shared-surface export to the
//! viewer, encoder input, and Blender surface import. `pm-gpu` implements it
//! on wgpu (Metal first); tests implement it on the CPU. The serializable
//! descriptors here are what crosses processes; native objects
//! (`CVPixelBuffer`, `IOSurfaceRef`, NT handles) stay behind associated types.

use crate::color::{ColorDescription, Subsampling};
use crate::common::{PixelRect, Size};
use crate::validate::{ContractId, Validate, Violation, ensure};
use serde::{Deserialize, Serialize};

/// GPU texture formats that cross the interop boundary.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SurfaceFormat {
    /// 8-bit BGRA, viewer pool option (blue-noise dither in the display transform).
    Bgra8Unorm,
    /// Half float RGBA, viewer pool option and default working storage.
    Rgba16Float,
    /// Float RGBA, 32-bit precision working storage.
    Rgba32Float,
    /// `y416` imported as one texture with an AYCbCr swizzle.
    Rgba16Unorm,
    /// 8-bit luma plane of a biplanar buffer.
    R8Unorm,
    /// 8-bit interleaved chroma plane.
    Rg8Unorm,
    /// 16-bit luma plane (`x420`, `x422`, P010).
    R16Unorm,
    /// 16-bit interleaved chroma plane.
    Rg16Unorm,
}

impl SurfaceFormat {
    pub const fn bytes_per_pixel(self) -> u32 {
        match self {
            SurfaceFormat::R8Unorm => 1,
            SurfaceFormat::Rg8Unorm | SurfaceFormat::R16Unorm => 2,
            SurfaceFormat::Bgra8Unorm | SurfaceFormat::Rg16Unorm => 4,
            SurfaceFormat::Rgba16Float | SurfaceFormat::Rgba16Unorm => 8,
            SurfaceFormat::Rgba32Float => 16,
        }
    }
}

/// Decoded frame layouts the engine imports without copies (section 13).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    tag = "kind"
)]
pub enum DecodedLayout {
    /// VideoToolbox 8-bit biplanar 4:2:0 (`420v` limited, `420f` full).
    Biplanar420_8 { full_range: bool },
    /// VideoToolbox 8-bit biplanar 4:2:2 (`422v` limited, `422f` full).
    Biplanar422_8 { full_range: bool },
    /// VideoToolbox 10-bit biplanar 4:2:0, MSB-aligned (`x420` limited, `xf20` full).
    Biplanar420_10 { full_range: bool },
    /// VideoToolbox 10-bit biplanar 4:2:2, MSB-aligned (`x422`).
    Biplanar422_10 { full_range: bool },
    /// VideoToolbox 16-bit AYCbCr 4:4:4:4 (`y416`), ProRes 4444 and XQ.
    Ayuv4444_16,
    /// FFmpeg planar n-bit, LSB-aligned (DNxHR HQX and 444, H.264 4:2:2 10-bit, VP9 profile 2, DPX).
    PlanarLsb {
        bits: u8,
        subsampling: Subsampling,
        alpha: bool,
    },
    /// Packed RGBA from image readers.
    Rgba { format: SurfaceFormat },
}

impl DecodedLayout {
    /// The quantization range the layout's pixel format implies, for
    /// Y′CbCr layouts. VideoToolbox picks `420v`/`420f` (and `x420`/`xf20`)
    /// to match the bitstream; the importer verifies it against buffer
    /// attachments (section 13).
    pub const fn full_range(&self) -> Option<bool> {
        match *self {
            DecodedLayout::Biplanar420_8 { full_range }
            | DecodedLayout::Biplanar422_8 { full_range }
            | DecodedLayout::Biplanar420_10 { full_range }
            | DecodedLayout::Biplanar422_10 { full_range } => Some(full_range),
            DecodedLayout::Ayuv4444_16
            | DecodedLayout::PlanarLsb { .. }
            | DecodedLayout::Rgba { .. } => None,
        }
    }

    /// The chroma subsampling of the layout.
    pub const fn subsampling(&self) -> Subsampling {
        match *self {
            DecodedLayout::Biplanar420_8 { .. } | DecodedLayout::Biplanar420_10 { .. } => {
                Subsampling::S420
            }
            DecodedLayout::Biplanar422_8 { .. } | DecodedLayout::Biplanar422_10 { .. } => {
                Subsampling::S422
            }
            DecodedLayout::Ayuv4444_16 | DecodedLayout::Rgba { .. } => Subsampling::S444,
            DecodedLayout::PlanarLsb { subsampling, .. } => subsampling,
        }
    }

    /// Bits per sample.
    pub const fn bits(&self) -> u8 {
        match *self {
            DecodedLayout::Biplanar420_8 { .. } | DecodedLayout::Biplanar422_8 { .. } => 8,
            DecodedLayout::Biplanar420_10 { .. } | DecodedLayout::Biplanar422_10 { .. } => 10,
            DecodedLayout::Ayuv4444_16 => 16,
            DecodedLayout::PlanarLsb { bits, .. } => bits,
            DecodedLayout::Rgba { format } => match format {
                SurfaceFormat::Bgra8Unorm | SurfaceFormat::R8Unorm | SurfaceFormat::Rg8Unorm => 8,
                SurfaceFormat::Rgba16Float
                | SurfaceFormat::Rgba16Unorm
                | SurfaceFormat::R16Unorm
                | SurfaceFormat::Rg16Unorm => 16,
                SurfaceFormat::Rgba32Float => 32,
            },
        }
    }
}

/// A decoded frame as the decoder hands it to the interop layer.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DecodedFrameDesc {
    pub size: Size,
    pub layout: DecodedLayout,
    pub color: ColorDescription,
    /// Clean aperture inside `size`, when the container declares one.
    pub clean_aperture: Option<PixelRect>,
}

impl Validate for DecodedFrameDesc {
    fn validate(&self) -> Result<(), Violation> {
        const C: ContractId = ContractId::GpuInterop;
        ensure(!self.size.is_empty(), C, || {
            "decoded frames have a size".into()
        })?;
        if let DecodedLayout::PlanarLsb { bits, .. } = self.layout {
            ensure((8..=16).contains(&bits), C, || {
                format!("planar samples are 8 to 16 bits, got {bits}")
            })?;
        }
        if let DecodedLayout::Rgba { format } = self.layout {
            ensure(
                matches!(
                    format,
                    SurfaceFormat::Bgra8Unorm
                        | SurfaceFormat::Rgba16Unorm
                        | SurfaceFormat::Rgba16Float
                        | SurfaceFormat::Rgba32Float
                ),
                C,
                || format!("{format:?} is not a packed RGBA format"),
            )?;
        }
        if let Some(full) = self.layout.full_range() {
            ensure(
                full == (self.color.range == crate::color::Range::Full),
                C,
                || {
                    "the pixel format's range must match the color description (420v vs 420f)"
                        .into()
                },
            )?;
        }
        ensure(
            self.layout.subsampling() == self.color.subsampling,
            C,
            || "layout and color description disagree on subsampling".into(),
        )?;
        ensure(
            self.layout.bits() == self.color.bit_depth
                || matches!(self.layout, DecodedLayout::Rgba { .. }),
            C,
            || "layout and color description disagree on bit depth".into(),
        )?;
        if let Some(aperture) = &self.clean_aperture {
            ensure(
                !aperture.is_empty() && self.size.contains(aperture),
                C,
                || "clean aperture must lie inside the frame".into(),
            )?;
        }
        Ok(())
    }
}

/// Ask the interop layer for an exportable surface.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SurfaceRequest {
    pub size: Size,
    pub format: SurfaceFormat,
}
