//! Exact outline text coverage, ordered float paint, and color glyphs.
//! The `ink` feature has only the color glyph programs and strikes, and
//! where they draw (`ink`); `render` adds the painter.

#[cfg(feature = "render")]
pub mod atlas;
pub mod bitmap;
pub mod color;
pub mod color4;
pub mod colr;
#[cfg(all(target_os = "macos", feature = "canvas2d"))]
pub mod coretext;
#[cfg(feature = "render")]
pub mod cpu;
pub mod ink;
#[cfg(feature = "render")]
pub mod lines;
#[cfg(feature = "render")]
mod mask_tables;
pub mod outline;
#[cfg(feature = "render")]
pub mod paint;
#[cfg(feature = "render")]
pub mod scene;
pub mod smoothing;
#[cfg(all(feature = "render", target_os = "linux"))]
pub mod solid;

#[cfg(all(target_os = "macos", feature = "canvas2d"))]
pub(crate) mod canvas2d;
