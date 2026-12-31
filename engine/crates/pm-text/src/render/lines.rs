//! Laid-out text sent to a machine without fonts (`docs/engine/text-lines.md`).
//!
//! [`TextLines`] is a set of answered questions. A question is what layout or
//! the painter asked of a font: "how is this text laid out", "what are glyph
//! 43's contours at 40 px". The Mac keeps each answer the first time it is
//! asked ([`Glyphs::Taped`]); another machine draws from them
//! ([`Glyphs::Drawn`]). What was not asked is not there, and is an error
//! naming the question, never another font.
//!
//! No font file and no table of one is in it: contours at one size, coverage
//! masks, pictures and numbers.

use std::collections::{BTreeSet, HashMap};
use std::io::{Read, Write};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use kurbo::{Affine, BezPath, PathEl, Point, Rect};
use sha2::{Digest, Sha256};

use super::bitmap::{BitmapGlyph, Rgba8, has_bitmaps};
use super::colr::{self, ColrRequest, CompositeMode, Extend, Fill, Op, Program};
pub use super::mask_tables::GlyphMask;
use super::outline::{Coords, FaceRef};
use crate::compat::TextContent;
use crate::font::{FaceFacts, FontBytes};

/// What the file starts with; the number is the version.
const MAGIC: &[u8; 8] = b"PMLINES1";
/// The most a file may unpack to.
const MAX_BYTES: u64 = 512 << 20;
/// A mask's or picture's longest side.
const MAX_SIDE: u32 = 4096;
/// Coordinates past this are not text.
const MAX_COORD: f64 = 1e7;
/// The most pixels a color glyph's layers and clips may hold at once.
const MAX_COLR_PIXELS: u64 = 1 << 27;

/// Where a painter reads its glyphs.
#[derive(Clone, Default)]
pub enum Glyphs {
    /// The run's own font.
    #[default]
    Fonts,
    /// The run's own font, and everything read is kept.
    Taped(Arc<Mutex<TextLines>>),
    /// What a Mac read; the runs' fonts are empty.
    Drawn(Arc<TextLines>),
}

impl Glyphs {
    pub fn are_fonts(&self) -> bool {
        matches!(self, Glyphs::Fonts)
    }
}

pub fn locked(tape: &Mutex<TextLines>) -> MutexGuard<'_, TextLines> {
    tape.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A question: a digest of everything it was asked with, to the bit.
pub type Question = [u8; 16];

/// Builds a [`Question`]. `kind` keeps questions with equal arguments apart.
pub struct Ask(Sha256);

impl Ask {
    pub fn new(kind: &str) -> Self {
        Ask(Sha256::new()).str(kind)
    }
    pub fn u32(mut self, v: u32) -> Self {
        self.0.update(v.to_le_bytes());
        self
    }
    pub fn f32(self, v: f32) -> Self {
        self.u32(v.to_bits())
    }
    pub fn f64(mut self, v: f64) -> Self {
        self.0.update(v.to_bits().to_le_bytes());
        self
    }
    pub fn str(mut self, v: &str) -> Self {
        self.0.update((v.len() as u64).to_le_bytes());
        self.0.update(v.as_bytes());
        self
    }
    fn option<T>(self, v: Option<T>, add: impl FnOnce(Self, T) -> Self) -> Self {
        match v {
            Some(v) => add(self.u32(1), v),
            None => self.u32(0),
        }
    }
    /// Every field: a new one must be asked with too.
    pub fn content(self, d: &TextContent) -> Self {
        let TextContent {
            text,
            font,
            weight,
            size,
            tracking,
            leading,
            align,
            italic,
            box_width,
            box_height,
            paragraph,
            axes,
        } = d;
        let mut ask = self.str(text).option(font.as_deref(), Ask::str);
        for v in [weight, size, tracking, leading, box_width, box_height] {
            ask = ask.option(*v, Ask::f64);
        }
        ask = ask.option(align.as_deref(), Ask::str);
        for v in [italic, paragraph] {
            ask = ask.option(*v, |ask, v| ask.u32(v.into()));
        }
        ask = ask.u32(axes.len() as u32);
        for (tag, value) in axes {
            ask = ask.str(tag).f64(*value);
        }
        ask
    }
    pub fn coords(mut self, coords: Coords<'_>) -> Self {
        match coords {
            Coords::User(c) => {
                self = self.u32(0).u32(c.len() as u32);
                for (tag, value) in c {
                    self = self.u32(*tag).f32(*value);
                }
            }
            Coords::Normalized(c) => {
                self = self.u32(1).u32(c.len() as u32);
                for value in c {
                    self = self.u32(*value as u16 as u32);
                }
            }
        }
        self
    }
    pub fn done(self) -> Question {
        let digest = self.0.finalize();
        std::array::from_fn(|i| digest[i])
    }
}

/// The exact device strike a mask is of ([`super::canvas2d`]'s cache key).
#[derive(Clone, Copy, Debug)]
pub struct MaskStrike {
    pub size: f32,
    /// The pen's quarter pixel.
    pub quarter: u8,
    pub skew: f32,
    /// Fake bold's device scale.
    pub bold: Option<f64>,
}

