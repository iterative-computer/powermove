//! Shared shader fallback request/pixel types.

use crate::common::Bytes;
use serde::{Deserialize, Serialize};

/// One `glUniform*` call in issue order.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ShaderFallbackCall {
    /// `1f`, `2f`, `3f`, `4f`, `1i`, or `m3` (column-major).
    #[serde(rename = "fn")]
    pub function: String,
    pub name: String,
    pub v: Vec<f64>,
    /// Applied to this uniform instead when `name` is not active in the
    /// linked program (`setParam`'s positional alias `u_p<i>` or `u_c<i>`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alias: Option<String>,
}

/// Which texture a unit samples: texture `texture` of the request, or from
/// the second pass on (`chain`) the previous pass's output.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShaderFallbackUnit {
    pub unit: u32,
    pub texture: u32,
    #[serde(default)]
    pub chain: bool,
}

/// What the runner draws for one layer at one frame.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShaderFallbackRequest {
    /// SHA-256 (hex) of everything that decides the pixels.
    pub key: String,
    pub layer: String,
    pub vertex: String,
    pub fragment: String,
    pub width: u32,
    pub height: u32,
    /// The compositor's color buffer depth. Omitted by older clients (16).
    /// At 8, each `rgba16f` wire slot carries an exact byte code 0..255.
    /// At 32, bands use `rgba32f` little-endian IEEE754 bytes.
    #[serde(
        default = "default_color_depth",
        skip_serializing_if = "is_default_color_depth"
    )]
    pub color_depth: u8,
    pub calls: Vec<ShaderFallbackCall>,
    /// Where the native pipeline failed (`pm_glsl::FailureStage::name`).
    pub stage: String,
    pub message: String,
    /// Textures the request samples.
    #[serde(default)]
    pub textures: u32,
    #[serde(default)]
    pub units: Vec<ShaderFallbackUnit>,
    /// Calls of the passes after the first, in order.
    #[serde(default)]
    pub more_passes: Vec<Vec<ShaderFallbackCall>>,
}

const fn default_color_depth() -> u8 {
    16
}
const fn is_default_color_depth(value: &u8) -> bool {
    *value == 16
}

/// Rows `row .. row + rows` of texture `texture` of a request.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShaderFallbackInput {
    pub key: String,
    pub texture: u32,
    pub width: u32,
    pub height: u32,
    pub row: u32,
    pub rows: u32,
    pub rgba16f: Bytes,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rgba32f: Option<Bytes>,
}

/// Rows `row .. row + rows` of a request's result.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShaderFallbackPixels {
    pub key: String,
    pub width: u32,
    pub height: u32,
    pub row: u32,
    pub rows: u32,
    pub rgba16f: Bytes,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rgba32f: Option<Bytes>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn color_depth_defaults_to_16_when_omitted() {
        let req = ShaderFallbackRequest {
            key: "ab".repeat(32),
            layer: "L1".into(),
            vertex: String::new(),
            fragment: String::new(),
            width: 8,
            height: 8,
            color_depth: 8,
            calls: vec![],
            stage: "bind".into(),
            message: String::new(),
            textures: 0,
            units: vec![],
            more_passes: vec![],
        };
        let encoded = serde_json::to_value(&req).unwrap();
        assert_eq!(encoded["colorDepth"], 8);
        let mut old = encoded.as_object().unwrap().clone();
        old.remove("colorDepth");
        let decoded: ShaderFallbackRequest = serde_json::from_value(old.into()).unwrap();
        assert_eq!(decoded.color_depth, 16);
    }
}
