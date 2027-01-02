//! A safetensors file's tensors, read one at a time.
use std::{
    collections::HashMap,
    fs::File,
    io::{Read, Seek, SeekFrom},
    path::Path,
};

/// Where one is, and what it holds.
#[derive(Clone)]
pub(crate) struct Entry {
    /// `F32`, `F16`, …
    pub kind: String,
    pub shape: Vec<usize>,
    at: u64,
    bytes: u64,
}

pub(crate) struct Tensors {
    /// What the file is, for what it lacks.
    what: &'static str,
    file: File,
    data: u64,
    pub index: HashMap<String, Entry>,
}

impl Tensors {
    pub fn open(path: &Path, what: &'static str) -> Result<Self, String> {
        let mut file = File::open(path).map_err(|e| format!("The {what} can’t be read: {e}"))?;
        let damaged = || format!("The {what} file is damaged.");
        let mut len = [0u8; 8];
        file.read_exact(&mut len).map_err(|e| e.to_string())?;
        let len = u64::from_le_bytes(len);
        if len > 16 << 20 {
            return Err(damaged());
        }
        let mut header = vec![0u8; len as usize];
        file.read_exact(&mut header).map_err(|e| e.to_string())?;
        let header: serde_json::Value = serde_json::from_slice(&header).map_err(|_| damaged())?;
        let mut index = HashMap::new();
        for (name, t) in header.as_object().into_iter().flatten() {
            if name == "__metadata__" {
                continue;
            }
            let shape = t["shape"]
                .as_array()
                .map(|s| s.iter().filter_map(|d| d.as_u64()).map(|d| d as usize).collect())
                .unwrap_or_default();
            let at = &t["data_offsets"];
            let (Some(a), Some(b)) = (at[0].as_u64(), at[1].as_u64()) else {
                return Err(damaged());
            };
            let bytes = b.checked_sub(a).ok_or_else(damaged)?;
            let kind = t["dtype"].as_str().unwrap_or_default().to_owned();
            index.insert(name.clone(), Entry { kind, shape, at: a, bytes });
        }
        Ok(Self { what, file, data: 8 + len, index })
    }

    /// The bytes of `name`, which has to be `kind` in this `shape`.
    pub fn bytes(&mut self, name: &str, kind: &str, shape: &[usize]) -> Result<Vec<u8>, String> {
        if crate::lifetime::closing() {
            return Err("Speech is shutting down.".into());
        }
        let what = self.what;
        let have = self.index.get(name).ok_or_else(|| format!("The {what} lacks {name}."))?;
        if have.kind != kind {
            return Err(format!("The {what}’s {name} isn’t {kind}."));
        }
        let wide = if kind == "F16" { 2 } else { 4 };
        if have.shape != shape || have.bytes != wide * shape.iter().product::<usize>() as u64 {
            return Err(format!("The {what}’s {name} has shape {:?}, not {shape:?}.", have.shape));
        }
        let mut bytes = vec![0u8; have.bytes as usize];
        self.file
            .seek(SeekFrom::Start(self.data + have.at))
            .and_then(|_| self.file.read_exact(&mut bytes))
            .map_err(|e| e.to_string())?;
        Ok(bytes)
    }

    pub fn get(&mut self, name: &str, shape: &[usize]) -> Result<Vec<f32>, String> {
        let bytes = self.bytes(name, "F32", shape)?;
        Ok(bytes.chunks_exact(4).map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect())
    }

    pub fn pair(&mut self, name: &str, shape: &[usize]) -> Result<(Vec<f32>, Vec<f32>), String> {
        Ok((
            self.get(&format!("{name}.weight"), shape)?,
            self.get(&format!("{name}.bias"), &shape[..1])?,
        ))
    }
}
