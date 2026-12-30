//! The mix of the local microphone and the friends' voices.
use super::{
    CHUNK, FRAME, Frame,
    buffer::{Queue, Slot},
};
use std::{
    iter,
    sync::{Mutex, MutexGuard, PoisonError},
    time::{Duration, Instant},
};

const VOICE_PREBUFFER: usize = 6 * FRAME;
const VOICE_CAP: usize = 20 * FRAME;
const MIC_PREBUFFER: usize = 3 * FRAME;
const MIC_CAP: usize = 10 * FRAME;
/// Covers the latency of the device and the cable.
const TAIL: Duration = Duration::from_millis(150);
/// Microphone frames that may still hold sound from before the microphone was opened.
const STALE_FRAMES: usize = 2;

struct Mixer {
    slots: Vec<Slot>,
    mic: Queue,
    /// Percent; at 0 the microphone is closed.
    mic_volume: u8,
    stale_frames: usize,
}

/// Voices received from friends, waiting to be mixed into the virtual cable.
pub struct Inbox(Mutex<Mixer>);

impl Inbox {
    pub fn new(slots: usize) -> Self {
        let slot = || Slot {
            queue: Queue::new(VOICE_PREBUFFER, VOICE_CAP),
            next_seq: 0,
            volume: 100,
            active_until: Instant::now(),
        };
        Self(Mutex::new(Mixer {
            slots: iter::repeat_with(slot).take(slots).collect(),
            mic: Queue::new(MIC_PREBUFFER, MIC_CAP),
            mic_volume: 100,
            stale_frames: 0,
        }))
    }

    fn lock(&self) -> MutexGuard<'_, Mixer> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Queues a frame from the friend in `slot`. `seq` grows by one per frame.
    pub fn push(&self, slot: usize, seq: u32, frame: &Frame) {
        self.push_at(slot, seq, frame, Instant::now());
    }

    fn push_at(&self, slot: usize, seq: u32, frame: &Frame, now: Instant) {
        let mut mixer = self.lock();
        if let Some(slot) = mixer.slots.get_mut(slot)
            && slot.volume > 0
            && slot.push(seq, frame)
        {
            slot.active_until = now + TAIL;
        }
    }

    /// The friends who speak, bit `i` for slot `i`: from the first queued frame until the last one
    /// has left the speakers' buffer.
    pub fn active(&self) -> u64 {
        self.active_at(Instant::now())
    }

    fn active_at(&self, now: Instant) -> u64 {
        (0..)
            .zip(&self.lock().slots)
            .filter(|(_, slot)| now < slot.active_until)
            .fold(0, |all, (i, _)| all | 1 << i)
    }

    /// Sets how loud the friends are, in percent, one value per slot.
    pub fn set_volumes(&self, volumes: impl IntoIterator<Item = u8>) {
        for (slot, volume) in self.lock().slots.iter_mut().zip(volumes) {
            slot.volume = volume;
        }
    }

    /// Sets how loud the local microphone is in the virtual cable, in percent.
    pub fn set_mic_volume(&self, volume: u8) {
        let mut mixer = self.lock();
        if (mixer.mic_volume == 0) != (volume == 0) {
            mixer.stale_frames = STALE_FRAMES;
            mixer.mic.samples.clear();
        }
        mixer.mic_volume = volume;
    }

    pub(super) fn push_mic(&self, frame: &Frame) {
        let mut mixer = self.lock();
        if mixer.mic_volume == 0 {
            return;
        }
        if mixer.stale_frames > 0 {
            mixer.stale_frames -= 1;
            return;
        }
        mixer.mic.push(0, frame);
    }

