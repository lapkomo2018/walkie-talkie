//! Buffers that hide the uneven arrival of sound.
use super::{CHUNK, FRAME, Frame};
use std::{collections::VecDeque, iter, time::Instant};

/// A longer gap is a new talk burst, not a loss.
const MAX_LOST: i32 = 20;
/// A frame further behind than this comes from a new sender, not from a slow network.
const MAX_LATE: i32 = 100;
/// Samples without a frame after which an empty slot accepts any `seq`.
const IDLE: usize = 15 * FRAME;

/// Samples waiting for playback. Collects `prebuffer` of them before it starts and after it ran dry.
pub(super) struct Queue {
    pub(super) samples: VecDeque<i16>,
    pub(super) prebuffer: usize,
    pub(super) cap: usize,
    pub(super) playing: bool,
    /// Samples mixed since the last push.
    pub(super) waited: usize,
}

impl Queue {
    pub(super) fn new(prebuffer: usize, cap: usize) -> Self {
        Self {
            // Room for the longest gap and a frame on top of a full queue.
            samples: VecDeque::with_capacity(2 * cap + FRAME),
            prebuffer,
            cap,
            playing: false,
            waited: usize::MAX,
        }
    }

    /// Queues `lost` samples of silence and then the frame.
    pub(super) fn push(&mut self, lost: usize, frame: &Frame) {
        self.samples.extend(iter::repeat_n(0, lost));
        self.samples.extend(frame);
        let excess = self.samples.len().saturating_sub(self.cap);
        self.samples.drain(..excess);
        self.waited = 0;
    }

    /// Adds the next samples to `sum` at `volume` percent. Returns false if there was nothing to play or wait for.
    pub(super) fn mix(&mut self, sum: &mut [i32; CHUNK], volume: u8) -> bool {
        self.waited = self.waited.saturating_add(CHUNK);
        let len = self.samples.len();
        // Nothing arrives any more: the burst was shorter than the prebuffer.
        let flush = self.waited >= self.prebuffer;
        self.playing = len > 0 && (self.playing || flush || len >= self.prebuffer);
        if self.playing {
            let next = self.samples.drain(..len.min(CHUNK));
            for (sum, sample) in sum.iter_mut().zip(next) {
                *sum += i32::from(sample) * i32::from(volume) / 100;
            }
        }
        len > 0
    }
}

/// The voice of one friend.
pub(super) struct Slot {
    pub(super) queue: Queue,
    pub(super) next_seq: u32,
    pub(super) jitter: super::stats::Jitter,
    /// Percent; at 0 the friend is not heard at all.
    pub(super) volume: u8,
    /// The number of the first frame after the last words, once it is known.
    pub(super) end: Option<u32>,
    /// When something was last queued or played.
    pub(super) last_sound: Option<Instant>,
}

impl Slot {
    /// Returns false if the frame is late or a duplicate.
    pub(super) fn push(&mut self, seq: u32, frame: &Frame) -> bool {
        let running = self.queue.playing || !self.queue.samples.is_empty();
        let idle = !running && self.queue.waited >= IDLE;
        let ahead = seq.wrapping_sub(self.next_seq).cast_signed();
        if !idle && (-MAX_LATE..0).contains(&ahead) {
            return false;
        }
        // When the queue ran dry, the gap has already been heard as silence.
        let lost = if running && (1..=MAX_LOST).contains(&ahead) {
            ahead as usize * FRAME
        } else {
            0
        };
        self.queue.push(lost, frame);
        self.next_seq = seq.wrapping_add(1);
        // Only a frame that was late may come after the end of its own words.
        self.end = self
            .end
            .filter(|end| (-MAX_LATE..0).contains(&seq.wrapping_sub(*end).cast_signed()));
        true
    }

    /// Remembers that the words before the frame `seq` were the last ones, unless newer have come.
    pub(super) fn end(&mut self, seq: u32) {
        if seq.wrapping_sub(self.next_seq).cast_signed() >= 0 {
            self.end = Some(seq);
        }
    }
}
