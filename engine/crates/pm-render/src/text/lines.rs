//! Text laid out on a Mac and drawn on a machine without fonts
//! (`docs/engine/text-lines.md`).
//!
//! [`RecordingFonts`] stands between a renderer and its fonts and keeps every
//! answer; [`SentFonts`] answers the same questions from what was kept. The
//! renderer and the evaluator cannot tell either from the fonts themselves:
//! expressions, boxes and effects that measure text ask through the same
//! trait.

use std::sync::{Arc, Mutex};

use pm_eval::text_geom::{MeasuredLine, TextMeasure};
use pm_eval::text_level2::Shaped;
use pm_text::compat::{GlyphLayout, GlyphRun, LineRuns, TextContent};
use pm_text::font::{FaceId, FaceInfo, FontBytes};
use pm_text::level2::{Level2Layout, Run, StyleSpan};
use pm_text::render::lines::{Ask, Census, Glyphs, Question, TextLines, locked};
use pm_text::render::outline::{Coords, FaceRef};
use serde::Serialize;
use serde::de::DeserializeOwned;

use super::{TextFonts, served::SeedScope};

/// A layout answer. Its faces are numbered as [`TextLines`] numbers them.
trait Answer: Serialize + DeserializeOwned + PartialEq {
    /// Whether what it names by index is there. The file is a stranger's.
    fn sound(&self, _faces: usize) -> bool {
        true
    }
}
impl Answer for f64 {}
impl Answer for Option<f32> {}
impl Answer for Option<[f64; 4]> {}
impl Answer for Vec<MeasuredLine> {}
impl Answer for GlyphLayout {}
impl Answer for Vec<GlyphRun> {
    fn sound(&self, faces: usize) -> bool {
        self.iter().all(|run| (run.face as usize) < faces)
    }
}
impl Answer for Vec<LineRuns> {
    fn sound(&self, faces: usize) -> bool {
        self.iter().all(|line| line.runs.sound(faces))
    }
}
impl Answer for Level2Layout {
    fn sound(&self, faces: usize) -> bool {
        self.runs.iter().all(|run| {
            run.line < self.lines.len() && run.font.parse().is_ok_and(|face: usize| face < faces)
        })
    }
}

/// Text enough to know it by, for an error.
fn quoted(text: &str) -> String {
    let start: String = text.chars().take(40).collect();
    let more = if start.len() < text.len() { "…" } else { "" };
    format!("“{start}{more}”")
}

fn level2_ask(d: &TextContent, spans: &[StyleSpan]) -> Question {
    let mut ask = Ask::new("level 2").content(d).u32(spans.len() as u32);
    for span in spans {
        ask = ask.u32(span.start as u32).u32(span.end as u32);
        ask = ask.content(&span.content);
    }
    ask.done()
}

fn ink_ask(face: u32, run: &Run, glyph: u32) -> Question {
    let ask = Ask::new("ink").u32(face).u32(glyph).f32(run.size);
    let ask = ask.coords(Coords::Normalized(&run.coords)).f32(run.skew);
    ask.u32(run.synthetic_bold.into()).done()
}

fn text_ask(kind: &str, d: &TextContent, text: &str, tracking: f64) -> Question {
    let ask = Ask::new(kind).content(d).str(text);
    ask.f64(tracking).done()
}

fn content_ask(kind: &str, d: &TextContent) -> Question {
    Ask::new(kind).content(d).done()
}

fn advance_ask(face: u32, size: f32) -> Question {
    Ask::new("advance").u32(face).f32(size).done()
}

fn buffer(data: &FontBytes) -> FaceRef<'_> {
    FaceRef {
        data: data.as_slice(),
        index: 0,
        id: data.id(),
    }
}

/// What [`RecordingFonts`] keep.
#[derive(Clone, Default)]
pub struct Tape(Arc<Mutex<TextLines>>);

