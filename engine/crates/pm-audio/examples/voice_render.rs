//! Voice Enhance over a recording, for measuring it: interleaved f32 at
//! 48 kHz on stdin, the enhanced signal (aligned: the effect's latency
//! taken off) on stdout.
//!
//! ffmpeg -i in.mp4 -f f32le -ac 1 -ar 48000 - |
//!   cargo run --release --example voice_render -- 1 70 50 |
//!   ffmpeg -f f32le -ac 1 -ar 48000 -i - out.wav
//!
//! Arguments: channels, amount (0–100), dereverb (0–100).
use pm_audio::fx::{Values, voice::Voice};
use std::io::{Read, Write};

fn main() {
    let args: Vec<f64> = std::env::args()
        .skip(1)
        .map(|a| a.parse().expect("channels amount dereverb"))
        .collect();
    let [channels, amount, dereverb] = args[..] else {
        panic!("voice_render <channels> <amount> <dereverb>");
    };
    let channels = channels as usize;
    let mut raw = Vec::new();
    std::io::stdin().read_to_end(&mut raw).unwrap();
    let samples: Vec<f32> = raw
        .chunks_exact(4)
        .map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]]))
        .collect();
    let frames = samples.len() / channels;
    let mut voice = Voice::new(channels, 48_000.0);
    let def = pm_fx_defs::audio::voice();
    let mut values = Values::defaults(&def);
    values.set("dereverb", dereverb);
    voice.configure(&values);
    let latency = voice.latency();
    // The input, then silence to flush the latency.
    let mut buf: Vec<Vec<f32>> = (0..channels)
        .map(|c| {
            let mut ch: Vec<f32> = (0..frames).map(|i| samples[i * channels + c]).collect();
            ch.resize(frames + latency, 0.0);
            ch
        })
        .collect();
    let n = frames + latency;
    let wet = vec![(amount / 100.0) as f32; n];
    for at in (0..n).step_by(4096) {
        voice.run(&mut buf, at, (at + 4096).min(n), &wet[at..(at + 4096).min(n)]);
    }
    let mut out = Vec::with_capacity(frames * channels * 4);
    for i in latency..n {
        for ch in &buf {
            out.extend_from_slice(&ch[i].to_le_bytes());
        }
    }
    std::io::stdout().write_all(&out).unwrap();
}
