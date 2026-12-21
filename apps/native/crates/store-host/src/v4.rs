//! What an apiVersion 4 Store extension may call while it runs confined, by
//! the permission each call needs. The table is the registry's
//! `v4-permissions.json`, which the Store's publish scan and the desktop
//! publish check read as well: its `ops` are the confined runtime's exact
//! allowlist (an op not listed is refused, and none takes another's entry).
use crate::{
    Result,
    permission::{MethodPolicy, Permission},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::OnceLock,
};

pub const TABLE: &str = include_str!("../../../../../packages/registry/src/v4-permissions.json");

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Requirement {
    /// Runs confined without a grant.
    None,
    Permission(Permission),
    /// Trusted-only: refused confined, whatever the extension holds.
    FullAccess,
}

fn requirement_of(key: &str) -> Requirement {
    match key {
        "none" => Requirement::None,
        "full-access" => Requirement::FullAccess,
        other => Requirement::Permission(
            serde_json::from_value(serde_json::Value::String(other.into()))
                .expect("a permission of v4-permissions.json"),
        ),
    }
}

fn ops() -> &'static BTreeMap<String, Requirement> {
    static OPS: OnceLock<BTreeMap<String, Requirement>> = OnceLock::new();
    OPS.get_or_init(|| {
        let raw: serde_json::Value =
            serde_json::from_str(TABLE).expect("v4-permissions.json is JSON");
        let mut ops = BTreeMap::new();
        for (key, list) in raw["ops"].as_object().expect("v4-permissions.json ops") {
            let requirement = requirement_of(key);
            for op in list.as_array().expect("v4-permissions.json op lists") {
                let op = op.as_str().expect("v4-permissions.json ops are names");
                assert!(
                    ops.insert(op.to_owned(), requirement).is_none(),
                    "{op} is listed twice in v4-permissions.json"
                );
            }
        }
        ops
    })
}

/// What a confined engine call (`platform.enqueue/ext.net.fetch`) needs.
/// `None`: not part of the confined API, refused.
pub fn requirement(op: &str) -> Option<Requirement> {
    ops().get(op).copied()
}

/// Every op the confined runtime admits, with what it needs.
pub fn allowlist() -> impl Iterator<Item = (&'static str, Requirement)> {
    ops()
        .iter()
        .map(|(op, requirement)| (op.as_str(), *requirement))
}

/// An op as extension code wrote it, for a refusal the author reads:
/// `platform.enqueue/ext.net.fetch` is `net.fetch`, `host.enqueue/edit` is
/// `host.edit`. Never used to look anything up.
pub fn display(op: &str) -> String {
    if let Some(rest) = op.strip_prefix("platform.enqueue/") {
        return rest.strip_prefix("ext.").unwrap_or(rest).to_owned();
    }
    match op.strip_prefix("host.enqueue/") {
        Some(rest) => format!("host.{}", rest.replace('/', " ")),
        None => op.to_owned(),
    }
}

/// The grants a confined v4 extension's calls are checked against: one
/// method per op that may run confined.
pub fn method_policy() -> Result<MethodPolicy> {
    let mut policy = MethodPolicy::default();
    for (op, requirement) in allowlist() {
        let required: BTreeSet<Permission> = match requirement {
            Requirement::None => BTreeSet::new(),
            Requirement::Permission(permission) => [permission].into(),
            Requirement::FullAccess => continue,
        };
        policy.register(op.to_owned(), required)?;
    }
    Ok(policy)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_op_takes_only_its_own_entry() {
        assert_eq!(
            requirement("platform.enqueue/ext.net.fetch"),
            Some(Requirement::Permission(Permission::Network))
        );
        assert_eq!(
            requirement("fetch"),
            Some(Requirement::Permission(Permission::Network))
        );
        assert_eq!(requirement("commands.set"), Some(Requirement::None));
        assert_eq!(
            requirement("platform.enqueue/ext.storage.set"),
            Some(Requirement::None)
        );
        assert_eq!(
            requirement("platform.enqueue/ext.workspace.runCommand"),
            Some(Requirement::Permission(Permission::ProjectWrite))
        );
        assert_eq!(
            requirement("host.enqueue/edit"),
            Some(Requirement::Permission(Permission::ProjectWrite))
        );
        assert_eq!(
            requirement("platform.enqueue/ext.fs.readText"),
            Some(Requirement::FullAccess)
        );
        // Nothing inherits a namespace: the audit's routes are all refused.
        for op in [
            "platform.enqueue/timeline.effect",
            "platform.enqueue/storage.settings",
            "platform.enqueue/ext.workspace.delete",
            "platform.enqueue/ext.workspace.import",
            "platform.enqueue/ext.storage",
            "platform.enqueue/command",
            "host.enqueue/command/panel.project",
            "timeline.frame",
            "timeline.easing.library",
            "effects.registry",
            "effects.target",
            "effects.bindings",
            "agent.snapshot",
            "storage",
            "workspace",
            "net.fetch",
        ] {
            assert_eq!(requirement(op), None, "{op}");
        }
        method_policy().unwrap();
    }

    #[test]
    fn a_refusal_names_the_call_as_code_wrote_it() {
        assert_eq!(display("platform.enqueue/ext.net.fetch"), "net.fetch");
        assert_eq!(display("platform.enqueue/activatePanel"), "activatePanel");
        assert_eq!(display("host.enqueue/edit"), "host.edit");
        assert_eq!(
            display("host.enqueue/command/panel.project"),
            "host.command panel.project"
        );
        assert_eq!(display("commands.set"), "commands.set");
    }

    /// The scan's member names and the runtime's ops describe one API: a
    /// queued call's member takes the same permission as its op.
    #[test]
    fn the_scan_names_and_the_ops_agree() {
        let raw: serde_json::Value = serde_json::from_str(TABLE).unwrap();
        let mut members = BTreeMap::new();
        for (key, list) in raw.as_object().unwrap() {
            if key == "$comment" || key == "ops" {
                continue;
            }
            for member in list.as_array().unwrap() {
                let member = member.as_str().unwrap().to_owned();
                assert!(
                    members
                        .insert(member.clone(), requirement_of(key))
                        .is_none(),
                    "{member}"
                );
            }
        }
        for (op, requirement) in allowlist() {
            let Some(rest) = op.strip_prefix("platform.enqueue/ext.") else {
                continue;
            };
            if let Some(member) = members.get(rest) {
                assert_eq!(*member, requirement, "{op}");
            } else {
                assert_eq!(requirement, Requirement::None, "{op} needs a scan name");
            }
        }
    }
}
