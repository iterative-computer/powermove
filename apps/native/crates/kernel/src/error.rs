//! Error types of the core. `Display` is a sentence for the person who
//! clicked; where the old app threw a message, it is the same sentence.

use std::fmt;

use pm_model::container::ContainerError;
use pm_model::patch::PatchError;

/// Why a command was refused. Commands are validated against the scratch
/// document of their transaction, before anything is published.
#[derive(Clone, Debug, PartialEq)]
pub enum CommandError {
    /// No layer has this id (in the open composition or any other).
    LayerNotFound(String),
    /// The layer has no such property (`Property “x” was not found on “name”`).
    PropertyNotFound {
        layer_id: String,
        name: String,
        channel: String,
    },
    /// The layer, or a group above it, is locked. The text is the old app's.
    Locked { layer_id: String, name: String },
    /// A value that must be finite (and within a range) was not.
    InvalidValue { what: &'static str, reason: String },
    /// The property is animated or driven by an expression; a static-value
    /// command refuses instead of guessing a keyframe.
    Animated { layer_id: String, channel: String },
    /// The property carries a hand-edit marker and the origin may not
    /// overwrite it (`preserveHandEdits` in the old app).
    PreservedHandEdit { layer_id: String, channel: String },
    /// The stored document does not have the expected shape.
    Malformed(String),
    /// The request is invalid; the text is the old app's message where it had
    /// one (`Unknown blend mode: x`, `Parenting would create a cycle`, ...).
    Invalid(String),
    /// A keyframe id that no channel holds any more.
    KeyframeNotFound(String),
    /// No effect on the layer has this id (or type).
    EffectNotFound(String),
    /// No composition has this id.
    CompNotFound(String),
}

impl fmt::Display for CommandError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CommandError::LayerNotFound(_) => f.write_str("Layer not found"),
            CommandError::PropertyNotFound { name, channel, .. } => {
                write!(f, "Property “{channel}” was not found on “{name}”")
            }
            CommandError::Locked { name, .. } => write!(f, "Layer “{name}” is locked"),
            CommandError::InvalidValue { what, reason } => write!(f, "Invalid {what}: {reason}"),
            CommandError::Animated { channel, .. } => write!(
                f,
                "“{channel}” is animated; edit its keyframes instead of its static value"
            ),
            CommandError::PreservedHandEdit { channel, .. } => write!(
                f,
                "Preserved hand-edited {channel}; explicitly allow overwrite to change it"
            ),
            CommandError::Malformed(m) => write!(f, "The project is malformed: {m}"),
            CommandError::Invalid(m) => f.write_str(m),
            CommandError::KeyframeNotFound(_) => {
                f.write_str("The selected keyframes are no longer available")
            }
            CommandError::EffectNotFound(e) => write!(f, "Effect not found: {e}"),
            CommandError::CompNotFound(_) => f.write_str("Composition not found"),
        }
    }
}

impl std::error::Error for CommandError {}

/// Why a transaction, undo, redo, or gesture step did not publish. In every
/// case the published document is exactly what it was before the call.
#[derive(Clone, Debug, PartialEq)]
pub enum TransactionError {
    /// A command was refused (see [`CommandError`]).
    Command(CommandError),
    /// An operation did not apply to the scratch clone.
    Patch(String),
    /// Whole-transaction validation failed after the operations applied.
    Invalid(String),
    /// A gesture is open; only gesture steps may write until it ends.
    GestureInProgress,
    /// The gesture id is unknown, already ended, or not the open gesture.
    NoSuchGesture,
    /// `expected_revision` did not match the current revision.
    Stale {
        expected: u64,
        current: u64,
    },
    /// The store holds no project tree.
    NoDocument,
    /// A shared project that isn't on this Mac yet
    /// ([`crate::project_files::ProjectFiles::arriving`]).
    Arriving,
    /// Nothing to undo / redo.
    NothingToUndo,
    NothingToRedo,
    /// The entry is an extension's closure entry (`history.external`): only
    /// the kernel can undo it, through a continuation to its realm.
    ExternalEntry,
}

impl fmt::Display for TransactionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            TransactionError::Command(e) => e.fmt(f),
            TransactionError::Patch(m) => write!(f, "The edit could not be applied: {m}"),
            TransactionError::Invalid(m) => write!(f, "The edit was rejected: {m}"),
            TransactionError::GestureInProgress => {
                f.write_str("A drag is in progress; finish it before making another edit")
            }
            TransactionError::NoSuchGesture => f.write_str("That drag is not in progress"),
            TransactionError::Stale { expected, current } => write!(
                f,
                "The project changed (expected revision {expected}, now {current})"
            ),
            TransactionError::NoDocument => f.write_str("No project is open"),
            TransactionError::Arriving => {
                f.write_str("This project is still arriving. It can be edited once it’s here")
            }
            TransactionError::NothingToUndo => f.write_str("Nothing to undo"),
            TransactionError::NothingToRedo => f.write_str("Nothing to redo"),
            TransactionError::ExternalEntry => {
                f.write_str("This step belongs to an extension; undo it through the kernel")
            }
        }
    }
}