impl Tape {
    /// `fonts`, with every answer kept here from the first question: give it
    /// to a renderer that has drawn nothing with them yet. A second renderer
    /// of the same export records on the same tape.
    pub fn record(&self, fonts: Box<dyn TextFonts>) -> RecordingFonts {
        RecordingFonts {
            fonts,
            tape: self.0.clone(),
            failures: Vec::new(),
        }
    }

    /// Keeps the answer to a question no renderer asks, for
    /// [`SentFonts::answer`]: JSON, made when it isn't kept yet.
    pub fn keep(
        &self,
        kind: &str,
        asked: &str,
        make: impl FnOnce() -> Result<String, String>,
    ) -> Result<(), String> {
        let question = Ask::new(kind).str(asked).done();
        if locked(&self.0).layout(&question).is_none() {
            let json = make()?;
            locked(&self.0).keep_layout(question, json);
        }
        Ok(())
    }

    /// The file a machine without fonts opens ([`SentFonts::open`]).
    pub fn to_bytes(&self) -> Vec<u8> {
        locked(&self.0).to_bytes()
    }

    pub fn census(&self) -> Census {
        locked(&self.0).census()
    }
}

/// Fonts whose every answer is kept on a tape.
pub struct RecordingFonts {
    fonts: Box<dyn TextFonts>,
    tape: Arc<Mutex<TextLines>>,
    /// Answers that cannot be sent. They stay: the tape is no good.
    failures: Vec<String>,
}

impl RecordingFonts {
    fn keep<T: Answer>(&mut self, question: Question, answer: &T, text: &str) {
        let json = serde_json::to_string(answer).expect("layout answers are JSON");
        let mut tape = locked(&self.tape);
        match tape.layout(&question) {
            // Blink's font fallback remembers: the same text can be laid out
            // another way later. One of the two frames would come out wrong.
            Some(kept) if kept != json => self
                .failures
                .push(format!("text laid out in two ways: {}", quoted(text))),
            Some(_) => {}
            // A number JSON cannot hold (NaN, infinity) does not come back.
            None if serde_json::from_str::<T>(&json).ok().as_ref() == Some(answer) => {
                tape.keep_layout(question, json)
            }
            None => self
                .failures
                .push(format!("text without a finite size: {}", quoted(text))),
        }
    }

    fn number(&mut self, face: FaceId) -> u32 {
        let info = self.fonts.face(face);
        let name = format!("1 {}#{}", info.blob, info.index);
        locked(&self.tape).face(&name, &info.data, info.index)
    }

    fn numbered(&mut self, mut runs: Vec<GlyphRun>) -> Vec<GlyphRun> {
        for run in &mut runs {
            run.face = self.number(run.face);
        }
        runs
    }
}

impl TextMeasure for RecordingFonts {
    fn require_ink(&mut self) {
        self.fonts.measure().require_ink();
    }

    fn level2(&mut self, d: &TextContent, spans: &[StyleSpan]) -> Result<Shaped, String> {
        let shaped = self.fonts.measure().level2(d, spans)?;
        let mut layout = shaped.layout.clone();
        for run in &mut layout.runs {
            let data = shaped
                .faces
                .get(&run.font)
                .ok_or("level 2 font bytes unavailable")?;
            let face = locked(&self.tape).face(&format!("2 {}", run.font), data, 0);
            run.font = face.to_string();
        }
        self.keep(level2_ask(d, spans), &layout, &d.text);
        Ok(shaped)
    }

    fn level2_ink(&mut self, data: &FontBytes, run: &Run, glyph: u32) -> Option<[f64; 4]> {
        let ink = self.fonts.measure().level2_ink(data, run, glyph);
        let face = locked(&self.tape).number(buffer(data));
        match face {
            Ok(face) => self.keep(ink_ask(face, run, glyph), &ink, "a glyph"),
            Err(why) => self.failures.push(why),
        }
        ink
    }

