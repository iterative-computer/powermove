//! Which size to decode or play a picture at, for the size it is drawn.
//! Sizes come in power-of-two buckets of the long edge so a picture drawn at
//! any zoom decodes once per octave, never above its source and never below
//! the pixels it covers.

/// The smallest bucket: tiles smaller than this are not worth another decode.
pub const MIN_BUCKET: u32 = 64;
/// The largest bucket any picture is decoded at.
pub const MAX_BUCKET: u32 = 8192;

/// The power-of-two long edge that covers `wanted` device pixels.
pub fn bucket(wanted: f64) -> u32 {
    if !wanted.is_finite() || wanted <= f64::from(MIN_BUCKET) {
        return MIN_BUCKET;
    }
    let wanted = wanted.min(f64::from(MAX_BUCKET)).ceil() as u32;
    wanted.next_power_of_two().clamp(MIN_BUCKET, MAX_BUCKET)
}

/// `source` scaled so its long edge is `long` (never above the source),
/// keeping its aspect, with even sides (4:2:0 video scales cleanly to them)
/// and at least 2 pixels.
pub fn fit(source: (u32, u32), long: u32) -> (u32, u32) {
    let (w, h) = source;
    if w == 0 || h == 0 {
        return (0, 0);
    }
    let source_long = w.max(h);
    if long >= source_long {
        return (w, h);
    }
    let scale = f64::from(long) / f64::from(source_long);
    let even = |v: u32| ((f64::from(v) * scale / 2.).round() as u32 * 2).max(2);
    if w >= h {
        (long, even(h))
    } else {
        (even(w), long)
    }
}

/// The size to decode `source` at for a picture drawn `wanted` device
/// pixels on its long edge.
pub fn size_for(source: (u32, u32), wanted: f64) -> (u32, u32) {
    fit(source, bucket(wanted))
}

/// A bucket that follows a drawn size with hysteresis: it grows as soon as
/// the picture is drawn larger than its bucket (anything else upscales), and
/// shrinks only once the next bucket down covers the drawn size with a
/// fifth to spare, so a zoom that hovers at a boundary does not flip
/// between two decodes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Lod {
    bucket: Option<u32>,
}

impl Lod {
    /// The bucket in use, if any.
    pub fn bucket(&self) -> Option<u32> {
        self.bucket
    }

    /// Follows the drawn size; returns the new bucket when it changes.
    pub fn update(&mut self, wanted: f64) -> Option<u32> {
        let target = bucket(wanted);
        let next = match self.bucket {
            None => target,
            Some(current) if target > current => target,
            Some(current) if current > MIN_BUCKET && wanted * 1.2 <= f64::from(current / 2) => {
                bucket(wanted * 1.2)
            }
            Some(current) => current,
        };
        (self.bucket != Some(next)).then(|| {
            self.bucket = Some(next);
            next
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn buckets_are_powers_of_two_covering_the_drawn_size() {
        assert_eq!(bucket(0.), 64);
        assert_eq!(bucket(f64::NAN), 64);
        assert_eq!(bucket(64.), 64);
        assert_eq!(bucket(65.), 128);
        assert_eq!(bucket(320.), 512);
        assert_eq!(bucket(512.), 512);
        assert_eq!(bucket(640.), 1024);
        assert_eq!(bucket(1280.), 2048);
        assert_eq!(bucket(1e9), 8192);
    }

    #[test]
    fn sizes_keep_the_aspect_and_never_exceed_the_source() {
        assert_eq!(fit((3840, 2160), 512), (512, 288));
        assert_eq!(fit((3840, 2160), 2048), (2048, 1152));
        assert_eq!(fit((3840, 2160), 4096), (3840, 2160));
        assert_eq!(fit((2160, 3840), 1024), (576, 1024));
        assert_eq!(fit((1920, 1080), 1000), (1000, 562));
        assert_eq!(fit((4000, 3), 64), (64, 2));
        assert_eq!(fit((0, 10), 64), (0, 0));
        assert_eq!(size_for((3840, 2160), 320.), (512, 288));
        assert_eq!(size_for((3840, 2160), 1280.), (2048, 1152));
    }

    #[test]
    fn the_bucket_grows_at_once_and_shrinks_with_room_to_spare() {
        let mut lod = Lod::default();
        assert_eq!(lod.update(300.), Some(512));
        assert_eq!(lod.update(300.), None);
        assert_eq!(lod.update(513.), Some(1024));
        // 1024 / 2 = 512 covers 500, but not with a fifth to spare.
        assert_eq!(lod.update(500.), None);
        assert_eq!(lod.update(430.), None);
        assert_eq!(lod.update(420.), Some(512));
        assert_eq!(lod.update(511.), None);
        assert_eq!(lod.update(100.), Some(128));
        assert_eq!(lod.update(20.), Some(64));
        assert_eq!(lod.update(0.), None);
        assert_eq!(lod.bucket(), Some(64));
    }
}
