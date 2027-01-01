//! The single-producer, single-consumer ring between the render thread and
//! the device callback.
//!
//! The ring holds chunks of up to [`CHUNK`] device frames. Each chunk is
//! linear in media time and carries a [`Tag`]: where in the media its first
//! frame is, in which transport epoch, and in what state. The callback never
//! allocates, locks, or waits: it copies frames out, skips chunks of an
//! epoch the transport has left, and outputs silence when the ring is empty
//! (an underrun, counted).

use std::cell::UnsafeCell;
use std::sync::atomic::{AtomicPtr, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use pm_protocol::clock::TransportState;
use pm_protocol::common::{PlaybackRate, TickRange};

/// Frames per chunk.
pub const CHUNK: usize = 256;
/// The widest device the ring carries.
pub const MAX_CHANNELS: usize = 8;

/// Where a chunk sits in the media.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Tag {
    /// Media time of the chunk's first frame, ticks.
    pub media_ticks: i64,
    pub epoch: u32,
    pub state: TransportState,
    /// Valid frames in the chunk.
    pub frames: u32,
    /// The loop the clock line wraps by from this chunk on (`None` outside
    /// a loop: before it, past it, in a grain).
    pub loop_range: Option<TickRange>,
    /// Media advanced per frame of the chunk, in project frames: 1, 2, −1,
    /// or −2 (J/K/L).
    pub rate: PlaybackRate,
}

impl Default for Tag {
    fn default() -> Self {
        Tag {
            media_ticks: 0,
            epoch: 0,
            state: TransportState::Stopped,
            frames: 0,
            loop_range: None,
            rate: PlaybackRate::NORMAL,
        }
    }
}

struct Slot {
    next: AtomicPtr<Slot>,
    tag: UnsafeCell<Tag>,
    data: UnsafeCell<[f32; CHUNK * MAX_CHANNELS]>,
}

/// Shared state. `head` counts chunks written, `tail` chunks consumed.
pub struct Ring {
    // Stable addresses: the producer splices new empty nodes at its sentinel.
    // Only grow() locks/allocates; the callback follows published nodes only.
    #[allow(clippy::vec_box)]
    slots: Mutex<Vec<Box<Slot>>>,
    capacity: AtomicUsize,
    producer: AtomicPtr<Slot>,
    consumer: AtomicPtr<Slot>,
    channels: usize,
    head: AtomicUsize,
    tail: AtomicUsize,
    /// Chunks of older epochs are skipped by the consumer.
    epoch: AtomicU32,
    /// Host µs at which the current epoch's first frame is to be presented
    /// (0: as soon as it is queued). Published before `epoch`.
    start_at: AtomicU64,
    /// `start_at` is a bound until [`Ring::time_held_start`] times it.
    start_held: std::sync::atomic::AtomicBool,
    underruns: AtomicU64,
    /// Whether the transport runs, so an empty ring is a miss
    /// ([`Ring::set_expecting`]).
    expecting: std::sync::atomic::AtomicBool,
    /// Frames the consumer has played (all epochs).
    played: AtomicU64,
    written: AtomicU64,
    retired: AtomicU64,
    epoch_base: AtomicU64,
    callback_frames: AtomicUsize,
}

// The single producer and single consumer touch disjoint nodes, ordered by
// acquire/release on head/tail. Growth splices at the unfilled producer node
// (the extra sentinel ensures it is empty even when the ring is full).
// Node addresses remain stable until Ring drops; only the producer accesses
// the allocations vector. The callback never locks or allocates.
unsafe impl Sync for Ring {}
unsafe impl Send for Ring {}

