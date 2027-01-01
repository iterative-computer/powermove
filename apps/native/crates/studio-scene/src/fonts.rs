//! The fonts the text in a 3D scene is laid out with, on a Mac and on a
//! machine that has none (`docs/engine/text-lines.md`).
use pm_render::text::TextFonts;
use pm_render::text::lines::{SentFonts, Tape};
use pm_code3d::Letters;
use pm_scene3d::letters::{self, Outline, Outlines};
use std::sync::Arc;

/// Makes fonts: a scene lays its own letters out with some, and every
/// renderer that draws one of its materials has others.
#[derive(Clone)]
pub struct Fonts {
    make: Arc<dyn Fn() -> Box<dyn TextFonts> + Send + Sync>,
    tape: Option<Tape>,
    /// The font service these ask, and its generation when they were made.
    service: Option<(pm_render::text::host::RenderFonts, u64)>,
}

impl From<&pm_render::text::host::RenderFonts> for Fonts {
    fn from(fonts: &pm_render::text::host::RenderFonts) -> Self {
        let service = Some((fonts.clone(), fonts.generation()));
        let fonts = fonts.clone();
        let made = Self::new(move || Box::new(pm_render::text::host::EngineFonts::new(&fonts.broker, &fonts.health)));
        Self { service, ..made }
    }
}

impl Fonts {
    pub fn new(make: impl Fn() -> Box<dyn TextFonts> + Send + Sync + 'static) -> Self {
        Self {
            make: Arc::new(make),
            tape: None,
            service: None,
        }
    }

    /// Whether text laid out with either is the same.
    pub(crate) fn same(&self, other: &Self) -> bool {
        if self.tape.is_some() || other.tape.is_some() {
            return Arc::ptr_eq(&self.make, &other.make);
        }
        if let (Some((own, at)), Some((others, then))) = (&self.service, &other.service) {
            return own.broker.is(&others.broker) && at == then;
        }
        Arc::ptr_eq(&self.make, &other.make)
    }

    /// These, with every answer kept on `tape`.
    pub fn recorded(self, tape: &Tape) -> Self {
        let kept = tape.clone();
        let recording = Self::new(move || Box::new(kept.record((self.make)())));
        Self {
            tape: Some(tape.clone()),
            #[cfg(target_os = "linux")]
            service: self.service,
            ..recording
        }
    }

    /// Those of a machine without fonts. Models written as code draw their
    /// letters with them from now on too, in every scene of this process.
    pub fn sent(fonts: SentFonts) -> Self {
        let from = fonts.clone();
        letters::outlines_from(Arc::new(move |ask| read(from.answer(SOLID, &asked(ask), &ask.text)?)));
        Self::new(move || Box::new(fonts.clone()))
    }

    /// Use this scene's project fonts both to build the model and to
    /// record its answers, including when building on a worker.
    pub(crate) fn lettering<T>(fonts: Option<&Self>, build: impl FnOnce() -> T) -> T {
        #[cfg(target_os = "linux")]
        {
            let service = fonts.and_then(|f| f.service.as_ref());
            letters::with_project(service.and_then(|(s, _)| s.broker.project_fonts()), build)
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = fonts;
            build()
        }
    }

    /// Fonts for one renderer.
    pub fn make(&self) -> Box<dyn TextFonts> {
        (self.make)()
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn report(&self, code: &str, letters: &[Letters]) {
        if let Some((fonts, _)) = &self.service {
            for ask in letters {
                fonts.broker.model_text(code, ask.font.as_deref(), ask.weight, &ask.text);
            }
        }
    }

    /// Keeps the outlines a model written as code was made from, when
    /// another machine is to make it too.
    pub(crate) fn keep(&self, letters: &[Letters]) -> Result<(), String> {
        let Some(tape) = &self.tape else { return Ok(()) };
        letters.iter().try_for_each(|ask| {
            tape.keep(SOLID, &asked(ask), || {
                let json = write(&letters::outlines(ask)?);
                // A number JSON cannot hold does not come back.
                read(&json).map(|_| json)
            })
        })
    }
}

const SOLID: &str = "solid letters";

/// All that decides the outlines.
fn asked(ask: &Letters) -> String {
    let numbers = [ask.weight, ask.spacing, ask.line].map(f32::to_bits);
    serde_json::json!([ask.text, ask.font, numbers]).to_string()
}

type Shape = (Vec<[f64; 2]>, Vec<Vec<[f64; 2]>>, [f32; 4]);

fn write(outlines: &Outlines) -> String {
    let shape = |o: &Outline| (o.outer.clone(), o.holes.clone(), o.color);
    let letters: Vec<Vec<Shape>> = outlines.iter().map(|letter| letter.iter().map(shape).collect()).collect();
    serde_json::to_string(&letters).expect("outlines are JSON")
}

fn read(json: &str) -> Result<Outlines, String> {
    let letters: Vec<Vec<Shape>> = serde_json::from_str(json).map_err(|e| format!("the outlines of text: {e}"))?;
    let outline = |(outer, holes, color)| Outline { outer, holes, color };
    Ok(letters.into_iter().map(|letter| letter.into_iter().map(outline).collect()).collect())
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;

    #[test]
    fn solid_letters_come_back_as_they_were() {
        let ask = Letters { text: "Ab8".into(), font: None, weight: 700., size: 1., depth: 0.2, bevel: 0.02, spacing: 0.1, line: 1.2 };
        let tape = Tape::default();
        let here = Fonts::new(|| unreachable!("nothing is laid out here")).recorded(&tape);
        here.keep(std::slice::from_ref(&ask)).unwrap();
        let sent = SentFonts::open(&tape.to_bytes()).unwrap();
        let there = read(sent.answer(SOLID, &asked(&ask), &ask.text).unwrap()).unwrap();
        assert_eq!(write(&there), write(&letters::outlines(&ask).unwrap()));
        let other = Letters { text: "C".into(), ..ask };
        let missing = sent.answer(SOLID, &asked(&other), &other.text).unwrap_err();
        assert!(missing.contains("“C”"), "{missing}");
    }
}
