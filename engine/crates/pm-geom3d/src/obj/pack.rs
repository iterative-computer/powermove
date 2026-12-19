//! `prepareModelImport`: a user-selected OBJ with its MTL and image files
//! becomes one portable GLB. No sibling file is read implicitly and no URL
//! from the model source is fetched.
//!
//! The GLB is what three.js r180's `GLTFExporter` writes for the
//! `OBJLoader` group after the app's material conversion: Phong materials
//! become standard ones (double-sided, metalness 0, roughness
//! `clamp(√(2 / (Ns + 2)), 0.02, 1)`, unnamed), a bump map without a normal
//! map becomes a normal map, line and point materials keep their copied
//! basic parameters, images are flipped for glTF's top-left origin and
//! stored as PNG, and multi-material objects get per-group indices.

use super::loader::{self, Phong};
use crate::js;
use crate::model_import::{Error, Result};
use std::collections::HashMap;

/// A selected file: its name, MIME type (`File.type`, may be empty), and bytes.
#[derive(Clone, Debug)]
pub struct ImportFile {
    pub name: String,
    pub mime: String,
    pub bytes: Vec<u8>,
}

/// What the import stores.
#[derive(Clone, Debug, PartialEq)]
pub enum Prepared {
    /// The model file as chosen (glTF, GLB, or a lone OBJ for a mesh layer).
    Unchanged(usize),
    /// The packed bundle, named after the OBJ with a `.glb` extension.
    Glb { name: String, bytes: Vec<u8> },
}

const MAX_FILES: usize = 128;

fn err<T>(m: impl Into<String>) -> Result<T> {
    Err(Error(m.into()))
}

fn ends_with_ci(name: &str, exts: &[&str]) -> bool {
    let lower = name.to_ascii_lowercase();
    exts.iter().any(|e| lower.ends_with(e))
}

/// `leaf(path)`: the lowercased last path segment, percent-decoded.
fn leaf(path: &str) -> Result<String> {
    let decoded = js::decode_uri_component(path).ok_or_else(|| Error("URI malformed".into()))?;
    let decoded = decoded.replace('\\', "/");
    Ok(decoded.rsplit('/').next().unwrap_or("").to_lowercase())
}

/// Blob.text(): UTF-8 with replacement, a leading BOM removed.
fn text(bytes: &[u8]) -> String {
    let s = String::from_utf8_lossy(bytes);
    s.strip_prefix('\u{FEFF}').unwrap_or(&s).to_string()
}

fn is_image(f: &ImportFile) -> bool {
    matches!(f.mime.as_str(), "image/png" | "image/jpeg" | "image/webp")
        || ends_with_ci(&f.name, &[".png", ".jpg", ".jpeg", ".webp"])
}

/// Central differences on the image after the importer applies its size limit.
pub fn bump_normal_map(src: &image::RgbaImage, strength: f64) -> image::RgbaImage {
    let (w, h) = src.dimensions();
    let (wi, hi) = (i64::from(w), i64::from(h));
    let sample = |x: i64, y: i64| -> f64 {
        let p = src.get_pixel(
            (((x + wi) % wi) as u32).min(w - 1),
            (((y + hi) % hi) as u32).min(h - 1),
        );
        (f64::from(p[0]) + f64::from(p[1]) + f64::from(p[2])) / 765.0
    };
    let mut out = image::RgbaImage::new(w, h);
    for y in 0..hi {
        for x in 0..wi {
            let v = [
                (sample(x - 1, y) - sample(x + 1, y)) * strength,
                (sample(x, y - 1) - sample(x, y + 1)) * strength,
                1.0,
            ];
            // Vector3.normalize(): divideScalar(length || 1) as a reciprocal multiply.
            let len = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
            let s = 1.0 / if len == 0.0 || len.is_nan() { 1.0 } else { len };
            let n = v.map(|c| c * s);
            out.put_pixel(
                x as u32,
                y as u32,
                image::Rgba([
                    js::u8_clamp((n[0] * 0.5 + 0.5) * 255.0),
                    js::u8_clamp((n[1] * 0.5 + 0.5) * 255.0),
                    js::u8_clamp((n[2] * 0.5 + 0.5) * 255.0),
                    255,
                ]),
            );
        }
    }
    out
}

/// Float32BufferAttribute: f64 values stored as f32, `N` per item.
pub fn items<const N: usize>(flat: &[f64]) -> Vec<[f32; N]> {
    flat.chunks_exact(N)
        .map(|c| std::array::from_fn(|i| c[i] as f32))
        .collect()
}

