//! ALSA's default PCM. PipeWire and PulseAudio route it to the desktop's
//! current sink. Only the difference between cpal's two instants is a
//! duration we can use on the presenter's monotonic clock.

use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::{atomic::AtomicU32, mpsc};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use cpal::traits::{DeviceTrait, StreamTrait};
use cpal::{BufferSize, SampleFormat, SupportedBufferSize};

pub mod input;
mod route;
mod transition;
pub(crate) use transition::Transition;

use super::*;
use crate::clock::host_now_us;

fn error(e: cpal::Error) -> AudioError {
    AudioError::Device(e.to_string())
}

fn interactive_buffer(supported: &SupportedBufferSize) -> BufferSize {
    period(supported, 512)
}

fn period(supported: &SupportedBufferSize, frames: u32) -> BufferSize {
    match *supported {
        SupportedBufferSize::Range { min, max } => BufferSize::Fixed(frames.clamp(min, max)),
        SupportedBufferSize::Unknown => BufferSize::Default,
    }
}

// The deadline is the end of the queued audio, not the callback's start.
// A slow callback can still come back on the same PCM. A removed USB
// device may stop calling back altogether, without reporting an error.
const LATE_US: u64 = 60_000;
const STALLED_US: u64 = 1_000_000;

fn stalled(now: u64, deadline: u64, latest: u64) -> bool {
    // A route probe can itself take time. Check for progress since it began.
    now.saturating_sub(deadline) > STALLED_US && latest == deadline
}

fn count_late(overloads: &AtomicU64, previous: u64, overdue: u64) -> u64 {
    let current = overloads.load(Ordering::Relaxed);
    // ALSA may already have reported this same gap as an xrun.
    if overdue > LATE_US && current == previous {
        overloads.fetch_add(1, Ordering::Relaxed) + 1
    } else {
        current
    }
}

fn presentation(now_us: u64, ts: cpal::OutputStreamTimestamp) -> u64 {
    now_us.saturating_add(ts.playback.duration_since(ts.callback).as_micros() as u64)
}

pub fn default_output_info() -> Result<DeviceInfo> {
    let (device, config) = default_device_config()?;
    Ok(DeviceInfo {
        name: device.description().map_err(error)?.name().to_owned(),
        sample_rate: config.sample_rate(),
        channels: config.channels() as usize,
        // Each callback already includes the current delay in its host time.
        latency_frames: 0,
        safety_offset_frames: 0,
        buffer_frames: match interactive_buffer(config.buffer_size()) {
            BufferSize::Fixed(n) => n,
            BufferSize::Default => 0,
        },
    })
}

pub fn default_output_state(_: u32) -> Option<(u32, u32)> {
    let mut id = DefaultHasher::new();
    device().ok()?.description().ok()?.name().hash(&mut id);
    // cpal names the ALSA alias "Default Audio Device" even after the
    // user remaps it. Desktop sink moves happen inside the sound server.
    // For a direct PCM also notice card reordering and ALSA config edits.
    std::fs::read("/proc/asound/cards").ok().hash(&mut id);
    let user = std::env::var_os("HOME").map(|h| std::path::PathBuf::from(h).join(".asoundrc"));
    for path in user
        .into_iter()
        .chain([std::path::PathBuf::from("/etc/asound.conf")])
    {
        std::fs::metadata(path)
            .and_then(|m| m.modified())
            .ok()
            .hash(&mut id);
    }
    Some(((id.finish() as u32).max(1), 0))
}

pub(crate) fn playback_info() -> DeviceInfo {
    default_output_info().unwrap_or_else(|_| DeviceInfo {
        name: "Default Audio Device".into(),
        sample_rate: 48_000,
        channels: 2,
        latency_frames: 0,
        safety_offset_frames: 0,
        buffer_frames: 512,
    })
}

/// The idle pause closes the PCM. Some ALSA drivers cannot pause, and
/// keeping an exclusive device open would make it unavailable to others.
pub(super) struct Stream {
    commands: mpsc::Sender<Command>,
    worker: Option<JoinHandle<()>>,
    route: Arc<AtomicU32>,
    pcm_rate: Arc<AtomicU32>,
}

enum Command {
    Pause,
    Play,
    Close,
}