enum Answer {
    /// A layout answer, as JSON of the type that was asked for.
    Layout(Box<str>),
    /// Asked, and there is none: no contours, no strike, no mask, no paint.
    Nothing,
    Contours(BezPath),
    Mask(Arc<GlyphMask>),
    /// A picture by index, and where it goes.
    Strike(u32, Affine),
    Color(Arc<Program>),
}

/// A face as the painter needs to know it. It is not named.
struct Face {
    facts: FaceFacts,
    has_strikes: bool,
    /// Glyphs drawn that are `COLR` paint graphs.
    colr: BTreeSet<u32>,
}

/// Answers by question, with the faces and pictures they name by index.
#[derive(Default)]
pub struct TextLines {
    faces: Vec<Face>,
    pictures: Vec<Arc<Rgba8>>,
    /// In the order first asked, so that equal recordings are equal files.
    answers: Vec<(Question, Answer)>,
    index: HashMap<Question, usize>,
    /// Which face a buffer holds (`FontBytes::id` and the face's index in it).
    buffers: HashMap<(u64, u32), u32>,
    /// While recording: the registry's name of each face. Never written.
    names: HashMap<String, u32>,
    /// While recording: each picture by its pixels.
    picture_index: HashMap<Question, u32>,
    /// While drawing: what was asked for and is not here. One is enough for
    /// a picture that is not the Mac's, so none is ever forgotten.
    missed: Mutex<Vec<String>>,
}

/// How many of each kind of answer there are, and the bytes they take
/// unpacked.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Census {
    pub layouts: (usize, usize),
    pub contours: (usize, usize),
    pub masks: (usize, usize),
    pub strikes: usize,
    pub pictures: (usize, usize),
    pub colors: (usize, usize),
}

impl TextLines {
    pub fn new() -> Self {
        Self::default()
    }

    fn answer(&self, question: &Question) -> Option<&Answer> {
        self.index.get(question).map(|&i| &self.answers[i].1)
    }

    /// Notes that `what` was asked for and is not here, and says so.
    pub fn miss(&self, what: String) -> String {
        let mut missed = self.missed.lock().unwrap_or_else(PoisonError::into_inner);
        if !missed.contains(&what) {
            missed.push(what.clone());
        }
        what
    }

    pub fn missed(&self) -> Vec<String> {
        let missed = self.missed.lock().unwrap_or_else(PoisonError::into_inner);
        missed.clone()
    }

    /// Keeps `answer`; an earlier one to the same question stays.
    fn keep(&mut self, question: Question, answer: Answer) {
        if let std::collections::hash_map::Entry::Vacant(slot) = self.index.entry(question) {
            slot.insert(self.answers.len());
            self.answers.push((question, answer));
        }
    }

    /// The number of the face the registry calls `name`. `data` is where it
    /// is read from now: one font can be loaded again under a new buffer.
    pub fn face(&mut self, name: &str, data: &FontBytes, index: u32) -> u32 {
        let buffer = (data.id(), index);
        if let Some(&face) = self.buffers.get(&buffer) {
            return face;
        }
        let next = self.faces.len() as u32;
        let face = *self.names.entry(name.to_owned()).or_insert(next);
        if face == next {
            self.faces.push(Face {
                facts: FaceFacts::of(data.as_slice(), index),
                has_strikes: has_bitmaps(FaceRef {
                    data: data.as_slice(),
                    index,
                    id: data.id(),
                }),
                colr: BTreeSet::new(),
            });
        }
        self.buffers.insert(buffer, face);
        face
    }

