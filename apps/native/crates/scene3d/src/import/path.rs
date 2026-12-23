//! Local-file admission shared by UI, linked folders and agent imports.
//! Resolve companions once, before the source is moved into project storage.
use super::{ImportFile, MAX_BYTES, Prepared};
use crate::{Error, Result};
use base64::Engine;
use std::path::Path;

pub const EXTENSIONS: &[&str] = &[
    "glb",
    "gltf",
    "obj",
    "fbx",
    "ply",
    "splat",
    "zip",
    "stl",
    "off",
    "3mf",
    "dae",
    "3ds",
    "vrm",
    "step",
    "stp",
    "iges",
    "igs",
    "brep",
    #[cfg(target_os = "macos")]
    "usd",
    #[cfg(target_os = "macos")]
    "usda",
    #[cfg(target_os = "macos")]
    "usdc",
    #[cfg(target_os = "macos")]
    "usdz",
    #[cfg(target_os = "macos")]
    "abc",
];
#[cfg(target_os = "macos")]
pub const UNSUPPORTED: &[&str] = &["blend"];
#[cfg(not(target_os = "macos"))]
pub const UNSUPPORTED: &[&str] = &["blend", "usd", "usda", "usdc", "usdz", "abc"];

pub fn supports_extension(extension: &str) -> bool {
    if EXTENSIONS.contains(&extension) {
        return true;
    }
    #[cfg(target_os = "macos")]
    if !UNSUPPORTED.contains(&extension) {
        return super::modelio::supports(extension);
    }
    false
}

/// The source's coordinates are in metres after canonical conversion.
pub fn has_metre_units(extension: &str) -> bool {
    matches!(
        extension,
        "glb" | "gltf" | "fbx" | "vrm" | "3mf" | "dae" | "step" | "stp" | "iges" | "igs" | "brep"
    )
}

pub fn mime(extension: &str) -> &'static str {
    match extension {
        "glb" => "model/gltf-binary",
        "vrm" => "model/vrm",
        "gltf" => "model/gltf+json",
        "obj" => "model/obj",
        "fbx" => "model/fbx",
        "ply" => "model/ply",
        "splat" => "model/splat",
        "stl" => "model/stl",
        "3mf" => "model/3mf",
        "dae" => "model/vnd.collada+xml",
        "3ds" => "image/x-3ds",
        "usd" | "usda" | "usdc" => "model/vnd.usd",
        "usdz" => "model/vnd.usdz+zip",
        "step" | "stp" => "model/step",
        "iges" | "igs" => "model/iges",
        "zip" => "application/zip",
        _ => "application/octet-stream",
    }
}

pub fn unsupported(path: &Path) -> Option<String> {
    let e = path.extension()?.to_str()?.to_ascii_lowercase();
    UNSUPPORTED.contains(&e.as_str()).then(|| {
        format!(
            "{} isn't supported yet. Export as glTF (.glb) and import that.",
            e.to_ascii_uppercase()
        )
    })
}
// open(2) flags, spelled out because this crate does not link libc.
#[cfg(target_os = "macos")]
const O_NONBLOCK: i32 = 0x0004;
#[cfg(target_os = "macos")]
const O_NOFOLLOW: i32 = 0x0100;
#[cfg(target_os = "linux")]
const O_NONBLOCK: i32 = 0o4000;
#[cfg(all(target_os = "linux", any(target_arch = "x86", target_arch = "x86_64")))]
const O_NOFOLLOW: i32 = 0o400000;
#[cfg(all(target_os = "linux", any(target_arch = "arm", target_arch = "aarch64")))]
const O_NOFOLLOW: i32 = 0o100000;

fn missing(path: &Path) -> Error {
    Error(format!(
        "Missing model file: {}. Keep the model, .bin, materials and textures together.",
        path.file_name().unwrap_or_default().to_string_lossy()
    ))
}

/// Reads one model file through a single descriptor. Opening never waits on a
/// pipe or device, only a regular file is accepted, and the 512 MB bound holds
/// for the bytes read even if the file grows meanwhile.
fn read(path: &Path, flags: i32, total: &mut usize) -> Result<Vec<u8>> {
    use std::io::Read;
    use std::os::unix::fs::OpenOptionsExt;
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(flags | O_NONBLOCK)
        .open(path)
        .map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => missing(path),
            _ => Error(format!("Cannot read model file: {e}")),
        })?;
    let metadata = file
        .metadata()
        .map_err(|e| Error(format!("Cannot read model file: {e}")))?;
    if !metadata.is_file() {
        return Err(Error(format!(
            "Not a regular file: {}",
            path.file_name().unwrap_or_default().to_string_lossy()
        )));
    }
    let size = metadata.len();
    if size > MAX_BYTES as u64 || total.saturating_add(size as usize) > MAX_BYTES {
        return Err(Error("Model and companion files exceed 512 MB".into()));
    }
    let mut bytes = Vec::with_capacity(size as usize);
    file.take(size)
        .read_to_end(&mut bytes)
        .map_err(|e| Error(format!("Cannot read model file: {e}")))?;
    *total += bytes.len();
    Ok(bytes)
}

