//! Level taps for the mixer's meters: the raw sample peak and RMS of the
//! latest window of a strip or the master, per channel.
//!
//! These are the numbers the legacy taps measure (`measureBlock` over an
//! `AnalyserNode` window of 2048 samples, upmixed to two channels); the
//! ballistics (peak fall, hold, RMS integration) stay in the mixer panel
//! (`mixer/levels.ts`). Strip taps read the strip's sum before the monitor
//! solo, as the legacy taps do, so a soloed-away strip still meters.

use serde::Serialize;

/// The legacy tap window.
pub const WINDOW: usize = 2048;

/// Peak and RMS (linear) of one channel over the window.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize)]
pub struct Level {
    pub peak: f32,
    pub rms: f32,
}

/// A running window per channel.
#[derive(Clone, Debug)]
pub struct Tap {
    rings: Vec<Vec<f32>>,
    at: usize,
    filled: usize,
    /// How many of the window's samples may be other than zero: none once
    /// a window of silence has followed the last samples pushed.
    sounding: usize,
}

impl Tap {
    pub fn new(channels: usize) -> Tap {
        Tap {
            rings: vec![vec![0.0; WINDOW]; channels],
            at: 0,
            filled: 0,
            sounding: 0,
        }
    }

    /// Appends planar samples (`frames` per channel).
    pub fn push(&mut self, planar: &[Vec<f32>], frames: usize) {
        let skip = frames.saturating_sub(WINDOW);
        for (ring, src) in self.rings.iter_mut().zip(planar) {
            let mut at = self.at;
            for &v in &src[skip..frames] {
                ring[at] = v;
                at = (at + 1) % WINDOW;
            }
        }
        self.at = (self.at + frames - skip) % WINDOW;
        self.filled = (self.filled + frames).min(WINDOW);
        if frames > 0 {
            self.sounding = WINDOW;
        }
    }

    /// Appends `frames` of silence, as [`Self::push`] of zeros would. Once
    /// the window holds nothing else there is nothing left to write.
    pub fn push_silence(&mut self, frames: usize) {
        let n = frames.min(WINDOW);
        if self.sounding > 0 {
            for ring in &mut self.rings {
                let mut at = self.at;
                for _ in 0..n {
                    ring[at] = 0.0;
                    at = (at + 1) % WINDOW;
                }
            }
            self.sounding = self.sounding.saturating_sub(n);
        }
        self.at = (self.at + n) % WINDOW;
        self.filled = (self.filled + frames).min(WINDOW);
    }

    /// The levels over the window, per channel (`measureBlock`).
    pub fn levels(&self) -> Vec<Level> {
        if self.sounding == 0 {
            return vec![Level::default(); self.rings.len()];
        }
        self.rings
            .iter()
            .map(|ring| {
                let mut peak = 0f32;
                let mut sum = 0f64;
                for &v in ring {
                    peak = peak.max(v.abs());
                    sum += (v as f64) * (v as f64);
                }
                Level {
                    peak,
                    rms: (sum / WINDOW as f64).sqrt() as f32,
                }
            })
            .collect()
    }
}

/// Levels of every strip and the master at one media position.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Meters {
    /// Project sample index just after the window.
    pub position: i64,
    pub strips: Vec<(String, Vec<Level>)>,
    pub master: Vec<Level>,
    /// Gain reduction of each dynamics effect in the render (dB, at most
    /// 0), per strip (its layer id) and the master bus (`""`).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub reductions: Vec<(String, Vec<(String, f32)>)>,
    /// The master's integrated loudness (LUFS, `None` under the gate) and
    /// true peak (dBTP) over what has played since the last jump.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub master_loudness: Option<(Option<f64>, f64)>,
}

#[derive(Default)]
struct Heard {
    reductions: Vec<(String, Vec<(String, f32)>)>,
    master_loudness: Option<(Option<f64>, f64)>,
}

/// What playback last published with its meters. The panels of this
/// process (Properties' gain-reduction meters, the Audio panel's master)
/// read it as they draw, so a reading needs no publication.
static HEARD: std::sync::Mutex<Heard> = std::sync::Mutex::new(Heard {
    reductions: Vec::new(),
    master_loudness: None,
});

