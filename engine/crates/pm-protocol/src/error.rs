//! Errors and isolation (contract 7; owner: Engine and platform).
//!
//! An error names what failed (`scope`), why (`code`), and whether trying
//! again can help (`retry`). Scopes map to isolation rules: a failing layer
//! renders transparent, a failing effect is skipped with its data kept, a
//! failing request fails alone, and only device loss or a crash touches a
//! whole session.

use crate::common::{
    AssetId, DefinitionId, EffectInstanceId, JobId, LayerId, RequestId, Revision, Seq, SessionId,
};
use crate::validate::ContractId;
use serde::{Deserialize, Serialize};

/// What failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ErrorCode {
    /// The bytes did not decode, or a value broke a contract invariant.
    InvalidMessage,
    /// Version negotiation failed or a message used an unnegotiated contract.
    UnsupportedVersion,
    /// The session does not exist (closed, or the engine restarted).
    UnknownSession,
    /// The request needs a revision the engine has not applied and the wait
    /// bound passed, or a patch batch did not follow the applied revision.
    StaleRevision,
    /// A capability handle was unknown, expired, or bound to another session or port.
    CapabilityRejected,
    /// A definition has no snapshot and is not already marked missing.
    DefinitionMissing,
    /// GLSL failed to compile or translate; diagnostics carry user line numbers.
    ShaderCompile,
    /// An effect or shader exceeded its GPU time budget and was disabled.
    WatchdogTimeout,
    /// A source could not be probed or decoded.
    DecodeFailed,
    /// A source's file is missing.
    MediaOffline,
    /// A lease could not cover the work.
    BudgetExceeded,
    /// The GPU device was lost; it is being rebuilt.
    DeviceLost,
    /// Blender is not installed or is older than 4.5.
    BlenderMissing,
    /// A Blender job failed, timed out, or a required surface is missing.
    BlenderFailed,
    /// The project needs the renderer (a `raster` override or a shader that
    /// fell back to the GLSL runner) and the host has none.
    NotHeadlessRenderable,
    /// Encoding, muxing, or verification of an output failed.
    ExportFailed,
    /// The request was cancelled.
    Cancelled,
    /// The request's deadline passed.
    Timeout,
    /// A feature the engine does not support yet (capability routing sends the
    /// work to the legacy engine while it exists).
    Unsupported,
    /// Repeated crashes were attributed to this item; it stays failed for the session.
    CrashAttributed,
    /// A bug. Always reported.
    Internal,
}

/// The thing an error is about; decides the isolation rule.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    tag = "kind"
)]
pub enum ErrorScope {
    /// One request failed; nothing else is affected.
    Request { id: RequestId },
    /// A layer failed: it outputs transparency (section 8, isolation).
    Layer { layer: LayerId },
    /// An effect instance failed: it is skipped with its data kept.
    Effect {
        layer: LayerId,
        effect: EffectInstanceId,
        definition: DefinitionId,
    },
    /// A definition failed everywhere it is used (compile failures stay per definition).
    Definition { definition: DefinitionId },
    /// An asset failed to decode or is offline.
    Asset { asset: AssetId },
    /// A job failed; other jobs continue.
    Job { job: JobId },
    /// The whole session (device loss, crash). Renderers re-send snapshots.
    Session { session: SessionId },
    /// The connection itself (bad bytes, version mismatch).
    Connection,
}

/// What the engine does about an error in this scope.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Isolation {
    FailRequest,
    TransparentLayer,
    SkipEffect,
    MarkDefinitionFailed,
    MarkAssetFailed,
    FailJob,
    RestartSession,
    CloseConnection,
}