impl std::error::Error for TransactionError {}

impl From<CommandError> for TransactionError {
    fn from(e: CommandError) -> Self {
        TransactionError::Command(e)
    }
}

impl From<PatchError> for TransactionError {
    fn from(e: PatchError) -> Self {
        TransactionError::Patch(e.to_string())
    }
}

/// Why a project could not be opened or saved.
#[derive(Debug)]
pub enum ProjectIoError {
    /// The container reader rejected the file (message of
    /// `decodeProjectContainer`).
    Container(ContainerError),
    /// The operating system refused (path, then the OS message).
    Io {
        path: String,
        source: std::io::Error,
    },
    /// The file parsed but is not a Powermove project.
    NotAProject,
    /// The file changed on disk since it was opened or last saved by us. The
    /// open document is untouched; use Save As to keep both versions.
    ChangedOnDisk,
    /// The destination exists and this was a first save (no overwrite).
    DestinationExists(String),
    /// A media entry could not be read or failed its checksum.
    Media { id: String, reason: String },
    /// Bad arguments (duplicate media ids, oversized fields, ...).
    Invalid(String),
    /// Another writer changed the file while we published. Neither version
    /// was lost: ours is kept at `recovery_path`.
    Conflict {
        message: String,
        recovery_path: std::path::PathBuf,
    },
    /// Another version took the destination while the save was replacing
    /// the file there (between moving the old file aside and installing the
    /// new one). It was left in place; this save's file is kept beside it.
    KeptBeside { kept: std::path::PathBuf },
    /// The save failed (the error inside) after the file at the path had
    /// been moved aside, and the volume has no way to give a file a name
    /// other than creating it: the path holds a verified copy of what it
    /// held, the same bytes in another file.
    PutBack(Box<ProjectIoError>),
    /// Our file was published but the final directory sync failed. Your
    /// edits stay open (and dirty); save again to confirm. `receipt` is that
    /// save, for the session to adopt once the folder syncs (the next save
    /// in place does that first).
    Finalize {
        message: String,
        receipt: Option<Box<crate::SaveReceipt>>,
    },
    /// The file under the project's name is still being copied there (its
    /// first bytes, which a copy writes last, are not there yet): a sync
    /// client or another computer's save is not done with it.
    StillCopying,
    /// A save of this document is already running.
    SaveInProgress,
    /// No destination: use Save As.
    NoDestination,
    /// The receipt belongs to another document session.
    WrongDocument,
}

/// [`ProjectIoError::StillCopying`]'s text, which the app finds in a
/// failure's message.
pub const STILL_COPYING: &str = if cfg!(target_os = "macos") {
    "This project file is still being copied to this Mac. Wait until the copy or sync is done, \
     then open it again."
} else {
    "This project file is still being copied to this computer. Wait until the copy or sync is \
     done, then open it again."
};

/// The computer the app runs on, within a sentence.
pub const HERE: &str = if cfg!(target_os = "macos") {
    "this Mac"
} else {
    "this computer"
};

/// A sentence or a title written for the Mac, as another system has it.
pub fn local(words: &str) -> std::borrow::Cow<'_, str> {
    const WORDS: [(&str, &str); 18] = [
        ("Touch ID or this Mac’s password", "your password"),
        ("this Mac", "this computer"),
        ("This Mac", "This Computer"),
        ("Your Other Mac", "Your Other Computer"),
        ("No Other Mac", "No Other Computer"),
        ("Approved Macs", "Approved Computers"),
        ("all your Macs", "all your computers"),
        ("all the Macs", "all the computers"),
        // Never "a Mac" alone: that may be what another computer is.
        ("a Mac you already use", "a computer you already use"),
        ("Another Mac", "Another Computer"),
        ("Your Mac", "Your Computer"),
        ("your Mac", "your computer"),
        // What somebody else has may be either.
        ("their Mac", "their computer"),
        ("Their Mac", "Their computer"),
        ("people’s Macs", "people’s computers"),
        ("Every Mac", "Every computer"),
        ("whose Mac", "whose computer"),
        ("Keychain", "keyring"),
    ];
    if cfg!(target_os = "macos") || !(words.contains("Mac") || words.contains("Keychain")) {
        return words.into();
    }
    let here = WORDS.iter().fold(words.to_owned(), |text, (mac, here)| text.replace(mac, here));
    // A title has every word large; a sentence begins with it.
    const THIS: &str = "This Computer";
    let mut out = String::with_capacity(here.len());
    for (index, part) in here.split(THIS).enumerate() {
        if index > 0 {
            let starts = out.is_empty() || out.ends_with('\n') || out.ends_with(". ") || out.ends_with(": ");
            let goes_on = part.trim_start_matches("’s").trim_start().starts_with(char::is_lowercase);
            out.push_str(if starts && goes_on { "This computer" } else { THIS });
        }
        out.push_str(part);
    }
    out.into()
}

