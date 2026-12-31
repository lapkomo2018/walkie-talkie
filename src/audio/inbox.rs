//! The mix of the local microphone and the friends' voices.
use super::{
    CHUNK, FRAME, Frame,
    buffer::{Queue, Slot},
};
use std::{
    iter,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::{Duration, Instant},
};

const VOICE_PREBUFFER: usize = 6 * FRAME;
const VOICE_CAP: usize = 20 * FRAME;
const MIC_PREBUFFER: usize = 3 * FRAME;
const MIC_CAP: usize = 10 * FRAME;
/// The way of the last words from here to the game: up to 150 ms in the cable (7168 samples), then
/// the buffers of Windows and of the game, which nobody reports.
const TAIL: Duration = Duration::from_millis(300);
/// A friend who has not finished and is silent for so long is gone.
const LOST: Duration = Duration::from_secs(1);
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
pub struct Inbox {
    mixer: Mutex<Mixer>,
    pub stats: Arc<super::Stats>,
}

impl Inbox {
    pub fn new(slots: usize) -> Self {
        let slot = || Slot {
            queue: Queue::new(VOICE_PREBUFFER, VOICE_CAP),
            next_seq: 0,
            jitter: Default::default(),
            volume: 100,
            end: None,
            last_sound: None,
        };
        Self {
            mixer: Mutex::new(Mixer {
                slots: iter::repeat_with(slot).take(slots).collect(),
                mic: Queue::new(MIC_PREBUFFER, MIC_CAP),
                mic_volume: 100,
                stale_frames: 0,
            }),
            stats: Arc::default(),
        }
    }

    fn lock(&self) -> MutexGuard<'_, Mixer> {
        self.mixer.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// A new transport may reuse a departed member's slot and restart its sequence.
    pub fn reset_voice(&self, index: usize) {
        let mut mixer = self.lock();
        let slot = &mut mixer.slots[index];
        slot.queue.samples.clear();
        slot.queue.playing = false;
        slot.queue.waited = usize::MAX;
        slot.queue.prebuffer = VOICE_PREBUFFER;
        slot.next_seq = 0;
        slot.jitter = Default::default();
        slot.last_sound = None;
        slot.end = None;
    }

    pub fn arrived(&self, slot: usize, seq: u32, at: Instant) {
        let mut mixer = self.lock();
        let voice = &mut mixer.slots[slot];
        voice.jitter.observe(seq, at);
        // Queue::mix consults prebuffer only at startup or after a drain.
        // Never clear or stop an already playing queue to change its target.
        voice.queue.prebuffer = voice.jitter.frames() * FRAME;
    }

