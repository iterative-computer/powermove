use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use pm_protocol::priority::{ProxyFormat, ProxySize};
use serde::{Deserialize, Serialize};
use tempfile::NamedTempFile;

use crate::{ProxyError, Result};

/// A Linux editing copy has a keyframe at every picture.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Intra {
    H264,
    Hevc10,
}

/// A recipe changes identity whenever encoded bytes or their interpretation
/// may change. On the Mac, alpha or >10-bit sources use 4444.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProxyRecipe {
    pub version: u32,
    pub requested_format: ProxyFormat,
    pub requested_size: ProxySize,
    pub width: u32,
    pub height: u32,
    pub source_depth: u8,
    pub source_has_alpha: bool,
    /// An image sequence's encoding pipeline ([`SEQUENCE_PIPELINE`]), for
    /// a proxy of a sequence only. A recipe without it (any other media,
    /// and every sequence proxy of an earlier pipeline) keeps its key.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sequence: Option<u32>,
    /// Linux uses H.264 for eight-bit copies and HEVC for ten-bit ones.
    /// Leave this absent on older recipes and on copies made on the Mac.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub intra: Option<Intra>,
}

/// The image-sequence encoding pipeline. 2: associated alpha unpremultiplied
/// by the native reader, and PQ scene 1.0 at the 203 cd/m² the renderer
/// reads. 4: the movie says what it holds of its frames, their HDR signal and
/// peak included (`pm_media::probe::color::SequenceFrames`), so it is drawn
/// as they are. A sequence proxy of an earlier pipeline is never reused.
pub const SEQUENCE_PIPELINE: u32 = 4;

impl ProxyRecipe {
    /// 4: every colour field is tagged with the original's reading
    /// (untagged originals' proxies were read by their own size).
    /// 5: retain VP8/VP9 alpha and fit portrait HD previews in 1080×1920.
    /// 6: exact codes from R′G′B′, full-range and alpha sources, and fields
    /// scaled as fields (`crate::scale`).
    pub const VERSION: u32 = 6;

    pub fn new(
        requested_format: ProxyFormat,
        requested_size: ProxySize,
        source_width: u32,
        source_height: u32,
        source_depth: u8,
        source_has_alpha: bool,
    ) -> Result<Self> {
        if source_width == 0 || source_height == 0 || source_depth == 0 {
            return Err(ProxyError::InvalidMedia(
                "invalid source size or depth".into(),
            ));
        }
        // The HD box also bounds automatic Linux previews, since the
        // processor can be the only encoder left for them.
        let hd_height = |long: u64, short: u64| {
            let (w, h) = if source_height > source_width {
                (short, long)
            } else {
                (long, short)
            };
            ((u64::from(source_height) * w) / u64::from(source_width)).clamp(1, h) as u32
        };
        let max_height = match requested_size {
            ProxySize::Automatic if cfg!(target_os = "linux") => {
                (source_height / 2).max(540).min(hd_height(1920, 1080))
            }
            ProxySize::Automatic => (source_height / 2).max(540),
            ProxySize::Full => source_height,
            ProxySize::Half => (source_height / 2).max(1),
            ProxySize::Quarter => (source_height / 4).max(1),
            // Fit the whole HD box, including ultrawide and portrait media.
            // VideoToolbox memory follows coded pixels, not the viewer crop.
            ProxySize::P1080 => hd_height(1920, 1080),
            ProxySize::Small => hd_height(1280, 720),
            ProxySize::P720 => 720,
        };
        let height = max_height.min(source_height);
        // 4:2:2 and 4:2:0 encoders need even dimensions. Cropping would
        // discard a source pixel; round up instead, preserving the whole view.
        let mut width = u32::try_from(
            (u64::from(source_width) * u64::from(height)).div_ceil(u64::from(source_height)),
        )
        .map_err(|_| ProxyError::InvalidMedia("proxy width overflows".into()))?;
        if width % 2 != 0 {
            width = width
                .checked_add(1)
                .ok_or_else(|| ProxyError::InvalidMedia("proxy width overflows".into()))?;
        }
        let height = if height % 2 != 0 {
            height
                .checked_add(1)
                .ok_or_else(|| ProxyError::InvalidMedia("proxy height overflows".into()))?
        } else {
            height
        };
        Ok(Self {
            version: Self::VERSION,
            requested_format,
            requested_size,
            width,
            height,
            source_depth,
            source_has_alpha,
            sequence: None,
            intra: (cfg!(target_os = "linux")
                && !source_has_alpha
                && requested_format != ProxyFormat::Small)
                .then_some(if source_depth > 8 || requested_format == ProxyFormat::Hevc10 {
                    Intra::Hevc10
                } else {
                    Intra::H264
                }),
        })
    }

