//! Non-visual secondary-surface backing. No IO is performed by reducers.
//! Worker adapters use `ServiceWorker::submit`/`Pending::try_take`; the kernel
//! remains the sole document/settings writer. No v1–3 consumer is replaced.
//! Presentation follows Opus's design/surfaces specs through 78294c4c9; `copy` projects
//! their supplied strings. No geometry, material, colour or new UX is defined.
//! S066 is deliberately not built. Existing agent panels retain their consumers.
pub const LEGACY_REFERENCE: &str = "07ed5fa17ee640659cb075f9cad1af2095011d60";
pub mod agent_auth;
pub mod agent_clients;
pub mod agent_reply;
pub mod captions;
pub mod client_consent;
pub mod copy;
pub mod easing;
pub mod publish_tree;
pub mod publishing;
pub mod shader;
pub mod store;
pub mod transcription;

pub use crate::ticket::{Flight, Ticket};
use serde::{Deserialize, Serialize};

/// Exact document lifetime, supplied by the application publication adapter.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DocumentStamp {
    pub project: String,
    pub session: u64,
    pub revision: u64,
}
