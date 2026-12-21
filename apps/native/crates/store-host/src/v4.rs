//! What an apiVersion 4 Store extension may call while it runs confined, by
//! the permission each call needs. The table is the registry's
//! `v4-permissions.json`, which the Store's publish scan and the desktop
//! publish check read as well.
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

fn table() -> &'static BTreeMap<String, Requirement> {
    static TABLE_MEMBERS: OnceLock<BTreeMap<String, Requirement>> = OnceLock::new();
    TABLE_MEMBERS.get_or_init(|| {
        let raw: BTreeMap<String, serde_json::Value> =
            serde_json::from_str(TABLE).expect("v4-permissions.json is JSON");
        let mut members = BTreeMap::new();
        for (key, list) in raw.into_iter().filter(|(key, _)| key != "$comment") {
            let requirement = match key.as_str() {
                "none" => Requirement::None,
                "full-access" => Requirement::FullAccess,
                other => Requirement::Permission(
                    serde_json::from_value(serde_json::Value::String(other.into()))
                        .expect("a permission of v4-permissions.json"),
                ),
            };
            for member in list.as_array().expect("v4-permissions.json lists") {
                let member = member.as_str().expect("v4-permissions.json members");
                members.insert(member.to_owned(), requirement);
            }
        }
        members
    })
}

/// The entry that governs `member` (`net.fetch`): its own, else its
/// namespace's (`net`). `None`: not part of the confined API, refused.
pub fn requirement(member: &str) -> Option<(&'static str, Requirement)> {
    let table = table();
    let namespace = member
        .split_once('.')
        .map_or(member, |(namespace, _)| namespace);
    [member, namespace]
        .into_iter()
        .find_map(|key| table.get_key_value(key))
        .map(|(key, requirement)| (key.as_str(), *requirement))
}

/// The grants a confined v4 extension's calls are checked against: one
/// method per entry that may run confined.
pub fn method_policy() -> Result<MethodPolicy> {
    let mut policy = MethodPolicy::default();
    for (member, requirement) in table() {
        let required: BTreeSet<Permission> = match requirement {
            Requirement::None => BTreeSet::new(),
            Requirement::Permission(permission) => [*permission].into(),
            Requirement::FullAccess => continue,
        };
        policy.register(member.clone(), required)?;
    }
    Ok(policy)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_member_takes_its_own_entry_before_its_namespace() {
        assert_eq!(
            requirement("net.fetch"),
            Some(("net.fetch", Requirement::Permission(Permission::Network)))
        );
        assert_eq!(
            requirement("commands"),
            Some(("commands", Requirement::None))
        );
        assert_eq!(
            requirement("storage.set"),
            Some(("storage", Requirement::None))
        );
        assert_eq!(
            requirement("workspace.runCommand"),
            Some((
                "workspace.runCommand",
                Requirement::Permission(Permission::ProjectWrite)
            ))
        );
        assert_eq!(
            requirement("workspace.openPanel"),
            Some(("workspace", Requirement::None))
        );
        assert_eq!(
            requirement("host.edit"),
            Some((
                "host.edit",
                Requirement::Permission(Permission::ProjectWrite)
            ))
        );
        assert_eq!(
            requirement("fs.readText"),
            Some(("fs.readText", Requirement::FullAccess))
        );
        assert_eq!(requirement("agent.open"), None);
        assert_eq!(
            requirement("host.command"),
            Some(("host.command", Requirement::FullAccess))
        );
        method_policy().unwrap();
    }
}