impl Drop for Stream {
    fn drop(&mut self) {
        let _ = self.commands.send(Command::Close);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

/// Hand the one ring consumer back when cpal drops its callback, including
/// on a failed open. No lock, allocation or channel send in a render cycle.
struct Loan<F> {
    callback: Option<F>,
    back: mpsc::SyncSender<F>,
}

impl<F> Drop for Loan<F> {
    fn drop(&mut self) {
        if let Some(callback) = self.callback.take() {
            let _ = self.back.send(callback);
        }
    }
}

/// Raw hardware PCMs may only accept integers. Keep the mixer in float,
/// converting into the driver's buffer with scratch allocated before play.
fn convert<T: cpal::SizedSample + cpal::FromSample<f32>>(
    data: &mut cpal::Data,
    scratch: &mut [f32],
    mut render: impl FnMut(&mut [f32], usize),
) {
    let out = data.as_slice_mut::<T>().unwrap();
    let block = scratch.len();
    for (i, chunk) in out.chunks_mut(block).enumerate() {
        render(&mut scratch[..chunk.len()], i * block);
        for (sample, &mixed) in chunk.iter_mut().zip(scratch.iter()) {
            *sample = T::from_sample(mixed.clamp(-1., 1.));
        }
    }
}

struct Output<F> {
    rate: u32,
    channels: usize,
    callbacks: Arc<AtomicU64>,
    overloads: Arc<AtomicU64>,
    route: Arc<AtomicU32>,
    pcm_rate: Arc<AtomicU32>,
    next_frame: Arc<AtomicU64>,
    back: mpsc::SyncSender<F>,
    returned: mpsc::Receiver<F>,
}

impl<F: FnMut(&mut [f32], usize, u64) + Send + 'static> Output<F> {
    fn connect(&self, id: u32, frames: u32) -> Result<cpal::Stream> {
        let (device, supported) = default_device_config()?;
        let channels = usize::from(supported.channels());
        let config = cpal::StreamConfig {
            channels: supported.channels(),
            sample_rate: supported.sample_rate(),
            buffer_size: period(supported.buffer_size(), frames),
        };
        let mut output = route::Route::new(self.rate, self.channels, config.sample_rate, channels)?;
        let format = supported.sample_format();
        let mut scratch = match format {
            SampleFormat::F32 => Vec::new(),
            SampleFormat::I16 | SampleFormat::I24 | SampleFormat::I32 | SampleFormat::U16 => {
                vec![0.; 4096 * channels]
            }
            _ => {
                return Err(AudioError::Device(format!(
                    "unsupported output format {format}"
                )));
            }
        };
        let rate = u64::from(config.sample_rate);
        let count = self.callbacks.clone();
        let overload = self.overloads.clone();
        let late = self.overloads.clone();
        let mut previous = late.load(Ordering::Relaxed);
        let route = self.route.clone();
        let next_frame = self.next_frame.clone();
        let mut loan = Loan {
            callback: self.returned.recv().ok(),
            back: self.back.clone(),
        };
        let stream = device
            .build_output_stream_raw(
                config,
                format,
                move |data, cb| {
                    let now = host_now_us();
                    let overdue = now.saturating_sub(next_frame.load(Ordering::Relaxed));
                    previous = count_late(&late, previous, overdue);
                    let host_us = presentation(now, cb.timestamp());
                    let frames = data.len() / channels;
                    next_frame.store(
                        host_us + frames as u64 * 1_000_000 / rate,
                        Ordering::Relaxed,
                    );
                    count.fetch_add(1, Ordering::Relaxed);
                    let callback = loan.callback.as_mut().unwrap();
                    let mut render = |samples: &mut [f32], offset: usize| {
                        let elapsed = (offset / channels) as u64 * 1_000_000 / rate;
                        output.render(samples, host_us + elapsed, callback);
                    };
                    match format {
                        SampleFormat::F32 => render(data.as_slice_mut().unwrap(), 0),
                        SampleFormat::I16 => convert::<i16>(data, &mut scratch, render),
                        SampleFormat::I24 => convert::<cpal::I24>(data, &mut scratch, render),
                        SampleFormat::I32 => convert::<i32>(data, &mut scratch, render),
                        SampleFormat::U16 => convert::<u16>(data, &mut scratch, render),
                        _ => unreachable!(),
                    }
                },
                move |e| {
                    if e.kind() == cpal::ErrorKind::Xrun {
                        overload.fetch_add(1, Ordering::Relaxed);
                    } else {
                        route.store(0, Ordering::Release);
                    }
                },
                None,
            )
            .map_err(error)?;
        self.next_frame.store(host_now_us(), Ordering::Relaxed);
        self.pcm_rate
            .store(supported.sample_rate(), Ordering::Relaxed);
        self.route.store(id, Ordering::Release);
        if let Err(e) = stream.play() {
            self.route.store(0, Ordering::Release);
            return Err(error(e));
        }
        Ok(stream)
    }

    /// Keep the same transport and ring across a route change. When the
    /// output disappears, run them silently on CLOCK_MONOTONIC until a PCM
    /// opens again. A disconnected USB device can simply stop calling back.
    fn run(self, mut stream: Option<cpal::Stream>, commands: mpsc::Receiver<Command>) {
        let rate = self.rate;
        let mut route = self.route.load(Ordering::Acquire);
        // ALSA fixes the period at open. After repeated misses give this
        // route more headroom on the next normal open (e.g. after idle).
        // Never interrupt playback just to resize the buffer.
        let mut last_route = route;
        let mut at_open = 0;
        let mut reopen = |id| {
            let total = self.overloads.load(Ordering::Relaxed);
            let increase = id == last_route && total.saturating_sub(at_open) >= 2;
            last_route = id;
            at_open = total;
            if increase && let Ok(stream) = self.connect(id, 1024) {
                return Some(stream);
            }
            self.connect(id, 512).ok()
        };
        let mut checked_deadline = None;
        let mut next_probe = Instant::now() + Duration::from_secs(1);
        let mut paused = false;
        let mut retry = true;
        let mut silence = vec![0.; 512 * self.channels];
        let mut next = host_now_us();
        loop {
            let wait = if paused {
                Duration::from_secs(60)
            } else if stream.is_some() {
                Duration::from_millis(20)
            } else {
                Duration::from_micros(next.saturating_sub(host_now_us()))
            };
            match commands.recv_timeout(wait) {
                Ok(Command::Close) | Err(mpsc::RecvTimeoutError::Disconnected) => break,
                Ok(Command::Pause) => {
                    paused = true;
                    stream = None;
                    self.route.store(0, Ordering::Release);
                    continue;
                }
                Ok(Command::Play) => {
                    paused = false;
                    next = host_now_us();
                    next_probe = Instant::now();
                }
                Err(mpsc::RecvTimeoutError::Timeout) if paused => continue,
                Err(mpsc::RecvTimeoutError::Timeout) => {}
            }
            let probe = Instant::now() >= next_probe;
            if probe {
                retry = true;
                next_probe = Instant::now() + Duration::from_secs(1);
            }
            let deadline = self.next_frame.load(Ordering::Relaxed);
            let overdue = host_now_us().saturating_sub(deadline);
            // Check for a real unplug or remap at the old timeout, once
            // per gap. A late callback alone must not tear down the PCM.
            let late = stream.is_some() && overdue > LATE_US && checked_deadline != Some(deadline);
            if late {
                checked_deadline = Some(deadline);
            }
            let changed = if probe || late {
                let old = route;
                route = default_output_state(rate).map_or(0, |s| s.0);
                old != route
            } else {
                false
            };
            if stream.is_some()
                && (changed
                    || self.route.load(Ordering::Acquire) == 0
                    || stalled(
                        host_now_us(),
                        deadline,
                        self.next_frame.load(Ordering::Relaxed),
                    ))
            {
                stream = None;
                self.route.store(0, Ordering::Release);
                // Continue at the end of the last submitted buffer. Bound
                // catch-up after system sleep or a suspended sound server.
                next = self
                    .next_frame
                    .load(Ordering::Relaxed)
                    .max(host_now_us().saturating_sub(80_000));
                // Retry once immediately, then wait for the regular probe
                // if the server keeps dropping the stream.
                if !probe && (retry || changed) && route != 0 {
                    retry = false;
                    stream = reopen(route);
                }
            }
            if stream.is_none() && probe && route != 0 {
                stream = reopen(route);
            }
            if stream.is_none() && next <= host_now_us() {
                let Ok(mut callback) = self.returned.recv() else {
                    break;
                };
                callback(&mut silence, self.channels, next);
                let _ = self.back.send(callback);
                next = (next + 512_000_000 / u64::from(rate))
                    .max(host_now_us().saturating_sub(80_000));
            }
        }
    }
}

impl OutputStream {
    pub fn open(callback: impl FnMut(&mut [f32], usize, u64) + Send + 'static) -> Result<Self> {
        let info = default_output_info()?;
        let channels = info.channels;
        Self::with_info(info, channels, callback)
    }

