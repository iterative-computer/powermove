use crate::{
    Error, Result, hex,
    identity::ExtensionId,
    install::{ExtensionState, StoreKernel},
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Permission {
    #[serde(rename = "network")]
    Network,
    #[serde(rename = "clipboard")]
    Clipboard,
    #[serde(rename = "assets")]
    Assets,
    #[serde(rename = "project:write")]
    ProjectWrite,
    #[serde(rename = "full-access")]
    FullAccess,
}
/// Shipped disclosure order; independent of enum/JSON ordering.
pub const PERMISSION_ORDER: [Permission; 5] = [
    Permission::FullAccess,
    Permission::ProjectWrite,
    Permission::Assets,
    Permission::Network,
    Permission::Clipboard,
];
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Manifest {
    pub id: ExtensionId,
    pub version: String,
    /// Display name from the signed manifest. Empty only for older records
    /// admitted before display metadata was read; never fall back to the ID.
    #[serde(default)]
    pub name: String,
    /// Exact bundle asset ID; release admission checks the signed inventory.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    /// Author-supplied plain text; adapters must never interpret markup.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(rename = "apiVersion", default = "api_one")]
    pub api_version: u32,
    #[serde(default)]
    pub permissions: BTreeSet<Permission>,
    /// Authored contributions and unknown fields survive round trips.
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}
fn api_one() -> u32 {
    1
}
impl Manifest {
    pub fn validate(&self) -> Result<()> {
        if self.version.is_empty()
            || self.version.len() > 128
            || !(1..=4).contains(&self.api_version)
        {
            return Err(Error::Invalid("manifest version"));
        }
        if self.reason.as_ref().is_some_and(|reason| {
            reason.chars().count() > crate::rules::rules().permission_reason_chars
                || reason.chars().any(char::is_control)
        }) {
            return Err(Error::Invalid("permission reason"));
        }
        Ok(())
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Decision {
    Allow,
    Deny,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PermissionDecision {
    pub publisher: String,
    pub decision: Decision,
    /// Full access only: the one release it was allowed for. Each release
    /// that asks for full access asks again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub release: Option<String>,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PermissionRequest {
    pub id: String,
    pub extension: ExtensionId,
    pub release: String,
    pub publisher: String,
    pub revision: u64,
    pub extension_name: String,
    pub publisher_name: String,
    /// Host-pinned Store identity evidence, never a manifest assertion.
    pub publisher_verified: bool,
    pub icon: Option<String>,
    pub reason: Option<String>,
    /// Every undecided declared permission, in shipped disclosure order.
    pub permissions: Vec<Permission>,
    /// UI must distinguish full access from isolated Store capability grants.
    pub requires_trusted_realm: bool,
}
/// Kept for callers using the original prompt name; responses are now grouped.
pub type PermissionPrompt = PermissionRequest;
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Admission {
    Granted,
    Denied,
    Prompt(Box<PermissionPrompt>),
    RequiresTrustedRealm,
}

pub fn request<K: StoreKernel>(
    kernel: &K,
    id: &ExtensionId,
    permission: Permission,
) -> Result<Admission> {
    let state = kernel.load(id)?.ok_or(Error::NotInstalled)?;
    let active = state.active.as_ref().ok_or(Error::NotInstalled)?;
    if !active.effective().permissions.contains(&permission) {
        return Ok(Admission::Denied);
    }
    if let Some(d) = decided(&state, &active.publisher, &active.generation(), permission) {
        return Ok(match (d.decision, permission) {
            (Decision::Deny, _) => Admission::Denied,
            (Decision::Allow, Permission::FullAccess) => Admission::RequiresTrustedRealm,
            (Decision::Allow, _) => Admission::Granted,
        });
    }
    Ok(Admission::Prompt(Box::new(pending_request(&state)?)))
}

/// The decision `publisher` has on `permission` in `state`, when it is one
/// that holds for release `release`: full access only for the release it
/// was allowed for, the rest for the publisher.
fn decided<'a>(
    state: &'a ExtensionState,
    publisher: &str,
    release: &str,
    permission: Permission,
) -> Option<&'a PermissionDecision> {
    state.permissions.get(&permission).filter(|d| {
        d.publisher == publisher
            && (permission != Permission::FullAccess || d.release.as_deref() == Some(release))
    })
}

/// What installing `manifest` as `publisher`'s release `release` asks the
/// person, given `state` (none: nothing installed before): every declared
/// permission this publisher has no decision on, and full access unless it
/// was allowed for exactly this release. A Deny is a decision: it stays.
pub fn asks(
    state: Option<&ExtensionState>,
    publisher: &str,
    release: &str,
    manifest: &Manifest,
) -> BTreeSet<Permission> {
    manifest
        .permissions
        .iter()
        .copied()
        .filter(|p| state.is_none_or(|state| decided(state, publisher, release, *p).is_none()))
        .collect()
}

/// Whether the active release runs with full access: it asks for it and
/// the person allowed it for this publisher and exactly this release.
pub fn full_access(state: &ExtensionState) -> bool {
    state.active.as_ref().is_some_and(|active| {
        active.effective().permissions.contains(&Permission::FullAccess)
            && decided(state, &active.publisher, &active.generation(), Permission::FullAccess)
                .is_some_and(|d| d.decision == Decision::Allow)
    })
}

/// The person's approvals for the active release, written into `state`
/// before the one write that activates it (or the one that records them):
/// each permission the release asks for and `approved` names is allowed for
/// its publisher, full access for this release only. Decisions already made
/// stand (a Deny stays a Deny); nothing `approved` names beyond what the
/// release asks for is granted; full access allowed for any other release
/// ends here.
pub fn grant(state: &mut ExtensionState, approved: &BTreeSet<Permission>) {
    let Some(active) = state.active.as_ref() else {
        return;
    };
    let (publisher, release) = (active.publisher.clone(), active.generation());
    let asked = asks(Some(state), &publisher, &release, active.effective());
    if state
        .permissions
        .get(&Permission::FullAccess)
        .is_some_and(|d| d.publisher != publisher || d.release.as_deref() != Some(&release))
    {
        state.permissions.remove(&Permission::FullAccess);
    }
    for permission in asked.intersection(approved) {
        state.permissions.insert(
            *permission,
            PermissionDecision {
                publisher: publisher.clone(),
                decision: Decision::Allow,
                release: (*permission == Permission::FullAccess).then(|| release.clone()),
            },
        );
    }
}

fn pending_request(state: &ExtensionState) -> Result<PermissionRequest> {
    let active = state.active.as_ref().ok_or(Error::NotInstalled)?;
    let permissions: Vec<_> = PERMISSION_ORDER
        .into_iter()
        .filter(|p| {
            active.effective().permissions.contains(p)
                && decided(state, &active.publisher, &active.generation(), *p).is_none()
        })
        .collect();
    let id = &active.manifest.id;
    let mut prompt = PermissionRequest {
        id: String::new(),
        extension: id.clone(),
        release: active.bundle.clone(),
        publisher: active.publisher.clone(),
        revision: state.revision,
        extension_name: active.manifest.name.clone(),
        publisher_name: active.publisher_identity.name.clone(),
        publisher_verified: active.publisher_identity.verified,
        icon: active.manifest.icon.clone(),
        reason: active.manifest.reason.clone(),
        requires_trusted_realm: permissions.contains(&Permission::FullAccess),
        permissions,
    };
    // Include display metadata in the binding, with an empty ID for hashing.
    let body = serde_json::to_vec(&prompt).map_err(|_| Error::Invalid("prompt"))?;
    prompt.id = hex(&Sha256::digest(body));
    Ok(prompt)
}

/// Host-owned operation policy; never accept a permission name from the page as
/// authority. Resource ownership, project binding, network redirect rules and
/// clipboard focus/gesture evidence are checked again by the kernel adapter.
#[derive(Debug, Default)]
pub struct MethodPolicy(BTreeMap<String, BTreeSet<Permission>>);
impl MethodPolicy {
    pub fn register(&mut self, method: String, required: BTreeSet<Permission>) -> Result<()> {
        if method.is_empty() || method.len() > 128 || required.contains(&Permission::FullAccess) {
            return Err(Error::Invalid("method policy"));
        }
        if self.0.contains_key(&method) {
            return Err(Error::Conflict);
        }
        self.0.insert(method, required);
        Ok(())
    }
    /// What `method` needs, or `None` when no Store grant allows it.
    pub fn required(&self, method: &str) -> Option<&BTreeSet<Permission>> {
        self.0.get(method)
    }
    pub fn authorize<K: StoreKernel>(
        &self,
        kernel: &K,
        id: &ExtensionId,
        method: &str,
    ) -> Result<()> {
        // Even read-only calls require a live installation.
        if kernel.load(id)?.and_then(|s| s.active).is_none() {
            return Err(Error::NotInstalled);
        }
        let permissions = self.0.get(method).ok_or(Error::Denied)?;
        for p in permissions {
            if request(kernel, id, *p)? != Admission::Granted {
                return Err(Error::Denied);
            }
        }
        Ok(())
    }
}
