//! A render someone else asked for, drawn on this Mac. A second copy of this
//! program without a window does it, whose profile is the folder the request
//! was set out in (`pm_cloud_client::shared::render`): it has that version of
//! the project, what ran on the asker's screen, and nothing of this person's.
use anyhow::{Context as _, Result as AnyResult};
use pm_cloud_client::{
    Error, Result,
    shared::render::Renderer,
    wire::{
        Sha256,
        renders::{RenderFailure, RenderRequest, Running},
    },
};
use pm_compat_runner::store_install;
use pm_protocol::priority::{Container, ExportFormat, ExportSettings, JobState};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::{BufRead as _, BufReader, Write as _},
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

/// The flag of the copy that draws; its profile is given with `--profile`.
pub(crate) const FLAG: &str = "--draw-request";
const ORDER: &str = "order.json";

/// What the copy is to draw.
#[derive(Serialize, Deserialize)]
struct Order {
    file: PathBuf,
    comp: String,
    settings: ExportSettings,
    /// Of the Store's: repository, extension and release.
    store: Vec<(String, String, String)>,
    video: PathBuf,
}
/// What it says, a line each; one that ends without a last word failed.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
enum Said {
    /// 0 to 1.
    Drawn(f64),
    Done,
    Failed(RenderFailure, String),
}

/// Draws the accepted `request` and sends the video to its project, telling
/// `saw` how much is drawn; false stops it. What stands in the way is told to
/// whoever asked. The same again goes on with one that was cut short.
pub(crate) fn deliver(
    renderer: &Renderer<'_>,
    request: &RenderRequest,
    saw: &dyn Fn(f64) -> bool,
) -> Result<RenderRequest> {
    let folder = renderer.profile.join("renders").join(request.id.as_str());
    let ready = folder.join("ready");
    if !ready.is_file() {
        let _ = fs::remove_dir_all(&folder);
        let drawn = draw(renderer, request, &folder, saw);
        if let Err(trouble) = drawn {
            let _ = fs::remove_dir_all(&folder);
            let Trouble::Failed(reason, media, why) = trouble else {
                return Err(Error::Stopped);
            };
            let project = &renderer.project.id;
            let told = renderer.cloud.fail_render(project, &request.id, reason, &media);
            return Err(told.err().unwrap_or(Error::Here(why)));
        }
    }
    let order: Order = (fs::read(folder.join(ORDER)).ok())
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .ok_or_else(|| Error::Here("The finished render can’t be read.".into()))?;
    let done = renderer.finish(request, &order.video)?;
    let _ = fs::remove_dir_all(&folder);
    Ok(done)
}
enum Trouble {
    Stopped,
    Failed(RenderFailure, Vec<Sha256>, String),
}
impl From<std::io::Error> for Trouble {
    fn from(error: std::io::Error) -> Self {
        let reason = match error.kind() {
            std::io::ErrorKind::StorageFull => RenderFailure::DiskFull,
            _ => RenderFailure::Failed,
        };
        Self::Failed(reason, vec![], format!("The render failed: {error}"))
    }
}
fn draw(
    renderer: &Renderer<'_>,
    request: &RenderRequest,
    folder: &Path,
    saw: &dyn Fn(f64) -> bool,
) -> std::result::Result<(), Trouble> {
    let failed = |reason, why: String| Trouble::Failed(reason, vec![], why);
    let out = (renderer.set_out(request, folder))
        .map_err(|error| failed(RenderFailure::Failed, error.to_string()))?;
    if !out.missing.is_empty() {
        let names: Vec<_> = out.missing.iter().map(|file| format!("“{}”", file.name)).collect();
        let why = format!("Some of the project’s files aren’t there: {}.", names.join(", "));
        let media = out.missing.into_iter().map(|file| file.sha256).collect();
        return Err(Trouble::Failed(RenderFailure::FilesMissing, media, why));
    }
    let store = out.store.into_iter().filter_map(|running| match running {
        Running::Store {
            id,
            extension_id,
            release,
            ..
        } => {
            let repo = id.strip_prefix("store:")?.to_owned();
            Some((repo, extension_id.to_string(), release.to_string()))
        }
        Running::Version { .. } => None,
    });
    let name = pm_mcp::services::export_file_name(
        folder,
        &renderer.project.name,
        extension(&request.settings.format),
        true,
    );
    let order = Order {
        file: out.file,
        comp: request.comp.clone(),
        settings: request.settings.clone(),
        store: store.collect(),
        video: folder.join(name),
    };
    let bytes = serde_json::to_vec(&order).map_err(std::io::Error::from)?;
    fs::write(folder.join(ORDER), bytes)?;

    let mut child = Command::new(std::env::current_exe()?)
        .args([FLAG, "--profile"])
        .arg(folder)
        // Open while this program is here ([`end_with_parent`]).
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    let said = BufReader::new(child.stdout.take().expect("piped")).lines();
    let mut end = None;
    for said in said.map_while(|line| line.ok()).filter_map(|line| serde_json::from_str(&line).ok()) {
        match said {
            Said::Drawn(share) if !saw(share) => {
                end = Some(Err(Trouble::Stopped));
                let _ = child.kill();
                break;
            }
            Said::Drawn(_) => {}
            Said::Done => end = Some(Ok(())),
            Said::Failed(reason, why) => end = Some(Err(failed(reason, why))),
        }
    }
    child.wait()?;
    end.unwrap_or_else(|| Err(failed(RenderFailure::Stopped, "The render stopped by itself.".into())))?;
    fs::write(folder.join("ready"), [])?;
    Ok(())
}
fn extension(format: &ExportFormat) -> &'static str {
    match format {
        ExportFormat::ProRes { .. } => "mov",
        ExportFormat::Hevc { container: Container::Mov, .. } => "mov",
        ExportFormat::H264 | ExportFormat::Hevc { .. } => "mp4",
        ExportFormat::Webm { .. } => "webm",
        ExportFormat::PngSequence { .. } | ExportFormat::PngStill { .. } => "png",
    }
}