    pub(crate) fn with_info(
        mut info: DeviceInfo,
        channels: usize,
        callback: impl FnMut(&mut [f32], usize, u64) + Send + 'static,
    ) -> Result<Self> {
        let (back, returned) = mpsc::sync_channel(1);
        let _ = back.send(callback);
        let output = Output {
            rate: info.sample_rate,
            channels,
            callbacks: Arc::default(),
            overloads: Arc::default(),
            route: Arc::default(),
            pcm_rate: Arc::new(AtomicU32::new(info.sample_rate)),
            next_frame: Arc::default(),
            back,
            returned,
        };
        let active =
            default_output_state(info.sample_rate).and_then(|(id, _)| output.connect(id, 512).ok());
        if let Some(stream) = &active {
            info.buffer_frames = stream.buffer_size().unwrap_or(info.buffer_frames);
        }
        let callbacks = output.callbacks.clone();
        let overloads = output.overloads.clone();
        let route = output.route.clone();
        let pcm_rate = output.pcm_rate.clone();
        let (commands, rx) = mpsc::channel();
        let worker = std::thread::Builder::new()
            .name("pm-alsa".into())
            .spawn(move || output.run(active, rx))?;
        Ok(Self {
            stream: Stream {
                commands,
                worker: Some(worker),
                route,
                pcm_rate,
            },
            info,
            callbacks,
            overloads,
        })
    }