impl ErrorScope {
    pub const fn isolation(&self) -> Isolation {
        match self {
            ErrorScope::Request { .. } => Isolation::FailRequest,
            ErrorScope::Layer { .. } => Isolation::TransparentLayer,
            ErrorScope::Effect { .. } => Isolation::SkipEffect,
            ErrorScope::Definition { .. } => Isolation::MarkDefinitionFailed,
            ErrorScope::Asset { .. } => Isolation::MarkAssetFailed,
            ErrorScope::Job { .. } => Isolation::FailJob,
            ErrorScope::Session { .. } => Isolation::RestartSession,
            ErrorScope::Connection => Isolation::CloseConnection,
        }
    }
}

/// Whether the same request can succeed later.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    tag = "kind"
)]
pub enum Retry {
    Never,
    /// Retry after this many milliseconds.
    After {
        ms: u32,
    },
    /// Retry after a canonical resync of the document.
    AfterResync,
    /// Retry after the user acts (install Blender, locate media).
    AfterUserAction,
}

/// A user-facing line number in a shader diagnostic.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShaderDiagnostic {
    /// 1-based line in the user's source (wrapping offsets removed).
    pub line: u32,
    pub column: Option<u32>,
    pub message: String,
}

/// Structured details for codes that need them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    tag = "kind"
)]
pub enum ErrorDetail {
    ShaderCompile {
        diagnostics: Vec<ShaderDiagnostic>,
    },
    StaleRevision {
        applied: Revision,
        wanted: Revision,
    },
    UnsupportedVersion {
        contract: Option<ContractId>,
        local: Vec<u16>,
        remote: Vec<u16>,
    },
    MissingSurfaces {
        count: u32,
    },
    Offline {
        assets: Vec<AssetId>,
    },
    /// A session `unsupported` report (the engine cannot draw the view's
    /// composition): the newest frame `seq` the engine had given the
    /// session's view when it decided (0: none yet). The engine sends every
    /// frame up to it before the report, so a frame with a seq at or below
    /// it is an older decision, and one above it a later one.
    Unsupported {
        last_frame: Seq,
    },
}

/// An error as it crosses the protocol.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EngineError {
    pub code: ErrorCode,
    pub scope: ErrorScope,
    /// One sentence saying what failed and what to do. No paths the engine
    /// was not given, no secrets.
    pub message: String,
    pub retry: Retry,
    pub detail: Option<ErrorDetail>,
}

impl EngineError {
    pub fn new(code: ErrorCode, scope: ErrorScope, message: impl Into<String>) -> Self {
        Self {
            code,
            scope,
            message: message.into(),
            retry: Retry::Never,
            detail: None,
        }
    }

    pub fn with_retry(mut self, retry: Retry) -> Self {
        self.retry = retry;
        self
    }

    pub fn with_detail(mut self, detail: ErrorDetail) -> Self {
        self.detail = Some(detail);
        self
    }
}

/// Longest error message, in UTF-8 bytes.
pub const MAX_ERROR_MESSAGE_BYTES: usize = 4096;

impl crate::validate::Validate for EngineError {
    fn validate(&self) -> Result<(), crate::validate::Violation> {
        crate::validate::ensure(
            !self.message.is_empty() && self.message.len() <= MAX_ERROR_MESSAGE_BYTES,
            ContractId::Errors,
            || format!("error messages are 1 to {MAX_ERROR_MESSAGE_BYTES} bytes"),
        )
    }
}

impl core::fmt::Display for EngineError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "{:?}: {}", self.code, self.message)
    }
}

impl std::error::Error for EngineError {}

/// Which engine process.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum EngineProcess {
    Interactive,
    Job,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scopes_map_to_isolation_rules() {
        assert_eq!(
            ErrorScope::Layer { layer: "l".into() }.isolation(),
            Isolation::TransparentLayer
        );
        let effect = ErrorScope::Effect {
            layer: "l".into(),
            effect: "e".into(),
            definition: "d".into(),
        };
        assert_eq!(effect.isolation(), Isolation::SkipEffect);
        assert_eq!(
            ErrorScope::Connection.isolation(),
            Isolation::CloseConnection
        );
    }
}
