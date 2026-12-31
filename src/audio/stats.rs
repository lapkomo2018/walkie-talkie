//! Local counters only. No audio, room codes or peer identifiers are recorded.
use std::{
    sync::atomic::{AtomicU64, Ordering::Relaxed},
    time::Instant,
};

#[derive(Default)]
pub struct Counter(AtomicU64);

impl Counter {
    pub fn add(&self, n: u64) {
        self.0.fetch_add(n, Relaxed);
    }
    pub fn get(&self) -> u64 {
        self.0.load(Relaxed)
    }
}

#[derive(Default)]
pub struct Stats {
    pub sent_bytes: Counter,
    pub received_bytes: Counter,
    pub missing: Counter,
    pub decoded: Counter,
    pub concealed: Counter,
    pub rejected: Counter,
    pub invalid: Counter,
    pub send_drops: Counter,
    pub receive_drops: Counter,
    pub capture_drops: Counter,
    pub busy_chunks: Counter,
    pub xruns: Counter,
}

/// Smoothed absolute deviation from the 20 ms Opus cadence within a burst.
#[derive(Default)]
pub(super) struct Jitter {
    last: Option<(u32, Instant)>,
    pub micros: u64,
}

impl Jitter {
    pub fn observe(&mut self, seq: u32, now: Instant) {
        if let Some((previous, at)) = self.last {
            let step = seq.wrapping_sub(previous);
            if step.cast_signed() <= 0 {
                return;
            }
            let elapsed = now.saturating_duration_since(at).as_micros() as u64;
            if step == 1 && elapsed < 250_000 {
                self.micros = (15 * self.micros + elapsed.abs_diff(20_000)) / 16;
            }
        }
        self.last = Some((seq, now));
    }

    pub fn pause(&mut self) {
        self.last = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn jitter_skips_duplicates_gaps_and_pauses() {
        let mut j = Jitter::default();
        let now = Instant::now();
        let ms = |n| now + Duration::from_millis(n);
        j.observe(u32::MAX, now);
        j.observe(0, ms(36));
        assert_eq!(j.micros, 1000);
        j.observe(0, ms(50));
        j.observe(2, ms(76));
        j.pause();
        j.observe(3, ms(200));
        assert_eq!(j.micros, 1000);
        j.observe(4, ms(220));
        assert!(j.micros < 1000);
    }
}