    /// Every face's facts, in order of their numbers.
    pub fn faces(&self) -> impl ExactSizeIterator<Item = FaceFacts> + '_ {
        self.faces.iter().map(|face| face.facts)
    }

    /// Stands `buffers[n]` for face `n`, to draw from these answers.
    pub fn stand_in(&mut self, buffers: &[FontBytes]) {
        self.buffers = (0u32..)
            .zip(buffers)
            .map(|(face, data)| ((data.id(), 0), face))
            .collect();
    }

    /// The number of a face a run names. A face that was never named is a
    /// question that cannot be asked.
    pub fn number(&self, face: FaceRef<'_>) -> Result<u32, String> {
        self.buffers
            .get(&(face.id, face.index))
            .copied()
            .ok_or_else(|| self.miss("a font that was not laid out with".into()))
    }

    pub fn has(&self, question: &Question) -> bool {
        self.index.contains_key(question)
    }

    pub fn keep_layout(&mut self, question: Question, json: String) {
        self.keep(question, Answer::Layout(json.into()));
    }

    pub fn layout(&self, question: &Question) -> Option<&str> {
        match self.answer(question)? {
            Answer::Layout(json) => Some(json),
            _ => None,
        }
    }

    fn contours_ask(
        &self,
        face: FaceRef<'_>,
        coords: Coords<'_>,
        glyph: u32,
        size: f32,
    ) -> Result<Question, String> {
        let face = self.number(face)?;
        let ask = Ask::new("contours").u32(face).coords(coords);
        Ok(ask.u32(glyph).f32(size).done())
    }

    /// Keeps a glyph's own contours at `size` (`Outlines::raw`).
    pub fn keep_contours(
        &mut self,
        face: FaceRef<'_>,
        coords: Coords<'_>,
        glyph: u32,
        size: f32,
        raw: impl FnOnce() -> Option<BezPath>,
    ) -> Result<(), String> {
        let question = self.contours_ask(face, coords, glyph, size)?;
        if !self.has(&question) {
            self.keep(question, raw().map_or(Answer::Nothing, Answer::Contours));
        }
        Ok(())
    }

    pub fn contours(
        &self,
        face: FaceRef<'_>,
        coords: Coords<'_>,
        glyph: u32,
        size: f32,
    ) -> Result<Option<&BezPath>, String> {
        match self.answer(&self.contours_ask(face, coords, glyph, size)?) {
            Some(Answer::Contours(path)) => Ok(Some(path)),
            Some(Answer::Nothing) => Ok(None),
            _ => Err(self.miss(format!(
                "the shape of glyph {glyph} at {size} px is not in the laid-out text"
            ))),
        }
    }

    fn mask_ask(
        &self,
        face: FaceRef<'_>,
        coords: Coords<'_>,
        glyph: u32,
        strike: MaskStrike,
    ) -> Result<Question, String> {
        let face = self.number(face)?;
        let ask = Ask::new("mask").u32(face).coords(coords).u32(glyph);
        let ask = ask.f32(strike.size).u32(strike.quarter.into());
        Ok(ask.f32(strike.skew).option(strike.bold, Ask::f64).done())
    }

    /// Keeps a coverage mask, or that the Mac drew the outline instead.
    pub fn keep_mask(
        &mut self,
        face: FaceRef<'_>,
        coords: Coords<'_>,
        glyph: u32,
        strike: MaskStrike,
        mask: Option<&Arc<GlyphMask>>,
    ) -> Result<(), String> {
        let question = self.mask_ask(face, coords, glyph, strike)?;
        let answer = mask.map_or(Answer::Nothing, |mask| Answer::Mask(mask.clone()));
        self.keep(question, answer);
        Ok(())
    }

    pub fn mask(
        &self,
        face: FaceRef<'_>,
        coords: Coords<'_>,
        glyph: u32,
        strike: MaskStrike,
    ) -> Result<Option<&Arc<GlyphMask>>, String> {
        match self.answer(&self.mask_ask(face, coords, glyph, strike)?) {
            Some(Answer::Mask(mask)) => Ok(Some(mask)),
            Some(Answer::Nothing) => Ok(None),
            _ => Err(self.miss(format!(
                "the mask of glyph {glyph} at {} px is not in the laid-out text",
                strike.size
            ))),
        }
    }

    fn strike_ask(face: u32, glyph: u32, requested: f32, size: f32) -> Question {
        let ask = Ask::new("strike").u32(face).u32(glyph);
        ask.f32(requested).f32(size).done()
    }

    /// Keeps a color bitmap glyph, or that there is none at this size.
    pub fn keep_strike(
        &mut self,
        face: FaceRef<'_>,
        glyph: u32,
        requested: f32,
        size: f32,
        found: Option<&BitmapGlyph>,
    ) -> Result<(), String> {
        let question = Self::strike_ask(self.number(face)?, glyph, requested, size);
        if self.has(&question) {
            return Ok(());
        }
        let answer = found.map_or(Answer::Nothing, |found| {
            let image = &found.image;
            let mut pixels = Sha256::new();
            pixels.update(image.width.to_le_bytes());
            pixels.update(&image.data);
            let pixels = pixels.finalize();
            let next = self.pictures.len() as u32;
            let picture = *self
                .picture_index
                .entry(std::array::from_fn(|i| pixels[i]))
                .or_insert(next);
            if picture == next {
                self.pictures.push(image.clone());
            }
            Answer::Strike(picture, found.transform)
        });
        self.keep(question, answer);
        Ok(())
    }

    /// `None` when the face has no strikes at all.
    pub fn strike(
        &self,
        face: FaceRef<'_>,
        glyph: u32,
        requested: f32,
        size: f32,
    ) -> Result<Option<Arc<BitmapGlyph>>, String> {
        let face = self.number(face)?;
        if !self.faces[face as usize].has_strikes {
            return Ok(None);
        }
        match self.answer(&Self::strike_ask(face, glyph, requested, size)) {
            Some(Answer::Strike(picture, transform)) => {
                let image = self.pictures[*picture as usize].clone();
                let (w, h) = (f64::from(image.width), f64::from(image.height));
                Ok(Some(Arc::new(BitmapGlyph {
                    bounds: transform.transform_rect_bbox(Rect::new(0.0, 0.0, w, h)),
                    transform: *transform,
                    image,
                })))
            }
            Some(Answer::Nothing) => Ok(None),
            _ => Err(self.miss(format!(
                "the picture of glyph {glyph} at {requested} px is not in the laid-out text"
            ))),
        }
    }

    fn color_ask(face: u32, request: &ColrRequest<'_>) -> Question {
        let (x, y) = request.origin;
        let [a, b, c, d, _, _] = request.linear.as_coeffs();
        let ask = Ask::new("color").u32(face).coords(request.coords);
        let mut ask = ask.u32(request.id).f32(request.size).f32(request.skew);
        for v in [a, b, c, d, x - x.floor(), y - y.floor()] {
            ask = ask.f64(v);
        }
        for v in request.foreground {
            ask = ask.f64(v);
        }
        ask.done()
    }

    /// Keeps a color vector glyph's paint graph.
    pub fn keep_color(
        &mut self,
        request: &ColrRequest<'_>,
        program: Option<&Arc<Program>>,
    ) -> Result<(), String> {
        let face = self.number(request.face)?;
        self.faces[face as usize].colr.insert(request.id);
        let answer = program.map_or(Answer::Nothing, |program| Answer::Color(program.clone()));
        self.keep(Self::color_ask(face, request), answer);
        Ok(())
    }

    pub fn is_color(&self, face: FaceRef<'_>, glyph: u32) -> Result<bool, String> {
        Ok(self.faces[self.number(face)? as usize]
            .colr
            .contains(&glyph))
    }

    pub fn color(&self, request: &ColrRequest<'_>) -> Result<Option<Arc<Program>>, String> {
        match self.answer(&Self::color_ask(self.number(request.face)?, request)) {
            Some(Answer::Color(program)) => Ok(Some(program.clone())),
            Some(Answer::Nothing) => Ok(None),
            _ => Err(self.miss(format!(
                "color glyph {} at {} px is not in the laid-out text",
                request.id, request.size
            ))),
        }
    }

    pub fn census(&self) -> Census {
        let mut census = Census::default();
        let mut bytes = Vec::new();
        for (_, answer) in &self.answers {
            bytes.clear();
            write_answer(&mut bytes, answer);
            let kind = match answer {
                Answer::Layout(_) => &mut census.layouts,
                Answer::Contours(_) => &mut census.contours,
                Answer::Mask(_) => &mut census.masks,
                Answer::Color(_) => &mut census.colors,
                Answer::Strike(..) => {
                    census.strikes += 1;
                    continue;
                }
                Answer::Nothing => continue,
            };
            kind.0 += 1;
            kind.1 += bytes.len();
        }
        census.pictures.0 = self.pictures.len();
        census.pictures.1 = self.pictures.iter().map(|p| p.data.len()).sum();
        census
    }

    /// Everything in the file after its first eight bytes, not yet packed.
    pub fn body(&self) -> Vec<u8> {
        let mut out = Vec::new();
        put_u32(&mut out, self.faces.len() as u32);
        for face in &self.faces {
            let facts = face.facts;
            out.push(
                u8::from(facts.has_sbix)
                    | u8::from(facts.has_color_table) << 1
                    | u8::from(facts.phantom_advances) << 2
                    | u8::from(face.has_strikes) << 3,
            );
            put_u32(&mut out, face.colr.len() as u32);
            face.colr.iter().for_each(|glyph| put_u32(&mut out, *glyph));
        }
        put_u32(&mut out, self.pictures.len() as u32);
        for picture in &self.pictures {
            put_u32(&mut out, picture.width);
            put_u32(&mut out, picture.height);
            out.extend_from_slice(&picture.data);
        }
        put_u32(&mut out, self.answers.len() as u32);
        for (question, answer) in &self.answers {
            out.extend_from_slice(question);
            write_answer(&mut out, answer);
        }
        out
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        let mut packed =
            flate2::write::DeflateEncoder::new(MAGIC.to_vec(), flate2::Compression::default());
        packed
            .write_all(&self.body())
            .and_then(|()| packed.finish())
            .expect("writing to memory")
    }

    /// Reads a file nobody vouches for: every count is held against the
    /// bytes that are left, every index against its table, every number and
    /// size against what text can be.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, String> {
        let packed = bytes
            .strip_prefix(MAGIC)
            .ok_or("not a laid-out text file of this version")?;
        let mut body = Vec::new();
        flate2::read::DeflateDecoder::new(packed)
            .take(MAX_BYTES + 1)
            .read_to_end(&mut body)
            .map_err(|e| format!("damaged text file: {e}"))?;
        if body.len() as u64 > MAX_BYTES {
            return Err("text file too large".into());
        }
        Self::read(&mut Reader(&body)).map_err(|why| format!("damaged text file: {why}"))
    }

    fn read(r: &mut Reader<'_>) -> Result<Self, &'static str> {
        let mut lines = TextLines::default();
        for _ in 0..r.count(5)? {
            let flags = r.u8()?;
            if flags > 15 {
                return Err("face");
            }
            let colr = (0..r.count(4)?)
                .map(|_| r.u32())
                .collect::<Result<_, _>>()?;
            lines.faces.push(Face {
                facts: FaceFacts {
                    has_sbix: flags & 1 != 0,
                    has_color_table: flags & 2 != 0,
                    phantom_advances: flags & 4 != 0,
                },
                has_strikes: flags & 8 != 0,
                colr,
            });
        }
        for _ in 0..r.count(12)? {
            let (width, height) = r.sides()?;
            let data = r.take(width as usize * height as usize * 4)?.to_vec();
            lines.pictures.push(Arc::new(Rgba8 {
                width,
                height,
                data,
            }));
        }
        for _ in 0..r.count(17)? {
            let question: Question = r.array()?;
            let answer = read_answer(r, lines.pictures.len())?;
            if lines.has(&question) {
                return Err("a question answered twice");
            }
            lines.keep(question, answer);
        }
        if !r.0.is_empty() {
            return Err("bytes past the end");
        }
        Ok(lines)
    }
}

