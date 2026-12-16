//! The Powermove Storyboard a project was made from. Create Project writes
//! it into the new project's JSON (`storyboard`: the board's id, file and
//! name at that moment), so it is part of the project from its first
//! revision: never an Undo step, kept by every save, and carried by the
//! .pmv wherever the project goes. Agents' `pm.storyboard` calls default to
//! this board. A project made any other way has none.
use pm_model::{JsString, Map, Node, NodeKind, Value};
use std::path::PathBuf;

/// The project field that holds the link.
pub const FIELD: &str = "storyboard";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoryboardLink {
    /// The board's own id (8 letters and digits, like a project's).
    pub id: String,
    /// Where the board's file was when the project was made.
    pub path: PathBuf,
    /// Its name then.
    pub name: String,
}

impl StoryboardLink {
    /// The link as the project keeps it.
    pub fn to_value(&self) -> Value {
        let mut link = Map::new();
        link.insert("id", Value::String(JsString::from(self.id.as_str())));
        link.insert(
            "path",
            Value::String(JsString::from(self.path.to_string_lossy().as_ref())),
        );
        link.insert("name", Value::String(JsString::from(self.name.as_str())));
        Value::Object(link)
    }
}

/// The link a project's root carries, when it has a whole one.
pub fn read(root: &Node) -> Option<StoryboardLink> {
    let link = root.get(FIELD)?;
    let text = |key: &str| match link.get(key)?.kind() {
        NodeKind::String(s) => s.as_str().filter(|s| !s.is_empty()).map(str::to_owned),
        _ => None,
    };
    Some(StoryboardLink {
        id: text("id")?,
        path: PathBuf::from(text("path")?),
        name: text("name").unwrap_or_default(),
    })
}

/// Writes `link` into a new project's JSON before it opens.
pub fn write(project: &mut Value, link: &StoryboardLink) {
    if let Value::Object(root) = project {
        root.insert(FIELD, link.to_value());
    }
}
