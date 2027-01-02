//! Exports an extension asks for (`ctx.exports`): the same renders an agent
//! and the Export sheet start, in any format, to a place the extension names.
//! They read what the kernel published, so no agent's call holds them up.
use crate::{
    Error, ExportChild, ExportJobs, FrozenProject, Pending, Result, VideoExportRequest,
    VideoOptions, captions, export_file_name,
    project::{composition_snapshot, document_json},
    request::write_text,
};
use pm_kernel::Published;
use serde_json::{Map, Value, json};
use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

/// The open projects, as the embedder holds them.
pub trait Projects: Send + Sync {
    /// The project as it is now; an export keeps this one.
    fn published(&self, project: &str) -> Option<Arc<Published>>;
    /// Writes the project with its media and extensions to `path`, a file that
    /// is not there yet.
    fn write_file(&self, project: &str, document: u64, path: &Path) -> Result<Value>;
    /// Whether `options` are ones a render takes, saying what is wrong.
    fn check(&self, options: &Value) -> Result<()>;
}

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

/// Where an export goes and what it is called, from the path and the options.
struct Place {
    folder: Option<PathBuf>,
    name: Option<String>,
}
impl Place {
    /// A path is a folder, or a file whose name and ending say the rest:
    /// `options` gets the name and format it settles.
    fn of(path: Option<&Path>, options: &mut Map<String, Value>) -> Result<Self> {
        let mut folder = None;
        if let Some(path) = path {
            if !path.is_absolute() {
                return Err(Error::invalid(
                    "An export's path is absolute, or starts with ~/.",
                ));
            }
            let named = format_of(path);
            let asked = options.get("format").and_then(Value::as_str);
            if path.is_dir() && asked != Some("png-sequence") {
                folder = Some(path.to_owned());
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
        let name = options.get("name").and_then(Value::as_str).map(str::to_owned);
        Ok(Self { folder, name })
    }
}

/// Starts, lists and finds exports. The jobs and the renderer are the ones
/// agents use, so every export stands in the same line.
pub struct Service {
    jobs: Arc<ExportJobs>,
    child: Arc<dyn ExportChild>,
    projects: Arc<dyn Projects>,
    /// Where exports go that name no place.
    folder: PathBuf,
}
impl Service {
    pub fn new(
        jobs: Arc<ExportJobs>,
        child: Arc<dyn ExportChild>,
        projects: Arc<dyn Projects>,
        folder: PathBuf,
    ) -> Self {
        Self { jobs, child, projects, folder }
    }

    /// Any export by its id.
    pub fn find(&self, id: &str) -> Result<Pending> {
        self.jobs.get(id)
    }

    /// The exports of `project`, oldest first.
    pub fn list(&self, project: &str) -> Result<Vec<Value>> {
        self.jobs.list(project)
    }

    /// Starts an export and answers its status; a render goes on by itself, in
    /// line behind any that runs.
    pub fn start(&self, ask: Ask) -> Result<Value> {
        let mut options = match ask.options {
            Value::Object(options) => options,
            Value::Null => Default::default(),
            _ => return Err(Error::invalid("exports.start takes an object of options.")),
        };
        options.remove("path");
        options.retain(|_, value| !value.is_null());
        let place = Place::of(ask.path.as_deref(), &mut options)?;
        let folder = place.folder.unwrap_or_else(|| self.folder.clone());
        let composition = options.remove("composition");
        let format = options
            .get("format")
            .and_then(Value::as_str)
            .unwrap_or("mp4")
            .to_owned();

        let mut published = self
            .projects
            .published(&ask.project)
            .filter(|p| p.snapshot.doc_id == ask.document)
            .ok_or_else(|| Error::conflict("The project was closed before the export started"))?;
        if let Some(composition) = composition.as_ref().filter(|c| !c.is_null()) {
            let id = composition
                .as_str()
                .filter(|s| !s.is_empty())
                .ok_or_else(|| Error::invalid("composition is a composition's id."))?;
            let targeted = composition_snapshot(&published.snapshot, id)?;
            Arc::make_mut(&mut published).snapshot = targeted;
        }
        if !WRITTEN.contains(&format.as_str()) {
            return self.render(&ask.project, published, Value::Object(options), folder, ask.by);
        }
        std::fs::create_dir_all(&folder)?;
        let document = document_json(&published.snapshot)?;
        let result = if format == "pmv" {
            // It always takes a name of its own: the file there may be a
            // project someone works in.
            let name = place.name.as_deref().or(document["name"].as_str());
            let name = export_file_name(&folder, name.unwrap_or("Project"), "pmv", false);
            self.project_file(&ask.project, ask.document, &folder.join(name))?
        } else {
            self.captions_file(&document, &options, &format, place.name, &folder)?
        };
        let name = Path::new(result["path"].as_str().unwrap_or_default())
            .file_stem()
            .map(|n| n.to_string_lossy().into_owned());
        let about = json!({"name": name, "format": format, "by": ask.by});
        self.jobs
            .settled(&ask.project, ask.document, self.child.clone(), about, result)?
            .described()
    }

    fn render(
        &self,
        project: &str,
        published: Arc<Published>,
        options: Value,
        directory: PathBuf,
        by: String,
    ) -> Result<Value> {
        self.projects.check(&options)?;
        if options.get("jobId").is_some() {
            return Err(Error::invalid(
                "Read a started export with exports.status(id).",
            ));
        }
        let request = VideoExportRequest {
            options: VideoOptions::parse(&options)?,
            snapshot: FrozenProject {
                project_id: project.to_owned(),
                document_id: published.snapshot.doc_id,
                revision: published.revision(),
                project: Arc::new(document_json(&published.snapshot)?),
            },
            publication: Some(published),
            cancel: Arc::default(),
            directory,
            by,
        };
        self.jobs.enqueue(request, self.child.clone())?.described()
    }

    fn project_file(&self, project: &str, document: u64, path: &Path) -> Result<Value> {
        let mut result = self.projects.write_file(project, document, path)?;
        result["path"] = json!(path);
        result["bytes"] = json!(std::fs::metadata(path)?.len());
        Ok(result)
    }

    /// A captions layer as a subtitle file: the layer named, or the top one.
    fn captions_file(
        &self,
        document: &Value,
        options: &Map<String, Value>,
        format: &str,
        name: Option<String>,
        folder: &Path,
    ) -> Result<Value> {
        let named = options.get("layers").and_then(|l| l.get(0)).and_then(Value::as_str);
        let layer = match named {
            Some(id) => id,
            None => document["layers"]
                .as_array()
                .into_iter()
                .flatten()
                .find(|l| l["type"] == "captions" && l["on"] != false)
                .and_then(|l| l["id"].as_str())
                .ok_or_else(|| Error::invalid("This composition has no captions to export."))?,
        };
        let mut args = json!({"layerId": layer, "format": format});
        if let Some(rules) = options.get("captionRules") {
            args["rules"] = rules.clone();
        }
        let mut result = captions::export(document, &args, self.child.as_ref(), folder)?;
        let name = name
            .or_else(|| document["name"].as_str().map(str::to_owned))
            .unwrap_or_else(|| "Captions".into());
        let replace = options.get("replace") == Some(&json!(true));
        let path = folder.join(export_file_name(folder, &name, format, replace));
        let text = result["text"].as_str().unwrap_or_default().to_owned();
        write_text(&path, &text, replace)?;
        result["path"] = json!(path);
        result["bytes"] = json!(text.len());
        if let Some(result) = result.as_object_mut() {
            result.remove("text");
        }
        Ok(result)
    }
}
