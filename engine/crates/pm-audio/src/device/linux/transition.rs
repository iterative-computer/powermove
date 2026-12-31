//! At a transport cut, use a little of the outgoing audio the ring was
//! about to discard. It covers a callback spent waiting for a warm seek.
//! Never move the incoming audio or its clock to make room for a fade.

use crate::ring::Heard;

pub(crate) struct Transition {
    channels: usize,
    tail: Vec<f32>,
    read: usize,
    fade: usize,
    attack: usize,
    epoch: Option<u32>,
}

impl Transition {
    pub(crate) fn new(rate: u32, channels: usize) -> Self {
        Self {
            channels,
            tail: Vec::with_capacity(rate as usize * 24 / 1000 * channels),
            read: 0,
            fade: rate as usize * 3 / 1000,
            attack: 0,
            epoch: None,
        }
    }

    pub(crate) fn retire(&mut self, epoch: u32, samples: &[f32], running: bool) {
        if self.epoch != Some(epoch) {
            return;
        }
        let limit = if running {
            self.tail.capacity()
        } else {
            self.fade * self.channels
        };
        let n = limit.saturating_sub(self.tail.len()).min(samples.len());
        self.tail.extend_from_slice(&samples[..n]);
    }

    pub(crate) fn apply(&mut self, out: &mut [f32], channels: usize, heard: Option<Heard>) {
        let incoming = heard.map(|h| h.tag.epoch);
        if incoming != self.epoch {
            self.epoch = incoming;
            self.attack = 0;
        }
        if self.tail.is_empty() && (incoming.is_none() || self.attack == self.fade) {
            return;
        }
        let start = heard.map_or(usize::MAX, |h| h.at_frame);
        for (i, frame) in out.chunks_exact_mut(channels).enumerate() {
            if i >= start {
                self.attack += 1;
            }
            let gain = self.attack as f32 / self.fade as f32;
            let left = (self.tail.len() - self.read) / self.channels;
            let release = (1.0 - gain).min(left as f32 / self.fade as f32);
            for (c, sample) in frame.iter_mut().take(self.channels).enumerate() {
                let old = self.tail.get(self.read + c).copied().unwrap_or(0.);
                *sample = *sample * gain + old * release;
            }
            if left > 0 {
                self.read += self.channels;
            }
            if self.attack == self.fade || self.read == self.tail.len() {
                self.tail.clear();
                self.read = 0;
                if self.attack == self.fade || incoming.is_none() {
                    break;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ring::Tag;

    fn heard(epoch: u32) -> Heard {
        Heard {
            tag: Tag {
                epoch,
                ..Tag::default()
            },
            at_frame: 0,
            offset: 0,
        }
    }

    #[test]
    fn a_warm_seek_blends_the_retired_tail_without_delaying_the_new_epoch() {
        let mut t = Transition::new(48_000, 1);
        let mut first = [0.5; 512];
        t.apply(&mut first, 1, Some(heard(1)));
        assert!(first[0] < 0.01);
        assert_eq!(first[511], 0.5);
        t.retire(1, &[0.5; 1024], true);
        let mut waiting = [0.; 512];
        t.apply(&mut waiting, 1, None);
        assert_eq!(waiting, [0.5; 512]);
        let mut incoming = [-0.5; 512];
        t.apply(&mut incoming, 1, Some(heard(2)));
        assert!((incoming[0] - 0.5).abs() < 0.01);
        assert!(incoming.windows(2).all(|w| (w[1] - w[0]).abs() < 0.01));
        assert_eq!(incoming[143], -0.5);
        t.retire(2, &[-0.5; 512], false);
        let mut stop = [0.; 512];
        t.apply(&mut stop, 1, None);
        assert_eq!(stop[0], -0.5);
        assert_eq!(stop[144..], [0.; 368]);
    }
}
