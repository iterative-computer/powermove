//! Reading and writing storyboards. The text is JSON with a 2-space indent,
//! known keys in the documented order, unknown keys after them where the file
//! had them, short number arrays (sketch points) on one line, and a newline at
//! the end. Files are written atomically, and a file a newer Powermove wrote is
//! never read as this version's or overwritten.
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::Path;

use serde::ser::{SerializeMap, Serializer};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::model::{Comment, Document, FORMAT, ModelChoice, VERSION, View};
use crate::{Element, Error, Id};

/// The document's own keys, in the order they are written.
const KEYS: [&str; 10] = [
    "format", "version", "id", "name", "created", "modified", "model", "view", "elements",
    "comments",
];

impl Serialize for Document {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("format", FORMAT)?;
        map.serialize_entry("version", &VERSION)?;
        map.serialize_entry("id", &self.id)?;
        map.serialize_entry("name", &self.name)?;
        map.serialize_entry("created", &self.created)?;
        map.serialize_entry("modified", &self.modified)?;
        if let Some(model) = &self.model {
            map.serialize_entry("model", model)?;
        }
        map.serialize_entry("view", &self.view)?;
        map.serialize_entry("elements", &self.elements)?;
        map.serialize_entry("comments", &self.comments)?;
        for (key, value) in &self.extra {
            if !KEYS.contains(&key.as_str()) {
                map.serialize_entry(key, value)?;
            }
        }
        map.end()
    }
}

impl Document {
    /// The document as its JSON value.
    pub fn to_value(&self) -> Value {
        serde_json::to_value(self).unwrap_or(Value::Null)
    }

    /// The document as the file's text.
    pub fn to_json(&self) -> String {
        pretty(&self.to_value())
    }

    /// Reads a storyboard from the file's text, refusing a newer format and
    /// anything that breaks the format's rules (every problem, one sentence each).
    pub fn from_json(text: &str) -> Result<Document, Error> {
        let value: Value = serde_json::from_str(text).map_err(|e| Error::Syntax(e.to_string()))?;
        Document::from_value(value)
    }

    /// Reads a storyboard from its JSON value; see [`from_json`](Document::from_json).
    pub fn from_value(value: Value) -> Result<Document, Error> {
        let mut document = Document::decode(value)?;
        let problems = crate::validate::problems(&document);
        if !problems.is_empty() {
            return Err(Error::Invalid(problems));
        }
        crate::geometry::refresh_arrows(&mut document);
        Ok(document)
    }