    /// A preview can trade precision for seeking. Optimized media,
    /// explicit HEVC copies and copies with transparency never do.
    #[cfg(feature = "generation")]
    pub(crate) fn avc_preview(&self) -> Option<Self> {
        (self.intra == Some(Intra::Hevc10)
            && matches!(
                self.requested_format,
                ProxyFormat::ProResProxy | ProxyFormat::ProResLt
            ))
        .then(|| Self {
            intra: Some(Intra::H264),
            ..self.clone()
        })
    }

    #[cfg(feature = "generation")]
    pub(crate) fn required_depth(&self) -> u8 {
        match self.intra {
            Some(Intra::H264) => 8,
            Some(Intra::Hevc10) => 10,
            None if self.source_depth > 10 && !self.is_small() => 12,
            None => self.source_depth.min(10),
        }
    }

    pub fn codec(&self) -> &'static str {
        if let Some(codec) = self.intra {
            return match codec {
                Intra::H264 => "h264",
                Intra::Hevc10 => "hevc_10",
            };
        }
        if self.source_has_alpha || (self.source_depth > 10 && !self.is_small()) {
            "prores_4444"
        } else {
            match self.requested_format {
                ProxyFormat::ProResProxy => "prores_proxy",
                ProxyFormat::ProResLt => "prores_lt",
                ProxyFormat::Hevc10 => "hevc_10",
                ProxyFormat::ProResHq => "prores_hq",
                ProxyFormat::Small => "hevc_small",
            }
        }
    }
    pub(crate) fn is_small(&self) -> bool {
        self.requested_format == ProxyFormat::Small
    }
    /// The bits a second [`ProxyFormat::Small`] gets for its pictures:
    /// 2.2 million at 720p30.
    pub(crate) fn small_rate(&self, fps: f64) -> u32 {
        let fps = if fps.is_finite() { fps.clamp(1., 60.) } else { 30. };
        let bits = f64::from(self.width) * f64::from(self.height) * fps * 0.08;
        bits.max(100_000.) as u32
    }
}

/// Full BLAKE3 source identity plus the canonical serialized recipe.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ProxyKey(pub String);

