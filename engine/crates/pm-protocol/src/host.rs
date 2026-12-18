//! Host handles and output choices shared by media and job types.

use serde::{Deserialize, Serialize};

/// An unguessable 128-bit capability, written as 32 lowercase hex digits.
/// Only the host mints handles, from a cryptographic RNG.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct CapabilityHandle(String);

/// A string that is not 32 lowercase hex digits.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("a capability handle is 32 lowercase hex digits")]
pub struct MalformedHandle;

impl CapabilityHandle {
    /// Builds a handle from 16 random bytes supplied by the host's RNG.
    pub fn from_random_bytes(bytes: [u8; 16]) -> Self {
        const HEX: &[u8; 16] = b"0123456789abcdef";
        let mut text = String::with_capacity(32);
        for byte in bytes {
            text.push(HEX[(byte >> 4) as usize] as char);
            text.push(HEX[(byte & 0xf) as usize] as char);
        }
        Self(text)
    }

    pub fn parse(text: &str) -> Result<Self, MalformedHandle> {
        if text.len() == 32
            && text
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            Ok(Self(text.to_owned()))
        } else {
            Err(MalformedHandle)
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for CapabilityHandle {
    type Error = MalformedHandle;
    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::parse(&value)
    }
}

impl From<CapabilityHandle> for String {
    fn from(value: CapabilityHandle) -> String {
        value.0
    }
}

/// Identifies one MessagePort (or pipe) between the host and an engine.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PortId(pub u32);

/// Who chooses where an output goes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    tag = "kind"
)]
pub enum OutputChoice {
    /// MCP and agent tools: the host's automatic destination, unique name,
    /// no dialog, owner-only file created exclusively (`open(wx, 0600)`).
    /// Agents never choose output paths.
    AgentAutomatic {
        suggested_name: String,
        extension: String,
    },
    /// The export sheet or the CLI: a destination the user chose, already
    /// turned into a handle by the host.
    UserChosen { destination: CapabilityHandle },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn handles_are_32_lowercase_hex() {
        let handle = CapabilityHandle::from_random_bytes([0xab; 16]);
        assert_eq!(handle.as_str(), "abababababababababababababababab");
        assert!(CapabilityHandle::parse(handle.as_str()).is_ok());
        assert!(CapabilityHandle::parse("ABABABABABABABABABABABABABABABAB").is_err());
        assert!(CapabilityHandle::parse("abc").is_err());
        assert!(CapabilityHandle::parse("/Users/someone/movie.mov").is_err());
        let bytes = rmp_serde::to_vec(&"zz".repeat(16)).unwrap();
        assert!(rmp_serde::from_slice::<CapabilityHandle>(&bytes).is_err());
    }
}