impl Ring {
    /// A ring of `chunks` chunks of `channels` interleaved channels.
    pub fn new(chunks: usize, channels: usize) -> Arc<Ring> {
        assert!(
            (1..=MAX_CHANNELS).contains(&channels),
            "1 to {MAX_CHANNELS} channels"
        );
        let count = chunks.max(2);
        // An extra, always-empty sentinel lets the producer grow even at full.
        let mut slots: Vec<_> = (0..=count)
            .map(|_| {
                Box::new(Slot {
                    next: AtomicPtr::new(std::ptr::null_mut()),
                    tag: UnsafeCell::new(Tag::default()),
                    data: UnsafeCell::new([0.0; CHUNK * MAX_CHANNELS]),
                })
            })
            .collect();
        for i in 0..slots.len() {
            let next = (i + 1) % slots.len();
            let ptr = &mut *slots[next] as *mut Slot;
            slots[i].next.store(ptr, Ordering::Relaxed);
        }
        let first = &mut *slots[0] as *mut Slot;
        Arc::new(Ring {
            slots: Mutex::new(slots),
            capacity: AtomicUsize::new(count),
            producer: AtomicPtr::new(first),
            consumer: AtomicPtr::new(first),
            channels,
            head: AtomicUsize::new(0),
            tail: AtomicUsize::new(0),
            epoch: AtomicU32::new(0),
            start_at: AtomicU64::new(0),
            start_held: std::sync::atomic::AtomicBool::new(false),
            underruns: AtomicU64::new(0),
            expecting: std::sync::atomic::AtomicBool::new(true),
            played: AtomicU64::new(0),
            written: AtomicU64::new(0),
            retired: AtomicU64::new(0),
            epoch_base: AtomicU64::new(0),
            callback_frames: AtomicUsize::new(CHUNK * 2),
        })
    }

    pub fn capacity(&self) -> usize {
        self.capacity.load(Ordering::Acquire)
    }

    /// Producer only: grow to fit an observed callback plus its wait budget.
    /// Queued nodes never move, and no memory is freed until both sides drop.
    pub fn grow(&self, chunks: usize) {
        let old = self.capacity();
        if chunks <= old {
            return;
        }
        let mut slots = self.slots.lock().unwrap_or_else(|e| e.into_inner());
        let head = self.producer.load(Ordering::Relaxed);
        // SAFETY: head is the producer's empty sentinel. The consumer cannot
        // visit it until a push publishes it, after this entire splice.
        let after = unsafe { (*head).next.load(Ordering::Relaxed) };
        let base = slots.len();
        for _ in old..chunks {
            slots.push(Box::new(Slot {
                next: AtomicPtr::new(after),
                tag: UnsafeCell::new(Tag::default()),
                data: UnsafeCell::new([0.0; CHUNK * MAX_CHANNELS]),
            }));
        }
        for i in base..slots.len() - 1 {
            let next = &mut *slots[i + 1] as *mut Slot;
            slots[i].next.store(next, Ordering::Relaxed);
        }
        let first = &mut *slots[base] as *mut Slot;
        unsafe {
            (*head).next.store(first, Ordering::Release);
        }
        self.capacity.store(chunks, Ordering::Release);
    }

    /// Chunks written and not yet consumed.
    pub fn queued(&self) -> usize {
        let tail = self.tail.load(Ordering::Acquire);
        self.head.load(Ordering::Acquire) - tail
    }

    pub fn epoch(&self) -> u32 {
        self.epoch.load(Ordering::Acquire)
    }

    /// Moves to a new epoch: queued chunks of older epochs will not play.
    pub fn set_epoch(&self, epoch: u32) {
        self.set_epoch_at(epoch, Start::Ready);
    }

    /// [`Self::set_epoch`] for an epoch whose first frame is presented at
    /// `start` ([`Consumer::fill_from`]).
    pub fn set_epoch_at(&self, epoch: u32, start: Start) {
        self.epoch_base
            .store(self.written.load(Ordering::Relaxed), Ordering::Relaxed);
        let (at, held) = match start {
            Start::Ready => (0, false),
            Start::At(at) => (at, false),
            Start::Held(until) => (until, true),
        };
        self.start_held.store(held, Ordering::Relaxed);
        self.start_at.store(at, Ordering::Relaxed);
        self.epoch.store(epoch, Ordering::Release);
    }

    /// Times the held start of the current epoch ([`Start::Held`]): its
    /// first frame is presented at host µs `at` (0: as soon as queued).
    /// Nothing held (already timed, or a later epoch): no effect.
    pub fn time_held_start(&self, at: u64) {
        if self.start_held.swap(false, Ordering::AcqRel) {
            self.start_at.store(at, Ordering::Release);
        }
    }

