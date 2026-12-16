//! The pixels the board draws: images decoded off the main thread at the
//! size they are drawn (power-of-two buckets, so a zoom re-decodes only when
//! it crosses one), and footage playing inline. Interim until
//! pm-storyboard-media lands; the canvas only asks for a picture by path
//! and size.
use crate::video::{Player, TextureCache};
use gpui::{NativeTexture, RenderImage};
use pm_storyboard::Id;
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::Arc,
    time::Instant,
};

/// The long edges an image is decoded at.
const BUCKETS: [u32; 6] = [128, 256, 512, 1024, 2048, 4096];
/// An image not drawn for this long leaves the cache.
const KEEP_SECONDS: f64 = 30.;

/// The bucket for an image drawn `wanted` device pixels long.
pub fn bucket(wanted: f64) -> u32 {
    BUCKETS
        .iter()
        .copied()
        .find(|b| f64::from(*b) >= wanted)
        .unwrap_or(BUCKETS[BUCKETS.len() - 1])
}

enum Slot {
    Loading,
    Ready(Arc<RenderImage>, (u32, u32)),
    Failed,
}

struct Kept {
    slot: Slot,
    used: Instant,
}

/// A picture to draw: the decoded image or a live video frame.
#[derive(Clone)]
pub enum Picture {
    Image(Arc<RenderImage>),
    Texture(Arc<NativeTexture>),
}

pub struct MediaCache {
    images: HashMap<(PathBuf, u32), Kept>,
    /// Source sizes, once read.
    sizes: HashMap<PathBuf, (u32, u32)>,
    players: HashMap<Id, Player>,
    textures: Option<TextureCache>,
    /// Images to drop from the window's atlas.
    retired: Vec<Arc<RenderImage>>,
}

impl MediaCache {
    pub fn new(device: Option<&metal::Device>) -> Self {
        Self {
            images: HashMap::new(),
            sizes: HashMap::new(),
            players: HashMap::new(),
            textures: device.and_then(TextureCache::new),
            retired: Vec::new(),
        }
    }

    /// The image at `path` decoded for a draw `wanted` device pixels long,
    /// or the nearest size decoded while that one is not ready; and the
    /// bucket to decode now, when nothing has asked for it yet.
    pub fn image(&mut self, path: &Path, wanted: f64) -> (Option<(Arc<RenderImage>, (u32, u32))>, Option<u32>) {
        let want = bucket(wanted);
        let key = (path.to_path_buf(), want);
        let now = Instant::now();
        let mut start = None;
        match self.images.get_mut(&key) {
            Some(kept) => {
                kept.used = now;
                if let Slot::Ready(image, size) = &kept.slot {
                    return (Some((image.clone(), *size)), None);
                }
            }
            None => {
                self.images.insert(key, Kept { slot: Slot::Loading, used: now });
                start = Some(want);
            }
        }
        let mut near: Vec<_> = self
            .images
            .iter_mut()
            .filter(|((p, _), k)| p == path && matches!(k.slot, Slot::Ready(..)))
            .map(|((_, b), k)| (*b, k))
            .collect();
        near.sort_by_key(|(b, _)| (i64::from(*b) - i64::from(want)).abs());
        let shown = near.into_iter().find_map(|(_, k)| match &k.slot {
            Slot::Ready(image, size) => {
                k.used = now;
                Some((image.clone(), *size))
            }
            _ => None,
        });
        (shown, start)
    }

    /// Stores a finished decode.
    pub fn finish(&mut self, path: PathBuf, bucket: u32, result: Option<(Arc<RenderImage>, (u32, u32))>) {
        let slot = match result {
            Some((image, size)) => {
                self.sizes.insert(path.clone(), size);
                Slot::Ready(image, size)
            }
            None => Slot::Failed,
        };
        self.images.insert((path, bucket), Kept { slot, used: Instant::now() });
    }

    /// The source size of an image read before.
    pub fn size(&self, path: &Path) -> Option<(u32, u32)> {
        self.sizes.get(path).copied()
    }

    /// Footage `id` playing (or paused on its frame): its newest frame.
    pub fn frame(&mut self, id: Id, at: f64) -> Option<Arc<NativeTexture>> {
        let textures = self.textures.as_ref()?;
        self.players.get_mut(&id)?.poll(at, textures)
    }

    pub fn player(&self, id: Id) -> Option<&Player> {
        self.players.get(&id)
    }

    /// Starts footage `id` from `path` (muted, looping), at `size` pixels.
    pub fn play(&mut self, id: Id, path: &Path, size: (u32, u32)) {
        if self.players.contains_key(&id) {
            if let Some(p) = self.players.get(&id) {
                p.resume();
            }
            return;
        }
        if let Some(mtm) = objc2::MainThreadMarker::new()
            && let Some(player) = Player::open(path, size.0.max(2), size.1.max(2), mtm)
        {
            self.players.insert(id, player);
        }
    }

    pub fn pause(&mut self, id: Id) {
        if let Some(p) = self.players.get(&id) {
            p.pause();
        }
    }

    pub fn playing(&self, id: Id) -> bool {
        self.players.get(&id).is_some_and(Player::is_playing)
    }

    /// Stops footage no longer on the board.
    pub fn retain_players(&mut self, keep: impl Fn(Id) -> bool) {
        self.players.retain(|id, _| keep(*id));
    }

    /// Drops images not drawn for a while; the window frees their atlas
    /// tiles (`take_retired`).
    pub fn sweep(&mut self) {
        let now = Instant::now();
        let mut retired = Vec::new();
        self.images.retain(|_, k| {
            let keep = now.duration_since(k.used).as_secs_f64() < KEEP_SECONDS;
            if !keep && let Slot::Ready(image, _) = &k.slot {
                retired.push(image.clone());
            }
            keep
        });
        self.retired.extend(retired);
    }

    pub fn take_retired(&mut self) -> Vec<Arc<RenderImage>> {
        std::mem::take(&mut self.retired)
    }
}

/// Decodes `path` with its long edge at most `bucket` pixels, as BGRA.
pub fn decode(path: &Path, bucket: u32) -> Option<(Arc<RenderImage>, (u32, u32))> {
    let image = image::open(path).ok()?;
    let size = (image.width(), image.height());
    let long = size.0.max(size.1);
    let image = if long > bucket {
        image.thumbnail(bucket, bucket)
    } else {
        image
    };
    let mut rgba = image.into_rgba8();
    for px in rgba.chunks_exact_mut(4) {
        px.swap(0, 2);
    }
    Some((Arc::new(RenderImage::new(vec![image::Frame::new(rgba)])), size))
}
