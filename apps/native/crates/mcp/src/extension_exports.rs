//! Exports an extension asks for (`ctx.exports`): the same renders an agent
//! and the Export sheet start, in any format, to a place the extension names.
//! Everything here may block: call it on a worker.
use crate::{Automation, Error, Result, catalog, export_jobs::Pending, services};
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

/// One export, as an extension asks for it.
pub struct Ask {
    pub project: String,
    pub document: u64,
    /// `export_video`'s options, with `composition` for `compositionId`,
    /// `path` for where it goes, and the formats below.
    pub options: Value,
    /// `options.path`, absolute.
    pub path: Option<PathBuf>,
    /// The extension's name.
    pub by: String,
}

/// Formats written at once, with no render: captions and the project itself.
const WRITTEN: [&str; 3] = ["srt", "vtt", "pmv"];

/// The format a file name asks for.
fn format_of(path: &Path) -> Option<&'static str> {
    Some(
        match path.extension()?.to_str()?.to_ascii_lowercase().as_str() {
            "mp4" | "m4v" => "mp4",
            "mov" => "prores",
            "webm" => "webm",
            "wav" => "wav",
            "m4a" => "m4a",
            "png" => "png",
            "jpg" | "jpeg" => "jpeg",
            "gif" => "gif",
            "srt" => "srt",
            "vtt" => "vtt",
            "pmv" => "pmv",
            _ => return None,
        },
    )
}

/// Starts an export and answers its status; a render goes on by itself, in
/// line behind any that runs.
pub fn start(host: &Mutex<Automation>, ask: Ask) -> Result<Value> {
    let mut options = match ask.options {
        Value::Object(options) => options,
        Value::Null => Default::default(),
        _ => return Err(Error::invalid("exports.start takes an object of options.")),
    };
    options.remove("path");
    options.retain(|_, value| !value.is_null());
    // A place: a folder, or a file whose name and ending say the rest.
    let mut folder = None;
    if let Some(path) = &ask.path {
        if !path.is_absolute() {
            return Err(Error::invalid(
                "An export's path is absolute, or starts with ~/.",
            ));
        }
        let named = format_of(path);
        let asked = options.get("format").and_then(Value::as_str);
        if path.is_dir() && asked != Some("png-sequence") {
            folder = Some(path.clone());
        } else if let (Some(parent), Some(name)) = (path.parent(), path.file_name()) {
            if let (Some(named), Some(asked)) = (named, asked)
                && named != asked
            {
                return Err(Error::invalid(format!(
                    "{} is not a {asked} file: change its ending or the format.",
                    path.display()
                )));
            }
            folder = Some(parent.to_owned());
            let name = match named {
                Some(_) => path.file_stem().unwrap_or(name),
                None => name,
            };
            options
                .entry("name")
                .or_insert_with(|| json!(name.to_string_lossy()));
            if let Some(named) = named {
                options.entry("format").or_insert_with(|| json!(named));
            }
        }
    }
    let composition = options.remove("composition");
    let format = options
        .get("format")
        .and_then(Value::as_str)
        .unwrap_or("mp4")
        .to_owned();

    let mut host = Automation::fenced(host, Some(ask.document))?;
    if let Some(composition) = composition.as_ref().filter(|c| !c.is_null()) {
        let id = composition
            .as_str()
            .filter(|s| !s.is_empty())
            .ok_or_else(|| Error::invalid("composition is a composition's id."))?;
        host.composition = Some(id.to_owned());
    }
    let jobs = host.export_jobs.clone();
    let child = host.export_child.clone();
    if WRITTEN.contains(&format.as_str()) {
        let folder = folder.unwrap_or_else(|| host.exports.clone());
        let name = options
            .get("name")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let replace = options.get("replace") == Some(&json!(true));
        let result = if format == "pmv" {
            project_file(&mut host, &ask.project, name, &folder)?
        } else {
            captions_file(
                &host,
                &ask.project,
                &options,
                &format,
                name,
                &folder,
                replace,
            )?
        };
        let name = Path::new(result["path"].as_str().unwrap_or_default())
            .file_stem()
            .map(|n| n.to_string_lossy().into_owned());
        let about = json!({"name": name, "format": format, "by": ask.by});
        return jobs
            .settled(&ask.project, ask.document, child, about, result)?
            .described();
    }
    let args = Value::Object(options);
    catalog::validate("export_video", &args)?;
    if args.get("jobId").is_some() {
        return Err(Error::invalid(
            "Read a started export with exports.status(id).",
        ));
    }
    let mut request = host.video_request(&ask.project, &args)?;
    if let Some(folder) = folder {
        request.directory = folder;
    }
    request.by = ask.by;
    drop(host);
    jobs.enqueue(request, child)?.described()
}

