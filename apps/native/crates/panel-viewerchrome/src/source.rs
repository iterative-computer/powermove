//! Source-preview command model for HostAction::Source.

#[derive(Clone, Debug, PartialEq)]
pub enum SourceCommand {
    Show(String),
    Toggle(String),
    Close,
    PlayPause,
    SeekRatio(f64),
}
