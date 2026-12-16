//! Image generation for Powermove Storyboard: a frame redrawn from its
//! sketch, or inspiration made from a prompt, by the storyboard's AI. Aero
//! makes images on the Powermove account: the Worker runs the catalogue's
//! GPT Image and Nano Banana models and pays with the account's credits.
//! ChatGPT makes them with the bundled Codex's own image tool, on the
//! ChatGPT sign-in. Blocks: call it on a worker.
use crate::launch::Environment;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

mod aero;
mod chatgpt;
mod references;

pub use aero::{image_models, parse_image_models};

/// The image model for a storyboard that names none: the catalogue's
/// default, built for precise edits (a sketch redrawn as a frame).
pub const DEFAULT_MODEL: &str = "gpt-image-2.6-sunburst";
/// How long one image may take, every attempt included: the Worker's own
/// deadline for a provider, which may take minutes on a hard prompt.
pub const DEADLINE: Duration = Duration::from_secs(300);
/// The aspects (`width:height`) every image model makes.
pub const ASPECTS: [&str; 10] = [
    "1:1", "2:3", "3:2", "3:4", "4:3", "4:5", "5:4", "9:16", "16:9", "21:9",
];
/// The most images one request follows.
pub const MAX_IMAGES: usize = 4;

/// What makes the image.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Model {
    /// An image model from Powermove's catalogue (`ImageModel::id`).
    Aero(String),
    /// ChatGPT's own image generation, through Codex.
    Chatgpt,
}
/// ChatGPT's name where a storyboard names its image model.
pub const CHATGPT: &str = "chatgpt";
impl Model {
    /// The model a storyboard names (`model.image`): ChatGPT, or a catalogue id.
    pub fn named(name: &str) -> Self {
        if name == CHATGPT {
            Self::Chatgpt
        } else {
            Self::Aero(name.to_owned())
        }
    }
    pub fn name(&self) -> &str {
        match self {
            Self::Aero(id) => id,
            Self::Chatgpt => CHATGPT,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Quality {
    Low,
    Medium,
    High,
}
impl Quality {
    pub fn name(self) -> &'static str {
        match self {
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
        }
    }
}

/// What to draw, from which images, and with which model.
#[derive(Clone, Debug, Default)]
pub struct Request {
    /// Without one, Aero makes it with [`DEFAULT_MODEL`].
    pub model: Option<Model>,
    pub prompt: String,
    /// The images the result follows (PNG, JPEG or WebP): the frame or
    /// sketch to redraw first, then inspiration. Larger ones are sent
    /// scaled down.
    pub images: Vec<Vec<u8>>,
    /// One of [`ASPECTS`]. Without one, the image takes the aspect nearest
    /// the first image's, or is square.
    pub aspect: Option<String>,
    /// Without one, the model decides.
    pub quality: Option<Quality>,
    /// The id of an earlier attempt at this same request
    /// ([`Generated::id`], [`Failure::id`]). Within 15 minutes of that
    /// attempt finishing, Aero answers with its outcome and charges
    /// nothing more. Without one, a new attempt starts.
    pub id: Option<String>,
}

#[derive(Clone, PartialEq, Eq)]
pub struct Image {
    pub bytes: Vec<u8>,
    /// What the bytes are: `image/png`, `image/jpeg`, `image/webp` or
    /// `image/gif`.
    pub mime: &'static str,
    pub width: u32,
    pub height: u32,
}
impl std::fmt::Debug for Image {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Image")
            .field("mime", &self.mime)
            .field("width", &self.width)
            .field("height", &self.height)
            .field("bytes", &self.bytes.len())
            .finish()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Generated {
    pub images: Vec<Image>,
    /// The model that made them: a catalogue id, or `chatgpt`.
    pub model: String,
    /// The prompt the model drew, when it rewrote the one it was given.
    pub revised_prompt: Option<String>,
    /// Aero's id for this request, to keep with what it made.
    pub id: Option<String>,
    /// What the image cost and what the account has left (Aero).
    pub credits: Option<Credits>,
}

/// Credits, as the Worker counts them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Credits {
    pub charged: u64,
    pub remaining: u64,
}

/// Why no image came back, and what to show for it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Failure {
    pub code: Code,
    /// One sentence for the person, shown as it is.
    pub reason: String,
    /// The Worker's HTTP status, when it answered.
    pub status: Option<u16>,
    /// When a new attempt may get through.
    pub retry_after: Option<Duration>,
    /// Aero's id for this request, once it was sent. The same request sent
    /// again with it collects the outcome without paying again (within 15
    /// minutes of the first attempt finishing).
    pub id: Option<String>,
}
impl Failure {
    pub(crate) fn new(code: Code, reason: impl Into<String>) -> Self {
        Self {
            code,
            reason: reason.into(),
            status: None,
            retry_after: None,
            id: None,
        }
    }
}
impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.reason)
    }
}
impl std::error::Error for Failure {}