/// Playback published `meters`: they are what is heard now.
pub fn hear(meters: &Meters) {
    let mut heard = HEARD.lock().unwrap_or_else(|e| e.into_inner());
    heard.reductions = meters.reductions.clone();
    heard.master_loudness = meters.master_loudness;
}

/// The gain reduction (dB, at most 0) `effect` takes off now on `strip`
/// (a top-level layer id, `""` for the master bus), while playback runs.
pub fn heard_reduction(strip: &str, effect: &str) -> Option<f32> {
    HEARD
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .reductions
        .iter()
        .find(|(s, _)| s == strip)
        .and_then(|(_, r)| r.iter().find(|(id, _)| id == effect).map(|(_, db)| *db))
}

/// The master's integrated loudness (LUFS) and true peak (dBTP) over what
/// has played since the last jump; kept after playback stops.
pub fn heard_master_loudness() -> Option<(Option<f64>, f64)> {
    HEARD.lock().unwrap_or_else(|e| e.into_inner()).master_loudness
}

impl Meters {
    /// The contract 6 levels message for these meters (`sample_rate`: the
    /// project rate, for the media time).
    pub fn to_levels(&self, sample_rate: u32) -> pm_protocol::clock::AudioLevels {
        use pm_protocol::clock::{AudioLevels, ChannelLevels, StripLevels};
        let channels = |levels: &[Level]| ChannelLevels {
            peak: levels.iter().map(|l| l.peak).collect(),
            rms: levels.iter().map(|l| l.rms).collect(),
        };
        let ticks = self.position as i128 * pm_protocol::common::TICKS_PER_SECOND as i128
            / sample_rate.max(1) as i128;
        AudioLevels {
            media_time: pm_protocol::common::Ticks::saturating_from_i128(ticks.max(0)),
            master: channels(&self.master),
            strips: self
                .strips
                .iter()
                .map(|(id, levels)| StripLevels {
                    id: id.clone(),
                    levels: channels(levels),
                })
                .collect(),
        }
    }

    /// Silence on every strip (the levels sent when playback stops).
    pub fn silent(&self) -> Meters {
        let zero = |l: &[Level]| vec![Level::default(); l.len()];
        Meters {
            position: self.position,
            strips: self
                .strips
                .iter()
                .map(|(id, l)| (id.clone(), zero(l)))
                .collect(),
            master: zero(&self.master),
            reductions: Vec::new(),
            master_loudness: self.master_loudness,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn window_measures_the_latest_samples() {
        let mut tap = Tap::new(2);
        let loud = vec![vec![0.5; 3000], vec![-0.25; 3000]];
        tap.push(&loud, 3000);
        let l = tap.levels();
        assert_eq!(l[0].peak, 0.5);
        assert!((l[0].rms - 0.5).abs() < 1e-6);
        assert!((l[1].rms - 0.25).abs() < 1e-6);
        let quiet = vec![vec![0.0; 1024], vec![0.0; 1024]];
        tap.push(&quiet, 1024);
        let l = tap.levels();
        assert_eq!(l[0].peak, 0.5);
        assert!((l[0].rms - 0.5 * (0.5f32).sqrt()).abs() < 1e-6);
        tap.push(&quiet, 1024);
        assert_eq!(tap.levels()[0].peak, 0.0);
    }

    #[test]
    fn silence_pushed_meters_as_zeros_pushed() {
        let mut zeros = Tap::new(2);
        let mut silence = Tap::new(2);
        let tone: Vec<Vec<f32>> = (0..2)
            .map(|c| {
                (0..700)
                    .map(|i| ((i * (c + 3)) % 17) as f32 / 17.0 - 0.4)
                    .collect()
            })
            .collect();
        // Sound, then silence in uneven pieces until past a whole window.
        for _ in 0..2 {
            for tap in [&mut zeros, &mut silence] {
                tap.push(&tone, 700);
            }
            for frames in [0usize, 1, 511, 512, 700, 300, 3000, 64] {
                zeros.push(&vec![vec![0.0; frames]; 2], frames);
                silence.push_silence(frames);
                assert_eq!(zeros.levels(), silence.levels(), "after {frames}");
                assert_eq!(zeros.rings, silence.rings);
                assert_eq!((zeros.at, zeros.filled), (silence.at, silence.filled));
            }
            assert_eq!(silence.sounding, 0);
            assert_eq!(silence.levels(), vec![Level::default(); 2]);
        }
    }
}