    /// The next samples for the virtual cable.
    pub(super) fn mix(&self, now: Instant) -> [i16; CHUNK] {
        let mut sum = [0; CHUNK];
        let mut mixer = self.lock();
        let volume = mixer.mic_volume;
        mixer.mic.mix(&mut sum, volume);
        for slot in &mut mixer.slots {
            if slot.queue.mix(&mut sum, slot.volume) && slot.volume > 0 {
                slot.active_until = now + TAIL;
            }
        }
        sum.map(|s| s.clamp(i16::MIN.into(), i16::MAX.into()) as i16)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PER_FRAME: usize = FRAME / CHUNK;

    /// Mixes `frames` frames and returns the first sample of each chunk.
    fn mix(inbox: &Inbox, frames: usize, now: Instant) -> Vec<i16> {
        (0..frames * PER_FRAME)
            .map(|_| {
                let chunk = inbox.mix(now);
                assert!(chunk.iter().all(|&s| s == chunk[0]), "frames are aligned");
                chunk[0]
            })
            .collect()
    }

    /// Mixes `frames` frames and returns what was heard, without the silence around it.
    fn heard(inbox: &Inbox, frames: usize) -> Vec<i16> {
        let mut all = mix(inbox, frames, Instant::now());
        all.dedup();
        all.retain(|&s| s != 0);
        all
    }

    /// Mixes until the slot is idle.
    fn settle(inbox: &Inbox) {
        mix(inbox, 40, Instant::now());
    }

    fn push(inbox: &Inbox, seqs: impl IntoIterator<Item = u32>) {
        for seq in seqs {
            inbox.push(0, seq, &[seq as i16 + 1; FRAME]);
        }
    }

    #[test]
    fn short_burst_waits_then_plays_whole() {
        let inbox = Inbox::new(1);
        push(&inbox, [0, 1]);
        let samples = mix(&inbox, 20, Instant::now());
        let start = samples.iter().position(|&s| s != 0).unwrap();
        assert!((4 * PER_FRAME..=6 * PER_FRAME).contains(&start), "{start}");
        assert_eq!(samples[start..][..2 * PER_FRAME], [1, 1, 1, 1, 2, 2, 2, 2]);
        assert!(samples[start + 2 * PER_FRAME..].iter().all(|&s| s == 0));
    }

    #[test]
    fn plays_at_once_when_prebuffered() {
        let inbox = Inbox::new(1);
        push(&inbox, 0..5);
        assert_eq!(inbox.mix(Instant::now())[0], 0);
        push(&inbox, [5]);
        assert_eq!(inbox.mix(Instant::now())[0], 1);
    }

    #[test]
    fn lost_frames_become_silence() {
        let inbox = Inbox::new(1);
        push(&inbox, [0, 1, 2, 5, 6]);
        push(&inbox, [7]);
        let firsts: Vec<_> = mix(&inbox, 8, Instant::now())
            .into_iter()
            .step_by(PER_FRAME)
            .collect();
        assert_eq!(firsts, [1, 2, 3, 0, 0, 6, 7, 8]);
    }

    #[test]
    fn drops_late_and_duplicate_frames() {
        let inbox = Inbox::new(1);
        push(&inbox, [10, 11, 11, 13, 12, 10, 14, 15]);
        assert_eq!(heard(&inbox, 20), [11, 12, 14, 15, 16]);
        push(&inbox, [15]);
        assert_eq!(heard(&inbox, 5), [], "late after the queue ran dry");
    }

    #[test]
    fn slot_is_reused_with_any_seq() {
        let inbox = Inbox::new(1);
        push(&inbox, 50..56);
        settle(&inbox);
        push(&inbox, [40, 41]);
        assert_eq!(heard(&inbox, 20), [41, 42]);
        // Big jumps need no idle time and add no silence.
        push(&inbox, [5000, 5001, 3, 4, 2000, 2001]);
        let firsts: Vec<_> = mix(&inbox, 6, Instant::now())
            .into_iter()
            .step_by(PER_FRAME)
            .collect();
        assert_eq!(firsts, [5001, 5002, 4, 5, 2001, 2002]);
    }

    #[test]
    fn seq_wraps() {
        let inbox = Inbox::new(1);
        for (seq, value) in [(u32::MAX - 1, 1), (u32::MAX, 2), (1, 4), (0, 3), (2, 5)] {
            inbox.push(0, seq, &[value; FRAME]);
        }
        assert_eq!(heard(&inbox, 20), [1, 2, 4, 5]);
    }

    #[test]
    fn backlog_is_capped_and_drops_the_oldest() {
        let inbox = Inbox::new(1);
        let capacity = inbox.lock().slots[0].queue.samples.capacity();
        push(&inbox, 0..100);
        push(&inbox, [119]);
        let samples = mix(&inbox, 20, Instant::now());
        assert_eq!((samples[0], *samples.last().unwrap()), (0, 120));
        settle(&inbox);
        push(&inbox, 0..100);
        assert_eq!(heard(&inbox, 50), (81..=100).collect::<Vec<_>>());
        let queue = &inbox.lock().slots[0].queue;
        assert_eq!(queue.samples.capacity(), capacity, "never reallocates");
    }

    #[test]
    fn talkers_are_summed_with_saturation() {
        let inbox = Inbox::new(3);
        for seq in 0..6 {
            inbox.push(0, seq, &[30_000; FRAME]);
            inbox.push(1, seq, &[if seq < 3 { 30_000 } else { -10_000 }; FRAME]);
        }
        let samples = mix(&inbox, 6, Instant::now());
        assert_eq!((samples[0], samples[3 * PER_FRAME]), (i16::MAX, 20_000));
    }

    #[test]
    fn active_covers_the_burst_and_its_tail() {
        let inbox = Inbox::new(1);
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        inbox.push_at(9, 0, &[1; FRAME], start);
        assert_eq!(inbox.active_at(start), 0, "no such slot");

        inbox.push_at(0, 0, &[1; FRAME], start);
        assert_eq!(inbox.active_at(start), 1);
        let mut last = 0;
        for ms in (0..1000).step_by(10) {
            if mix(&inbox, 1, at(ms)).iter().any(|&s| s != 0) {
                last = ms;
            }
            assert_eq!(inbox.active_at(at(ms)) != 0, ms < last + 150, "{ms}");
            if last == 0 {
                assert!(ms < 100, "the burst was not played");
            }
        }
    }

    #[test]
    fn active_ends_when_the_output_stalls() {
        let inbox = Inbox::new(1);
        let start = Instant::now();
        inbox.push_at(0, 0, &[1; FRAME], start);
        assert_eq!(inbox.active_at(start + Duration::from_millis(100)), 1);
        assert_eq!(inbox.active_at(start + Duration::from_millis(150)), 0);
    }

    #[test]
    fn muting_affects_only_the_mic_and_leaks_nothing() {
        let inbox = Inbox::new(1);
        for _ in 0..5 {
            inbox.push_mic(&[100; FRAME]);
        }
        push(&inbox, 0..6);
        assert_eq!(inbox.mix(Instant::now())[0], 101);
        inbox.set_mic_volume(0);
        assert_eq!(inbox.mix(Instant::now())[0], 1, "muted at once");
        for _ in 0..5 {
            inbox.push_mic(&[200; FRAME]);
        }
        settle(&inbox);
        inbox.set_mic_volume(100);
        for _ in 0..STALE_FRAMES {
            inbox.push_mic(&[200; FRAME]);
        }
        for _ in 0..3 {
            inbox.push_mic(&[300; FRAME]);
        }
        inbox.set_mic_volume(100);
        assert_eq!(heard(&inbox, 20), [300]);
    }

    #[test]
    fn volumes_scale_each_voice() {
        let inbox = Inbox::new(3);
        inbox.set_volumes([50, 200, 0]);
        inbox.set_mic_volume(30);
        for seq in 0..6 {
            inbox.push_mic(&[1000; FRAME]);
            for slot in 0..3 {
                inbox.push(slot, seq, &[100; FRAME]);
            }
        }
        assert_eq!(inbox.mix(Instant::now())[0], 300 + 50 + 200);
        assert_eq!(
            inbox.active(),
            0b011,
            "a muted friend does not count as speaking"
        );
        inbox.set_volumes([0; 3]);
        mix(&inbox, 1, Instant::now() + 2 * TAIL);
        assert_eq!(inbox.active_at(Instant::now() + TAIL), 0);
    }

    #[test]
    fn mic_survives_clock_drift() {
        // Out of 200 frames one is missing or extra: far worse than real clocks.
        for (pushes, mixes) in [(200, 201), (201, 200)] {
            let inbox = Inbox::new(0);
            let mut silent = 0;
            for _ in 0..50 {
                for i in 0..pushes.max(mixes) {
                    if i < pushes {
                        inbox.push_mic(&[1; FRAME]);
                    }
                    if i < mixes {
                        let samples = mix(&inbox, 1, Instant::now());
                        silent += samples.iter().filter(|&&s| s == 0).count();
                    }
                    assert!(inbox.lock().mic.samples.len() <= MIC_CAP);
                }
            }
            assert!(silent < mixes * PER_FRAME, "{silent}");
        }
    }
}
