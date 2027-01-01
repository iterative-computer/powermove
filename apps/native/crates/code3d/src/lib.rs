//! 3D written as code. A project keeps a few lines of maths; this crate turns
//! them into geometry at any time on the timeline.
//!
//! The language is a small part of JavaScript with vectors. It cannot loop
//! forever, read files, use the network or see the clock, and equal inputs
//! give equal bits, so preview, seeking and export agree.
mod ast;
mod geo;
mod interp;
mod material;
mod tape;

pub use geo::{Geo, place, turn};
pub use material::{Material, PRESETS};
pub use tape::{Flat, REGISTERS};
use std::collections::BTreeMap;
use std::sync::Arc;

pub const MAX_SOURCE: usize = 32 * 1024;
/// Triangles one object may draw, counting every copy.
pub const MAX_TRIANGLES: usize = 6_000_000;
/// The language on one page.
pub const GUIDE: &str = include_str!("guide.txt");

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Error(pub String);
pub type Result<T> = std::result::Result<T, Error>;
impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for Error {}
impl Error {
    fn plain(m: impl Into<String>) -> Self {
        Self(m.into())
    }
    /// "line 3: Unknown function foo — `foo(p)`"
    fn at(src: &str, at: u32, m: impl Into<String>) -> Self {
        let at = (at as usize).min(src.len());
        let line = src[..at].matches('\n').count() + 1;
        let text: String = src[at..].lines().next().unwrap_or("").chars().take(40).collect();
        let m = m.into();
        Self(if text.is_empty() { format!("line {line}: {m}") } else { format!("line {line}: {m} — at `{text}`") })
    }
}

/// A named number or colour at the top of the code: a control on the layer.
#[derive(Clone, Debug, PartialEq)]
pub enum Knob {
    Number(f64),
    Color(String),
}

/// How a control changes over time, for code that steps through time.
pub type Track = Arc<dyn Fn(&str, f64) -> Option<Knob> + Send + Sync>;

/// What the code may see.
#[derive(Clone, Default)]
pub struct Inputs {
    /// Seconds since the layer started.
    pub time: f64,
    /// The layer's length in seconds.
    pub duration: f64,
    /// Controls that differ from the code's own values.
    pub knobs: BTreeMap<String, Knob>,
    /// Controls that move, and their values at other times.
    pub moving: Vec<String>,
    pub track: Option<Track>,
    /// Tells apart equal code with different control tracks.
    pub track_key: u64,
    /// Other layers' shapes by name, in this layer's space.
    pub layers: BTreeMap<String, Arc<Geo>>,
    /// For a picture that is moving: very fine shapes are made coarser, which
    /// takes a fraction of the time. Never for a still or an export.
    pub light: bool,
    /// Give up past this, saying so: for trying code out, never for drawing.
    pub until: Option<std::time::Instant>,
}

/// Text to turn into solid letters.
#[derive(Clone, Debug, PartialEq)]
pub struct Letters {
    pub text: String,
    /// A family's name; the system font when there is none.
    pub font: Option<String>,
    /// 100 to 900.
    pub weight: f32,
    /// How high a capital is.
    pub size: f32,
    pub depth: f32,
    pub bevel: f32,
    /// Extra room between letters and from line to line, in ems.
    pub spacing: f32,
    pub line: f32,
}
type Lettering = fn(&Letters) -> std::result::Result<Arc<Geo>, String>;
static LETTERING: std::sync::OnceLock<Lettering> = std::sync::OnceLock::new();
/// Fonts belong to the computer, so whoever builds scenes brings them.
pub fn letters_with(make: Lettering) {
    let _ = LETTERING.set(make);
}

/// How a surface looks at any one point, for the renderer to work out where
/// the camera sees it. The colours of a `Part` hold the same at its corners.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Look {
    /// Takes `Look::INPUTS`; gives `paints`' numbers in order.
    pub paint: Option<Flat>,
    pub paints: Vec<(&'static str, usize)>,
    /// Takes the place, then what `shade` is told; gives the colour seen.
    pub shade: Option<Flat>,
}
impl Look {
    /// Place, facing, uv and item, as the shape was made; then for `shade`:
    /// facing, the way to the eye and to the main light, its own colour, how
    /// lit it is, and the tint of that light.
    pub const INPUTS: usize = 9 + 9 + 3 + 1 + 3;
}

/// Triangles that share a palette, drawn once or at many places.
#[derive(Clone, Debug)]
pub struct Part {
    pub geo: Arc<Geo>,
    /// Linear RGB per vertex; empty means white.
    pub colors: Vec<[f32; 3]>,
    /// `None` takes the layer's own material.
    pub materials: Vec<Option<Material>>,
    /// Palette index per triangle; empty means the first.
    pub faces: Vec<u16>,
    /// Row-major 3x4 places, and the palette index each uses instead.
    pub places: Vec<([f32; 12], u16)>,
    /// The exact look, where it varies over the surface.
    pub look: Option<Arc<Look>>,
    /// The corners where `look` was written for: before the shape was moved,
    /// bent or copied.
    pub rest: Option<Arc<Geo>>,
    /// 1 for a floor or weather, 2 for a field such as a sea (or its width,
    /// when it runs on to the horizon): around the subject, so a camera need
    /// not fit it in the picture.
    pub apart: f32,
}

/// Uneven smoke, cloud or fire on a grid.
#[derive(Clone, Debug)]
pub struct Volume {
    pub min: [f32; 3],
    pub max: [f32; 3],
    pub dims: [usize; 3],
    /// Extinction per unit, x fastest.
    pub density: Vec<f32>,
    /// Linear RGB per cell, or one for all.
    pub color: Vec<[f32; 3]>,
    pub glow: f32,
    pub scatter: f32,
}