fn jobs(host: &Mutex<Automation>) -> Result<Arc<crate::export_jobs::ExportJobs>> {
    Ok(Automation::fenced(host, None)?.export_jobs.clone())
}
pub fn find(host: &Mutex<Automation>, id: &str) -> Result<Pending> {
    jobs(host)?.get(id)
}
pub fn list(host: &Mutex<Automation>, project: &str) -> Result<Vec<Value>> {
    jobs(host)?.list(project)
}

/// Moves a finished file to its place, across disks too.
fn place(from: &Path, folder: &Path, name: &str, extension: &str) -> Result<PathBuf> {
    std::fs::create_dir_all(folder)?;
    let to = folder.join(services::export_file_name(folder, name, extension, false));
    if std::fs::rename(from, &to).is_err() {
        std::fs::copy(from, &to)?;
        std::fs::remove_file(from)?;
    }
    Ok(to)
}

/// The project with its media and extensions, in one .pmv. It always takes a
/// name of its own: the file there may be a project someone works in.
fn project_file(
    host: &mut Automation,
    project: &str,
    name: Option<String>,
    folder: &Path,
) -> Result<Value> {
    let mut result = host.export_project_named(project, name.as_deref())?;
    let written = PathBuf::from(result["path"].as_str().unwrap_or_default());
    let name = match name {
        Some(name) => name,
        None => host.project_identity(project)?["name"]
            .as_str()
            .unwrap_or("Project")
            .to_owned(),
    };
    result["path"] = json!(place(&written, folder, &name, "pmv")?);
    result["bytes"] = json!(std::fs::metadata(result["path"].as_str().unwrap_or_default())?.len());
    Ok(result)
}

/// A captions layer as a subtitle file: the layer named, or the top one.
fn captions_file(
    host: &Automation,
    project: &str,
    options: &serde_json::Map<String, Value>,
    format: &str,
    name: Option<String>,
    folder: &Path,
    replace: bool,
) -> Result<Value> {
    let document = host.read_document(project)?;
    let layer = match options
        .get("layers")
        .and_then(|l| l.get(0))
        .and_then(Value::as_str)
    {
        Some(id) => id.to_owned(),
        None => document["layers"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|l| l["type"] == "captions" && l["on"] != false)
            .and_then(|l| l["id"].as_str())
            .map(str::to_owned)
            .ok_or_else(|| Error::invalid("This composition has no captions to export."))?,
    };
    let mut args = json!({"layerId": layer, "format": format});
    if let Some(rules) = options.get("captionRules") {
        args["rules"] = rules.clone();
    }
    let mut result = host.export_captions(project, &args)?;
    let name = name
        .or_else(|| document["name"].as_str().map(str::to_owned))
        .unwrap_or_else(|| "Captions".into());
    std::fs::create_dir_all(folder)?;
    let path = folder.join(services::export_file_name(folder, &name, format, replace));
    let text = result["text"].as_str().unwrap_or_default().to_owned();
    std::fs::write(&path, text.as_bytes())?;
    result["path"] = json!(path);
    result["bytes"] = json!(text.len());
    if let Some(result) = result.as_object_mut() {
        result.remove("text");
    }
    Ok(result)
}