/// The Worker's error codes, then what can go wrong before or without its
/// answer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Code {
    /// The session ended (401). The app has forgotten it.
    Unauthorized,
    /// No plan that makes images (402).
    NoPlan,
    /// The credits left won't cover the image (402).
    InsufficientCredits,
    /// The account is under review (403).
    AccountReview,
    /// A request the Worker won't run (400, or 413 for one too large),
    /// including an id sent again with another request or too late.
    InvalidRequest,
    /// The image is still being made (409). The same request with the same
    /// id collects it later.
    DuplicateRequest,
    /// The model declined the prompt or an image (422).
    ContentPolicy,
    /// Too many images at once (429).
    RateLimited,
    /// The model failed (502).
    ProviderError,
    /// Image generation is unavailable (503), or on this sign-in.
    Unavailable,
    /// The model took too long (504), or the image wasn't back in time.
    Timeout,
    /// A code this build doesn't know, as the Worker sent it.
    Other(String),
    /// No Powermove account, or no ChatGPT, to make the image with.
    SignedOut,
    /// Powermove couldn't be reached.
    Unreachable,
    Cancelled,
}
impl Code {
    fn of(code: &str) -> Self {
        match code {
            "unauthorized" => Self::Unauthorized,
            "no_plan" => Self::NoPlan,
            "insufficient_credits" => Self::InsufficientCredits,
            "account_review" => Self::AccountReview,
            "invalid_request" => Self::InvalidRequest,
            "duplicate_request" => Self::DuplicateRequest,
            "content_policy" => Self::ContentPolicy,
            "rate_limited" => Self::RateLimited,
            "provider_error" => Self::ProviderError,
            // `misconfigured`: the Worker's pricing is broken, so nothing runs.
            "unavailable" | "misconfigured" => Self::Unavailable,
            "timeout" => Self::Timeout,
            other => Self::Other(other.to_owned()),
        }
    }
}

/// An image model in Powermove's catalogue (`GET /v2/aero/models` →
/// `images`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImageModel {
    /// What [`Model::Aero`] names.
    pub id: String,
    pub name: String,
    pub default: bool,
    /// Who runs it (`openai`, `google`), when the catalogue says.
    pub provider: Option<String>,
    /// Whether the Worker can run it now. One it can't stays listed, with
    /// its reason.
    pub available: bool,
    /// Why it can't run, when it can't: a sentence shown as it is.
    pub reason: Option<String>,
    /// What one image costs in credits, when the catalogue says.
    pub credits_per_image: Option<u64>,
}

/// Makes the image `request` asks for, or says why it couldn't. It gives up
/// after [`DEADLINE`], or as soon as `cancel` is set.
pub fn generate(
    env: &Environment,
    request: &Request,
    cancel: &AtomicBool,
) -> Result<Generated, Failure> {
    let invalid = |reason: String| Failure::new(Code::InvalidRequest, reason);
    if request.prompt.trim().is_empty() {
        return Err(invalid("Describe the image to make.".into()));
    }
    if let Some(aspect) = &request.aspect
        && !ASPECTS.contains(&aspect.as_str())
    {
        return Err(invalid(format!(
            "Images can be {}, not {aspect}.",
            ASPECTS.join(", ")
        )));
    }
    if request.images.len() > MAX_IMAGES {
        return Err(invalid(format!(
            "An image can follow at most {MAX_IMAGES} images."
        )));
    }
    let images = references::prepare(&request.images)?;
    match &request.model {
        Some(Model::Chatgpt) => chatgpt::generate(env, request, &images, cancel),
        Some(Model::Aero(model)) => aero::generate(env, request, model, &images, cancel),
        None => aero::generate(env, request, DEFAULT_MODEL, &images, cancel),
    }
}