    fn measure_lines(&mut self, d: &TextContent) -> Vec<MeasuredLine> {
        let lines = self.fonts.measure().measure_lines(d);
        self.keep(content_ask("lines", d), &lines, &d.text);
        lines
    }

    fn plain_width(&mut self, d: &TextContent, text: &str) -> f64 {
        let width = self.fonts.measure().plain_width(d, text);
        self.keep(text_ask("plain width", d, text, 0.0), &width, text);
        width
    }

    fn glyph_layout(&mut self, d: &TextContent) -> GlyphLayout {
        let layout = self.fonts.measure().glyph_layout(d);
        self.keep(content_ask("units", d), &layout, &d.text);
        layout
    }

    fn spaced_width(&mut self, d: &TextContent, text: &str) -> f64 {
        let width = self.fonts.measure().spaced_width(d, text);
        self.keep(text_ask("spaced width", d, text, 0.0), &width, text);
        width
    }
}

impl TextFonts for RecordingFonts {
    fn measure(&mut self) -> &mut dyn TextMeasure {
        self
    }

    fn line_runs(&mut self, d: &TextContent) -> Vec<LineRuns> {
        let lines = self.fonts.line_runs(d);
        let mut kept = lines.clone();
        for line in &mut kept {
            line.runs = self.numbered(std::mem::take(&mut line.runs));
        }
        self.keep(content_ask("line runs", d), &kept, &d.text);
        lines
    }

    fn text_runs(&mut self, d: &TextContent, text: &str, tracking: f64) -> Vec<GlyphRun> {
        let runs = self.fonts.text_runs(d, text, tracking);
        let kept = self.numbered(runs.clone());
        self.keep(text_ask("text runs", d, text, tracking), &kept, text);
        runs
    }

    fn face(&mut self, id: FaceId) -> &FaceInfo {
        self.number(id);
        self.fonts.face(id)
    }

    fn em_advance(&mut self, face: FaceId, size: f32) -> Option<f32> {
        let advance = self.fonts.em_advance(face, size);
        let face = self.number(face);
        self.keep(advance_ask(face, size), &advance, "a glyph");
        advance
    }

    fn glyphs(&self) -> Glyphs {
        Glyphs::Taped(self.tape.clone())
    }

    fn generation(&self) -> u64 {
        self.fonts.generation()
    }

    fn sync(&mut self) {
        self.fonts.sync();
    }

    fn measurer(&mut self) -> Option<u64> {
        self.fonts.measurer()
    }

    fn take_failures(&mut self) -> Vec<String> {
        let mut failures = self.failures.clone();
        failures.extend(self.fonts.take_failures());
        failures
    }

    fn set_seed_scope(&mut self, scope: SeedScope) {
        self.fonts.set_seed_scope(scope);
    }
}

/// The text of a machine without fonts: a Mac's answers, and a failure
/// naming the text for anything it was not asked. A failure stays: nothing
/// drawn after one can be trusted to be the Mac's.
#[derive(Clone)]
pub struct SentFonts {
    lines: Arc<TextLines>,
    /// The numbered faces. Their bytes are empty.
    faces: Vec<FaceInfo>,
}

impl SentFonts {
    /// Opens a file of [`TextLines::to_bytes`], which can come from anyone.
    pub fn open(bytes: &[u8]) -> Result<Self, String> {
        let mut lines = TextLines::from_bytes(bytes)?;
        let faces: Vec<_> = lines
            .faces()
            .map(|facts| FaceInfo {
                data: FontBytes::new(Vec::new()),
                index: 0,
                blob: String::new(),
                coords: Vec::new(),
                synthetic_bold: false,
                synthetic_italic: false,
                custom: false,
                web: None,
                synthesized_hyphens: [None; 2],
                postscript_name: String::new(),
                typeface_key: String::new(),
                fallback_key: None,
                cut: None,
                facts,
            })
            .collect();
        let buffers: Vec<_> = faces.iter().map(|face| face.data.clone()).collect();
        lines.stand_in(&buffers);
        Ok(SentFonts {
            lines: Arc::new(lines),
            faces,
        })
    }

