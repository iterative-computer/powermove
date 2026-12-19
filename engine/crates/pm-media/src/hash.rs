//! Sampled file fingerprint for media identity.

use crate::error::Result;
use sha2::{Digest, Sha256};
use std::fs::File;
use std::os::unix::fs::FileExt;
use std::path::Path;

const SAMPLE_BYTES: u64 = 64 * 1024;

/// The renderer's import fingerprint (`legacy/core/media.ts`,
/// `main/media-path-cache.ts`): SHA-256 over a header and three 64 KiB
/// samples (start, middle, end). It can collide (appendix A item 22), so it
/// is only a hint for finding a file's full hash.
pub fn sampled_fingerprint(path: &Path) -> Result<String> {
    let f = File::open(path)?;
    let size = f.metadata()?.len();
    let sample = SAMPLE_BYTES.min(size);
    let mut offsets: Vec<u64> = Vec::with_capacity(3);
    for o in [0, (size - sample) / 2, size - sample] {
        if !offsets.contains(&o) {
            offsets.push(o);
        }
    }
    let mut h = Sha256::new();
    h.update(format!("powermove-media-v2\n{size}\n").as_bytes());
    let mut buf = vec![0u8; sample as usize];
    for o in offsets {
        f.read_exact_at(&mut buf, o)?;
        h.update(&buf);
    }
    let hex: String = h.finalize().iter().map(|b| format!("{b:02x}")).collect();
    Ok(format!("v2:{size}:{hex}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn tmp(dir: &tempfile::TempDir, name: &str, bytes: &[u8]) -> PathBuf {
        let p = dir.path().join(name);
        std::fs::write(&p, bytes).unwrap();
        p
    }

    #[test]
    fn fingerprint_matches_the_typescript_algorithm() {
        let dir = tempfile::Builder::new()
            .prefix("pm-media-hash-")
            .tempdir()
            .unwrap();
        // Small file: one sample of the whole file, offsets deduplicated.
        let p = tmp(&dir, "small.bin", b"hello");
        let mut h = Sha256::new();
        h.update(b"powermove-media-v2\n5\nhello");
        let want: String = h.finalize().iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(sampled_fingerprint(&p).unwrap(), format!("v2:5:{want}"));
        // Large file: start, middle, end samples.
        let data: Vec<u8> = (0..300_000u32).map(|i| (i * 7 % 251) as u8).collect();
        let p = tmp(&dir, "large.bin", &data);
        let mut h = Sha256::new();
        h.update(b"powermove-media-v2\n300000\n");
        let mid = (300_000 - 65_536) / 2;
        h.update(&data[..65_536]);
        h.update(&data[mid..mid + 65_536]);
        h.update(&data[300_000 - 65_536..]);
        let want: String = h.finalize().iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(
            sampled_fingerprint(&p).unwrap(),
            format!("v2:300000:{want}")
        );
    }
}