fn put_u32(out: &mut Vec<u8>, v: u32) {
    out.extend_from_slice(&v.to_le_bytes());
}
fn put_f32(out: &mut Vec<u8>, v: f32) {
    out.extend_from_slice(&v.to_le_bytes());
}
fn put_f64(out: &mut Vec<u8>, v: f64) {
    out.extend_from_slice(&v.to_le_bytes());
}
fn put_color(out: &mut Vec<u8>, color: &[f32; 4]) {
    color.iter().for_each(|v| put_f32(out, *v));
}
fn put_affine(out: &mut Vec<u8>, m: Affine) {
    m.as_coeffs().iter().for_each(|v| put_f64(out, *v));
}

/// A path's elements, each a letter and its points. A font's own contours
/// are `f32`; a paint graph's are already placed, in `f64`.
fn put_path(out: &mut Vec<u8>, path: &BezPath, put: fn(&mut Vec<u8>, f64)) {
    put_u32(out, path.elements().len() as u32);
    for element in path.elements() {
        let (letter, points): (u8, &[Point]) = match element {
            PathEl::MoveTo(p) => (0, &[*p]),
            PathEl::LineTo(p) => (1, &[*p]),
            PathEl::QuadTo(a, p) => (2, &[*a, *p]),
            PathEl::CurveTo(a, b, p) => (3, &[*a, *b, *p]),
            PathEl::ClosePath => (4, &[]),
        };
        out.push(letter);
        for p in points {
            put(out, p.x);
            put(out, p.y);
        }
    }
}