    /// Reads the document's shape without checking the rules that tie its
    /// parts together (references, ids, sizes).
    pub fn decode(value: Value) -> Result<Document, Error> {
        let Value::Object(mut map) = value else {
            return Err(Error::NotStoryboard);
        };
        if map.get("format").and_then(Value::as_str) != Some(FORMAT) {
            return Err(Error::NotStoryboard);
        }
        match map.get("version").and_then(Value::as_f64) {
            Some(v) if v > VERSION as f64 => return Err(Error::Newer(v as u64)),
            Some(v) if v == VERSION as f64 => {}
            _ => {
                return Err(Error::invalid(format!(
                    "Storyboard: version must be {VERSION}."
                )));
            }
        }
        map.shift_remove("format");
        map.shift_remove("version");
        let mut problems = Vec::new();
        let mut problem = |text: String| problems.push(format!("Storyboard: {text}."));
        let id = match map.shift_remove("id") {
            None | Some(Value::Null) => Id::random(),
            Some(Value::String(s)) => Id::parse(&s).unwrap_or_else(|| {
                problem(format!("id: {}", crate::id::not_an_id(&s)));
                Id::random()
            }),
            Some(_) => {
                problem("id must be a string".into());
                Id::random()
            }
        };
        let mut text = |key: &str, fallback: &dyn Fn() -> String| match map.shift_remove(key) {
            None | Some(Value::Null) => fallback(),
            Some(Value::String(s)) => s,
            Some(_) => {
                problem(format!("{key} must be a string"));
                fallback()
            }
        };
        let name = text("name", &|| "Untitled Storyboard".to_string());
        let created = text("created", &crate::time::now);
        let modified = text("modified", &|| created.clone());
        let model = match map.shift_remove("model") {
            None | Some(Value::Null) => None,
            Some(value) => serde_json::from_value::<ModelChoice>(value)
                .map_err(|e| problem(format!("model: {e}")))
                .ok(),
        };
        let view = match map.shift_remove("view") {
            None | Some(Value::Null) => View::default(),
            Some(value) => serde_json::from_value::<View>(value).unwrap_or_else(|e| {
                problem(format!("view: {e}"));
                View::default()
            }),
        };
        let mut list = |key: &str| match map.shift_remove(key) {
            None | Some(Value::Null) => Vec::new(),
            Some(Value::Array(items)) => items,
            Some(_) => {
                problem(format!("{key} must be an array"));
                Vec::new()
            }
        };
        let element_values = list("elements");
        let comment_values = list("comments");
        let mut elements = Vec::with_capacity(element_values.len());
        for (i, value) in element_values.into_iter().enumerate() {
            match Element::from_value(value) {
                Ok(element) => elements.push(element),
                Err(e) if e.starts_with("Element:") || e.starts_with("Element (") => {
                    problems.push(format!("Element {}{}", i + 1, &e["Element".len()..]))
                }
                Err(e) => problems.push(e),
            }
        }
        let mut comments = Vec::with_capacity(comment_values.len());
        for (i, value) in comment_values.into_iter().enumerate() {
            let subject = value.get("id").and_then(Value::as_str).map_or_else(
                || format!("Comment {}", i + 1),
                |id| format!("Comment {id}"),
            );
            match serde_json::from_value::<Comment>(value) {
                Ok(comment) => comments.push(comment),
                Err(e) => problems.push(format!("{subject}: {e}.")),
            }
        }
        if !problems.is_empty() {
            return Err(Error::Invalid(problems));
        }
        let mut document = Document {
            id,
            name,
            created,
            modified,
            model,
            view,
            elements,
            comments,
            extra: map,
            index: Default::default(),
        };
        document.reindex();
        Ok(document)
    }

    /// Reads the storyboard at `path`.
    pub fn load(path: &Path) -> Result<Document, Error> {
        Document::from_json(&fs::read_to_string(path)?)
    }

    /// Stamps `modified` and writes the storyboard to `path` (see [`write`](Document::write)).
    pub fn save(&mut self, path: &Path) -> Result<(), Error> {
        self.modified = crate::time::now();
        self.write(path)
    }

    /// Stamps `modified` and writes the storyboard to `path` as a new file:
    /// whole the moment it appears, and never in place of a file already
    /// there (that is an `AlreadyExists` [`Error::Io`], and the file stays
    /// as it was).
    pub fn save_new(&mut self, path: &Path) -> Result<(), Error> {
        self.modified = crate::time::now();
        atomic_write(path, self.to_json().as_bytes(), false)?;
        Ok(())
    }

    /// The file's text stamped as modified now, without changing the
    /// document (one others share is written as it stands): the stamp, and
    /// the text for [`write_text`](Document::write_text).
    pub fn to_json_now(&self) -> (String, String) {
        let modified = crate::time::now();
        let mut value = self.to_value();
        if let Value::Object(map) = &mut value {
            map.insert("modified".into(), Value::String(modified.clone()));
        }
        (modified, pretty(&value))
    }

    /// Writes the storyboard to `path` atomically: a sibling temporary file,
    /// flushed, renamed over the old one. Refuses to replace a storyboard a
    /// newer Powermove wrote.
    pub fn write(&self, path: &Path) -> Result<(), Error> {
        Document::write_text(path, &self.to_json())
    }

    /// Writes a storyboard's file text to `path` as [`write`](Document::write) does.
    pub fn write_text(path: &Path, text: &str) -> Result<(), Error> {
        if let Some(version) = newer_on_disk(path)? {
            return Err(Error::Newer(version));
        }
        atomic_write(path, text.as_bytes(), true)?;
        Ok(())
    }
}

