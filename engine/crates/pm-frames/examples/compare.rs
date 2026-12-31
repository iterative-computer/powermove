//! How far the same frames drawn three ways are apart:
//!
//! ```text
//! compare <root> <sheet.png> [rows]
//! ```
//!
//! `<root>/mac`, `/portable` and `/linux` hold `<project>/<time>.rgba32f`
//! (`pm-frames --floats`; `portable` with `--portable`: naga's shaders and
//! `text.lines` in place of fonts) and the PNG beside it. Prints a line per
//! frame, the farthest from the Mac first, and draws the first `rows` as a
//! sheet: Mac, portable, Linux, and where Linux differs from the Mac, 32
//! times as strong.

use std::path::Path;

use image::{Rgba, RgbaImage, imageops};

const CELL: u32 = 320;

/// The frame's color as 8-bit steps apart: the largest, the mean square's
/// root, and the share of pixels more than one step off.
#[derive(Clone, Copy, Debug)]
struct Apart {
    max: f32,
    rms: f64,
    share: f64,
}

fn apart(a: &[f32], b: &[f32]) -> Apart {
    let (mut max, mut sum, mut over) = (0f32, 0f64, 0usize);
    for (p, q) in a.chunks_exact(4).zip(b.chunks_exact(4)) {
        let mut worst = 0f32;
        for c in 0..3 {
            // A picture ends at black and white; a value missing on one side counts in full.
            let (x, y) = (p[c].clamp(0.0, 1.0), q[c].clamp(0.0, 1.0));
            let d = if x.is_nan() != y.is_nan() { 255.0 } else { (x - y).abs() * 255.0 };
            worst = worst.max(d);
            sum += f64::from(if d.is_nan() { 0.0 } else { d }).powi(2);
        }
        max = max.max(worst);
        over += usize::from(worst > 1.0);
    }
    let pixels = (a.len() / 4).max(1) as f64;
    Apart {
        max,
        rms: (sum / (pixels * 3.0)).sqrt(),
        share: over as f64 / pixels,
    }
}

fn floats(path: &Path) -> Option<Vec<f32>> {
    let bytes = std::fs::read(path).ok()?;
    let floats = bytes.chunks_exact(4);
    Some(floats.map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect())
}

struct Row {
    frame: String,
    portable: Option<Apart>,
    linux: Option<Apart>,
    between: Option<Apart>,
}

fn rows(root: &Path) -> std::io::Result<Vec<Row>> {
    let mut out = vec![];
    for project in std::fs::read_dir(root.join("mac"))? {
        let project = project?;
        if !project.path().is_dir() {
            continue;
        }
        for file in std::fs::read_dir(project.path())? {
            let path = file?.path();
            if path.extension().is_none_or(|e| e != "rgba32f") {
                continue;
            }
            let frame = format!(
                "{}/{}",
                project.file_name().to_string_lossy(),
                path.file_stem().unwrap_or_default().to_string_lossy()
            );
            let of = |way: &str| floats(&root.join(way).join(format!("{frame}.rgba32f")));
            let Some(mac) = of("mac") else { continue };
            let same = |v: &Vec<f32>| v.len() == mac.len();
            let (portable, linux) = (of("portable").filter(same), of("linux").filter(same));
            out.push(Row {
                portable: portable.as_ref().map(|p| apart(&mac, p)),
                linux: linux.as_ref().map(|l| apart(&mac, l)),
                between: portable.as_ref().zip(linux.as_ref()).map(|(p, l)| apart(p, l)),
                frame,
            });
        }
    }
    Ok(out)
}

/// The picture in a cell, its shape kept.
fn cell(image: &RgbaImage) -> RgbaImage {
    let scale = f64::from(CELL) / f64::from(image.width().max(image.height()));
    let side = |v: u32| ((f64::from(v) * scale).round() as u32).max(1);
    imageops::thumbnail(image, side(image.width()), side(image.height()))
}

fn sheet(root: &Path, rows: &[Row]) -> RgbaImage {
    let grey = Rgba([64, 64, 64, 255]);
    let mut out = RgbaImage::from_pixel(4 * (CELL + 8), rows.len() as u32 * (CELL + 8), grey);
    for (n, row) in rows.iter().enumerate() {
        let open = |way: &str| {
            let path = root.join(way).join(format!("{}.png", row.frame));
            image::open(path).ok().map(|i| i.to_rgba8())
        };
        let (mac, linux) = (open("mac"), open("linux"));
        let off = mac.as_ref().zip(linux.as_ref()).map(|(a, b)| {
            RgbaImage::from_fn(a.width(), a.height(), |x, y| {
                let (p, q) = (a.get_pixel(x, y), b.get_pixel_checked(x, y));
                let d = |c: usize| q.map_or(255, |q| p[c].abs_diff(q[c]).saturating_mul(32));
                Rgba([d(0), d(1), d(2), 255])
            })
        });
        for (column, image) in [mac, open("portable"), linux, off].iter().enumerate() {
            if let Some(image) = image {
                let (x, y) = (column as u32 * (CELL + 8), n as u32 * (CELL + 8));
                imageops::replace(&mut out, &cell(image), i64::from(x), i64::from(y));
            }
        }
    }
    out
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [root, to, count @ ..] = args.as_slice() else {
        return Err("compare <root> <sheet.png> [rows]".into());
    };
    let count = count.first().map_or(Ok(12), |c| c.parse::<usize>())?;
    let root = Path::new(root);
    let mut rows = rows(root)?;
    let far = |r: &Row| r.linux.or(r.portable).map_or(f64::MAX, |a| a.rms);
    rows.sort_by(|a, b| far(b).total_cmp(&far(a)).then_with(|| a.frame.cmp(&b.frame)));
    let show = |a: Option<Apart>| match a {
        Some(a) => format!("{:6.1} {:7.3} {:6.2}%", a.max, a.rms, a.share * 100.0),
        None => format!("{:>23}", "none"),
    };
    println!("largest step, root mean square, pixels over one step (8-bit steps)");
    println!("{:23} | {:23} | {:23} |", "Mac to Linux", "Mac to portable", "portable to Linux");
    for r in &rows {
        println!("{} | {} | {} | {}", show(r.linux), show(r.portable), show(r.between), r.frame);
    }
    rows.truncate(count);
    sheet(root, &rows).save(to)?;
    Ok(())
}
