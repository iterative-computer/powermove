//! Voice recording through ALSA. Listing hints does not open capture devices.
//! Only the input chosen by the person is opened, through its usual desktop
//! route. File I/O and metering stay off the device thread.

use super::{error, interactive_buffer};
use crate::error::{AudioError, Result};
use crate::offline::{PcmFormat, WavWriter};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, Sample, SampleFormat, SizedSample};
use std::fs::File;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::{SyncSender, sync_channel};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

/// The device itself, so a change to the list never selects another row.
pub struct Input {
    pub name: String,
    device: cpal::Device,
}

pub fn inputs() -> Vec<Input> {
    let host = cpal::default_host();
    let mut inputs = Vec::new();
    if let Some(device) = host.default_input_device() {
        inputs.push(Input {
            name: "System Default".into(),
            device,
        });
    }
    if let Ok(devices) = host.input_devices() {
        for device in devices {
            let Ok(id) = device.id() else { continue };
            // ALSA also advertises converters which need a slave PCM.
            if matches!(
                id.id(),
                "default" | "null" | "lavrate" | "samplerate" | "speexrate" | "speex"
                    | "upmix" | "vdownmix"
            ) {
                continue;
            }
            let name = device
                .description()
                .map(|d| d.name().to_owned())
                .unwrap_or_else(|_| id.id().to_owned());
            inputs.push(Input { name, device });
        }
    }
    inputs
}

const BLOCK: usize = 1024;
type Block = ([f32; BLOCK], usize);

fn send<T: SizedSample>(data: &cpal::Data, channels: usize, tx: &SyncSender<Block>) -> bool
where
    f32: FromSample<T>,
{
    let frames = data.as_slice::<T>().unwrap().chunks_exact(channels);
    let mut samples = [0.; BLOCK];
    let mut n = 0;
    for frame in frames {
        samples[n] = frame.iter().copied().map(f32::from_sample).sum::<f32>() / channels as f32;
        n += 1;
        if n == BLOCK {
            if tx.try_send((samples, n)).is_err() {
                return false;
            }
            n = 0;
        }
    }
    n == 0 || tx.try_send((samples, n)).is_ok()
}

#[derive(Default)]
struct State {
    failed: AtomicBool,
    level: AtomicU32,
    last_ms: AtomicU64,
}

/// A mono WAV at the device rate, ready for the movie's AAC encoder.
pub struct Microphone {
    stream: cpal::Stream,
    state: Arc<State>,
    began: Instant,
    writer: JoinHandle<Result<()>>,
}

impl Input {
    pub fn record(&self, file: &Path) -> Result<Microphone> {
        let config = self.device.default_input_config().map_err(error)?;
        let channels = usize::from(config.channels());
        let format = config.sample_format();
        let mut stream_config = config.config();
        stream_config.buffer_size = interactive_buffer(config.buffer_size());
        let mut wav = WavWriter::new(File::create(file)?, PcmFormat::S16, 1, config.sample_rate())?;
        let (tx, rx) = sync_channel::<Block>(128);
        let state = Arc::new(State::default());
        let (callback, errors) = (state.clone(), state.clone());
        let stream = self
            .device
            .build_input_stream_raw(
                stream_config,
                format,
                move |data, _| {
                    let ok = match format {
                        SampleFormat::F32 => send::<f32>(data, channels, &tx),
                        SampleFormat::I16 => send::<i16>(data, channels, &tx),
                        SampleFormat::I24 => send::<cpal::I24>(data, channels, &tx),
                        SampleFormat::I32 => send::<i32>(data, channels, &tx),
                        SampleFormat::U16 => send::<u16>(data, channels, &tx),
                        _ => false,
                    };
                    if !ok {
                        callback.failed.store(true, Ordering::Relaxed);
                    }
                },
                move |_| errors.failed.store(true, Ordering::Relaxed),
                None,
            )
            .map_err(error)?;
        // A sleeping desktop source can take over a second to wake up.
        // Wait on the setup worker, so the take never starts ahead of
        // its voice. A silent block is enough.
        stream.play().map_err(error)?;
        let opening = rx
            .recv_timeout(Duration::from_secs(4))
            .map_err(|_| AudioError::Device("Microphone did not start".into()))?;
        let began = Instant::now();
        let meter = state.clone();
        let writer = thread::Builder::new().name("pm-voice".into()).spawn(move || {
            let mut first = 0;
            for (samples, len) in std::iter::once(opening).chain(rx) {
                let block = &samples[..len];
                let power = block.iter().map(|s| s * s).sum::<f32>() / len as f32;
                let level = ((10. * power.log10() + 56.) / 56.).clamp(0., 1.);
                meter.level.store(level.to_bits(), Ordering::Relaxed);
                meter
                    .last_ms
                    .store(began.elapsed().as_millis() as u64, Ordering::Relaxed);
                wav.write(first, block)?;
                first += len as i64;
            }
            wav.finish()?;
            if first == 0 || meter.failed.load(Ordering::Relaxed) {
                return Err(AudioError::Device("Microphone stopped responding".into()));
            }
            Ok(())
        })?;
        Ok(Microphone {
            stream,
            state,
            began,
            writer,
        })
    }
}

impl Microphone {
    pub fn running(&self) -> bool {
        !self.writer.is_finished()
            && !self.state.failed.load(Ordering::Relaxed)
            && (self.began.elapsed().as_millis() as u64) < self.state.last_ms.load(Ordering::Relaxed) + 2000
    }

    pub fn level(&self) -> f32 {
        f32::from_bits(self.state.level.load(Ordering::Relaxed))
    }

    /// Stop listening now. The caller can wait for the WAV header on a worker.
    pub fn stop(self) -> JoinHandle<Result<()>> {
        drop(self.stream);
        self.writer
    }
}