    /// What [`Tape::keep`] kept. `text` is what to call it when it isn't there.
    pub fn answer(&self, kind: &str, asked: &str, text: &str) -> Result<&str, String> {
        let question = Ask::new(kind).str(asked).done();
        let why = || format!("text the Mac did not lay out: {}", quoted(text));
        self.lines.layout(&question).ok_or_else(why)
    }

    fn read<T: Answer>(&self, question: Question, text: &str) -> Option<T> {
        let answer = self.lines.layout(&question);
        let read = answer
            .and_then(|json| serde_json::from_str::<T>(json).ok())
            .filter(|answer| answer.sound(self.faces.len()));
        if read.is_none() {
            let why = match answer {
                Some(_) => "damaged",
                None => "not in the laid-out text",
            };
            self.lines.miss(format!("{} is {why}", quoted(text)));
        }
        read
    }
}

impl TextMeasure for SentFonts {
    fn level2(&mut self, d: &TextContent, spans: &[StyleSpan]) -> Result<Shaped, String> {
        let layout: Level2Layout = self
            .read(level2_ask(d, spans), &d.text)
            .ok_or_else(|| format!("{} is not in the laid-out text", quoted(&d.text)))?;
        let faces = layout
            .runs
            .iter()
            .filter_map(|run| {
                let face: usize = run.font.parse().ok()?;
                Some((run.font.clone(), self.faces.get(face)?.data.clone()))
            })
            .collect();
        Ok(Shaped { layout, faces })
    }

    fn level2_ink(&mut self, data: &FontBytes, run: &Run, glyph: u32) -> Option<[f64; 4]> {
        let face = self.lines.number(buffer(data)).ok()?;
        self.read(ink_ask(face, run, glyph), "a glyph's box")?
    }

    fn measure_lines(&mut self, d: &TextContent) -> Vec<MeasuredLine> {
        self.read(content_ask("lines", d), &d.text)
            .unwrap_or_default()
    }

    fn plain_width(&mut self, d: &TextContent, text: &str) -> f64 {
        self.read(text_ask("plain width", d, text, 0.0), text)
            .unwrap_or_default()
    }

    fn glyph_layout(&mut self, d: &TextContent) -> GlyphLayout {
        self.read(content_ask("units", d), &d.text)
            .unwrap_or_default()
    }

    fn spaced_width(&mut self, d: &TextContent, text: &str) -> f64 {
        self.read(text_ask("spaced width", d, text, 0.0), text)
            .unwrap_or_default()
    }
}

impl TextFonts for SentFonts {
    fn measure(&mut self) -> &mut dyn TextMeasure {
        self
    }

    fn line_runs(&mut self, d: &TextContent) -> Vec<LineRuns> {
        self.read(content_ask("line runs", d), &d.text)
            .unwrap_or_default()
    }

    fn text_runs(&mut self, d: &TextContent, text: &str, tracking: f64) -> Vec<GlyphRun> {
        self.read(text_ask("text runs", d, text, tracking), text)
            .unwrap_or_default()
    }

    fn face(&mut self, id: FaceId) -> &FaceInfo {
        // Runs only name faces that are there (`Answer::sound`).
        &self.faces[id as usize]
    }

    fn em_advance(&mut self, face: FaceId, size: f32) -> Option<f32> {
        self.read(advance_ask(face, size), "a glyph's advance")?
    }

    fn glyphs(&self) -> Glyphs {
        Glyphs::Drawn(self.lines.clone())
    }

    fn measurer(&mut self) -> Option<u64> {
        Some(0)
    }

    fn take_failures(&mut self) -> Vec<String> {
        self.lines.missed()
    }
}