impl ProxyKey {
    pub fn new(source_hash: &str, recipe: &ProxyRecipe) -> Result<Self> {
        if source_hash.len() != 64 || !source_hash.bytes().all(|c| c.is_ascii_hexdigit()) {
            return Err(ProxyError::InvalidMedia(
                "source hash must be BLAKE3 hex".into(),
            ));
        }
        let mut hasher = blake3::Hasher::new();
        hasher.update(b"powermove-proxy-v1\0");
        hasher.update(source_hash.to_ascii_lowercase().as_bytes());
        hasher.update(
            &serde_json::to_vec(recipe).map_err(|e| ProxyError::CorruptStore(e.to_string()))?,
        );
        Ok(Self(hasher.finalize().to_hex().to_string()))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredProxy {
    pub key: ProxyKey,
    pub source_hash: String,
    pub recipe: ProxyRecipe,
    pub path: PathBuf,
    pub byte_size: u64,
    pub blake3: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct StoredRecord {
    source_hash: String,
    recipe: ProxyRecipe,
    byte_size: u64,
    blake3: String,
}

/// Persistent generated media. The host supplies `root` from a
/// `CacheKind::GeneratedMedia` read/write capability.
#[derive(Debug, Clone)]
pub struct ProxyStore {
    root: PathBuf,
}

impl ProxyStore {
    pub fn open(root: impl AsRef<Path>) -> Result<Self> {
        fs::create_dir_all(root.as_ref())?;
        Ok(Self {
            root: root.as_ref().canonicalize()?,
        })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    fn paths(&self, key: &ProxyKey) -> (PathBuf, PathBuf) {
        let sub = self.root.join(&key.0[..2]);
        (
            sub.join(format!("{}.mov", key.0)),
            sub.join(format!("{}.json", key.0)),
        )
    }

    /// Returns only a complete, verified object. A crash between writing
    /// media and metadata is a miss; changed/corrupt bytes are never played.
    pub fn lookup(&self, source_hash: &str, recipe: &ProxyRecipe) -> Result<Option<StoredProxy>> {
        self.lookup_cancel(source_hash, recipe, &|| false)
    }

    fn lookup_cancel(
        &self,
        source_hash: &str,
        recipe: &ProxyRecipe,
        cancelled: &impl Fn() -> bool,
    ) -> Result<Option<StoredProxy>> {
        let key = ProxyKey::new(source_hash, recipe)?;
        let (media, info) = self.paths(&key);
        let bytes = match fs::read(&info) {
            Ok(b) => b,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e.into()),
        };
        let record: StoredRecord =
            serde_json::from_slice(&bytes).map_err(|e| ProxyError::CorruptStore(e.to_string()))?;
        if !record.source_hash.eq_ignore_ascii_case(source_hash) || record.recipe != *recipe {
            return Err(ProxyError::CorruptStore("record identity mismatch".into()));
        }
        let mut file = match File::open(&media) {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e.into()),
        };
        if file.metadata()?.len() != record.byte_size
            || hash_reader(&mut file, || {
                if cancelled() {
                    Err(ProxyError::Cancelled)
                } else {
                    Ok(())
                }
            })? != record.blake3
        {
            return Err(ProxyError::CorruptStore(
                "generated media checksum mismatch".into(),
            ));
        }
        Ok(Some(StoredProxy {
            key,
            source_hash: source_hash.to_ascii_lowercase(),
            recipe: recipe.clone(),
            path: media,
            byte_size: record.byte_size,
            blake3: record.blake3,
        }))
    }

    /// Commits a validated temporary MOV by atomic rename, then writes the
    /// record atomically. `media` must be in this store's filesystem.
    pub fn commit(
        &self,
        source_hash: &str,
        recipe: &ProxyRecipe,
        media: NamedTempFile,
    ) -> Result<StoredProxy> {
        let key = ProxyKey::new(source_hash, recipe)?;
        let (destination, info) = self.paths(&key);
        fs::create_dir_all(destination.parent().expect("parent"))?;
        let mut src = File::open(media.path())?;
        let byte_size = src.metadata()?.len();
        let blake3 = hash_reader(&mut src, || Ok(()))?;
        let record = StoredRecord {
            source_hash: source_hash.to_ascii_lowercase(),
            recipe: recipe.clone(),
            byte_size,
            blake3: blake3.clone(),
        };
        media
            .persist(&destination)
            .map_err(|e| ProxyError::Io(e.error))?;
        let mut tmp = NamedTempFile::new_in(destination.parent().expect("parent"))?;
        serde_json::to_writer(&mut tmp, &record)
            .map_err(|e| ProxyError::CorruptStore(e.to_string()))?;
        tmp.flush()?;
        tmp.as_file().sync_all()?;
        tmp.persist(&info).map_err(|e| ProxyError::Io(e.error))?;
        File::open(destination.parent().expect("parent"))?.sync_all()?;
        Ok(StoredProxy {
            key,
            source_hash: source_hash.to_ascii_lowercase(),
            recipe: recipe.clone(),
            path: destination,
            byte_size,
            blake3,
        })
    }

    pub fn remove(&self, source_hash: &str, recipe: &ProxyRecipe) -> Result<()> {
        let key = ProxyKey::new(source_hash, recipe)?;
        let (media, info) = self.paths(&key);
        for path in [info, media] {
            match fs::remove_file(path) {
                Ok(()) => (),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
                Err(e) => return Err(e.into()),
            }
        }
        Ok(())
    }
}

pub(crate) fn hash_file(
    path: &Path,
    changed: &str,
    checkpoint: impl FnMut() -> Result<()>,
) -> Result<String> {
    let mut file = File::open(path)?;
    let before = file.metadata()?;
    let hash = hash_reader(&mut file, checkpoint)?;
    let after = std::fs::metadata(path)?;
    if before.len() != after.len() || before.modified()? != after.modified()? {
        return Err(ProxyError::InvalidMedia(changed.into()));
    }
    Ok(hash)
}

fn hash_reader(
    reader: &mut impl Read,
    mut checkpoint: impl FnMut() -> Result<()>,
) -> Result<String> {
    // Not on the stack, which may have room for half of it.
    let mut buffer = vec![0; 1 << 20];
    let mut hasher = blake3::Hasher::new();
    loop {
        checkpoint()?;
        let read = reader.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(hasher.finalize().to_hex().to_string())
}

/// (available, capacity) on the volume containing `path`.
#[allow(clippy::useless_conversion)] // fsblkcnt_t differs between Darwin and Linux.
pub fn free_bytes(path: &Path) -> Result<(u64, u64)> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    let path = CString::new(path.as_os_str().as_bytes())
        .map_err(|_| ProxyError::InvalidMedia("NUL in store path".into()))?;
    let mut stat = std::mem::MaybeUninit::<libc::statvfs>::uninit();
    // SAFETY: path is NUL terminated; stat points to writable storage.
    if unsafe { libc::statvfs(path.as_ptr(), stat.as_mut_ptr()) } != 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    // SAFETY: successful statvfs initializes the result.
    let stat = unsafe { stat.assume_init() };
    Ok((
        u64::from(stat.f_bavail).saturating_mul(stat.f_frsize),
        u64::from(stat.f_blocks).saturating_mul(stat.f_frsize),
    ))
}

/// Encoded-size planning estimate, in bytes per output pixel per frame.
/// Keep this profile-specific: raw RGBA size would reject long compressed
/// movies even on volumes large enough for their actual rendition. The
/// encoder still checks available space throughout writing.
pub fn estimated_output_bytes(recipe: &ProxyRecipe, frames: u64) -> u64 {
    let (numerator, denominator) = match recipe.codec() {
        "prores_proxy" => (1, 4),
        "prores_lt" => (1, 2),
        "prores_hq" => (1, 1),
        "prores_4444" => (2, 1),
        "h264" | "hevc_10"
            if recipe.intra.is_some() && recipe.requested_format == ProxyFormat::ProResHq =>
        {
            (1, 4)
        }
        "h264" | "hevc_10" => (1, 8),
        "hevc_small" => (1, 50),
        _ => (2, 1),
    };
    u64::from(recipe.width)
        .saturating_mul(u64::from(recipe.height))
        .saturating_mul(frames.max(1))
        .saturating_mul(numerator)
        .div_ceil(denominator)
        .saturating_add(1 << 20)
}

pub fn required_free_bytes(capacity: u64, output_bytes: u64) -> u64 {
    disk_reserve(capacity).saturating_add(output_bytes)
}

pub fn disk_guard_for_job(available: u64, capacity: u64, output_bytes: u64) -> bool {
    available >= required_free_bytes(capacity, output_bytes)
}

/// Test-only: replaces the guard's reserve (bytes) so proxy tests that are
/// not about the guard do not depend on a shared machine's free space.
/// Compiled only with the `test-hooks` feature (tests and e2e addon builds);
/// a production build never reads it.
pub const TEST_DISK_RESERVE_ENV: &str = "POWERMOVE_TEST_PROXY_DISK_RESERVE_BYTES";

#[cfg(feature = "test-hooks")]
static TEST_DISK_RESERVE: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(u64::MAX);

/// Test-only: the same override for in-process tests (no environment
/// mutation). `None` restores the production reserve.
#[cfg(feature = "test-hooks")]
pub fn set_test_disk_reserve(bytes: Option<u64>) {
    TEST_DISK_RESERVE.store(
        bytes.unwrap_or(u64::MAX),
        std::sync::atomic::Ordering::Relaxed,
    );
}

fn disk_reserve(capacity: u64) -> u64 {
    #[cfg(feature = "test-hooks")]
    {
        let reserve = TEST_DISK_RESERVE.load(std::sync::atomic::Ordering::Relaxed);
        if reserve != u64::MAX {
            return reserve;
        }
        if let Some(reserve) = std::env::var(TEST_DISK_RESERVE_ENV)
            .ok()
            .and_then(|value| value.parse::<u64>().ok())
        {
            return reserve;
        }
    }
    (5u64 << 30).max(capacity / 100)
}

#[cfg(test)]
mod cancel_tests {
    #[test]
    fn hd_proxy_fits_both_dimensions_and_keeps_aspect() {
        use super::*;
        for (w, h, expected) in [
            (3840, 2160, (1920, 1080)),
            (3840, 1080, (1920, 540)),
            // Portrait fits the portrait HD box (recipe 5): the same pixels.
            (2160, 3840, (1080, 1920)),
            (640, 360, (640, 360)),
        ] {
            let recipe =
                ProxyRecipe::new(ProxyFormat::ProResProxy, ProxySize::P1080, w, h, 8, false)
                    .unwrap();
            assert_eq!((recipe.width, recipe.height), expected);
            assert!(u64::from(recipe.width) * u64::from(recipe.height) <= 1920 * 1080);
        }
    }
    use super::*;
    use std::cell::Cell;

    #[test]
    fn mac_and_linux_recipes_round_trip_on_either_system() {
        let source = "a".repeat(64);
        let mut mac = ProxyRecipe::new(
            ProxyFormat::ProResProxy,
            ProxySize::P1080,
            3840,
            2160,
            8,
            false,
        )
        .unwrap();
        mac.intra = None;
        let mut linux = mac.clone();
        linux.intra = Some(Intra::H264);
        assert_eq!(mac.codec(), "prores_proxy");
        assert_eq!(linux.codec(), "h264");
        assert!(!serde_json::to_string(&mac).unwrap().contains("intra"));
        assert_ne!(
            ProxyKey::new(&source, &mac).unwrap(),
            ProxyKey::new(&source, &linux).unwrap()
        );
        for recipe in [&mac, &linux] {
            let bytes = serde_json::to_vec(recipe).unwrap();
            assert_eq!(
                &serde_json::from_slice::<ProxyRecipe>(&bytes).unwrap(),
                recipe
            );
        }
        linux.source_depth = 10;
        linux.intra = Some(Intra::Hevc10);
        assert_eq!(linux.codec(), "hevc_10");
        #[cfg(feature = "generation")]
        {
            let preview = linux.avc_preview().unwrap();
            assert_eq!(preview.source_depth, 10);
            assert_eq!(preview.required_depth(), 8);
            assert_ne!(
                ProxyKey::new(&source, &preview).unwrap(),
                ProxyKey::new(&source, &linux).unwrap()
            );
            linux.requested_format = ProxyFormat::ProResHq;
            assert!(linux.avc_preview().is_none());
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn explicit_hevc_stays_ten_bit_even_for_an_eight_bit_source() {
        let recipe = ProxyRecipe::new(
            ProxyFormat::Hevc10, ProxySize::P1080, 1920, 1080, 8, false,
        ).unwrap();
        assert_eq!(recipe.intra, Some(Intra::Hevc10));
        #[cfg(feature = "generation")]
        assert!(recipe.avc_preview().is_none());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn automatic_proxies_fit_hd_even_for_portrait_and_wide_sources() {
        for (w, h) in [(7680, 4320), (2160, 3840), (5120, 1080)] {
            let recipe = ProxyRecipe::new(
                ProxyFormat::ProResProxy,
                ProxySize::Automatic,
                w,
                h,
                8,
                false,
            )
            .unwrap();
            assert!(recipe.width.max(recipe.height) <= 1920);
            assert!(recipe.width.min(recipe.height) <= 1080);
        }
    }

    #[test]
    fn checksum_can_stop_between_chunks() {
        let bytes = vec![7_u8; 3 * 1024 * 1024];
        let mut input = std::io::Cursor::new(bytes);
        let checks = Cell::new(0);
        let result = hash_reader(&mut input, || {
            checks.set(checks.get() + 1);
            if checks.get() > 1 {
                Err(ProxyError::Cancelled)
            } else {
                Ok(())
            }
        });
        assert!(matches!(result, Err(ProxyError::Cancelled)));
        assert!(input.position() < 3 * 1024 * 1024);
    }
}
