//! What a Store release must meet to be admitted: the registry's `store-rules.json`, which the Store's publish check
//! (`rules.ts`) reads as well, so publish refuses whatever admission would. Its `jsonDepth` is serde_json's own
//! recursion limit and its `defaultEntry` the compiler's; admission reads the rest here.
use serde::Deserialize;
use std::sync::OnceLock;

pub const RULES_JSON: &str = include_str!("../../../../../packages/registry/src/store-rules.json");

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Rules {
    pub manifest_bytes: usize,
    pub permission_reason_chars: usize,
    pub path_bytes: usize,
    pub path_forbidden_chars: String,
    /// The most folders a path may be nested in: History's walk depth.
    pub tree_depth: usize,
}

pub fn rules() -> &'static Rules {
    static RULES: OnceLock<Rules> = OnceLock::new();
    RULES.get_or_init(|| serde_json::from_str(RULES_JSON).expect("store-rules.json is the rules"))
}

#[cfg(test)]
#[test]
fn publish_holds_trees_to_the_depth_history_walks() {
    assert_eq!(rules().tree_depth, pm_ext_history::MAX_DEPTH);
}