    pub fn levels(&self) -> Vec<(u64, usize, usize)> {
        self.lock()
            .slots
            .iter()
            .map(|s| {
                (
                    s.jitter.micros,
                    s.queue.samples.len() * 10 / FRAME,
                    s.queue.prebuffer * 10 / FRAME,
                )
            })
            .collect()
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
            slot.last_sound = Some(now);
        }
    }

    /// The friend in `slot` has said everything before the frame `seq`.
    pub fn end(&self, slot: usize, seq: u32) {
        if let Some(slot) = self.lock().slots.get_mut(slot) {
            slot.end(seq);
            slot.jitter.pause();
        }
    }

    /// The friends who speak, bit `i` for slot `i`: from the first queued frame until the
    /// game has heard the last one.
    pub fn active(&self) -> u64 {
        self.active_at(Instant::now())
    }

    fn active_at(&self, now: Instant) -> u64 {
        (0..)
            .zip(&self.lock().slots)
            .filter(|(_, slot)| {
                let wait = if slot.end.is_some() { TAIL } else { LOST };
                slot.last_sound.is_some_and(|at| now < at + wait)
            })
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
                slot.last_sound = Some(now);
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
    fn adaptive_targets_are_per_voice_and_do_not_interrupt_playback() {
        let inbox = Inbox::new(2);
        let now = Instant::now();
        inbox.arrived(0, 1, now);
        push(&inbox, 0..6);
        assert_eq!(inbox.mix(now)[0], 1);
        inbox.arrived(0, 2, now + Duration::from_millis(150));
        let levels = inbox.levels();
        assert_eq!((levels[0].2, levels[1].2), (120, 60));
        assert_eq!(inbox.mix(now)[0], 1);
        inbox.reset_voice(0);
        assert_eq!(inbox.levels()[0], (0, 0, 60));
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

    /// Plays 10 ms at a time from `start`; `arrives` queues what comes at each moment.
    /// Returns when the last sound was played and when the friend stopped being active.
    fn play(start: Instant, arrives: impl Fn(&Inbox, u64, Instant)) -> (u64, u64) {
        let inbox = Inbox::new(1);
        let (mut last, mut active) = (0, 0);
        for ms in (0..5000).step_by(10) {
            let now = start + Duration::from_millis(ms);
            arrives(&inbox, ms, now);
            if mix(&inbox, 1, now).iter().any(|&s| s != 0) {
                last = ms;
            }
            if inbox.active_at(now) != 0 {
                assert!(
                    active + 10 >= ms,
                    "let go at {active} and came back at {ms}"
                );
                active = ms;
            }
        }
        (last, active)
    }

    const TAIL_MS: u64 = TAIL.as_millis() as u64;
    const LOST_MS: u64 = LOST.as_millis() as u64;

    #[test]
    fn active_until_the_last_words_are_played() {
        let start = Instant::now();
        // The end is known long before the words are played, and comes several times.
        let (last, active) = play(start, |inbox, ms, now| match ms {
            0 => (0..15).for_each(|seq| inbox.push_at(0, seq, &[1; FRAME], now)),
            10..50 => inbox.end(0, 16),
            _ => {}
        });
        assert_eq!((last, active), (140, 140 + TAIL_MS - 10));
    }

    #[test]
    fn a_stalled_network_does_not_end_the_words() {
        let start = Instant::now();
        let (last, active) = play(start, |inbox, ms, now| match ms {
            0..200 | 1000..1200 => {
                let seq = (ms % 800 / 10) as u32;
                inbox.push_at(0, seq, &[1; FRAME], now);
            }
            1200 => inbox.end(0, 40),
            _ => {}
        });
        assert!((1200..1300).contains(&last), "{last}");
        assert_eq!(active, last + TAIL_MS - 10);
    }

    #[test]
    fn a_friend_who_vanishes_is_let_go() {
        let start = Instant::now();
        let (last, active) = play(start, |inbox, ms, now| {
            if ms == 0 {
                (0..15).for_each(|seq| inbox.push_at(0, seq, &[1; FRAME], now));
            }
        });
        assert_eq!((last, active), (140, 140 + LOST_MS - 10));
    }

    #[test]
    fn an_old_end_does_not_end_new_words() {
        let start = Instant::now();
        let inbox = Inbox::new(1);
        let after = start + TAIL;
        inbox.push_at(9, 0, &[1; FRAME], start);
        assert_eq!(inbox.active_at(start), 0, "no such slot");
        inbox.push_at(0, 8, &[1; FRAME], start);
        inbox.end(0, 10);
        assert_eq!(inbox.active_at(after), 0);
        inbox.push_at(0, 9, &[1; FRAME], start);
        assert_eq!(inbox.active_at(after), 0, "a late frame of the same words");
        inbox.push_at(0, 12, &[1; FRAME], start);
        inbox.end(0, 10);
        assert_eq!(inbox.active_at(after), 1);
        inbox.push_at(0, 5000, &[1; FRAME], start);
        inbox.end(0, 5001);
        // The friend has restarted the app and counts from the beginning.
        inbox.push_at(0, 2, &[1; FRAME], start);
        assert_eq!(inbox.active_at(after), 1);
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
        mix(&inbox, 1, Instant::now() + LOST);
        assert_eq!(inbox.active_at(Instant::now() + LOST), 0);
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
