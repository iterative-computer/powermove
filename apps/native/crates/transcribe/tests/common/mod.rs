use std::process::Command;

#[cfg(not(target_os = "linux"))]
pub fn say(text: &str) -> Vec<f32> {
    let out = std::env::temp_dir().join(format!("pm-transcribe-say-{}.wav", std::process::id()));
    let ok = Command::new("/usr/bin/say")
        .args(["--file-format=WAVE", "--data-format=LEF32@16000", "-o"])
        .arg(&out)
        .arg(text)
        .status()
        .unwrap()
        .success();
    assert!(ok, "say failed");
    let bytes = std::fs::read(&out).unwrap();
    std::fs::remove_file(&out).unwrap();
    // The `data` chunk of a float WAVE file.
    let at = bytes.windows(4).position(|w| w == b"data").unwrap();
    bytes[at + 8..]
        .chunks_exact(4)
        .map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]]))
        .collect()
}

/// espeak-ng emits mono PCM16 WAVE. Resample these short test sentences
/// to the recognizer's 16 kHz, without depending on an audio device.
#[cfg(target_os = "linux")]
pub fn say(text: &str) -> Vec<f32> {
    let out = Command::new("espeak-ng")
        .args(["--stdout", "-v", "en-us", "-s", "145", text])
        .output()
        .expect("install espeak-ng for the real speech tests");
    assert!(out.status.success());
    let wav = out.stdout;
    let rate = u32::from_le_bytes(wav[24..28].try_into().unwrap()) as usize;
    let at = wav.windows(4).position(|w| w == b"data").unwrap();
    let pcm: Vec<_> = wav[at + 8..]
        .chunks_exact(2)
        .map(|v| f32::from(i16::from_le_bytes([v[0], v[1]])) / 32768.)
        .collect();
    (0..(pcm.len() - 1) * 16_000 / rate)
        .map(|i| {
            let j = i * rate / 16_000;
            let t = (i * rate % 16_000) as f32 / 16_000.;
            pcm[j] + t * (pcm[j + 1] - pcm[j])
        })
        .collect()
}
