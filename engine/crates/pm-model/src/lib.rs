//! The canonical document model (docs/rust-engine.md, section 6; contract 5).
//!
//! * [`json`](mod@json): JSON with JavaScript semantics (f64 numbers, UTF-16 strings),
//!   `JSON.parse`-compatible parsing, and the canonical serialization.
//! * [`hash`]: the canonical document hash.
//! * [`patch`]: leaf patches with the exact semantics of `src/shared/patch.ts`.
//! * [`ops`]: id-keyed structural operations (order, insert, delete) and
//!   their generator, alongside leaf patches.
//! * [`binary`]: the canonical binary patch format (contract 5, `canonicalV1`).
//! * [`doc`]: the revisioned document tree with id-keyed reconciliation.
//! * [`container`]: read-only JSON, PMV3, and PMV4 project file readers.
//! * [`ingest`]: `v1_ingest`, float seconds to ticks at the document boundary.
//! * [`schema`]: typed, lossless views of the stored document.
//! * [`canonical`]: the canonical project form (every composition stored
//!   uniformly) and the legacy composition helpers.
//! * [`merge`]: the three-way merge of a shared project's files.
//! * [`shared_tree`]: the shared form of a project, one small file per object.
#![forbid(unsafe_code)]

pub mod asset_order;
pub mod binary;
pub mod canonical;
pub mod consistency;
pub mod container;
pub mod doc;
pub mod hash;
pub mod ingest;
pub mod json;
pub mod memory;
pub mod merge;
pub mod ops;
pub mod parallel;
pub mod patch;
pub mod schema;
pub mod shared_tree;

pub use doc::{ApplyOutcome, Document, Node, NodeKind};
pub use ingest::{IngestRate, IngestedTime};
pub use json::{JsString, Map, Value};
pub use ops::Op;
pub use patch::{Patch, PatchError, PatchErrorKind, PathPart};
