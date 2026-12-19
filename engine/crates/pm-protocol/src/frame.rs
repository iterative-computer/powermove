//! `FrameRequest` and `FrameDescriptor` (contract 2, sections 8, 14, 18).
//!
//! A frame request says what to render (composition, time, region, scale,
//! color, precision, quality inputs, view override). A descriptor is the one
//! small message per presented frame: `{poolIndex, seq, pts, revision,
//! colorSpace, overlayGeometry}` plus what is on screen. The viewer releases
//! each frame by `{poolIndex, seq}`.

use crate::color::{OutputColor, Precision};
use crate::common::{CompositionId, LayerId, Mat4, PixelRect, Size, Ticks};
use crate::priority::PriorityClass;
use crate::validate::{ContractId, Validate, Violation, ensure};
use serde::{Deserialize, Serialize};

/// The viewer's Resolution control (appendix D).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PreviewResolution {
    Automatic,
    Full,
    Half,
    Quarter,
}

/// The viewer's Media control (appendix D).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum MediaPreference {
    Automatic,
    /// Originals only (and Always Play Original clips).
    Originals,
    /// Proxies only, like Final Cut Pro's Proxy Only.
    Proxies,
}

/// Which motion-blur sample count applies (composition `motionBlurSamples`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum MotionBlurKind {
    Export,
    AlphaExport,
    PreviewPlaying,
    PreviewPaused,
    /// Motion blur off (agent frames by default).
    Off,
}

/// What the frame is for. Decides which inputs may apply: view overrides and
/// reduced quality never reach exports or agent captures.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum FramePurpose {
    /// Viewer presentation through the surface pool.
    Viewer,
    /// Scrub or gesture frame: bypasses the jitter buffer.
    Scrub,
    /// Thumbnails, posters, library cards (async engine snapshots).
    Thumbnail,
    /// Agent capture (contract 12 batches these).
    AgentCapture,
    /// Export and the synchronous compatibility path for `render.renderFrameTo()`.
    Export,
}

impl FramePurpose {
    /// Exports and agent captures ignore view overrides and draft quality.
    pub const fn is_final(self) -> bool {
        matches!(self, FramePurpose::Export | FramePurpose::AgentCapture)
    }
}

/// 3D shading for the editor view (the 3D viewport's shading modes).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Shading3d {
    Wireframe,
    Solid,
    Material,
    Rendered,
}

/// Camera projection.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    tag = "kind"
)]
pub enum Projection {
    /// Vertical field of view in degrees.
    Perspective {
        fov_y_degrees: f64,
        near: f64,
        far: f64,
    },
    /// Orthographic with a fixed half-height (3 divided by zoom, section 8).
    Orthographic {
        half_height: f64,
        near: f64,
        far: f64,
    },
}

/// A camera that is not in the document (the editor camera).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EditorCamera {
    /// World-to-camera matrix.
    pub view: Mat4,
    pub projection: Projection,
}

/// Preview-only overrides (glossary: view override). Never applied to
/// exports or agent captures.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ViewOverride {
    pub camera: Option<EditorCamera>,
    pub shading: Shading3d,
    /// Multiplies opacity by 0.45 and writes no depth, in draft shading modes only.
    pub xray: bool,
    /// Layers shown in Local View; empty when Local View is off.
    pub local_view: Vec<LayerId>,
}

/// Ask for one frame. The envelope's revision is the minimum document
/// revision to render (read-your-writes).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FrameRequest {
    pub composition: CompositionId,
    pub time: Ticks,
    pub purpose: FramePurpose,
    pub priority: PriorityClass,
    /// Output size in device pixels (viewer) or output pixels (export).
    pub output_size: Size,
    /// Region of interest inside `output_size`; `None` renders all of it.
    /// Region of interest applies to the final output only (section 8).
    pub region: Option<PixelRect>,
    /// Output pixels per composition pixel, 0.01 to 16.
    pub scale: f64,
    pub resolution: PreviewResolution,
    pub media: MediaPreference,
    pub color: OutputColor,
    pub precision: Precision,
    pub motion_blur: MotionBlurKind,
    pub view: Option<ViewOverride>,
    /// Native shading stands in for Blender-rendered compositions: preview,
    /// thumbnails, and agent captures reported as `blender: "pending"`.
    /// Never for exports (a missing Blender surface fails an export).
    pub draft_3d: bool,
    /// The user chose "Render using: Proxies (draft)" for this export
    /// (section 14.6). The only way proxy pixels reach an export.
    pub draft_render: bool,
    /// Also render the depth and object-id surface (frames with 3D layers).
    pub depth_id: bool,
    /// Also return overlay geometry at the frame's revision.
    pub overlay: bool,
}

