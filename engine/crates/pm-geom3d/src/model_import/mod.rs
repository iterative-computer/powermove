//! What writing a model as a GLB shares: the writer ([`glb`]), the errors an
//! import reports, and a written document's JSON. [`crate::gltf`] reads
//! models.

pub mod glb;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Error(pub String);

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Error {}

pub type Result<T> = std::result::Result<T, Error>;

/// The document's JSON (the GLB JSON chunk, or the file).
pub fn json_of(bytes: &[u8]) -> Result<serde_json::Value> {
    if bytes.starts_with(b"glTF") {
        if bytes.len() < 20 {
            return Err(Error("Invalid GLB container".into()));
        }
        let len = u32::from_le_bytes(bytes[12..16].try_into().unwrap()) as usize;
        let json = bytes
            .get(20..20 + len)
            .ok_or_else(|| Error("Invalid GLB scene chunk".into()))?;
        serde_json::from_slice(json).map_err(|e| Error(format!("GLB JSON: {e}")))
    } else {
        serde_json::from_slice(bytes).map_err(|e| Error(format!("glTF JSON: {e}")))
    }
}