/// The version of the storyboard at `path`, when a newer Powermove wrote it.
fn newer_on_disk(path: &Path) -> Result<Option<u64>, Error> {
    #[derive(Deserialize)]
    struct Header {
        format: Option<String>,
        version: Option<f64>,
    }
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    Ok(match serde_json::from_slice::<Header>(&bytes) {
        Ok(Header {
            format: Some(format),
            version: Some(version),
        }) if format == FORMAT && version > VERSION as f64 => Some(version as u64),
        _ => None,
    })
}

/// Writes `bytes` to `path` atomically: a sibling temporary file, flushed,
/// then renamed over the file at `path` (`replace`), or put there as a new
/// file only where none stands ([`link_new`]).
fn atomic_write(path: &Path, bytes: &[u8], replace: bool) -> io::Result<()> {
    let name = path
        .file_name()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "the path names no file"))?;
    let temp = path.with_file_name(format!(".{}.{}.tmp", name.to_string_lossy(), Id::random()));
    let result = (|| {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        if replace {
            fs::rename(&temp, path)?;
        } else {
            let linked = link_new(&temp, path, bytes);
            let _ = fs::remove_file(&temp);
            linked?;
        }
        let dir = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        File::open(dir)?.sync_all()
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

/// Puts the flushed file at `temp` at `path` as well, only where no file
/// stands (`AlreadyExists` otherwise): as a hard link, so it is whole the
/// moment it appears, or, on a volume without hard links (exFAT, some
/// network shares), written out again under the name claimed exclusively.
fn link_new(temp: &Path, path: &Path, bytes: &[u8]) -> io::Result<()> {
    match fs::hard_link(temp, path) {
        Err(e) if e.kind() != io::ErrorKind::AlreadyExists => {
            let mut file = OpenOptions::new().write(true).create_new(true).open(path)?;
            let written = file.write_all(bytes).and_then(|()| file.sync_all());
            if written.is_err() {
                let _ = fs::remove_file(path);
            }
            written
        }
        linked => linked,
    }
}

/// JSON with a 2-space indent and a newline at the end; arrays of numbers,
/// strings and booleans stay on one line.
pub fn pretty(value: &Value) -> String {
    let mut out = String::new();
    write_value(&mut out, value, 0);
    out.push('\n');
    out
}

fn write_value(out: &mut String, value: &Value, depth: usize) {
    let indent = |out: &mut String, depth: usize| out.extend(std::iter::repeat_n("  ", depth));
    match value {
        Value::Array(items) if items.is_empty() => out.push_str("[]"),
        Value::Array(items) if items.iter().all(|v| !v.is_array() && !v.is_object()) => {
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                write_value(out, item, depth);
            }
            out.push(']');
        }
        Value::Array(items) => {
            out.push_str("[\n");
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push_str(",\n");
                }
                indent(out, depth + 1);
                write_value(out, item, depth + 1);
            }
            out.push('\n');
            indent(out, depth);
            out.push(']');
        }
        Value::Object(map) if map.is_empty() => out.push_str("{}"),
        Value::Object(map) => {
            out.push_str("{\n");
            for (i, (key, item)) in map.iter().enumerate() {
                if i > 0 {
                    out.push_str(",\n");
                }
                indent(out, depth + 1);
                out.push_str(&Value::String(key.clone()).to_string());
                out.push_str(": ");
                write_value(out, item, depth + 1);
            }
            out.push('\n');
            indent(out, depth);
            out.push('}');
        }
        scalar => out.push_str(&scalar.to_string()),
    }
}

impl Comment {
    /// The thread as its JSON value.
    pub fn to_value(&self) -> Value {
        serde_json::to_value(self).unwrap_or(Value::Null)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_volume_without_hard_links_still_gets_new_files_and_never_over_another() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ENT.pmstoryboard");
        // Linking fails for a reason other than a file standing there (as
        // it does on exFAT; here the file to link is missing): the file is
        // written out under the name, claimed exclusively.
        let missing = dir.path().join(".ENT.pmstoryboard.tmp");
        link_new(&missing, &path, b"first").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"first");
        // Where a file stands, it stays as it was.
        let refused = link_new(&missing, &path, b"second").unwrap_err();
        assert_eq!(refused.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read(&path).unwrap(), b"first");
    }
}
