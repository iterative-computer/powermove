//! Studio's document side. No UI, JS engine, platform handles or second writer.
//! Source contracts: 3D source b81b94c66; shipped reference c7f46a056.
pub mod geometry;
pub mod extrusion;
pub mod code;
pub mod letters;
pub mod contract;
pub mod quality;
pub mod import;
pub mod light_tool;
pub mod migration;
pub mod navigation;
pub mod operations;
pub mod part_material;
pub mod presentation;
pub mod render;
pub mod schema;
pub mod service;

use serde_json::Value;
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Error(pub String);
pub type Result<T> = std::result::Result<T, Error>;
impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for Error {}
pub(crate) fn fail<T>(message: impl Into<String>) -> Result<T> {
    Err(Error(message.into()))
}
pub fn to_model(v: &Value) -> pm_model::Value {
    pm_model::json::parse(&v.to_string()).expect("JSON is representable in pm-model")
}
pub fn from_model(v: &pm_model::Value) -> Result<Value> {
    serde_json::from_str(&pm_model::json::to_canonical_string(v)).map_err(|e| Error(e.to_string()))
}

type Fields = pm_model::json::ObjectMap<pm_model::Node>;

/// What was worked out from a document object, kept while that object is in
/// use. Stored nodes are immutable and shared between revisions, so editing
/// one layer leaves what is known of every other layer valid.
pub struct NodeMemo<T>(std::sync::Mutex<Known<T>>);
// The weak key pins the address without keeping the project's content alive.
type Known<T> = std::collections::HashMap<usize, (std::sync::Weak<Fields>, std::sync::Arc<T>)>;
impl<T> Default for NodeMemo<T> {
    fn default() -> Self {
        Self(Default::default())
    }
}
impl<T> NodeMemo<T> {
    pub fn get_or_try<E>(
        &self,
        node: &pm_model::Node,
        work_out: impl FnOnce() -> std::result::Result<T, E>,
    ) -> std::result::Result<std::sync::Arc<T>, E> {
        let pm_model::NodeKind::Object(fields) = node.kind() else {
            return work_out().map(Into::into);
        };
        let known = || self.0.lock().unwrap_or_else(|e| e.into_inner());
        let address = std::sync::Arc::as_ptr(fields) as usize;
        let key = std::sync::Arc::downgrade(fields);
        let found = known().get(&address).filter(|(k, _)| k.ptr_eq(&key)).map(|(_, v)| v.clone());
        if let Some(found) = found {
            return Ok(found);
        }
        let value = std::sync::Arc::new(work_out()?);
        let mut known = known();
        // A value can hold a mesh, so drop those whose layer is gone at once.
        known.retain(|_, (key, _)| key.strong_count() != 0);
        known.insert(address, (key, value.clone()));
        Ok(value)
    }
}

/// Copy just the fields a Studio operation reads, without walking other content.
pub fn node_fields(node: &pm_model::Node, keys: &[&str]) -> pm_model::Map {
    keys.iter()
        .filter_map(|&key| Some((key.into(), node.get(key)?.to_value())))
        .collect()
}

/// Reads a Studio layer's authored role without materializing its content.
pub fn layer_role(layer: &pm_model::Node) -> Option<schema::Role> {
    role_from_content(layer.get("d")?)
}

/// Reads the Studio definition from a layer's content node.
pub fn role_from_content(content: &pm_model::Node) -> Option<schema::Role> {
    let definition = content.get("definition")?;
    let pm_model::NodeKind::String(definition) = definition.kind() else {
        return None;
    };
    match definition.as_str()? {
        schema::OBJECT => Some(schema::Role::Object),
        schema::LIGHT => Some(schema::Role::Light),
        schema::CAMERA => Some(schema::Role::Camera),
        _ => None,
    }
}

#[cfg(test)]
mod memo_tests {
    use super::*;
    #[test]
    fn a_memo_follows_the_object_not_its_revision_or_address() {
        let memo = NodeMemo::<Value>::default();
        let node = |json: &str| pm_model::Node::from_value(pm_model::json::parse(json).unwrap(), 1);
        let first = node(r#"{"a":1}"#);
        let read = |n: &pm_model::Node| memo.get_or_try(n, || from_model(&n.to_value())).unwrap();
        let one = read(&first);
        assert!(std::sync::Arc::ptr_eq(&one, &read(&first.clone())));
        // Reused addresses never answer for an object that is gone.
        drop(first);
        for n in 0..2000 {
            assert_eq!(read(&node(&format!(r#"{{"a":{n}}}"#)))["a"], n);
        }
        assert_eq!(memo.0.lock().unwrap().len(), 1);
        assert!(memo.get_or_try(&node(r#"{"a":2}"#), || Err::<Value, _>(())).is_err());
    }
}
