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
    pub xruns: Counter,
}

/// Smoothed absolute deviation from the 20 ms Opus cadence within a burst.
#[derive(Default)]
pub(super) struct Jitter {
    last: Option<(u32, Instant)>,
    pub micros: u64,
    target: Option<usize>,
    stable: u8,
}

impl Jitter {
    /// 10 ms PCM frames. Start at the original 60 ms, grow on spikes and
    /// shrink by at most one frame per second of stable speech.
    pub fn frames(&self) -> usize {
        self.target.unwrap_or(6)
    }

    fn adapt(&mut self, deviation: u64) {
        // Aim for a 40 ms floor plus four times the smoothed jitter. Respond
        // to a single big spike before it has made its way through the filter.
        let margin = (4 * self.micros).max(deviation);
        let desired = (4 + margin.div_ceil(10_000) as usize).min(12);
        let current = self.frames();
        if desired >= current {
            self.stable = 0;
            self.target = Some(desired);
        } else {
            self.stable += 1;
            if self.stable == 50 {
                self.target = Some(current - 1);
                self.stable = 0;
            }
        }
    }

    pub fn observe(&mut self, seq: u32, now: Instant) {
        if let Some((previous, at)) = self.last {
            let step = seq.wrapping_sub(previous);
            if step.cast_signed() <= 0 {
                return;
            }
            let elapsed = now.saturating_duration_since(at).as_micros() as u64;
            if step == 1 && elapsed < 250_000 {
                let deviation = elapsed.abs_diff(20_000);
                self.micros = (15 * self.micros + deviation) / 16;
                self.adapt(deviation);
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
    fn buffer_grows_fast_and_recovers_gradually() {
        let mut j = Jitter::default();
        let mut t = Instant::now();
        assert_eq!(j.frames(), 6);
        j.observe(0, t);
        t += Duration::from_millis(210);
        j.observe(1, t);
        assert_eq!(j.frames(), 12);
        for n in 2..=501 {
            t += Duration::from_millis(20);
            j.observe(n, t);
            if n == 50 {
                assert_eq!(j.frames(), 12);
            }
            if n == 51 {
                assert_eq!(j.frames(), 11);
            }
        }
        assert_eq!(j.frames(), 4);
        j.pause();
        j.observe(502, t + Duration::from_secs(5));
        assert_eq!(j.frames(), 4);
    }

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