    /// Whether the producer is running a playback: a callback that finds
    /// the ring empty counts as an underrun only then. Paused or stopped,
    /// the device plays silence by design (today's context does the same
    /// with nothing scheduled), so an idle open device is not starving.
    pub fn set_expecting(&self, running: bool) {
        self.expecting.store(running, Ordering::Release);
    }

    pub fn underruns(&self) -> u64 {
        self.underruns.load(Ordering::Relaxed)
    }

    pub fn played_frames(&self) -> u64 {
        self.played.load(Ordering::Relaxed)
    }

    /// Producer-side current-epoch reserve, without reading consumer-owned
    /// slots or its partial-chunk offset. Retired includes skipped old epochs.
    pub fn buffered_frames(&self) -> u64 {
        let retired = self
            .retired
            .load(Ordering::Acquire)
            .max(self.epoch_base.load(Ordering::Relaxed));
        self.written.load(Ordering::Relaxed).saturating_sub(retired)
    }

    /// Two callback buffers leave time to wake, mix, and prime downstream DSP.
    pub fn refill_reserve(&self) -> u64 {
        (self.callback_frames.load(Ordering::Relaxed).max(CHUNK) * 2) as u64
    }

    /// Producer: writes a chunk (`interleaved` holds `tag.frames` frames).
    /// Returns false when the ring is full.
    pub fn push(&self, tag: Tag, interleaved: &[f32]) -> bool {
        let head = self.head.load(Ordering::Relaxed);
        let tail = self.tail.load(Ordering::Acquire);
        if head - tail >= self.capacity() {
            return false;
        }
        let frames = (tag.frames as usize).min(CHUNK);
        // SAFETY: producer points at its exclusively owned empty node.
        let slot = unsafe { &*self.producer.load(Ordering::Relaxed) };
        // SAFETY: the consumer reads this slot only after `head` passes it,
        // and the producer is the only writer.
        unsafe {
            let data = &mut *slot.data.get();
            data[..frames * self.channels].copy_from_slice(&interleaved[..frames * self.channels]);
            *slot.tag.get() = Tag {
                frames: frames as u32,
                ..tag
            };
        }
        self.written.fetch_add(frames as u64, Ordering::Relaxed);
        self.producer
            .store(slot.next.load(Ordering::Acquire), Ordering::Relaxed);
        self.head.store(head + 1, Ordering::Release);
        true
    }
}

/// When a Play presents its first sample (host µs on the device's clock).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Start {
    /// As soon as its audio is queued.
    #[default]
    Ready,
    /// At this host µs: before it the device plays silence, and audio that
    /// was not queued in time is passed over, so what is heard stays on the
    /// line that starts there.
    At(u64),
    /// Prepared and held until [`Ring::time_held_start`] times it, at
    /// this host µs at the latest.
    Held(u64),
}

/// The device callback's side: a read position inside the current chunk.
pub struct Consumer {
    ring: Arc<Ring>,
    offset: usize,
    /// The epoch whose scheduled start was resolved ([`Self::fill_from`]).
    started: u32,
    /// Frames of the current epoch still to pass over: it started late.
    skip: usize,
    /// The epoch whose media this consumer has played: an empty ring is an
    /// underrun only once the run's first chunk was heard (before it, the
    /// start is still being prepared and nothing audible is missing; the
    /// start's own accounting reports a late or missing first buffer).
    heard_epoch: Option<u32>,
    #[cfg(all(target_os = "linux", feature = "output"))]
    pub(crate) transition: Option<crate::device::linux::Transition>,
}

/// What a device buffer plays first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Heard {
    pub tag: Tag,
    /// Frames into the tag's chunk.
    pub offset: usize,
    /// Frames into the device buffer (silence before a scheduled start).
    pub at_frame: usize,
}

impl Consumer {
    pub fn new(ring: Arc<Ring>) -> Consumer {
        Consumer {
            ring,
            offset: 0,
            started: 0,
            skip: 0,
            heard_epoch: None,
            #[cfg(all(target_os = "linux", feature = "output"))]
            transition: None,
        }
    }