/// What is seen in every direction: linear RGB rows from straight up to
/// straight down, around +z.
#[derive(Clone, Debug)]
pub struct Sky {
    pub width: usize,
    pub height: usize,
    pub pixels: Vec<[f32; 3]>,
    /// The same for any one direction, given as the first three inputs.
    pub exact: Option<Flat>,
}

#[derive(Clone, Debug, Default)]
pub struct Scene {
    pub parts: Vec<Part>,
    pub volumes: Vec<Volume>,
    pub sky: Option<Arc<Sky>>,
    /// Whether another time can give another picture.
    pub moves: bool,
    /// Whether another length of its layer can.
    pub lasts: bool,
    /// Whether `Inputs::light` makes a difference to it.
    pub heavy: bool,
    /// Controls in the order the code names them, with its own values.
    pub knobs: Vec<(String, Knob)>,
    /// The layers the code asked for.
    pub wants: Vec<String>,
    /// The words it made solid.
    pub letters: Vec<Letters>,
    pub log: Vec<String>,
}

impl Scene {
    pub fn triangles(&self) -> usize {
        self.parts.iter().map(|p| p.geo.triangles.len() * p.places.len().max(1)).sum()
    }
    pub fn bounds(&self) -> Option<([f32; 3], [f32; 3])> {
        self.around(|_| true)
    }
    /// The box of what the scene is about: not the ground or the weather.
    pub fn subject(&self) -> Option<([f32; 3], [f32; 3])> {
        self.around(|p| p.apart == 0.).or_else(|| self.around(|p| p.apart >= 2.)).or_else(|| self.around(|_| true))
    }
    /// How wide the sea or the meadow is.
    pub fn field(&self) -> Option<f32> {
        let wide = self.parts.iter().filter(|p| p.apart >= 2.).filter_map(|p| {
            let (lo, hi) = p.geo.bounds()?;
            Some(if p.apart > 2. { p.apart } else { (hi[0] - lo[0]).max(hi[2] - lo[2]) })
        });
        wide.reduce(f32::max)
    }
    fn around(&self, keep: impl Fn(&Part) -> bool) -> Option<([f32; 3], [f32; 3])> {
        let mut out: Option<([f32; 3], [f32; 3])> = None;
        let mut grow = |p: [f32; 3]| {
            out = Some(out.map_or((p, p), |(lo, hi)| {
                (std::array::from_fn(|i| lo[i].min(p[i])), std::array::from_fn(|i| hi[i].max(p[i])))
            }));
        };
        for part in self.parts.iter().filter(|p| keep(p)) {
            let Some((lo, hi)) = part.geo.bounds() else { continue };
            let corner = |k: usize| std::array::from_fn(|a| if k >> a & 1 == 0 { lo[a] } else { hi[a] });
            if part.places.is_empty() {
                (0..8).for_each(|k| grow(corner(k)));
            }
            for (m, _) in &part.places {
                (0..8).for_each(|k| grow(geo::place(m, corner(k))));
            }
        }
        for v in &self.volumes {
            grow(v.min);
            grow(v.max);
        }
        out
    }
}

/// Names and values of the controls, without building anything.
pub fn knobs(code: &str) -> Result<Vec<(String, Knob)>> {
    Ok(interp::knobs(&ast::parse(code)?))
}
/// The code with other values written into its controls.
pub fn with_knobs(code: &str, values: &[(String, String)]) -> String {
    let Ok(program) = ast::parse(code) else { return code.to_owned() };
    let mut out = code.to_owned();
    for (name, range) in interp::knob_text(code, &program).into_iter().rev() {
        if let Some((_, value)) = values.iter().find(|(n, _)| *n == name) {
            out.replace_range(range, value);
        }
    }
    out
}
/// Whether the code calls `sky(…)`.
pub fn paints_sky(code: &str) -> bool {
    ast::parse(code).is_ok_and(|p| ast::paints_sky(&p))
}
/// The other layers the code names with `layer("…")`.
pub fn layers(code: &str) -> Vec<String> {
    ast::parse(code).map(|p| ast::layers(&p)).unwrap_or_default()
}
/// The fonts named by text calls, without executing a model. A computed
/// family or options record is known only when the model is built.
#[cfg(target_os = "linux")]
pub fn text_fonts(code: &str, mut visit: impl FnMut(Option<&str>, f32, &str)) {
    use ast::E;
    let Ok(program) = ast::parse(code) else { return };
    ast::calls(&program, &mut |name, args| {
        if name != "text" { return }
        let words = match args.first().map(|x| &x.e) {
            Some(E::Str(s)) => s.as_ref(),
            _ => "",
        };
        let mut font = None;
        let mut weight = 700.;
        if let Some(options) = args.get(1) {
            let E::Record(fields) = &options.e else { return };
            for (key, value) in fields {
                match (key.as_ref(), &value.e) {
                    ("font", E::Str(s)) => font = Some(s.as_ref()),
                    ("font" | "", _) => return,
                    ("weight", E::Num(n)) => weight = *n as f32,
                    _ => {}
                }
            }
        }
        visit(font, weight, words);
    });
}
/// Whether the words read as code; what it draws is not checked.
pub fn check(code: &str) -> Result<()> {
    ast::parse(code).map(|_| ())
}
/// Build the scene at `inputs.time`. Code can be anything a person or a model
/// wrote, so a mistake in here ends this build and not the app.
pub fn build(code: &str, inputs: &Inputs) -> Result<Scene> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| interp::build(code, inputs)))
        .unwrap_or_else(|_| Err(Error::plain("This code cannot be drawn; please report it")))
}
/// One ready-made function's source, or every name.
pub fn library(name: &str) -> Option<String> {
    interp::library(name)
}
