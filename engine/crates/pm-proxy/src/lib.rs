//! Whole-clip generated media and representation selection (plan section 14).
//!
//! The project records proxy *intent*. This crate stores derived bytes by the
//! source's full content hash and a versioned recipe; paths to source files
//! never enter the store. Analysis and normal exports resolve the original.

#[cfg(feature = "generation")]
mod generate;
#[cfg(all(feature = "generation", target_os = "linux"))]
mod linux;
#[cfg(all(feature = "generation", target_os = "linux"))]
pub use generate::generate_with_encoders;
mod manifest;
#[cfg(feature = "generation")]
mod scale;
mod sequence;
#[cfg(feature = "generation")]
mod sound;
mod store;

#[cfg(feature = "generation")]
pub use sequence::sequence_identity;
#[cfg(feature = "generation")]
pub use sound::generate_sound;

#[cfg(feature = "generation")]
pub use generate::{
    GeneratedProxy, GenerationControl, GenerationRequest, PauseReason, generate,
    generate_with_disk_probe,
};
pub use manifest::{SequenceFrame, SequenceManifest, SequenceRate};
#[cfg(feature = "test-hooks")]
pub use store::set_test_disk_reserve;
pub use store::{
    Intra, ProxyKey, ProxyRecipe, ProxyStore, SEQUENCE_PIPELINE, StoredProxy, TEST_DISK_RESERVE_ENV,
    disk_guard_for_job, estimated_output_bytes, free_bytes, required_free_bytes,
};

#[derive(Debug, thiserror::Error)]
pub enum ProxyError {
    #[error("I/O: {0}")]
    Io(#[from] std::io::Error),
    #[error("invalid media: {0}")]
    InvalidMedia(String),
    #[error("proxy validation failed: {0}")]
    Validation(String),
    #[error("codec process failed: {0}")]
    Codec(String),
    #[error("proxy generation cancelled")]
    Cancelled,
    #[error("store data is corrupt: {0}")]
    CorruptStore(String),
}

pub type Result<T> = std::result::Result<T, ProxyError>;