fn write_answer(out: &mut Vec<u8>, answer: &Answer) {
    match answer {
        Answer::Nothing => out.push(0),
        Answer::Layout(json) => {
            out.push(1);
            put_u32(out, json.len() as u32);
            out.extend_from_slice(json.as_bytes());
        }
        Answer::Contours(path) => {
            out.push(2);
            put_path(out, path, |out, v| put_f32(out, v as f32));
        }
        Answer::Mask(mask) => {
            out.push(3);
            put_u32(out, mask.width);
            put_u32(out, mask.height);
            put_u32(out, mask.left as u32);
            put_u32(out, mask.top as u32);
            out.extend_from_slice(&mask.coverage);
        }
        Answer::Strike(picture, transform) => {
            out.push(4);
            put_u32(out, *picture);
            put_affine(out, *transform);
        }
        Answer::Color(program) => {
            out.push(5);
            put_f64(out, program.phase.0);
            put_f64(out, program.phase.1);
            put_color(out, &program.foreground);
            put_u32(out, program.ops().len() as u32);
            program.ops().iter().for_each(|op| put_op(out, op));
        }
    }
}

fn put_op(out: &mut Vec<u8>, op: &Op) {
    match op {
        Op::Clip(None) => out.push(0),
        Op::Clip(Some(path)) => {
            out.push(1);
            put_path(out, path, put_f64);
        }
        Op::Unclip => out.push(2),
        Op::SolidGlyph(path, color) => {
            out.push(3);
            put_path(out, path, put_f64);
            put_color(out, color);
        }
        Op::Layer(mode) => out.extend([4, *mode as u8]),
        Op::Unlayer => out.push(5),
        Op::Fill(fill, inverse) => {
            out.push(6);
            put_affine(out, *inverse);
            let (kind, numbers, stops, extend) = match fill {
                Fill::Solid(color) => {
                    out.push(0);
                    put_color(out, color);
                    return;
                }
                Fill::Linear(a, b, stops, extend) => (1, vec![a.x, a.y, b.x, b.y], stops, extend),
                Fill::Radial(a, r, b, s, stops, extend) => {
                    let (r, s) = (f64::from(*r), f64::from(*s));
                    (2, vec![a.x, a.y, r, b.x, b.y, s], stops, extend)
                }
                Fill::Sweep(c, start, end, stops, extend) => {
                    let angles = [f64::from(*start), f64::from(*end)];
                    (3, vec![c.x, c.y, angles[0], angles[1]], stops, extend)
                }
            };
            out.extend([kind, *extend as u8]);
            numbers.iter().for_each(|v| put_f64(out, *v));
            put_u32(out, stops.len() as u32);
            for (offset, color) in stops {
                put_f32(out, *offset);
                put_color(out, color);
            }
        }
    }
}