/// Reads a file the model names. The file must sit inside the model's own
/// folder once every link on the way is resolved, and is opened by that
/// resolved path without following a link.
fn read_companion(root: &Path, uri: &str, total: &mut usize) -> Result<Vec<u8>> {
    let path = root.join(relative_reference(uri)?);
    let root = if root.as_os_str().is_empty() {
        Path::new(".")
    } else {
        root
    };
    let root =
        std::fs::canonicalize(root).map_err(|e| Error(format!("Cannot read model folder: {e}")))?;
    let resolved = std::fs::canonicalize(&path).map_err(|_| missing(&path))?;
    if !resolved.starts_with(&root) {
        return Err(Error(format!(
            "{} is a link that leads outside the model's folder, so it isn't read. Put a copy of the file in its place.",
            named(uri)
        )));
    }
    read(&resolved, O_NOFOLLOW, total)
}

/// A file the model names, as a message shows it.
fn named(uri: &str) -> String {
    const SHOWN: usize = 120;
    let mut name: String = uri
        .chars()
        .filter(|c| !c.is_control())
        .take(SHOWN)
        .collect();
    if uri.chars().count() > SHOWN {
        name.push('…');
    }
    format!("“{name}”")
}

pub(super) fn relative_reference(uri: &str) -> Result<String> {
    // Local references only; never fetch URLs or open absolute paths from a model.
    let invalid = || {
        Error(format!(
            "{} is not a file name the model can use.",
            named(uri)
        ))
    };
    let mut decoded = Vec::new();
    let mut bytes = uri.bytes();
    while let Some(b) = bytes.next() {
        decoded.push(if b == b'%' {
            let h = bytes.next().and_then(|c| (c as char).to_digit(16));
            let l = bytes.next().and_then(|c| (c as char).to_digit(16));
            let (h, l) = h.zip(l).ok_or_else(&invalid)?;
            (h * 16 + l) as u8
        } else {
            b
        });
    }
    let name = String::from_utf8(decoded)
        .map_err(|_| invalid())?
        .replace('\\', "/");
    let p = Path::new(&name);
    if name.contains([':', '\0'])
        || p.is_absolute()
        || p.components()
            .any(|c| matches!(c, std::path::Component::ParentDir))
    {
        return Err(Error(format!(
            "{} is outside the model's folder, so it isn't read. Export the model with its files beside it or in folders inside its own.",
            named(uri)
        )));
    }
    let relative: std::path::PathBuf = p.components().collect();
    if relative.as_os_str().is_empty() {
        return Err(Error("Missing model companion filename".into()));
    }
    Ok(relative.to_string_lossy().into_owned())
}
pub fn prepare(path: &Path) -> Result<Prepared> {
    if let Some(message) = unsupported(path) {
        return Err(Error(message));
    }
    let name = path
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    let ext = path
        .extension()
        .unwrap_or_default()
        .to_string_lossy()
        .to_ascii_lowercase();
    let root = path.parent().unwrap_or(Path::new("."));
    let mut total = 0;
    // The model's own path is the caller's choice, so a link there is followed.
    let bytes = read(path, 0, &mut total)?;
    let mut files = vec![ImportFile {
        name,
        mime: mime(&ext).into(),
        bytes,
    }];
    if ext == "obj" {
        let companions =
            obj_companions(&files[0].bytes, |uri| read_companion(root, uri, &mut total))?;
        files.extend(companions);
    }
    let mut companions = Vec::new();
    let (name, bytes) = super::prepare_model(&files[0], &files, None, &mut |uri| {
        let bytes = read_companion(root, uri, &mut total)?;
        companions.push(ImportFile {
            name: uri.into(),
            mime: String::new(),
            bytes: bytes.clone(),
        });
        Ok(Some(bytes))
    })?;
    files.extend(companions);
    Ok(Prepared {
        name,
        bytes,
        original: files,
    })
}

