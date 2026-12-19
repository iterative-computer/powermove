//! Worker surface identity.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Surface {
    Codex,
    Claude,
    CodexExec,
    /// A run on an API or local model (`compatible`), with no runtime process.
    Compatible,
    Aero,
}
