use std::fmt;
use std::path::{Path, PathBuf};

pub type Result<T, E = Error> = std::result::Result<T, E>;

/// Why media could not be shown or fetched, worded for the person looking
/// at the canvas: `Display` is a sentence that names the file and says what
/// to do where there is something to do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    /// Nothing is at the path any more.
    Missing(PathBuf),
    /// The file is there but this process may not read it.
    Denied(PathBuf),
    /// The file is not media macOS can read (or it is damaged).
    Unreadable { path: PathBuf, detail: String },
    /// The file is media, in a format this Mac cannot decode.
    Unsupported { path: PathBuf, format: String },
    /// A video file with no picture in it.
    NoVideo(PathBuf),
    /// The request was cancelled before it finished.
    Cancelled,
    /// A network request failed.
    Network(String),
    /// A YouTube video that cannot be fetched, and why.
    Video(String),
    /// Anything else, already a sentence.
    Other(String),
}

pub(crate) fn name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string())
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Missing(path) => write!(
                f,
                "“{}” isn’t at {} any more. It may have been moved, renamed or deleted.",
                name(path),
                path.parent()
                    .map(|p| p.display().to_string())
                    .unwrap_or_default()
            ),
            Error::Denied(path) => write!(
                f,
                "Powermove doesn’t have permission to read “{}”.",
                name(path)
            ),
            Error::Unreadable { path, detail } if detail.is_empty() => write!(
                f,
                "“{}” can’t be opened. It isn’t a file macOS can read, or it is damaged.",
                name(path)
            ),
            Error::Unreadable { path, detail } => {
                write!(f, "“{}” can’t be opened: {detail}", name(path))
            }
            Error::Unsupported { path, format } => write!(
                f,
                "“{}” uses {format}, which this Mac can’t play.",
                name(path)
            ),
            Error::NoVideo(path) => write!(f, "“{}” has no video in it.", name(path)),
            Error::Cancelled => f.write_str("The request was cancelled."),
            Error::Network(detail) => write!(f, "The download failed: {detail}"),
            Error::Video(sentence) | Error::Other(sentence) => f.write_str(sentence),
        }
    }
}

impl std::error::Error for Error {}

impl Error {
    /// The error for a path that could not be opened, from the file system's
    /// own answer.
    pub(crate) fn from_io(path: &Path, error: &std::io::Error) -> Self {
        match error.kind() {
            std::io::ErrorKind::NotFound => Error::Missing(path.to_path_buf()),
            std::io::ErrorKind::PermissionDenied => Error::Denied(path.to_path_buf()),
            _ => Error::Unreadable {
                path: path.to_path_buf(),
                detail: format!("{error}."),
            },
        }
    }

    /// Checks that `path` is a readable file before a framework tries it, so
    /// a missing or unreadable file gets its own sentence.
    pub(crate) fn check_file(path: &Path) -> Result<std::fs::Metadata> {
        let metadata = std::fs::metadata(path).map_err(|e| Error::from_io(path, &e))?;
        if metadata.is_dir() {
            return Err(Error::Unreadable {
                path: path.to_path_buf(),
                detail: "it is a folder.".into(),
            });
        }
        std::fs::File::open(path).map_err(|e| Error::from_io(path, &e))?;
        Ok(metadata)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sentences_name_the_file() {
        let path = Path::new("/Volumes/Shoot/IMG_6466.MOV");
        assert_eq!(
            Error::Missing(path.into()).to_string(),
            "“IMG_6466.MOV” isn’t at /Volumes/Shoot any more. It may have been moved, renamed or deleted."
        );
        assert_eq!(
            Error::Unsupported {
                path: path.into(),
                format: "ProRes RAW".into()
            }
            .to_string(),
            "“IMG_6466.MOV” uses ProRes RAW, which this Mac can’t play."
        );
        assert_eq!(
            Error::Denied(path.into()).to_string(),
            "Powermove doesn’t have permission to read “IMG_6466.MOV”."
        );
    }

    #[test]
    fn a_missing_file_is_missing() {
        let dir = std::env::temp_dir().join("pm-storyboard-media-missing");
        let path = dir.join("nothing.mov");
        assert_eq!(Error::check_file(&path).err(), Some(Error::Missing(path)));
    }
}
