//! Speech to text on this Mac, as main's transcription (`main/transcription`):
//! the transcribe.cpp runtime (ggml, Metal on Apple Silicon) loaded natively,
//! the pinned Hugging Face GGUF models and main's transcript shape.
//! Everything here blocks: call it on a worker, never the main thread.
pub mod align;
pub mod cloud;
pub mod found;
pub mod ear;
pub mod flac;
mod ggml;
pub mod listen;
pub mod locate;
pub mod music;
pub mod perception;
pub mod pipeline;
pub mod priority;
pub mod runtime;
pub mod lifetime;
pub mod store;
pub mod speakers;
pub mod spoken;
#[cfg(not(target_os = "macos"))]
pub mod subject;
mod tensors;
pub mod vad;
pub mod verify;
pub mod voice;
