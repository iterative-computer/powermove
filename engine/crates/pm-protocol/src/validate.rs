//! Contract invariants that types alone cannot express.
//!
use serde::{Deserialize, Serialize};

/// Contract numbers in validation errors match the original RFCs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ContractId {
    /// 1. `EvaluatedScene`.
    EvaluatedScene,
    /// 2. `FrameRequest` and `FrameDescriptor`.
    Frame,
    /// 3. The `pm-gpu` interop trait.
    GpuInterop,
    /// 4. The color contract.
    Color,
    /// 5. Patches (message envelope; semantics in pm-model).
    Patch,
    /// 6. The playback clock.
    Clock,
    /// 7. Errors and isolation.
    Errors,
    /// 8. Budget leases.
    Lease,
    /// 9. Protocol codec and code generation.
    Protocol,
    /// 10. Definition snapshots and lifecycle.
    Definitions,
    /// 11. The Blender job protocol, snapshot, and surface format.
    Blender,
    /// 12. Priority classes and agent frame requests.
    Priority,
    /// 13. GPU time slicing and deadline signals.
    Slicing,
    /// 14. Host services.
    HostServices,
    /// 15. The headless document host interface.
    DocumentHost,
}

impl ContractId {
    /// The contract's number in section 27.
    pub const fn number(self) -> u8 {
        match self {
            ContractId::EvaluatedScene => 1,
            ContractId::Frame => 2,
            ContractId::GpuInterop => 3,
            ContractId::Color => 4,
            ContractId::Patch => 5,
            ContractId::Clock => 6,
            ContractId::Errors => 7,
            ContractId::Lease => 8,
            ContractId::Protocol => 9,
            ContractId::Definitions => 10,
            ContractId::Blender => 11,
            ContractId::Priority => 12,
            ContractId::Slicing => 13,
            ContractId::HostServices => 14,
            ContractId::DocumentHost => 15,
        }
    }
}

/// A broken invariant.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("contract {} ({contract:?}): {message}", contract.number())]
pub struct Violation {
    pub contract: ContractId,
    pub message: String,
}

impl Violation {
    pub fn new(contract: ContractId, message: impl Into<String>) -> Self {
        Self {
            contract,
            message: message.into(),
        }
    }
}

/// Checks a value's contract invariants.
pub trait Validate {
    fn validate(&self) -> Result<(), Violation>;
}

impl<T: Validate> Validate for Vec<T> {
    fn validate(&self) -> Result<(), Violation> {
        self.iter().try_for_each(Validate::validate)
    }
}

impl<T: Validate> Validate for Option<T> {
    fn validate(&self) -> Result<(), Violation> {
        self.as_ref().map_or(Ok(()), Validate::validate)
    }
}

/// Returns a violation unless `condition` holds.
pub(crate) fn ensure(
    condition: bool,
    contract: ContractId,
    message: impl FnOnce() -> String,
) -> Result<(), Violation> {
    if condition {
        Ok(())
    } else {
        Err(Violation::new(contract, message()))
    }
}

/// Fails when ids repeat.
pub(crate) fn ensure_unique<T: Ord + core::fmt::Debug>(
    items: impl IntoIterator<Item = T>,
    contract: ContractId,
    what: &str,
) -> Result<(), Violation> {
    let mut seen = std::collections::BTreeSet::new();
    for item in items {
        let description = format!("{item:?}");
        if !seen.insert(item) {
            return Err(Violation::new(
                contract,
                format!("duplicate {what} {description}"),
            ));
        }
    }
    Ok(())
}
