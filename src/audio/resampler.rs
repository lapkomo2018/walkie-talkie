//! Conversion between the device's sample rate and ours.
use std::mem;

/// Streaming linear interpolation between two sample rates.
pub(super) struct Resampler {
    /// Input samples per output sample.
    step: f64,
    /// Where the next output sample lies between `prev` (0) and `next` (1).
    pos: f64,
    prev: f32,
    next: f32,
}

impl Resampler {
    pub(super) fn new(from: u32, to: u32) -> Self {
        Self {
            step: f64::from(from) / f64::from(to),
            pos: 1.0,
            prev: 0.0,
            next: 0.0,
        }
    }

    /// Returns `None` when `input` runs out; the next call goes on from there.
    pub(super) fn next(&mut self, mut input: impl FnMut() -> Option<f32>) -> Option<f32> {
        while self.pos >= 1.0 {
            self.prev = mem::replace(&mut self.next, input()?);
            self.pos -= 1.0;
        }
        let sample = self.prev + (self.next - self.prev) * self.pos as f32;
        self.pos += self.step;
        Some(sample)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::RATE;
    use std::iter;

    #[test]
    fn resampler_keeps_length_and_tone() {
        for (from, to) in [(44_100, RATE), (16_000, RATE), (RATE, 44_100), (RATE, RATE)] {
            let sine =
                |i: usize, rate| (i as f32 * 440.0 * std::f32::consts::TAU / rate as f32).sin();
            let input: Vec<_> = (0..from as usize).map(|i| sine(i, from)).collect();
            let mut resampler = Resampler::new(from, to);
            let mut output = Vec::new();
            let mut rest = &input[..];
            for size in [1, 7, 441, 0, 160, 1023].into_iter().cycle() {
                let (chunk, tail) = rest.split_at(size.min(rest.len()));
                rest = tail;
                let mut chunk = chunk.iter().copied();
                output.extend(iter::from_fn(|| resampler.next(|| chunk.next())));
                if rest.is_empty() {
                    break;
                }
            }
            assert!(output.len().abs_diff(to as usize) <= 3, "{}", output.len());
            // The output is one input sample late.
            let delay = to as f32 / from as f32;
            for (i, sample) in output.iter().enumerate().skip(4) {
                let phase = (i as f32 - delay) * 440.0 / to as f32;
                let error = sample - (phase * std::f32::consts::TAU).sin();
                assert!(error.abs() < 0.01, "{from} -> {to}: {error} at {i}");
            }
        }
    }
}
