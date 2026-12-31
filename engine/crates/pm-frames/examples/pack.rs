//! Folders for `pm-frames`, from the parity captures or a project file:
//!
//! ```text
//! pack <capture> <out>
//! pack <project.pmv> <out> <seconds>...
//! ```
//!
//! Each project becomes `<out>/<name>/`, with the times to draw in
//! `times.txt`, each the start of one of the export's frames. Its media is
//! linked, not copied; text in an SVG becomes shapes. `pm-frames --lay-out`
//! adds the text.

use std::path::Path;

#[path = "../../pm-cli/src/corpus.rs"]
#[allow(dead_code)]
mod corpus;

type Result<T, E = String> = std::result::Result<T, E>;

fn write(path: &Path, bytes: &[u8]) -> Result<()> {
    std::fs::write(path, bytes).map_err(|e| format!("{}: {e}", path.display()))
}

fn start(out: &Path) -> Result<()> {
    std::fs::create_dir_all(out).map_err(|e| format!("{}: {e}", out.display()))
}

/// An SVG with its text as shapes; `None` for every other file.
fn svg_shapes(path: &Path) -> Result<Option<Vec<u8>>> {
    let named = |e: String| format!("{}: {e}", path.display());
    let bytes = std::fs::read(path).map_err(|e| named(e.to_string()))?;
    let head = String::from_utf8_lossy(&bytes[..bytes.len().min(4096)]);
    if !head.trim_start_matches('\u{feff}').trim_start().starts_with('<') || !head.contains("<svg") {
        return Ok(None);
    }
    pm_vector::render::svg::SvgDocument::text_as_shapes(&bytes).map_err(|e| named(e.to_string()))
}

/// The export's frame (30 a second) nearest to `seconds`: only those have
/// their text laid out.
fn on_a_frame(seconds: f64) -> String {
    ((seconds * 30.0).round() / 30.0).to_string()
}

/// `media.json` for `media`, each file hard-linked or copied in.
fn media<'a>(out: &Path, media: impl Iterator<Item = (&'a String, &'a Path)>) -> Result<()> {
    let mut names = serde_json::Map::new();
    for (n, (asset, path)) in media.enumerate() {
        let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("bin");
        let name = format!("{n}.{ext}");
        let to = out.join(&name);
        let _ = std::fs::remove_file(&to);
        names.insert(asset.clone(), name.into());
        if let Some(shapes) = svg_shapes(path)? {
            write(&to, &shapes)?;
            continue;
        }
        std::fs::hard_link(path, &to)
            .or_else(|_| std::fs::copy(path, &to).map(drop))
            .map_err(|e| format!("{}: {e}", path.display()))?;
    }
    write(
        &out.join("media.json"),
        serde_json::Value::Object(names).to_string().as_bytes(),
    )
}

fn capture(capture: &Path, out: &Path) -> Result<()> {
    let mut dirs = corpus::projects(capture);
    dirs.extend(corpus::real_projects(capture));
    for dir in dirs {
        let project = corpus::load_project(capture, &dir)?;
        if !project.missing_media.is_empty() {
            eprintln!("{}: missing {}", project.name, project.missing_media.join(", "));
        }
        let out = out.join(project.name.replace('/', "-"));
        start(&out)?;
        let loaded = std::fs::read(dir.join("loaded.json")).map_err(|e| e.to_string())?;
        write(&out.join("project.json"), &loaded)?;
        let files = project.media.paths.iter();
        media(&out, files.map(|(a, p)| (a, p.as_path())))?;
        let mut times: Vec<String> = project.samples.iter().map(|s| on_a_frame(s.time)).collect();
        times.dedup();
        write(&out.join("times.txt"), times.join(" ").as_bytes())?;
    }
    Ok(())
}

fn project(file: &Path, out: &Path, times: &[String]) -> Result<()> {
    let bytes = std::fs::read(file).map_err(|e| format!("{}: {e}", file.display()))?;
    let container = pm_model::container::read_container_bytes(&bytes, Default::default())
        .map_err(|e| e.to_string())?;
    let name = file.file_stem().and_then(|n| n.to_str()).unwrap_or("project");
    let out = out.join(name);
    start(&out)?;
    let project = container.project();
    write(
        &out.join("project.json"),
        pm_model::json::to_canonical_string(project).as_bytes(),
    )?;
    let unpacked = out.join("unpacked");
    start(&unpacked)?;
    let mut paths = std::collections::BTreeMap::new();
    for (n, record) in container.media.iter().enumerate() {
        let Some(data) = container.media_bytes(&bytes, record) else {
            continue;
        };
        let kind = record.media_type.to_string_lossy();
        let ext = match kind.rsplit(['/', '+']).next().unwrap_or("bin") {
            "quicktime" => "mov",
            "jpeg" => "jpg",
            "xml" => "svg",
            other => other,
        };
        let path = unpacked.join(format!("{n}.{ext}"));
        write(&path, data)?;
        paths.insert(record.id.to_string_lossy(), path);
    }
    if let Some(pm_model::Value::Object(assets)) = corpus::member(project, "assets") {
        for (id, record) in assets.iter() {
            let id = id.to_string_lossy();
            if let Some(source) = corpus::string(corpus::member(record, "sourcePath"))
                && Path::new(&source).is_file()
            {
                paths.entry(id).or_insert(source.into());
            }
        }
    }
    media(&out, paths.iter().map(|(a, p)| (a, p.as_path())))?;
    std::fs::remove_dir_all(&unpacked).map_err(|e| e.to_string())?;
    let times: Result<Vec<String>> = times
        .iter()
        .map(|t| t.parse().map(on_a_frame).map_err(|_| format!("{t:?} is not a time")))
        .collect();
    write(&out.join("times.txt"), times?.join(" ").as_bytes())
}

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [from, out, times @ ..] = args.as_slice() else {
        return Err("pack <capture | project.pmv> <out> [seconds]...".into());
    };
    let (from, out) = (Path::new(from), Path::new(out));
    if from.is_dir() {
        capture(from, out)
    } else {
        project(from, out, times)
    }
}