/// Smallest and largest export scale (section 17).
pub const MIN_SCALE: f64 = 0.01;
pub const MAX_SCALE: f64 = 16.0;
/// Largest output edge.
pub const MAX_OUTPUT_DIMENSION: u32 = 16384;

impl Validate for FrameRequest {
    fn validate(&self) -> Result<(), Violation> {
        const C: ContractId = ContractId::Frame;
        ensure(self.composition.is_valid(), C, || {
            "invalid composition id".into()
        })?;
        ensure(
            !self.output_size.is_empty()
                && self.output_size.width <= MAX_OUTPUT_DIMENSION
                && self.output_size.height <= MAX_OUTPUT_DIMENSION,
            C,
            || {
                format!(
                    "output size {:?} outside 1..{MAX_OUTPUT_DIMENSION}",
                    self.output_size
                )
            },
        )?;
        if let Some(region) = &self.region {
            ensure(
                !region.is_empty() && self.output_size.contains(region),
                C,
                || {
                    format!(
                        "region {region:?} is empty or outside {:?}",
                        self.output_size
                    )
                },
            )?;
        }
        ensure(
            self.scale.is_finite() && (MIN_SCALE..=MAX_SCALE).contains(&self.scale),
            C,
            || format!("scale {} outside {MIN_SCALE}..{MAX_SCALE}", self.scale),
        )?;
        if self.purpose.is_final() {
            ensure(self.view.is_none(), C, || {
                "exports and agent captures ignore view overrides; send none".into()
            })?;
            ensure(self.resolution == PreviewResolution::Full, C, || {
                "exports and agent captures render at full resolution".into()
            })?;
            ensure(
                !matches!(
                    self.motion_blur,
                    MotionBlurKind::PreviewPlaying | MotionBlurKind::PreviewPaused
                ),
                C,
                || "exports and agent captures never use preview motion-blur counts".into(),
            )?;
            ensure(!self.overlay && !self.depth_id, C, || {
                "overlay geometry and depth surfaces are viewer outputs".into()
            })?;
        }
        ensure(
            !self.draft_render || self.purpose == FramePurpose::Export,
            C,
            || "only exports take an explicit draft render".into(),
        )?;
        ensure(
            self.media != MediaPreference::Proxies || !self.purpose.is_final() || self.draft_render,
            C,
            || {
                "proxy pixels reach an export only through an explicit draft render, and never an agent capture".into()
            },
        )?;
        ensure(
            !self.draft_render || self.media == MediaPreference::Proxies,
            C,
            || "a draft render reads proxies".into(),
        )?;
        if self.purpose == FramePurpose::Export {
            ensure(!self.draft_3d, C, || {
                "exports never use draft 3D; a missing Blender surface fails the export".into()
            })?;
            ensure(
                !matches!(
                    self.priority,
                    PriorityClass::Interactive | PriorityClass::AgentSnapshot
                ),
                C,
                || "exports run in a job class".into(),
            )?;
            ensure(
                matches!(
                    self.motion_blur,
                    MotionBlurKind::Export | MotionBlurKind::AlphaExport | MotionBlurKind::Off
                ),
                C,
                || "exports use export motion-blur counts".into(),
            )?;
        }
        if self.purpose == FramePurpose::AgentCapture {
            ensure(self.priority == PriorityClass::AgentSnapshot, C, || {
                "agent captures run in the agent snapshot class".into()
            })?;
        }
        if matches!(self.purpose, FramePurpose::Viewer | FramePurpose::Scrub) {
            ensure(self.priority == PriorityClass::Interactive, C, || {
                "viewer frames are interactive".into()
            })?;
            ensure(matches!(self.color, OutputColor::Viewer { .. }), C, || {
                "viewer frames use the viewer output color".into()
            })?;
        }
        if let Some(view) = &self.view {
            ensure(
                !view.xray || matches!(view.shading, Shading3d::Wireframe | Shading3d::Solid),
                C,
                || "X-ray applies in draft shading modes only".into(),
            )?;
        }
        Ok(())
    }
}