    pub(crate) fn pcm_rate(&self) -> u32 {
        self.stream.pcm_rate.load(Ordering::Relaxed)
    }

    pub(crate) fn connected(&self) -> bool {
        self.stream.route.load(Ordering::Acquire) != 0
    }

    pub fn pause(&self) -> Result<()> {
        self.stream
            .commands
            .send(Command::Pause)
            .map_err(|_| AudioError::Device("output stopped".into()))
    }

    pub fn play(&self) -> Result<()> {
        self.stream
            .commands
            .send(Command::Play)
            .map_err(|_| AudioError::Device("output stopped".into()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn alsa_uses_only_the_queue_delay() {
        let now = 9_800_000_000;
        for origin in [0, 3600, 120_000] {
            let callback = cpal::StreamInstant::new(origin, 999_000_000);
            let playback = cpal::StreamInstant::new(origin + 1, 2_500_000);
            let ts = cpal::OutputStreamTimestamp { callback, playback };
            assert_eq!(presentation(now, ts), now + 3500);
            assert_eq!(
                presentation(
                    now,
                    cpal::OutputStreamTimestamp {
                        callback: playback,
                        playback: callback
                    }
                ),
                now
            );
        }
    }

    #[test]
    fn late_callbacks_recover_on_the_same_pcm() {
        let deadline = 2_000_000;
        assert!(!stalled(deadline - 1, deadline, deadline));
        assert!(!stalled(deadline + 110_000, deadline, deadline));
        assert!(!stalled(
            deadline + 1_100_000,
            deadline,
            deadline + 1_100_000
        ));
        assert!(stalled(deadline + 1_100_000, deadline, deadline));
    }

    #[test]
    fn count_a_missed_deadline_once_even_if_alsa_reported_it() {
        let overloads = AtomicU64::new(0);
        assert_eq!(count_late(&overloads, 0, 0), 0);
        assert_eq!(count_late(&overloads, 0, 110_000), 1);
        overloads.fetch_add(1, Ordering::Relaxed);
        assert_eq!(count_late(&overloads, 1, 110_000), 2);
        assert_eq!(count_late(&overloads, 2, 110_000), 3);
        assert_eq!(overloads.load(Ordering::Relaxed), 3);
    }

    #[test]
    fn alsa_period_respects_device_limits() {
        use SupportedBufferSize::*;
        assert_eq!(
            interactive_buffer(&Range { min: 64, max: 2048 }),
            BufferSize::Fixed(512)
        );
        assert_eq!(
            interactive_buffer(&Range { min: 32, max: 128 }),
            BufferSize::Fixed(128)
        );
        assert_eq!(
            interactive_buffer(&Range {
                min: 1024,
                max: 4096
            }),
            BufferSize::Fixed(1024)
        );
        assert_eq!(interactive_buffer(&Unknown), BufferSize::Default);
        assert_eq!(
            period(&Range { min: 64, max: 768 }, 1024),
            BufferSize::Fixed(768)
        );
    }
}