pub(super) fn embed_gltf(
    bytes: &[u8],
    mut resolve: impl FnMut(&str) -> Result<Vec<u8>>,
) -> Result<Vec<u8>> {
    let mut doc: serde_json::Value =
        serde_json::from_slice(bytes).map_err(|e| Error(format!("Cannot read glTF: {e}")))?;
    let mut total = bytes.len();
    // Resize only core glTF images. Extension images can require a specific
    // codec, and for data maps lossless channel values matter.
    let core_images: std::collections::HashSet<_> = doc["textures"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|texture| texture["source"].as_u64())
        .collect();
    for key in ["buffers", "images"] {
        if let Some(list) = doc[key].as_array_mut() {
            for (index, item) in list.iter_mut().enumerate() {
                if let Some(uri) = item["uri"].as_str().filter(|u| !u.starts_with("data:")) {
                    let mut data = resolve(uri)?;
                    let mut mime = if key == "images" {
                        match super::ext(uri).as_str() {
                            "png" => "image/png",
                            "jpg" | "jpeg" => "image/jpeg",
                            "webp" => "image/webp",
                            _ => "application/octet-stream",
                        }
                    } else {
                        "application/octet-stream"
                    };
                    if key == "images"
                        && core_images.contains(&(index as u64))
                        && matches!(mime, "image/png" | "image/jpeg")
                        && image::ImageReader::new(std::io::Cursor::new(&data))
                            .with_guessed_format()
                            .and_then(|reader| {
                                reader.into_dimensions().map_err(std::io::Error::other)
                            })
                            .is_ok_and(|(w, h)| w.max(h) > super::texture::MAX_EDGE)
                    {
                        // Preserve data channels regardless of which material
                        // slots reference the image.
                        (mime, data) =
                            super::texture::encode(super::texture::decode(&data)?, false)?;
                    }
                    total = total.saturating_add(data.len().div_ceil(3) * 4);
                    if total > MAX_BYTES {
                        return Err(Error("Embedded glTF exceeds 512 MB".into()));
                    }
                    item["uri"] = serde_json::Value::String(format!(
                        "data:{mime};base64,{}",
                        base64::engine::general_purpose::STANDARD.encode(data)
                    ));
                }
            }
        }
    }
    serde_json::to_vec(&doc).map_err(|e| Error(e.to_string()))
}

pub(super) fn obj_companions(
    bytes: &[u8],
    mut read: impl FnMut(&str) -> Result<Vec<u8>>,
) -> Result<Vec<ImportFile>> {
    let mut files: Vec<ImportFile> = Vec::new();
    let text = String::from_utf8_lossy(bytes);
    for line in text
        .lines()
        .filter_map(|l| l.trim().strip_prefix("mtllib "))
    {
        for mtl in line.split_whitespace() {
            let data = read(mtl)?;
            let text = String::from_utf8_lossy(&data);
            for line in text.lines() {
                let mut words = line.split_whitespace();
                if words
                    .next()
                    .is_some_and(|w| w.starts_with("map_") || matches!(w, "bump" | "norm"))
                    && let Some(uri) = words.last()
                    && !files.iter().any(|f| f.name == uri)
                {
                    let base = mtl.rsplit_once(['/', '\\']).map(|(base, _)| base);
                    let relative =
                        base.map_or_else(|| uri.to_owned(), |base| format!("{base}/{uri}"));
                    files.push(ImportFile {
                        name: uri.into(),
                        mime: String::new(),
                        bytes: read(&relative)?,
                    });
                }
            }
            files.push(ImportFile {
                name: mtl.into(),
                mime: String::new(),
                bytes: data,
            });
            if files.len() >= 128 {
                return Err(Error("Choose at most 128 model files".into()));
            }
        }
    }
    Ok(files)
}

#[cfg(test)]
mod tests {
    use super::prepare;
    use std::os::unix::fs::symlink;
    use std::path::{Path, PathBuf};