/// GLTFExporter's normal check: when any normal is more than 0.0005 from
/// unit length, every normal is normalized ((1, 0, 0) for zero).
pub fn export_normals(normals: Vec<[f32; 3]>) -> Vec<[f32; 3]> {
    let len = |v: &[f32; 3]| {
        let [x, y, z] = v.map(f64::from);
        (x * x + y * y + z * z).sqrt()
    };
    if normals.iter().all(|v| (len(v) - 1.0).abs() <= 0.0005) {
        return normals;
    }
    normals
        .iter()
        .map(|v| {
            let d = v.map(f64::from);
            if d == [0.0; 3] {
                [1.0, 0.0, 0.0]
            } else {
                let l = len(v);
                let s = 1.0 / if l == 0.0 || l.is_nan() { 1.0 } else { l };
                d.map(|c| (c * s) as f32)
            }
        })
        .collect()
}

/// A lone model passes through. Bundles have validated geometry and resolved textures.
pub enum Selection {
    Unchanged(usize),
    Bundle(Bundle),
}

pub struct Bundle {
    pub model: usize,
    pub objects: Vec<loader::Object>,
    pub phongs: Vec<Phong>,
    pub texture_files: HashMap<String, usize>,
    pub decoded: HashMap<usize, image::RgbaImage>,
}

pub fn select(
    files: &[ImportFile],
    max_mib: usize,
    decode: fn(&[u8]) -> Option<image::RgbaImage>,
) -> Result<Selection> {
    if files.is_empty() || files.len() > MAX_FILES {
        return err("Choose a model and its material/texture files");
    }
    if files.iter().map(|f| f.bytes.len()).sum::<usize>() > max_mib * 1024 * 1024 {
        return err(format!(
            "Model files must be smaller than {max_mib} MB in total"
        ));
    }
    let models: Vec<usize> = (0..files.len())
        .filter(|&i| ends_with_ci(&files[i].name, &[".obj", ".glb", ".gltf"]))
        .collect();
    if models.len() != 1 {
        return err("Choose one model at a time with its material and texture files");
    }
    let model = models[0];
    if !ends_with_ci(&files[model].name, &[".obj"]) || files.len() == 1 {
        return Ok(Selection::Unchanged(model));
    }
    let source = text(&files[model].bytes);
    // Validate geometry before allocating it.
    super::parse_obj(&source).map_err(Error)?;
    let mtls: Vec<&ImportFile> = files
        .iter()
        .filter(|f| ends_with_ci(&f.name, &[".mtl"]))
        .collect();
    if mtls.is_empty() {
        return err("Include the OBJ material (.mtl) file with its textures");
    }
    let mut by_name: HashMap<String, usize> = HashMap::new();
    for (i, f) in files.iter().enumerate() {
        let key = leaf(&f.name)?;
        if by_name.insert(key, i).is_some() {
            return err(format!("Duplicate file name: {}", f.name));
        }
    }
    let mtl_text = mtls
        .iter()
        .map(|f| text(&f.bytes))
        .collect::<Vec<_>>()
        .join("\n");
    let infos = loader::parse_mtl(&mtl_text);
    // MaterialCreator.preload(): every material, every texture it names.
    let mut phongs: Vec<Phong> = vec![];
    let mut texture_files: HashMap<String, usize> = HashMap::new();
    for (name, props) in &infos {
        let p = loader::phong(name, Some(props));
        for (_, t) in &p.maps {
            let f = resolve(&t.url, files, &by_name)?;
            texture_files.insert(t.url.clone(), f);
        }
        phongs.push(p);
    }
    let mut decoded = HashMap::new();
    for &f in texture_files.values() {
        if let std::collections::hash_map::Entry::Vacant(e) = decoded.entry(f) {
            e.insert(
                decode(&files[f].bytes)
                    .ok_or_else(|| Error("A selected texture could not be decoded".into()))?,
            );
        }
    }
    let objects = loader::parse_obj(&source);
    Ok(Selection::Bundle(Bundle {
        model,
        objects,
        phongs,
        texture_files,
        decoded,
    }))
}

/// The URL modifier: texture references resolve only to selected images.
fn resolve(url: &str, files: &[ImportFile], by_name: &HashMap<String, usize>) -> Result<usize> {
    let lower = url.to_ascii_lowercase();
    let scheme = lower
        .find(':')
        .is_some_and(|i| i > 0 && lower[..i].bytes().all(|b| b.is_ascii_lowercase()));
    if url.starts_with("blob:") {
        // A blob URL is passed through and fails to load.
        return err("A selected texture could not be decoded");
    }
    if scheme || url.starts_with("//") {
        return err("Model texture references must be selected local files");
    }
    match by_name.get(&leaf(url)?) {
        Some(&i) if is_image(&files[i]) => Ok(i),
        _ => err(format!("Select the missing texture file: {url}")),
    }
}