/// The copy that draws, on the main thread.
pub(crate) fn host(profile: PathBuf) -> AnyResult<()> {
    end_with_parent();
    crate::mcp_extensions::run(move |fonts| {
        tell(&match order(&profile, fonts) {
            Ok(()) => Said::Done,
            Err((reason, why)) => Said::Failed(reason, format!("{why:#}")),
        });
        Ok(())
    })
}
/// Whoever started it holds its input open for as long as it is there.
fn end_with_parent() {
    std::thread::spawn(|| {
        let _ = std::io::copy(&mut std::io::stdin().lock(), &mut std::io::sink());
        std::process::exit(1);
    });
}
fn tell(said: &Said) {
    let mut out = std::io::stdout().lock();
    let _ = serde_json::to_writer(&mut out, said);
    let _ = out.write_all(b"\n").and_then(|()| out.flush());
}
fn order(
    profile: &Path,
    fonts: pm_render::text::host::RenderFonts,
) -> std::result::Result<(), (RenderFailure, anyhow::Error)> {
    let failed = |error: anyhow::Error| (RenderFailure::Failed, error);
    let missing = |error: anyhow::Error| (RenderFailure::ExtensionMissing, error);
    let read = || -> AnyResult<Order> {
        Ok(serde_json::from_slice(&fs::read(profile.join(ORDER))?)?)
    };
    let order = read().map_err(failed)?;
    let actor = pm_kernel::KernelActor::spawn(pm_kernel::KernelConfig {
        journal_root: Some(profile.join("journals")),
        project_files: Some(crate::mcp_services::project_files(profile)),
        text: Some(crate::text_host::text_host(&fonts)),
        fonts: Some(crate::text_host::project_font_host(&fonts, profile)),
        ..Default::default()
    });
    let host = crate::mcp::Host::new(actor.handle(), profile.to_owned());
    crate::mcp::attach(&host.kernel, profile).map_err(failed)?;
    if !order.store.is_empty() {
        let source = (store_install::source().ok().flatten())
            .context("This build can’t install extensions from the Store.")
            .map_err(missing)?;
        for (repo, extension, release) in &order.store {
            store_install::install_release(&source, &host.kernel, profile, "native", repo, extension, release)
                .with_context(|| format!("“{extension}” can’t be installed from the Store"))
                .map_err(missing)?;
        }
    }
    let id = crate::session::stable_id(&order.file);
    let source = pm_kernel::session::SessionSource::File(order.file);
    host.open(id.clone(), source).map_err(|error| failed(error.into()))?;
    let kernel = host.kernel.clone();
    let tools = crate::mcp::Tools::new(host, profile.join("exports"));
    let jobs = crate::mcp_services::connect_engine(&tools, Default::default(), Default::default())
        .map_err(failed)?;
    let published = kernel.published(&id).context("The project was closed.").map_err(failed)?;
    if let Some(look) = crate::text_host::project_fonts().map(|fonts| fonts.report(published.snapshot.doc_id))
        && let Some(font) = look.fonts.first()
    {
        let why = anyhow::anyhow!("The font {} {} isn’t on this Mac.", font.family, font.style);
        return Err((RenderFailure::FontsMissing, why));
    }
    let (handle, likely) = jobs.request(&published, &order.comp, order.settings, order.video)?;
    let mut seen = handle.status();
    while !matches!(seen.state, JobState::Done | JobState::Failed | JobState::Cancelled) {
        tell(&Said::Drawn(seen.progress));
        seen = handle.next_status(&seen);
    }
    let ended = handle.wait().map_err(failed)?;
    if ended.state != JobState::Done {
        let why = ended.error.map_or("The render failed.".into(), |error| error.message);
        return Err((likely, anyhow::anyhow!(why)));
    }
    actor.shutdown();
    Ok(())
}