/// What is left of a stranger's bytes.
struct Reader<'a>(&'a [u8]);

type Checked<T> = Result<T, &'static str>;

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Checked<&'a [u8]> {
        let (taken, left) = self.0.split_at_checked(n).ok_or("cut short")?;
        self.0 = left;
        Ok(taken)
    }
    fn array<const N: usize>(&mut self) -> Checked<[u8; N]> {
        Ok(self.take(N)?.try_into().expect("N bytes"))
    }
    fn u8(&mut self) -> Checked<u8> {
        Ok(self.array::<1>()?[0])
    }
    fn u32(&mut self) -> Checked<u32> {
        self.array().map(u32::from_le_bytes)
    }
    /// How many things of at least `least` bytes follow.
    fn count(&mut self, least: usize) -> Checked<usize> {
        let n = self.u32()? as usize;
        if n > self.0.len() / least {
            return Err("a count past the end");
        }
        Ok(n)
    }
    fn number(v: f64) -> Checked<f64> {
        if v.abs() <= MAX_COORD {
            Ok(v)
        } else {
            Err("a number out of range")
        }
    }
    fn f32(&mut self) -> Checked<f32> {
        let v = f32::from_le_bytes(self.array()?);
        Self::number(v.into()).map(|_| v)
    }
    fn f64(&mut self) -> Checked<f64> {
        Self::number(f64::from_le_bytes(self.array()?))
    }
    fn small(&mut self) -> Checked<i32> {
        let v = self.u32()? as i32;
        Self::number(v.into()).map(|_| v)
    }
    fn sides(&mut self) -> Checked<(u32, u32)> {
        let sides = (self.u32()?, self.u32()?);
        if [sides.0, sides.1]
            .iter()
            .all(|v| (1..=MAX_SIDE).contains(v))
        {
            Ok(sides)
        } else {
            Err("a picture's size")
        }
    }
    fn color(&mut self) -> Checked<[f32; 4]> {
        Ok([self.f32()?, self.f32()?, self.f32()?, self.f32()?])
    }
    fn affine(&mut self) -> Checked<Affine> {
        let mut m = [0.0; 6];
        for v in &mut m {
            *v = self.f64()?;
        }
        Ok(Affine::new(m))
    }
    fn point(&mut self) -> Checked<Point> {
        Ok(Point::new(self.f64()?, self.f64()?))
    }
    /// A path whose every contour starts with a move, as Kurbo needs.
    fn path(&mut self, number: fn(&mut Self) -> Checked<f64>) -> Checked<BezPath> {
        let n = self.count(1)?;
        let mut path = BezPath::new();
        let mut open = false;
        for _ in 0..n {
            let letter = self.u8()?;
            if !open && letter != 0 {
                return Err("a contour without a start");
            }
            let mut point = || Ok::<_, &'static str>(Point::new(number(self)?, number(self)?));
            path.push(match letter {
                0 => PathEl::MoveTo(point()?),
                1 => PathEl::LineTo(point()?),
                2 => PathEl::QuadTo(point()?, point()?),
                3 => PathEl::CurveTo(point()?, point()?, point()?),
                4 => PathEl::ClosePath,
                _ => return Err("a path element"),
            });
            open = letter != 4;
        }
        Ok(path)
    }
}

fn read_answer(r: &mut Reader<'_>, pictures: usize) -> Checked<Answer> {
    Ok(match r.u8()? {
        0 => Answer::Nothing,
        1 => {
            let n = r.count(1)?;
            let json = std::str::from_utf8(r.take(n)?).map_err(|_| "text")?;
            Answer::Layout(json.into())
        }
        2 => Answer::Contours(r.path(|r| r.f32().map(f64::from))?),
        3 => {
            let (width, height) = r.sides()?;
            let (left, top) = (r.small()?, r.small()?);
            Answer::Mask(Arc::new(GlyphMask {
                width,
                height,
                left,
                top,
                coverage: r.take(width as usize * height as usize)?.to_vec(),
            }))
        }
        4 => {
            let picture = r.u32()?;
            if picture as usize >= pictures {
                return Err("a picture that is not there");
            }
            Answer::Strike(picture, r.affine()?)
        }
        5 => {
            let phase = (r.f64()?, r.f64()?);
            let foreground = r.color()?;
            let ops = (0..r.count(1)?)
                .map(|_| read_op(r))
                .collect::<Result<Vec<_>, _>>()?;
            // Rasterizing holds one picture per open layer and clip.
            let (mut depth, mut deepest) = (1u64, 1u64);
            for op in &ops {
                match op {
                    Op::Clip(_) | Op::Layer(_) => depth += 1,
                    Op::Unclip | Op::Unlayer => depth = depth.saturating_sub(1),
                    Op::Fill(..) | Op::SolidGlyph(..) => {}
                }
                deepest = deepest.max(depth);
            }
            let program = colr::assemble(phase, foreground, ops)
                .ok()
                .flatten()
                .ok_or("a color glyph")?;
            if u64::from(program.width) * u64::from(program.height) * deepest > MAX_COLR_PIXELS {
                return Err("a color glyph's size");
            }
            Answer::Color(Arc::new(program))
        }
        _ => return Err("an answer"),
    })
}