/// The aspect of [`ASPECTS`] nearest `width` by `height` (a frame's size).
pub fn nearest_aspect(width: f64, height: f64) -> &'static str {
    if !(width > 0. && height > 0. && width.is_finite() && height.is_finite()) {
        return ASPECTS[0];
    }
    let ratio = (width / height).ln();
    let distance = |aspect: &str| {
        let (w, h) = aspect.split_once(':').unwrap_or(("1", "1"));
        let (w, h): (f64, f64) = (w.parse().unwrap_or(1.), h.parse().unwrap_or(1.));
        ((w / h).ln() - ratio).abs()
    };
    ASPECTS
        .into_iter()
        .min_by(|a, b| distance(a).total_cmp(&distance(b)))
        .unwrap_or(ASPECTS[0])
}

/// An image the model sent, as its bytes say: its type and size.
fn image(bytes: Vec<u8>) -> Result<Image, String> {
    use image::ImageFormat;
    let mime = match image::guess_format(&bytes) {
        Ok(ImageFormat::Png) => "image/png",
        Ok(ImageFormat::Jpeg) => "image/jpeg",
        Ok(ImageFormat::WebP) => "image/webp",
        Ok(ImageFormat::Gif) => "image/gif",
        _ => return Err("an image of an unknown type".into()),
    };
    let size = if mime == "image/gif" {
        bytes.get(6..10).map(|b| {
            (
                u32::from(u16::from_le_bytes([b[0], b[1]])),
                u32::from(u16::from_le_bytes([b[2], b[3]])),
            )
        })
    } else {
        image::ImageReader::new(std::io::Cursor::new(&bytes))
            .with_guessed_format()
            .ok()
            .and_then(|reader| reader.into_dimensions().ok())
    };
    match size {
        Some((width, height)) if width > 0 && height > 0 => Ok(Image {
            bytes,
            mime,
            width,
            height,
        }),
        _ => Err("an image without a readable size".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_frame_takes_the_nearest_aspect_the_models_make() {
        assert_eq!(nearest_aspect(1920., 1080.), "16:9");
        assert_eq!(nearest_aspect(480., 270.), "16:9");
        assert_eq!(nearest_aspect(1080., 1920.), "9:16");
        assert_eq!(nearest_aspect(1000., 1000.), "1:1");
        assert_eq!(nearest_aspect(2560., 1080.), "21:9");
        assert_eq!(nearest_aspect(1200., 1000.), "5:4");
        assert_eq!(nearest_aspect(0., 100.), "1:1");
        assert_eq!(nearest_aspect(f64::NAN, 1.), "1:1");
    }

    #[test]
    fn a_request_names_something_to_draw_in_a_shape_the_models_make() {
        let cancel = AtomicBool::new(false);
        let env = Environment::default();
        let refused = |request: Request| generate(&env, &request, &cancel).unwrap_err();
        let blank = refused(Request {
            prompt: "  ".into(),
            ..Request::default()
        });
        assert_eq!(blank.code, Code::InvalidRequest);
        let square = refused(Request {
            prompt: "A kite".into(),
            aspect: Some("7:5".into()),
            ..Request::default()
        });
        assert_eq!(square.code, Code::InvalidRequest);
        assert!(square.reason.contains("16:9"), "{}", square.reason);
        let crowded = refused(Request {
            prompt: "A kite".into(),
            images: vec![vec![]; MAX_IMAGES + 1],
            ..Request::default()
        });
        assert_eq!(crowded.code, Code::InvalidRequest);
        // Nothing was sent, so there is no id to keep.
        assert_eq!(crowded.id, None);
    }

    #[test]
    fn an_image_is_what_its_bytes_say() {
        let png = references::tests::png(40, 30);
        let read = image(png.clone()).unwrap();
        assert_eq!((read.mime, read.width, read.height), ("image/png", 40, 30));
        let gif = b"GIF89a\x20\x00\x10\x00\x00\x00\x00".to_vec();
        let read = image(gif).unwrap();
        assert_eq!((read.mime, read.width, read.height), ("image/gif", 32, 16));
        assert!(image(b"not an image".to_vec()).is_err());
        assert!(image(png[..20].to_vec()).is_err(), "cut short");
    }
}