/// The scene metadata of layers that share one evaluated scene. Grouping
/// avoids repeating a composition's warning array for every object layer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Scene3dMeta {
    pub composition: CompositionId,
    pub layers: Vec<LayerId>,
    pub warnings: Vec<String>,
    pub error: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::color::ViewerColorSpace;

    pub(crate) fn viewer_request() -> FrameRequest {
        FrameRequest {
            composition: "comp".into(),
            time: Ticks::from_whole_seconds(2),
            purpose: FramePurpose::Viewer,
            priority: PriorityClass::Interactive,
            output_size: Size::new(3840, 2160),
            region: None,
            scale: 1.0,
            resolution: PreviewResolution::Automatic,
            media: MediaPreference::Automatic,
            color: OutputColor::Viewer {
                space: ViewerColorSpace::DisplayP3,
            },
            precision: Precision::Float16,
            motion_blur: MotionBlurKind::PreviewPlaying,
            view: None,
            draft_3d: true,
            draft_render: false,
            depth_id: true,
            overlay: true,
        }
    }

    #[test]
    fn viewer_requests_validate() {
        assert!(viewer_request().validate().is_ok());
        let mut bad = viewer_request();
        bad.region = Some(PixelRect {
            x: 3800,
            y: 0,
            width: 100,
            height: 10,
        });
        assert!(bad.validate().is_err());
        let mut bad = viewer_request();
        bad.scale = 0.0;
        assert!(bad.validate().is_err());
        let mut bad = viewer_request();
        bad.priority = PriorityClass::UserJob;
        assert!(bad.validate().is_err());
    }

    #[test]
    fn exports_never_take_preview_inputs() {
        let export = FrameRequest {
            purpose: FramePurpose::Export,
            priority: PriorityClass::UserJob,
            resolution: PreviewResolution::Full,
            media: MediaPreference::Originals,
            color: OutputColor::Rec709Broadcast,
            motion_blur: MotionBlurKind::Export,
            draft_3d: false,
            depth_id: false,
            overlay: false,
            ..viewer_request()
        };
        assert!(export.validate().is_ok());
        let with_view = FrameRequest {
            view: Some(ViewOverride {
                camera: None,
                shading: Shading3d::Solid,
                xray: false,
                local_view: vec![],
            }),
            ..export.clone()
        };
        assert!(with_view.validate().is_err());
        assert!(
            FrameRequest {
                media: MediaPreference::Proxies,
                ..export.clone()
            }
            .validate()
            .is_err()
        );
        assert!(
            FrameRequest {
                media: MediaPreference::Proxies,
                draft_render: true,
                ..export.clone()
            }
            .validate()
            .is_ok(),
            "explicit draft render"
        );
        assert!(
            FrameRequest {
                draft_render: true,
                ..export.clone()
            }
            .validate()
            .is_err(),
            "a draft render reads proxies"
        );
        assert!(
            FrameRequest {
                draft_3d: true,
                ..export.clone()
            }
            .validate()
            .is_err()
        );
        assert!(
            FrameRequest {
                resolution: PreviewResolution::Half,
                ..export.clone()
            }
            .validate()
            .is_err()
        );
        assert!(
            FrameRequest {
                overlay: true,
                ..export.clone()
            }
            .validate()
            .is_err()
        );
        assert!(
            FrameRequest {
                motion_blur: MotionBlurKind::PreviewPaused,
                ..export.clone()
            }
            .validate()
            .is_err()
        );
        let agent = FrameRequest {
            purpose: FramePurpose::AgentCapture,
            priority: PriorityClass::AgentSnapshot,
            color: OutputColor::SrgbImage,
            motion_blur: MotionBlurKind::Off,
            draft_3d: true,
            ..export
        };
        assert!(
            agent.validate().is_ok(),
            "agent captures may stand in native shading (blender: pending)"
        );
        assert!(
            FrameRequest {
                media: MediaPreference::Proxies,
                ..agent.clone()
            }
            .validate()
            .is_err()
        );
        assert!(
            FrameRequest {
                media: MediaPreference::Proxies,
                draft_render: true,
                ..agent.clone()
            }
            .validate()
            .is_err()
        );
        assert!(
            FrameRequest {
                priority: PriorityClass::UserJob,
                ..agent
            }
            .validate()
            .is_err()
        );
    }

    #[test]
    fn xray_only_in_draft_shading() {
        let mut request = viewer_request();
        request.view = Some(ViewOverride {
            camera: None,
            shading: Shading3d::Rendered,
            xray: true,
            local_view: vec![],
        });
        assert!(request.validate().is_err());
        request.view = Some(ViewOverride {
            camera: None,
            shading: Shading3d::Solid,
            xray: true,
            local_view: vec![],
        });
        assert!(request.validate().is_ok());
    }
}