fn read_op(r: &mut Reader<'_>) -> Checked<Op> {
    Ok(match r.u8()? {
        0 => Op::Clip(None),
        1 => Op::Clip(Some(r.path(Reader::f64)?)),
        2 => Op::Unclip,
        3 => Op::SolidGlyph(r.path(Reader::f64)?, r.color()?),
        // An unknown mode is refused with the program.
        4 => Op::Layer(CompositeMode::new(r.u8()?)),
        5 => Op::Unlayer,
        6 => {
            let inverse = r.affine()?;
            Op::Fill(read_fill(r)?, inverse)
        }
        _ => return Err("a paint step"),
    })
}

fn read_fill(r: &mut Reader<'_>) -> Checked<Fill> {
    let kind = r.u8()?;
    if kind == 0 {
        return Ok(Fill::Solid(r.color()?));
    }
    let extend = Extend::new(r.u8()?);
    if extend == Extend::Unknown {
        return Err("a gradient");
    }
    let float = |r: &mut Reader<'_>| r.f64().map(|v| v as f32);
    let stops = |r: &mut Reader<'_>| {
        (0..r.count(20)?)
            .map(|_| Ok((r.f32()?, r.color()?)))
            .collect::<Checked<Vec<_>>>()
    };
    Ok(match kind {
        1 => Fill::Linear(r.point()?, r.point()?, stops(r)?, extend),
        2 => {
            let (a, ra) = (r.point()?, float(r)?);
            let (b, rb) = (r.point()?, float(r)?);
            Fill::Radial(a, ra, b, rb, stops(r)?, extend)
        }
        3 => Fill::Sweep(r.point()?, float(r)?, float(r)?, stops(r)?, extend),
        _ => return Err("a brush"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn font() -> FontBytes {
        FontBytes::new(include_bytes!("../../tests/fixtures/Geist-Variable.ttf").to_vec())
    }

    fn face(data: &FontBytes) -> FaceRef<'_> {
        FaceRef {
            data: data.as_slice(),
            index: 0,
            id: data.id(),
        }
    }

    fn square(size: f64) -> BezPath {
        kurbo::Shape::to_path(&Rect::new(0.25, 0.5, size, size), 0.1)
    }

    const STRIKE: MaskStrike = MaskStrike {
        size: 20.0,
        quarter: 1,
        skew: 0.0,
        bold: None,
    };

    fn colored(face: FaceRef<'_>) -> ColrRequest<'_> {
        ColrRequest {
            face,
            coords: Coords::User(&[]),
            id: 5,
            size: 20.0,
            skew: 0.0,
            linear: Affine::IDENTITY,
            origin: (3.25, 7.5),
            foreground: [0.0, 0.0, 0.0, 1.0],
        }
    }

    /// One answer of every kind.
    fn all(data: &FontBytes) -> TextLines {
        let mut lines = TextLines::new();
        lines.face("a", data, 0);
        lines.faces[0].has_strikes = true;
        let (face, coords) = (face(data), Coords::User(&[(1, 2.0)]));
        lines.keep_layout(Ask::new("x").done(), "[1.5]".into());
        lines
            .keep_contours(face, coords, 1, 20.0, || Some(square(9.0)))
            .unwrap();
        lines.keep_contours(face, coords, 2, 20.0, || None).unwrap();
        let mask = Arc::new(GlyphMask {
            width: 3,
            height: 2,
            left: -1,
            top: -2,
            coverage: vec![0, 1, 2, 3, 4, 255],
        });
        lines
            .keep_mask(face, coords, 1, STRIKE, Some(&mask))
            .unwrap();
        let picture = BitmapGlyph {
            image: Arc::new(Rgba8 {
                width: 2,
                height: 1,
                data: vec![1, 2, 3, 4, 5, 6, 7, 8],
            }),
            transform: Affine::translate((1.5, 2.0)),
            bounds: Rect::new(1.5, 2.0, 3.5, 3.0),
        };
        for size in [20.0, 21.0] {
            lines
                .keep_strike(face, 4, size, size, Some(&picture))
                .unwrap();
        }
        let stops = vec![(0.0, [0.1; 4]), (1.0, [0.9; 4])];
        let (a, b) = (Point::new(1.0, 2.0), Point::new(3.0, 4.0));
        let fill = |fill| Op::Fill(fill, Affine::scale(2.0));
        let ops = vec![
            Op::Clip(Some(square(9.0))),
            Op::Layer(CompositeMode::Multiply),
            fill(Fill::Solid([0.5; 4])),
            fill(Fill::Linear(a, b, stops.clone(), Extend::Pad)),
            fill(Fill::Radial(a, 0.5, b, 1.5, stops.clone(), Extend::Repeat)),
            fill(Fill::Sweep(a, 0.5, 1.5, stops, Extend::Reflect)),
            Op::Unlayer,
            Op::Unclip,
            Op::Clip(None),
            Op::Unclip,
            Op::SolidGlyph(square(12.0), [0.25; 4]),
        ];
        let program = colr::assemble((0.25, 0.5), [0.0, 0.0, 0.0, 1.0], ops).unwrap();
        let program = Arc::new(program.unwrap());
        lines.keep_color(&colored(face), Some(&program)).unwrap();
        lines
    }

    #[test]
    fn a_file_gives_back_every_answer() {
        let data = font();
        let lines = all(&data);
        let mut read = TextLines::from_bytes(&lines.to_bytes()).unwrap();
        let empty = FontBytes::new(Vec::new());
        read.stand_in(std::slice::from_ref(&empty));
        let (there, here) = (face(&data), face(&empty));
        let coords = Coords::User(&[(1, 2.0)]);
        assert_eq!(read.body(), lines.body());
        assert_eq!(read.layout(&Ask::new("x").done()), Some("[1.5]"));
        for glyph in [1, 2] {
            assert_eq!(
                read.contours(here, coords, glyph, 20.0),
                lines.contours(there, coords, glyph, 20.0)
            );
        }
        let mask = read.mask(here, coords, 1, STRIKE).unwrap();
        assert_eq!(mask, lines.mask(there, coords, 1, STRIKE).unwrap());
        let strike = |lines: &TextLines, face| lines.strike(face, 4, 21.0, 21.0).unwrap().unwrap();
        let (a, b) = (strike(&read, here), strike(&lines, there));
        assert_eq!(
            (&a.image, a.transform, a.bounds),
            (&b.image, b.transform, b.bounds)
        );
        assert_eq!(read.pictures.len(), 1, "one picture for two sizes");
        assert!(read.is_color(here, 5).unwrap() && !read.is_color(here, 6).unwrap());
        let color = |lines: &TextLines, face| lines.color(&colored(face)).unwrap().unwrap();
        assert_eq!(
            color(&read, here).content_key(),
            color(&lines, there).content_key()
        );
        assert!(read.missed().is_empty());
    }

    #[test]
    fn what_was_not_asked_is_an_error_that_stays() {
        let data = font();
        let lines = all(&data);
        let (face, coords) = (face(&data), Coords::User(&[(1, 2.0)]));
        assert!(lines.contours(face, coords, 1, 21.0).is_err());
        assert!(lines.contours(face, Coords::User(&[]), 1, 20.0).is_err());
        let moved = MaskStrike {
            quarter: 2,
            ..STRIKE
        };
        assert!(lines.mask(face, coords, 1, moved).is_err());
        assert!(lines.strike(face, 4, 22.0, 22.0).is_err());
        let mut other = colored(face);
        other.origin.0 += 0.5;
        assert!(lines.color(&other).is_err());
        let stranger = FontBytes::new(Vec::new());
        assert!(
            lines
                .contours(self::face(&stranger), coords, 1, 20.0)
                .is_err()
        );
        assert_eq!(lines.missed().len(), 6);
    }

    fn packed(body: &[u8]) -> Vec<u8> {
        let mut packed =
            flate2::write::DeflateEncoder::new(MAGIC.to_vec(), flate2::Compression::fast());
        packed.write_all(body).unwrap();
        packed.finish().unwrap()
    }

    #[test]
    fn a_strangers_file_is_refused_or_read_and_never_trusted() {
        let body = all(&font()).body();
        assert!(TextLines::from_bytes(&packed(&body)).is_ok());
        assert!(TextLines::from_bytes(b"").is_err());
        assert!(TextLines::from_bytes(b"PMLINES2").is_err());
        assert!(TextLines::from_bytes(MAGIC).is_err());
        for end in 0..body.len() {
            assert!(
                TextLines::from_bytes(&packed(&body[..end])).is_err(),
                "{end}"
            );
        }
        assert!(TextLines::from_bytes(&packed(&[&body[..], &[0]].concat())).is_err());
        // Any byte can be anything: counts, sizes, indexes, numbers. What is
        // read all the same must also be usable.
        for at in 0..body.len() {
            for value in [0, 1, 0x7f, 0x80, 0xff] {
                let mut body = body.clone();
                body[at] = value;
                let Ok(lines) = TextLines::from_bytes(&packed(&body)) else {
                    continue;
                };
                for (_, answer) in &lines.answers {
                    match answer {
                        Answer::Color(program) => {
                            assert!(program.width <= 8192 && program.height <= 8192);
                        }
                        Answer::Strike(picture, _) => {
                            assert!((*picture as usize) < lines.pictures.len());
                        }
                        Answer::Contours(path) => {
                            assert!(path.elements().iter().all(PathEl::is_finite));
                        }
                        _ => {}
                    }
                }
            }
        }
    }

    #[test]
    fn a_small_file_cannot_unpack_without_end() {
        let zeros = packed(&vec![0; (MAX_BYTES + 1) as usize]);
        assert!(zeros.len() < 4 << 20);
        let why = TextLines::from_bytes(&zeros).err().unwrap();
        assert_eq!(why, "text file too large");
    }
}