    pub fn ring(&self) -> &Arc<Ring> {
        &self.ring
    }

    /// Frames of the current epoch the next callback can play (the
    /// rest of the chunk being played counts its unplayed frames only).
    /// Called from the callback's side, like `fill_after`.
    pub fn queued_frames(&self) -> usize {
        let ring = &*self.ring;
        let current = ring.epoch.load(Ordering::Acquire);
        let tail = ring.tail.load(Ordering::Relaxed);
        let head = ring.head.load(Ordering::Acquire);
        let mut frames = 0;
        let mut ptr = ring.consumer.load(Ordering::Relaxed);
        for i in 0..head - tail {
            // SAFETY: all nodes before the acquired head are published.
            let slot = unsafe { &*ptr };
            ptr = slot.next.load(Ordering::Acquire);
            // SAFETY: `head` (acquired) is past this slot, and
            // only this side moves `tail`.
            let tag = unsafe { *slot.tag.get() };
            if tag.epoch < current {
                continue;
            }
            let played = if i == 0 { self.offset } else { 0 };
            frames += (tag.frames as usize).saturating_sub(played);
        }
        frames
    }

    /// Fills `out` for a buffer whose first frame is presented at host
    /// µs `presented_us` on a device at `rate` Hz. An epoch scheduled to
    /// start at a host time ([`Ring::set_epoch_at`]) is silent until then,
    /// and when its audio was not queued in time it passes over what should
    /// already have played: what is heard stays on the line that starts at
    /// the scheduled time, whatever the device's buffer phase.
    pub fn fill_from(
        &mut self,
        out: &mut [f32],
        device_channels: usize,
        presented_us: u64,
        rate: u32,
    ) -> Option<Heard> {
        let ring = &*self.ring;
        let current = ring.epoch.load(Ordering::Acquire);
        if self.started == current {
            return self.fill_after(out, device_channels, 0);
        }
        let at = ring.start_at.load(Ordering::Acquire);
        if at == 0 {
            self.started = current;
            self.skip = 0;
            return self.fill_after(out, device_channels, 0);
        }
        let frames = out.len() / device_channels.max(1);
        let lead = (at as f64 - presented_us as f64) * f64::from(rate) / 1e6;
        // Nothing of the run queued yet, or its start is past this buffer:
        // silence, and the start is decided again at the next buffer.
        if self.queued_frames() == 0 || lead.round() >= frames as f64 {
            ring.callback_frames.fetch_max(frames, Ordering::Relaxed);
            out.fill(0.0);
            ring.played.fetch_add(frames as u64, Ordering::Relaxed);
            return None;
        }
        self.started = current;
        self.skip = 0;
        if lead >= 0.0 {
            self.fill_after(out, device_channels, lead.round() as usize)
        } else {
            self.skip = (-lead).round() as usize;
            self.fill_after(out, device_channels, 0)
        }
    }

