//! Transfer functions, chroma, alpha, dither, and output tags (plan section 9).
//!
//! `pm-color` is the engine's color library. It builds on the normative f64
//! reference functions of contract 4 (`pm_protocol::color`) and adds what the
//! render graph, the source conversion, and the encoder input need:
//!
//! | Module | Section 9 topic |
//! |---|---|
//! | [`transfer`] | The display encoding E (sRGB piecewise, extended to all reals), E⁻¹, the Interpret alternatives, code values |
//! | [`standard`] | The Standard pipeline: hex colors, pass-through code values, and the Standard color invariants as checkable functions |
//! | [`ycbcr`] | Y′CbCr matrices, quantization, the codable range, clipping only at output |
//! | [`chroma`] | Chroma siting, siting-aware upsampling (exact at co-sited samples), output decimation, pass-through eligibility |
//! | [`alpha`] | Premultiplication rules for sources and outputs |
//! | [`primaries`] | Linear-light conversion between primaries (P3 stills, the P3 viewer canvas), no clipping |
//! | [`tonemap`] | BT.2100 light and the BT.2390 EETF, applied where the target cannot hold HDR |
//! | [`perceptual`] | The default HDR to SDR: a luminance shoulder and hue-preserving OKLab gamut compression |
//! | [`apple_log`] | Apple Log to Rec.709: the look of Apple's LUT, as an analytic model |
//! | [`reference`] | PQ and HLG video to SDR as professional editors convert it: the default for HDR video in an SDR project |
//! | [`camera_log`] | Apple Log, S-Log3, V-Log, LogC3 and LogC4 from the vendors' transforms |
//! | [`lut`] | Strict `.cube` reading, tetrahedral evaluation in f64 and the GPU table layout |
//! | [`scopes`] | Waveform, parade, vectorscope and histogram in f64: the reference for the GPU scopes |
//! | [`linear`] | Linear-light helpers for linear blending (Phase 3a): input and output transforms and the HDR-safe blend formulas |
//! | [`dither`] | The deterministic blue-noise RPDF dither of section 17 |
//! | [`gamut`] | CSS Color 4 sRGB gamut mapping at an explicit SDR boundary |
//! | [`cicp`] | Output tags (amendment 7) and reading H.273 code points |
//! | [`key`] | Color components of render cache keys (contract 4 `ColorKey`) and the precision default rule (amendment 8) |
//! | [`wgsl`] | WGSL source for E, E⁻¹, and luma, shared by every shader so the GPU and these functions agree |
//!
//! Everything here is pure, deterministic, and free of platform code: the
//! same inputs give the same bits on every target (section 2, determinism).

pub mod alpha;
pub mod apple_log;
pub mod camera_log;
pub mod cdl;
pub mod chroma;
pub mod cicp;
pub mod css;
pub mod cst;
pub mod delivery;
pub mod dither;
pub mod effect_transforms;
pub mod gamut;
pub mod key;
pub mod linear;
pub mod lut;
pub mod perceptual;
pub mod primaries;
pub mod reference;
pub mod scopes;
pub mod standard;
pub mod tonemap;
pub mod transfer;
pub mod wgsl;
pub mod ycbcr;

pub use gamut::css_srgb;
pub use pm_protocol::color as contract;
