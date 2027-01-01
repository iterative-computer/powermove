//! The output device and the presentation latency the master clock folds in.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::error::{AudioError, Result};

#[cfg(target_os = "macos")]
mod mac;
#[cfg(target_os = "macos")]
pub use mac::{coreaudio, default_output_info, default_output_state};

#[cfg(all(target_os = "linux", feature = "output"))]
pub(crate) mod linux;
#[cfg(all(target_os = "linux", feature = "output"))]
pub use linux::{default_output_info, default_output_state, input};

#[cfg(any(target_os = "macos", all(target_os = "linux", feature = "output")))]
fn device() -> Result<cpal::Device> {
    use cpal::traits::HostTrait;
    let host = cpal::default_host();
    host.default_output_device()
        .ok_or_else(|| AudioError::Device("no output device".into()))
}

#[cfg(any(target_os = "macos", all(target_os = "linux", feature = "output")))]
fn default_device_config() -> Result<(cpal::Device, cpal::SupportedStreamConfig)> {
    use cpal::traits::DeviceTrait;
    let device = device()?;
    let config = device
        .default_output_config()
        .map_err(|e| AudioError::Device(e.to_string()))?;
    Ok((device, config))
}

/// What the default output device reports.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceInfo {
    pub name: String,
    pub sample_rate: u32,
    pub channels: usize,
    /// Device latency plus output stream latency, in frames.
    pub latency_frames: u32,
    pub safety_offset_frames: u32,
    pub buffer_frames: u32,
}

impl DeviceInfo {
    pub fn latency_us(&self) -> u32 {
        (self.latency_frames as u64 * 1_000_000 / self.sample_rate.max(1) as u64) as u32
    }
}

#[cfg(not(any(target_os = "macos", all(target_os = "linux", feature = "output"))))]
pub fn default_output_state(_: u32) -> Option<(u32, u32)> {
    None
}

#[cfg(not(any(target_os = "macos", all(target_os = "linux", feature = "output"))))]
pub fn default_output_info() -> Result<DeviceInfo> {
    Err(AudioError::Device("no output device".into()))
}

#[cfg(all(target_os = "linux", feature = "output"))]
use linux::Stream;
#[cfg(target_os = "macos")]
type Stream = cpal::Stream;
#[cfg(not(any(target_os = "macos", all(target_os = "linux", feature = "output"))))]
type Stream = std::convert::Infallible;

/// A running output stream. The callback receives the interleaved buffer,
/// its channel count, and the host time (µs) of its first frame at the
/// device output.
pub struct OutputStream {
    stream: Stream,
    pub info: DeviceInfo,
    callbacks: Arc<AtomicU64>,
    overloads: Arc<AtomicU64>,
}

#[cfg(not(any(target_os = "macos", all(target_os = "linux", feature = "output"))))]
impl OutputStream {
    pub fn open(_: impl FnMut(&mut [f32], usize, u64) + Send + 'static) -> Result<OutputStream> {
        Err(AudioError::Device("no output device".into()))
    }

    pub fn pause(&self) -> Result<()> {
        match self.stream {}
    }

    pub fn play(&self) -> Result<()> {
        match self.stream {}
    }
}

impl OutputStream {
    /// Callbacks so far.
    pub fn callbacks(&self) -> u64 {
        self.callbacks.load(Ordering::Relaxed)
    }

    /// Device I/O cycles that overran their deadline (HAL overloads).
    pub fn overloads(&self) -> u64 {
        self.overloads.load(Ordering::Relaxed)
    }
}