    /// Fills `out` from its frame `start` on (the frames before are silent).
    fn fill_after(
        &mut self,
        out: &mut [f32],
        device_channels: usize,
        start: usize,
    ) -> Option<Heard> {
        let ring = &*self.ring;
        let rc = ring.channels;
        let frames = out.len() / device_channels.max(1);
        ring.callback_frames.fetch_max(frames, Ordering::Relaxed);
        out.fill(0.0);
        let current = ring.epoch.load(Ordering::Acquire);
        let mut first: Option<Heard> = None;
        let mut done = start.min(frames);
        while done < frames {
            let tail = ring.tail.load(Ordering::Relaxed);
            let head = ring.head.load(Ordering::Acquire);
            if tail == head {
                if ring.expecting.load(Ordering::Acquire) && self.heard_epoch == Some(current) {
                    ring.underruns.fetch_add(1, Ordering::Relaxed);
                }
                break;
            }
            // SAFETY: tail is published and owned by this consumer.
            let slot = unsafe { &*ring.consumer.load(Ordering::Relaxed) };
            // SAFETY: `head` (acquired) is past this slot, so the producer
            // finished writing it and will not touch it until `tail` passes.
            let (tag, data) = unsafe { (*slot.tag.get(), &*slot.data.get()) };
            if tag.epoch < current || self.offset >= tag.frames as usize {
                #[cfg(all(target_os = "linux", feature = "output"))]
                if let Some(transition) = &mut self.transition
                    && self.offset < tag.frames as usize
                {
                    transition.retire(
                        tag.epoch,
                        &data[self.offset * rc..tag.frames as usize * rc],
                        ring.expecting.load(Ordering::Acquire),
                    );
                }
                ring.retired.fetch_add(
                    (tag.frames as usize).saturating_sub(self.offset) as u64,
                    Ordering::Release,
                );
                self.offset = 0;
                ring.consumer
                    .store(slot.next.load(Ordering::Acquire), Ordering::Relaxed);
                ring.tail.store(tail + 1, Ordering::Release);
                continue;
            }
            if self.skip > 0 {
                // A late start: this audio should already have been heard.
                let pass = (tag.frames as usize - self.offset).min(self.skip);
                ring.retired.fetch_add(pass as u64, Ordering::Release);
                self.skip -= pass;
                self.offset += pass;
                if self.offset >= tag.frames as usize {
                    self.offset = 0;
                    ring.consumer
                        .store(slot.next.load(Ordering::Acquire), Ordering::Relaxed);
                    ring.tail.store(tail + 1, Ordering::Release);
                }
                continue;
            }
            // ALSA can ask for 512 frames just as the producer publishes
            // the first 256 of a scrub. Starting now would split the grain
            // with half a buffer of silence. Leave the first chunk queued
            // until the next arrives or the producer marks the end. Never
            // defer a timed start or an epoch already heard.
            #[cfg(all(target_os = "linux", feature = "output"))]
            if self.transition.is_some()
                && first.is_none()
                && self.heard_epoch != Some(current)
                && head - tail == 1
                && (tag.frames as usize) < frames
                && ring.start_at.load(Ordering::Acquire) == 0
                && ring.expecting.load(Ordering::Acquire)
            {
                break;
            }
            if first.is_none() {
                first = Some(Heard {
                    tag,
                    offset: self.offset,
                    at_frame: done,
                });
            }
            self.heard_epoch = Some(tag.epoch);
            let take = (tag.frames as usize - self.offset).min(frames - done);
            for i in 0..take {
                let src = &data[(self.offset + i) * rc..(self.offset + i + 1) * rc];
                let dst = &mut out[(done + i) * device_channels..(done + i + 1) * device_channels];
                for (d, s) in dst.iter_mut().zip(src) {
                    *d = *s;
                }
            }
            ring.retired.fetch_add(take as u64, Ordering::Release);
            done += take;
            self.offset += take;
            if self.offset >= tag.frames as usize {
                self.offset = 0;
                ring.consumer
                    .store(slot.next.load(Ordering::Acquire), Ordering::Relaxed);
                ring.tail.store(tail + 1, Ordering::Release);
            }
        }
        ring.played.fetch_add(frames as u64, Ordering::Relaxed);
        #[cfg(all(target_os = "linux", feature = "output"))]
        if let Some(transition) = &mut self.transition {
            transition.apply(out, device_channels, first);
        }
        first
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tag(media: i64, epoch: u32, frames: u32) -> Tag {
        Tag {
            media_ticks: media,
            epoch,
            state: TransportState::Playing,
            frames,
            loop_range: None,
            rate: PlaybackRate::NORMAL,
        }
    }

    #[test]
    fn frames_flow_in_order_and_old_epochs_are_skipped() {
        let ring = Ring::new(4, 2);
        let mut c = Consumer::new(ring.clone());
        let a: Vec<f32> = (0..CHUNK * 2).map(|i| i as f32).collect();
        assert!(ring.push(tag(0, 0, CHUNK as u32), &a));
        assert!(ring.push(tag(1000, 0, 10), &a));
        let mut out = vec![0f32; 100 * 2];
        let h = c.fill_after(&mut out, 2, 0).unwrap();
        assert_eq!(h.tag.media_ticks, 0);
        assert_eq!(out[2], 2.0);
        let h = c.fill_after(&mut out, 2, 0).unwrap();
        assert_eq!(h.offset, 100);
        // An epoch change drops what is queued.
        ring.set_epoch(1);
        assert!(ring.push(tag(5000, 1, CHUNK as u32), &a));
        let h = c.fill_after(&mut out, 2, 0).unwrap();
        assert_eq!(h.tag.epoch, 1);
        assert_eq!(h.tag.media_ticks, 5000);
        assert_eq!(out[0], 0.0);
        assert_eq!(out[3], 3.0);
    }

    #[cfg(all(target_os = "linux", feature = "output"))]
    #[test]
    fn alsa_waits_for_the_rest_of_the_first_scrub_buffer() {
        let ring = Ring::new(4, 1);
        let mut c = Consumer::new(ring.clone());
        c.transition = Some(crate::device::linux::Transition::new(96_000, 1));
        let mut out = [0.; CHUNK * 2];
        ring.set_epoch(1);
        ring.set_expecting(true);
        assert!(ring.push(tag(0, 1, CHUNK as u32), &[0.5; CHUNK]));
        assert!(c.fill_from(&mut out, 1, 0, 96_000).is_none());
        assert_eq!(c.queued_frames(), CHUNK);
        assert!(ring.push(tag(1, 1, CHUNK as u32), &[0.5; CHUNK]));
        assert!(c.fill_from(&mut out, 1, 5333, 96_000).is_some());
        assert!(out.iter().all(|&x| x > 0.));
        assert_eq!(ring.underruns(), 0);

        ring.set_epoch(2);
        assert!(ring.push(tag(2, 2, 10), &[0.5; 10]));
        ring.set_expecting(false);
        assert!(c.fill_from(&mut out, 1, 10666, 96_000).is_some());
    }

    #[test]
    fn a_scheduled_start_is_heard_at_its_time_whatever_the_buffer_phase() {
        // 48 kHz: a frame every 20.833 µs; buffers of 480 frames (10 ms).
        const RATE: u32 = 48_000;
        let ramp: Vec<f32> = (0..CHUNK).map(|i| i as f32 + 1.0).collect();
        let start = |at: u64| {
            let ring = Ring::new(16, 1);
            ring.set_epoch_at(1, Start::At(at));
            for n in 0..8 {
                assert!(ring.push(tag(n * 1000, 1, CHUNK as u32), &ramp));
            }
            (ring.clone(), Consumer::new(ring))
        };
        let mut out = vec![0f32; 480];
        // Due 15 ms after this buffer's first frame: the whole buffer is
        // silent, and the next one starts 5 ms (240 frames) in.
        let (_, mut c) = start(1_015_000);
        assert_eq!(c.fill_from(&mut out, 1, 1_000_000, RATE), None);
        assert!(out.iter().all(|v| *v == 0.0));
        let h = c.fill_from(&mut out, 1, 1_010_000, RATE).unwrap();
        assert_eq!((h.at_frame, h.offset, h.tag.media_ticks), (240, 0, 0));
        assert!(out[..240].iter().all(|v| *v == 0.0));
        assert_eq!(out[240], 1.0);
        // Already 2 ms late (96 frames): what should have been heard is passed over.
        let (_, mut c) = start(998_000);
        let h = c.fill_from(&mut out, 1, 1_000_000, RATE).unwrap();
        assert_eq!((h.at_frame, h.offset), (0, 96));
        assert_eq!(out[0], 97.0);
        // Nothing queued yet: silence, and the start is decided at the next buffer.
        let ring = Ring::new(16, 1);
        ring.set_epoch_at(1, Start::At(1_005_000));
        let mut c = Consumer::new(ring.clone());
        assert_eq!(c.fill_from(&mut out, 1, 1_000_000, RATE), None);
        assert!(ring.push(tag(0, 1, CHUNK as u32), &ramp));
        assert!(ring.push(tag(0, 1, CHUNK as u32), &ramp));
        let h = c.fill_from(&mut out, 1, 1_010_000, RATE).unwrap();
        assert_eq!((h.at_frame, h.offset), (0, 240));
        // An epoch without a start time plays at once, as `fill` does.
        let (ring, mut c) = start(0);
        ring.set_epoch(2);
        assert!(ring.push(tag(0, 2, CHUNK as u32), &ramp));
        let h = c.fill_from(&mut out, 1, 1_000_000, RATE).unwrap();
        assert_eq!((h.at_frame, h.offset, h.tag.epoch), (0, 0, 2));
    }

    #[test]
    fn a_held_start_waits_for_its_time_or_its_bound() {
        const RATE: u32 = 48_000;
        let ramp: Vec<f32> = (0..CHUNK).map(|i| i as f32 + 1.0).collect();
        let held = |until: u64| {
            let ring = Ring::new(16, 1);
            ring.set_epoch_at(1, Start::Held(until));
            for n in 0..8 {
                assert!(ring.push(tag(n * 1000, 1, CHUNK as u32), &ramp));
            }
            (ring.clone(), Consumer::new(ring))
        };
        let mut out = vec![0f32; 480];
        // Queued and held: silent until timed, then heard at that time.
        let (ring, mut c) = held(2_000_000);
        assert_eq!(c.fill_from(&mut out, 1, 1_000_000, RATE), None);
        ring.time_held_start(1_015_000);
        assert_eq!(
            c.fill_from(&mut out, 1, 1_010_000, RATE).unwrap().at_frame,
            240
        );
        // Timing it again, or a later epoch's ready start, changes nothing.
        ring.time_held_start(5_000_000);
        ring.set_epoch(2);
        ring.time_held_start(5_000_000);
        assert!(ring.push(tag(0, 2, CHUNK as u32), &ramp));
        assert_eq!(
            c.fill_from(&mut out, 1, 1_020_000, RATE).unwrap().tag.epoch,
            2
        );
        // Never timed: it starts at its bound.
        let (_, mut c) = held(1_005_000);
        assert_eq!(
            c.fill_from(&mut out, 1, 1_000_000, RATE).unwrap().at_frame,
            240
        );
    }

    #[test]
    fn queued_frames_count_what_the_next_fill_plays() {
        let ring = Ring::new(4, 1);
        let mut c = Consumer::new(ring.clone());
        let a = vec![0.5f32; CHUNK];
        assert_eq!(c.queued_frames(), 0);
        assert!(ring.push(tag(0, 0, CHUNK as u32), &a));
        assert!(ring.push(tag(0, 0, 10), &a));
        assert_eq!(c.queued_frames(), CHUNK + 10);
        assert_eq!(ring.buffered_frames(), (CHUNK + 10) as u64);
        let mut out = vec![0f32; 100];
        c.fill_after(&mut out, 1, 0);
        assert_eq!(c.queued_frames(), CHUNK - 100 + 10);
        assert_eq!(ring.buffered_frames(), (CHUNK - 100 + 10) as u64);
        // A new epoch's chunks only: the old ones will be skipped.
        ring.set_epoch(1);
        assert_eq!(c.queued_frames(), 0);
        assert_eq!(ring.buffered_frames(), 0);
        assert!(ring.push(tag(0, 1, CHUNK as u32), &a));
        assert_eq!(c.queued_frames(), CHUNK);
        assert_eq!(ring.queued(), 3);
        assert_eq!(ring.buffered_frames(), CHUNK as u64);
        c.fill_after(&mut out, 1, 0);
        assert_eq!(ring.buffered_frames(), (CHUNK - 100) as u64);
        assert_eq!(c.queued_frames(), CHUNK - 100);
    }

    #[test]
    fn full_and_empty() {
        let ring = Ring::new(2, 1);
        let a = vec![0.5f32; CHUNK];
        assert!(ring.push(tag(0, 0, CHUNK as u32), &a));
        assert!(ring.push(tag(0, 0, CHUNK as u32), &a));
        assert!(!ring.push(tag(0, 0, CHUNK as u32), &a));
        let mut c = Consumer::new(ring.clone());
        let mut out = vec![0f32; CHUNK * 3];
        c.fill_after(&mut out, 1, 0);
        assert_eq!(ring.underruns(), 1);
        assert_eq!(out[CHUNK * 2 + 5], 0.0);
        assert_eq!(out[CHUNK + 5], 0.5);
    }

    /// An empty ring before a run's first chunk is its start being
    /// prepared, not an underrun; once the run is heard, an empty ring is.
    #[test]
    fn underruns_count_after_the_runs_first_chunk() {
        let ring = Ring::new(4, 1);
        let mut c = Consumer::new(ring.clone());
        let mut out = vec![0f32; CHUNK];
        ring.set_epoch(1);
        ring.set_expecting(true);
        c.fill_after(&mut out, 1, 0);
        c.fill_after(&mut out, 1, 0);
        assert_eq!(ring.underruns(), 0, "waiting for the first chunk");
        assert!(ring.push(tag(0, 1, CHUNK as u32), &vec![0.5; CHUNK]));
        c.fill_after(&mut out, 1, 0);
        assert_eq!(ring.underruns(), 0);
        c.fill_after(&mut out, 1, 0);
        assert_eq!(ring.underruns(), 1, "heard, then empty");
        // A new run (epoch) waits for its own first chunk again.
        ring.set_epoch(2);
        c.fill_after(&mut out, 1, 0);
        assert_eq!(ring.underruns(), 1);
    }

    #[test]
    fn growing_a_full_partially_played_ring_preserves_epochs_and_samples() {
        let ring = Ring::new(2, 1);
        let mut consumer = Consumer::new(ring.clone());
        let a: Vec<f32> = (0..CHUNK).map(|i| i as f32).collect();
        assert!(ring.push(tag(0, 0, CHUNK as u32), &a));
        assert!(ring.push(tag(256, 0, CHUNK as u32), &a));
        let mut out = vec![0.0; 17];
        consumer.fill_after(&mut out, 1, 0);
        ring.grow(80);
        assert_eq!(ring.capacity(), 80);
        assert_eq!(consumer.queued_frames(), 2 * CHUNK - 17);
        assert_eq!(ring.buffered_frames(), (2 * CHUNK - 17) as u64);
        for i in 2..80 {
            assert!(ring.push(tag(i * 256, 0, CHUNK as u32), &a));
        }
        let mut out = vec![0.0; 80 * CHUNK - 17];
        consumer.fill_after(&mut out, 1, 0);
        for (i, sample) in out.iter().enumerate() {
            assert_eq!(*sample, a[(i + 17) % CHUNK]);
        }
        assert_eq!(ring.underruns(), 0);
        assert!(ring.push(tag(0, 0, CHUNK as u32), &a));
        ring.set_epoch(1);
        ring.grow(160);
        assert!(ring.push(tag(1234, 1, CHUNK as u32), &a));
        let mut out = vec![0.0; CHUNK];
        assert_eq!(
            consumer.fill_after(&mut out, 1, 0).unwrap().tag.media_ticks,
            1234
        );
        assert_eq!(out, a);
        assert_eq!(ring.underruns(), 0);
    }

    #[test]
    fn threads() {
        let ring = Ring::new(8, 1);
        let producer = ring.clone();
        let total = 2000usize;
        let h = std::thread::spawn(move || {
            let mut n = 0;
            while n < total {
                let chunk: Vec<f32> = (0..CHUNK).map(|i| (n * CHUNK + i) as f32).collect();
                if n == 10 {
                    producer.grow(32);
                }
                if n == 150 {
                    producer.grow(128);
                }
                if producer.push(tag((n * CHUNK) as i64, 0, CHUNK as u32), &chunk) {
                    n += 1;
                } else {
                    std::thread::yield_now();
                }
            }
        });
        let mut c = Consumer::new(ring.clone());
        let mut expected = 0f32;
        let mut out = vec![0f32; 100];
        while (expected as usize) < total * CHUNK {
            let written = ring.head.load(Ordering::Acquire) * CHUNK;
            let n = out.len().min(written - expected as usize);
            if n == 0 {
                std::thread::yield_now();
                continue;
            }
            c.fill_after(&mut out[..n], 1, 0);
            for &v in &out[..n] {
                assert_eq!(v, expected);
                expected += 1.0;
            }
        }
        h.join().unwrap();
    }
}
