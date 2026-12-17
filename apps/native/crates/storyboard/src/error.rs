//! Why a storyboard could not be read, written or changed. `Display` is a
//! sentence a person or an agent can act on.
use std::fmt;

#[derive(Debug)]
pub enum Error {
    /// The text is not JSON (the parser's words, with line and column).
    Syntax(String),
    /// The JSON is not a Powermove Storyboard.
    NotStoryboard,
    /// A newer Powermove wrote the storyboard; this version will not read or
    /// overwrite it.
    Newer(u64),
    /// The document, or an edit, breaks the format's rules: one sentence each,
    /// naming the element, comment or op.
    Invalid(Vec<String>),
    /// Reading or writing the file failed.
    Io(std::io::Error),
}

impl Error {
    pub(crate) fn invalid(problem: impl Into<String>) -> Error {
        Error::Invalid(vec![problem.into()])
    }

    /// The problems an `Invalid` error lists (empty for the others).
    pub fn problems(&self) -> &[String] {
        match self {
            Error::Invalid(problems) => problems,
            _ => &[],
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Syntax(m) => write!(f, "The storyboard is not valid JSON: {m}."),
            Error::NotStoryboard => f.write_str("The file is not a Powermove Storyboard."),
            Error::Newer(version) => write!(
                f,
                "A newer version of Powermove saved this storyboard (format version {version}). Update Powermove to open it."
            ),
            Error::Invalid(problems) => f.write_str(&problems.join(" ")),
            Error::Io(e) => write!(f, "The storyboard could not be read or written: {e}."),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::Io(e) => Some(e),
            _ => None,
        }
    }
}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Error {
        Error::Io(e)
    }
}
