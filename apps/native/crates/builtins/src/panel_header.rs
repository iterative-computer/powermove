//! Private chrome-region transport. Regions are issued by the shell, not by
//! extensions. Each owns an independent validated op-tree and incarnation;
//! only the live panel-header realm can publish into it.
use pm_surface::Surface;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

/// Region key -> (ordered native inputs, ordered authored tabs).
pub type HeaderPlans = BTreeMap<String, (Vec<(String, String)>, Vec<(String, String)>)>;

#[derive(Default)]
pub(crate) struct HeaderRegions {
    facts: Vec<Value>,
    serial: u64,
    roots: BTreeMap<String, (u64, u64, Surface)>,
    pub failed: Option<u64>,
}

fn region_surface() -> Surface {
    let mut surface = Surface::default();
    // A header contains only a strip and a few dozen semantic text nodes.
    // Tighten the ordinary panel budget so a hostile fork cannot keep the
    // shell's readback lock busy with a giant arbitrary tree.
    surface.limits.nodes = 1024;
    surface.limits.ops = 4096;
    surface.limits.depth = 8;
    surface.limits.bytes = 256 * 1024;
    surface
}

impl HeaderRegions {
    pub fn update(&mut self, mut facts: Vec<Value>) -> bool {
        facts.retain(|f| {
            f["key"].is_string() && f["tabs"].as_array().is_some_and(|tabs| {
                !tabs.is_empty() && tabs.iter().all(|tab| {
                    tab["id"].as_str().is_some_and(|id| pm_design::is_protected_ui_target(id).is_none())
                })
            })
        });
        for fact in &mut facts {
            let key = fact["key"].as_str().unwrap();
            let epoch = self.facts.iter().find(|old| old["key"] == key && old["tabs"] == fact["tabs"])
                .and_then(|old| old["epoch"].as_u64()).unwrap_or_else(|| {
                    self.serial += 1;
                    self.serial
                });
            fact["epoch"] = json!(epoch);
        }
        if self.facts == facts {
            return false;
        }
        self.roots.retain(|key, (_, epoch, _)| facts.iter().any(|f| {
            f["key"] == key.as_str() && f["epoch"].as_u64() == Some(*epoch)
        }));
        self.facts = facts;
        true
    }

    pub fn retire(&mut self, generation: u64) {
        self.roots.retain(|_, (owner, _, _)| *owner != generation);
    }

    pub fn facts(&self) -> Value {
        json!(self.facts)
    }

    pub fn commit(&mut self, generation: u64, input: &Value) -> Value {
        let key = input["key"].as_str().unwrap_or_default();
        let epoch = input["epoch"].as_u64().unwrap_or_default();
        // A queued commit for a region removed since publication is a no-op.
        // A recreated region receives a new epoch, even if its panel ids match.
        if !self.facts.iter().any(|f| f["key"] == key && f["epoch"] == epoch) {
            return json!({"accepted":true,"revision":input["commit"]["baseRevision"].as_u64().unwrap_or(0).saturating_add(1)});
        }
        let entry = self.roots.entry(key.to_owned()).or_insert_with(|| (generation, epoch, region_surface()));
        if entry.0 != generation || entry.1 != epoch {
            *entry = (generation, epoch, region_surface());
        }
        if input["commit"].to_string().len() > entry.2.limits.bytes {
            self.failed = Some(generation);
            return json!({"accepted":false,"revision":entry.2.revision(),"error":"chrome region byte limit"});
        }
        let commit = match serde_json::from_value(input["commit"].clone()) {
            Ok(commit) => commit,
            Err(error) => {
                self.failed = Some(generation);
                return json!({"accepted":false,"revision":entry.2.revision(),"error":error.to_string()});
            }
        };
        match entry.2.apply(commit) {
            Ok(_) => json!({"accepted":true,"revision":entry.2.revision()}),
            Err(error) => {
                self.failed = Some(generation);
                json!({"accepted":false,"revision":entry.2.revision(),"error":error.to_string()})
            },
        }
    }

    /// The native tab primitive is the only interactive element supported in
    /// these roots. Decode its semantic identity and text in authored order.
    /// Missing, duplicate, foreign or protected tabs invalidate the region.
    pub fn plans(&self, generation: u64) -> HeaderPlans {
        if self.failed == Some(generation) {
            return BTreeMap::new();
        }
        self.facts.iter().filter_map(|fact| {
            let key = fact["key"].as_str()?;
            let (owner, epoch, surface) = self.roots.get(key)?;
            if *owner != generation || fact["epoch"].as_u64()? != *epoch {
                return None;
            }
            let source: Vec<(String, String)> = fact["tabs"].as_array()?.iter()
                .map(|t| Some((t["id"].as_str()?.to_owned(), t["title"].as_str()?.to_owned())))
                .collect::<Option<_>>()?;
            let expected: BTreeSet<_> = source.iter().map(|(id, _)| id.as_str()).collect();
            let root = surface.node(0)?;
            if root.children.len() != 1 { return None; }
            let strip = surface.node(root.children[0])?;
            if strip.r#type != "div" || strip.props.get("id")?.as_str()? != "panel-header.strip" {
                return None;
            }
            let mut seen = BTreeSet::new();
            let mut plan = Vec::new();
            for child in &strip.children {
                let node = surface.node(*child)?;
                if node.r#type != "text" { return None; }
                let id = node.props.get("id")?.as_str()?.strip_prefix("panel-header.tab.")?;
                if !expected.contains(id) || !seen.insert(id) { return None; }
                let mut title = node.text.clone();
                for child in &node.children {
                    let text = surface.node(*child)?;
                    if text.r#type != "text" || !text.children.is_empty() { return None; }
                    title.push_str(&text.text);
                }
                if title.is_empty() || title.len() > 512 || title.contains(['\r', '\n']) {
                    return None;
                }
                plan.push((id.to_owned(), title));
            }
            (seen == expected).then(|| (key.to_owned(), (source.clone(), plan)))
        }).collect()
    }
}
