//! FFmpeg encoders in the order the movie sink and proxy jobs try them.
//! Only opening one can say whether this picture and rate work.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Backend {
    Nvenc,
    Vulkan(u32),
    OpenH264,
    /// The lossless test build requests this directly.
    Ffv1,
}

impl Backend {
    pub fn hardware(self) -> bool {
        matches!(self, Self::Nvenc | Self::Vulkan(_))
    }

    pub fn name(self, hevc: bool) -> &'static str {
        match self {
            Self::Nvenc if hevc => "hevc_nvenc",
            Self::Nvenc => "h264_nvenc",
            Self::Vulkan(_) if hevc => "hevc_vulkan",
            Self::Vulkan(_) => "h264_vulkan",
            Self::OpenH264 => "libopenh264",
            Self::Ffv1 => "ffv1",
        }
    }
}

/// On a laptop the second adapter may be the one with an encoder.
/// Stop at the first missing device, or after sixteen driver failures.
pub struct Encoders {
    next: Option<Backend>,
    software: Option<Backend>,
}

impl Encoders {
    pub fn new(hevc: bool) -> Self {
        Self {
            software: (!hevc).then_some(Backend::OpenH264),
            ..Self::hardware_only()
        }
    }

    /// A format query must never open the processor or download anything.
    pub fn hardware_only() -> Self {
        Self {
            next: Some(Backend::Nvenc),
            software: None,
        }
    }

    pub fn skip_hardware(&mut self) {
        self.next = self.software;
    }
}

impl Iterator for Encoders {
    type Item = Backend;

    fn next(&mut self) -> Option<Backend> {
        use Backend::*;
        let current = self.next?;
        self.next = match current {
            Nvenc => Some(Vulkan(0)),
            Vulkan(i) if i < 15 => Some(Vulkan(i + 1)),
            Vulkan(_) => self.software,
            OpenH264 | Ffv1 => None,
        };
        Some(current)
    }
}

/// OpenH264's maximum coded picture, including partial macroblocks.
pub fn openh264_fits(width: u32, height: u32) -> bool {
    u64::from(width.div_ceil(16)) * u64::from(height.div_ceil(16)) <= 36_864
}

/// What stays free for everything else on the computer.
const SPARE: u64 = 1_500_000_000;

/// Refuses an encoder that would take the computer's last memory. NVENC pins
/// its frames in main memory, where they can't be swapped and no limit on the
/// process holds them back: measured, up to 365 bytes a pixel for 8 bits and
/// 441 for 10, over 12 GB for an 8K picture.
pub fn shortfall(width: u32, height: u32, ten: bool, available: Option<u64>) -> Option<(u64, u64)> {
    let a_pixel = if ten { 450 } else { 375 };
    let needed = (u64::from(width) * u64::from(height)).saturating_mul(a_pixel);
    match available {
        Some(available) if available < needed.saturating_add(SPARE) => Some((needed, available)),
        _ => None,
    }
}

/// The memory a program can still take without anything being swapped out. A
/// box of the cloud's can't see it, and is `told` (`pm-machine`); what isn't a
/// number counts as not told.
pub fn available(told: Option<&str>) -> Option<u64> {
    if let Some(told) = told.and_then(|told| told.parse().ok()) {
        return Some(told);
    }
    let all = std::fs::read_to_string("/proc/meminfo").ok()?;
    let line = all.lines().find_map(|l| l.strip_prefix("MemAvailable:"))?;
    Some(line.trim().strip_suffix(" kB")?.parse::<u64>().ok()? * 1024)
}

#[cfg(test)]
mod tests {
    use super::{Backend::*, Encoders};

    #[test]
    fn partial_blocks_count_toward_the_limit() {
        assert!(super::openh264_fits(4096, 2304));
        assert!(!super::openh264_fits(4096, 2305));
        assert!(!super::openh264_fits(u32::MAX, u32::MAX));
    }

    #[test]
    fn only_h264_can_continue_without_a_device() {
        for hevc in [false, true] {
            let mut choices = Encoders::new(hevc);
            assert_eq!(choices.next(), Some(Nvenc));
            assert_eq!(choices.next(), Some(Vulkan(0)));
            assert_eq!(choices.next(), Some(Vulkan(1)));
            choices.skip_hardware();
            assert_eq!(choices.next(), (!hevc).then_some(OpenH264));
            assert_eq!(choices.next(), None);
        }
    }
}