/// How a recovery choice refused because the chosen version was replaced
/// as it was placed begins, which the app finds in a failure's message.
pub const CHOICE_REPLACED: &str =
    "The version you chose was replaced by another file while it was being opened";

/// Introduces the path in [`ProjectIoError::KeptBeside`]'s text.
const KEPT_BESIDE: &str = "Your save is kept beside it at ";

/// Where a failed save kept its file, read from the failure's text
/// ([`ProjectIoError::KeptBeside`]) once it has become a message.
pub fn kept_beside(message: &str) -> Option<std::path::PathBuf> {
    let (_, path) = message.split_once(KEPT_BESIDE)?;
    Some(std::path::PathBuf::from(path))
}

impl fmt::Display for ProjectIoError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ProjectIoError::Container(e) => e.fmt(f),
            ProjectIoError::Io { path, source } => write!(f, "{path}: {source}"),
            ProjectIoError::NotAProject => f.write_str("This is not a Powermove project."),
            ProjectIoError::ChangedOnDisk => f.write_str(
                "The project file was moved, deleted, or changed outside Powermove. Your edits \
                 are still open. Use Save As with a different name to keep both versions.",
            ),
            ProjectIoError::DestinationExists(p) => {
                write!(f, "{p} already exists. Choose another name.")
            }
            ProjectIoError::Media { id, reason } => {
                write!(f, "Could not save media “{id}”: {reason}")
            }
            ProjectIoError::Invalid(m) => f.write_str(m),
            ProjectIoError::Conflict {
                message,
                recovery_path,
            } => write!(
                f,
                "{message} The other version was preserved at {}",
                recovery_path.display()
            ),
            ProjectIoError::KeptBeside { kept } => write!(
                f,
                "Another version of the project file arrived while it was being saved and \
                 was left in place. {KEPT_BESIDE}{}",
                kept.display()
            ),
            ProjectIoError::PutBack(e) => e.fmt(f),
            ProjectIoError::Finalize { message: m, .. } => write!(
                f,
                "The project file was written, but save finalization failed. Your edits are \
                 still open. Try Save again to confirm, or Save As to keep a separate copy. {m}"
            ),
            ProjectIoError::StillCopying => f.write_str(STILL_COPYING),
            ProjectIoError::SaveInProgress => {
                f.write_str("A save to this project file is already in progress.")
            }
            ProjectIoError::NoDestination => f.write_str("Choose a destination with Save As."),
            ProjectIoError::WrongDocument => {
                f.write_str("That save belongs to a project that is no longer open.")
            }
        }
    }
}

impl std::error::Error for ProjectIoError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            ProjectIoError::Io { source, .. } => Some(source),
            ProjectIoError::Container(e) => Some(e),
            _ => None,
        }
    }
}

impl From<ContainerError> for ProjectIoError {
    fn from(e: ContainerError) -> Self {
        ProjectIoError::Container(e)
    }
}

impl ProjectIoError {
    pub(crate) fn is_disk_full(&self) -> bool {
        matches!(self, ProjectIoError::Io { source, .. }
            if source.kind() == std::io::ErrorKind::StorageFull)
    }
}

pub(crate) fn io_err(path: &std::path::Path, source: std::io::Error) -> ProjectIoError {
    ProjectIoError::Io {
        path: path.display().to_string(),
        source,
    }
}

#[cfg(all(test, not(target_os = "macos")))]
mod local_tests {
    use super::local;
    #[test]
    fn the_macs_words_are_this_computers() {
        for (mac, here) in [
            ("Approve This Mac", "Approve This Computer"),
            ("This Mac was refused.", "This computer was refused."),
            ("Studio isn’t here. This Mac’s is used.", "Studio isn’t here. This computer’s is used."),
            ("Undo on This Mac", "Undo on This Computer"),
            ("Kept on this Mac", "Kept on this computer"),
            ("Saved in your Keychain.", "Saved in your keyring."),
            ("Share Files from Your Mac?", "Share Files from Your Computer?"),
            ("Another of your Macs", "Another of your computers"),
            ("Sync Extensions on Your Macs", "Sync Extensions on Your Computers"),
            ("Changes from Another Mac", "Changes from Another Computer"),
            ("Copies on people’s Macs stay.", "Copies on people’s computers stay."),
            ("Safari on a Mac", "Safari on a Mac"),
            ("Ana’s MacBook", "Ana’s MacBook"),
        ] {
            assert_eq!(local(mac), here);
        }
    }
}
