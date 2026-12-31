//! `pm-frames <folder> <out> [--floats] [--portable] <seconds>...`: a PNG for
//! each time, named by it. Exits 3, naming what it is, when something in the
//! project cannot be drawn here.
//!
//! `pm-frames --lay-out <folder>`, on a Mac: writes the folder's `text.lines`,
//! which a machine without fonts draws the text from.

use std::path::Path;
use std::process::ExitCode;

use pm_frames::{Frames, Stop};
use pm_render::Renderer;

/// The Mac's own fonts, as `pm-cli` gives them to a renderer.
#[cfg(target_os = "macos")]
#[path = "../../pm-cli/src/fonts.rs"]
#[allow(dead_code)]
mod fonts;

const USAGE: &str = "pm-frames <folder> <out> [--floats] [--portable] <seconds>... | pm-frames --lay-out <folder>";

#[cfg(target_os = "macos")]
fn mac_fonts() -> Result<Box<dyn pm_render::text::TextFonts>, Stop> {
    fonts::registry_fonts(fonts::DEFAULT_UI_SCALE)
        .ok_or_else(|| Stop::Failed("the font registry did not start".into()))
}

/// `portable` draws as a machine without Metal and fonts does, for comparing
/// the two on a Mac.
fn renderer(folder: &Path, portable: bool) -> Result<Renderer, Stop> {
    let gpu = if portable {
        pm_gpu::Gpu::without_msl("pm-frames")
    } else {
        pm_gpu::Gpu::new("pm-frames")
    }
    .map_err(|e| Stop::Failed(e.to_string()))?;
    eprintln!("{} ({:?})", gpu.info.name, gpu.info.backend);
    let mut renderer = Renderer::new(gpu.device, gpu.queue);
    #[cfg(target_os = "macos")]
    if !portable {
        renderer.set_text_fonts(Some(mac_fonts()?));
        return Ok(renderer);
    }
    renderer.set_text_fonts(pm_frames::sent_text(folder)?);
    Ok(renderer)
}

fn write_png(path: &Path, width: u32, height: u32, rgba: &[u8]) -> Result<(), String> {
    let file = std::fs::File::create(path).map_err(|e| e.to_string())?;
    let mut e = png::Encoder::new(std::io::BufWriter::new(file), width, height);
    e.set_color(png::ColorType::Rgba);
    e.set_depth(png::BitDepth::Eight);
    e.write_header()
        .and_then(|mut w| w.write_image_data(rgba))
        .map_err(|e| e.to_string())
}

fn run(args: &[String]) -> Result<(), Stop> {
    let (flags, rest): (Vec<_>, Vec<_>) = args.iter().partition(|a| a.starts_with("--"));
    let has = |name: &str| flags.iter().any(|f| *f == name);
    let io = |path: &Path, e: String| Stop::Failed(format!("{}: {e}", path.display()));
    #[cfg(target_os = "macos")]
    if let ([flag], [folder]) = (flags.as_slice(), rest.as_slice())
        && *flag == "--lay-out"
    {
        let folder = Path::new(folder);
        let text = Frames::open(folder, renderer(folder, false)?)?.lay_out_text(mac_fonts()?)?;
        let path = folder.join("text.lines");
        return std::fs::write(&path, text).map_err(|e| io(&path, e.to_string()));
    }
    let [folder, out, times @ ..] = rest.as_slice() else {
        return Err(Stop::Folder(USAGE.into()));
    };
    if let Some(unknown) = flags
        .iter()
        .find(|f| !["--floats", "--portable"].contains(&f.as_str()))
    {
        return Err(Stop::Folder(format!("{unknown}? {USAGE}")));
    }
    let (folder, out) = (Path::new(folder), Path::new(out));
    let mut frames = Frames::open(folder, renderer(folder, has("--portable"))?)?;
    std::fs::create_dir_all(out).map_err(|e| io(out, e.to_string()))?;
    for time in times {
        let seconds = time
            .parse::<f64>()
            .map_err(|_| Stop::Folder(format!("{time:?} is not a time. {USAGE}")))?;
        let started = std::time::Instant::now();
        let frame = frames.draw(seconds)?;
        let drawn = started.elapsed();
        let rgba = pm_export::raster::encode_rgba8_f32(
            &frame.rgba,
            pm_protocol::snapshot::SnapshotPixels::Opaque,
        );
        let path = out.join(format!("{time}.png"));
        write_png(&path, frame.width, frame.height, &rgba).map_err(|e| io(&path, e))?;
        if has("--floats") {
            let path = out.join(format!("{time}.rgba32f"));
            let bytes: Vec<u8> = frame.rgba.iter().flat_map(|v| v.to_le_bytes()).collect();
            std::fs::write(&path, bytes).map_err(|e| io(&path, e.to_string()))?;
        }
        println!(
            "{time} s: {}x{} in {:.0} ms",
            frame.width,
            frame.height,
            drawn.as_secs_f64() * 1e3
        );
    }
    Ok(())
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(stop) => {
            eprintln!("pm-frames: {stop}");
            match stop {
                Stop::CannotDraw(_) => ExitCode::from(3),
                _ => ExitCode::FAILURE,
            }
        }
    }
}