    struct Folder(PathBuf);
    impl Folder {
        fn new() -> Self {
            use std::sync::atomic::{AtomicU64, Ordering};
            static NEXT: AtomicU64 = AtomicU64::new(0);
            let path = std::env::temp_dir().join(format!(
                "pm-model-files-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            std::fs::create_dir_all(path.join("model")).unwrap();
            std::fs::create_dir_all(path.join("elsewhere")).unwrap();
            Self(path)
        }
        /// Writes `model/triangle.gltf` whose buffer is the file named `uri`,
        /// and returns the model path with the buffer's bytes.
        fn gltf(&self, uri: &str) -> (PathBuf, Vec<u8>) {
            let glb =
                super::super::triangle_glb(&[[0., 0., 0.], [1., 0., 0.], [0., 1., 0.]], &[0, 1, 2]);
            let size = u32::from_le_bytes(glb[12..16].try_into().unwrap()) as usize;
            let mut doc: serde_json::Value = serde_json::from_slice(&glb[20..20 + size]).unwrap();
            doc["buffers"][0]["uri"] = uri.into();
            let model = self.0.join("model/triangle.gltf");
            std::fs::write(&model, serde_json::to_vec(&doc).unwrap()).unwrap();
            (model, glb[28 + size..].to_vec())
        }
    }
    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn pipe(path: &Path) {
        assert!(
            std::process::Command::new("mkfifo")
                .arg(path)
                .status()
                .unwrap()
                .success()
        );
    }

    #[test]
    fn companions_load_from_subfolders_and_through_links_that_stay_inside() {
        let folder = Folder::new();
        let (model, buffer) = folder.gltf("data/mesh.bin");
        std::fs::create_dir(folder.0.join("model/data")).unwrap();
        std::fs::write(folder.0.join("model/data/mesh.bin"), &buffer).unwrap();
        let prepared = prepare(&model).unwrap();
        assert!(pm_geom3d::gltf::load(&prepared.bytes).is_ok());
        assert_eq!(prepared.original[1].bytes, buffer);

        let (model, _) = folder.gltf("mesh.bin");
        symlink("data/mesh.bin", folder.0.join("model/mesh.bin")).unwrap();
        assert_eq!(prepare(&model).unwrap().original[1].bytes, buffer);
    }

    #[test]
    fn companions_that_resolve_outside_the_model_folder_are_refused() {
        let folder = Folder::new();
        let (model, buffer) = folder.gltf("mesh.bin");
        std::fs::write(folder.0.join("elsewhere/mesh.bin"), &buffer).unwrap();
        symlink(
            folder.0.join("elsewhere/mesh.bin"),
            folder.0.join("model/mesh.bin"),
        )
        .unwrap();
        assert_eq!(
            prepare(&model).unwrap_err().0,
            "“mesh.bin” is a link that leads outside the model's folder, so it isn't read. Put a copy of the file in its place."
        );

        let (model, _) = folder.gltf("data/mesh.bin");
        symlink(folder.0.join("elsewhere"), folder.0.join("model/data")).unwrap();
        assert_eq!(
            prepare(&model).unwrap_err().0,
            "“data/mesh.bin” is a link that leads outside the model's folder, so it isn't read. Put a copy of the file in its place."
        );

        let obj = folder.0.join("model/triangle.obj");
        std::fs::write(
            &obj,
            "mtllib look.mtl\nv 0 0 0\nv 1 0 0\nv 0 1 0\nf 1 2 3\n",
        )
        .unwrap();
        std::fs::write(folder.0.join("elsewhere/look.mtl"), "newmtl look\n").unwrap();
        symlink(
            folder.0.join("elsewhere/look.mtl"),
            folder.0.join("model/look.mtl"),
        )
        .unwrap();
        assert_eq!(
            prepare(&obj).unwrap_err().0,
            "“look.mtl” is a link that leads outside the model's folder, so it isn't read. Put a copy of the file in its place."
        );
    }

    #[test]
    fn a_companion_named_outside_the_model_folder_is_named_with_the_reason() {
        let folder = Folder::new();
        let long = format!("../{}", "x".repeat(400));
        let shown = format!("../{}…", "x".repeat(117));
        for (uri, name) in [
            ("../textures/mesh.bin", "../textures/mesh.bin"),
            ("..%2Ftextures%2Fmesh.bin", "..%2Ftextures%2Fmesh.bin"),
            ("/tmp/mesh.bin", "/tmp/mesh.bin"),
            ("C:\\work\\mesh.bin", "C:\\work\\mesh.bin"),
            (&long, &shown),
        ] {
            let (model, _) = folder.gltf(uri);
            assert_eq!(
                prepare(&model).unwrap_err().0,
                format!(
                    "“{name}” is outside the model's folder, so it isn't read. Export the model with its files beside it or in folders inside its own."
                )
            );
        }
        let (model, _) = folder.gltf("mesh%zz.bin");
        assert_eq!(
            prepare(&model).unwrap_err().0,
            "“mesh%zz.bin” is not a file name the model can use."
        );
    }

    #[test]
    fn a_pipe_in_place_of_a_model_file_is_refused_without_waiting() {
        let folder = Folder::new();
        let (model, _) = folder.gltf("mesh.bin");
        pipe(&folder.0.join("model/mesh.bin"));
        assert!(
            prepare(&model)
                .unwrap_err()
                .0
                .contains("Not a regular file")
        );

        let model = folder.0.join("model/pipe.glb");
        pipe(&model);
        assert!(
            prepare(&model)
                .unwrap_err()
                .0
                .contains("Not a regular file")
        );
    }
}
