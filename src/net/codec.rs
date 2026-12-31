//! Opus voice packets of 20 ms, two frames each.
use super::Targets;
use crate::audio::{FRAME, Frame};
use anyhow::{Result, anyhow};
use opusic_c::{Application, Bitrate, Channels, Decoder, Encoder, ErrorCode, SampleRate};
use std::time::{Duration, Instant};

/// The public relay passes about 50 KB/s on for one talker, so 15 friends must fit in it.
const BITRATE: Bitrate = Bitrate::Value(24_000);
/// Holds a packet at any moment of variable bitrate.
pub const MAX_PACKET: usize = 400;

fn failed(e: ErrorCode) -> anyhow::Error {
    anyhow!("Opus: {e:?}")
}

/// Turns the microphone's frames into packets.
pub struct Speaker {
    encoder: Encoder,
    /// The first half of the next packet, for whom it is and when it came.
    half: Option<(Frame, Targets, Instant)>,
}

impl Speaker {
    pub fn new() -> Result<Self> {
        let encoder = Encoder::new(Channels::Mono, SampleRate::Hz48000, Application::Voip);
        let mut encoder = encoder.map_err(failed)?;
        encoder.set_bitrate(BITRATE).map_err(failed)?;
        Ok(Self {
            encoder,
            half: None,
        })
    }

    /// Returns a packet after every second frame.
    pub fn encode(&mut self, targets: Targets, frame: &Frame) -> Option<Vec<u8>> {
        let now = Instant::now();
        let first = self.half.take().filter(|(_, whose, at)| {
            // A half left over from other words must not reach these listeners.
            *whose == targets && now - *at < Duration::from_millis(100)
        });
        let Some((first, ..)) = first else {
            self.half = Some((*frame, targets, now));
            return None;
        };
        let samples: Vec<_> = first
            .iter()
            .chain(frame)
            .map(|s| s.cast_unsigned())
            .collect();
        let mut packet = vec![0; MAX_PACKET];
        let len = self.encoder.encode_to_slice(&samples, &mut packet).ok()?;
        packet.truncate(len);
        Some(packet)
    }
}

/// Turns one friend's packets back into frames.
pub struct Listener(Decoder);

impl Listener {
    pub fn new() -> Result<Self> {
        let decoder = Decoder::new(Channels::Mono, SampleRate::Hz48000);
        Ok(Self(decoder.map_err(failed)?))
    }

    /// Returns `None` for anything that is not a 20 ms packet.
    pub fn decode(&mut self, packet: &[u8]) -> Option<[Frame; 2]> {
        // Opus takes an empty packet for a lost one and makes up a sound for it.
        if packet.is_empty() {
            return None;
        }
        self.decode_or_conceal(packet)
    }

    pub fn conceal(&mut self) -> Option<[Frame; 2]> {
        self.decode_or_conceal(&[])
    }

    fn decode_or_conceal(&mut self, packet: &[u8]) -> Option<[Frame; 2]> {
        let mut samples = [0; 2 * FRAME];
        let len = self.0.decode_to_slice(packet, &mut samples, false).ok()?;
        let samples = samples.map(u16::cast_signed);
        let (first, second) = samples.split_first_chunk()?;
        (len == samples.len()).then_some([*first, second.try_into().ok()?])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::RATE;
    use std::f32::consts::TAU;

    /// 10 ms of a 300 Hz tone.
    fn tone(n: usize) -> Frame {
        std::array::from_fn(|i| {
            let t = (n * FRAME + i) as f32 / RATE as f32;
            ((t * 300.0 * TAU).sin() * 10_000.0) as i16
        })
    }

    #[test]
    fn voice_survives_and_is_small() {
        let (mut speaker, mut listener) = (Speaker::new().unwrap(), Listener::new().unwrap());
        let packets: Vec<_> = (0..200)
            .filter_map(|n| speaker.encode(1, &tone(n)))
            .collect();
        assert_eq!(packets.len(), 100);
        let bytes: usize = packets.iter().map(Vec::len).sum();
        assert!(bytes < 2 * 4_000, "{bytes} bytes for 2 s");

        let heard: Vec<_> = packets
            .iter()
            .flat_map(|p| listener.decode(p).unwrap())
            .collect();
        let heard: Vec<f32> = heard[100..].iter().flatten().map(|&s| s.into()).collect();
        let loudness = (heard.iter().map(|s| s * s).sum::<f32>() / heard.len() as f32).sqrt();
        assert!(
            (5_000.0..9_000.0).contains(&loudness),
            "loudness {loudness}"
        );
        let rises = heard
            .windows(2)
            .filter(|w| w[0] < 0.0 && w[1] >= 0.0)
            .count();
        let expected = 300 * heard.len() / RATE as usize;
        assert!(
            rises.abs_diff(expected) <= 2,
            "{rises} periods, not {expected}"
        );
    }

    #[test]
    fn leftovers_do_not_reach_other_listeners() {
        let mut speaker = Speaker::new().unwrap();
        assert!(speaker.encode(1, &tone(0)).is_none());
        assert!(speaker.encode(2, &tone(1)).is_none());
        assert!(speaker.encode(2, &tone(2)).is_some());
        assert!(speaker.encode(2, &tone(3)).is_none());
        std::thread::sleep(Duration::from_millis(120));
        assert!(speaker.encode(2, &tone(4)).is_none());
    }

    #[test]
    fn garbage_is_ignored() {
        let mut listener = Listener::new().unwrap();
        assert!(listener.decode(&[]).is_none());
        // Sweeps every header byte, so also every packet length and stereo.
        for first in 0..=255 {
            for len in [1, 2, 50, 1_400] {
                let _ = listener.decode(&vec![first; len]);
            }
        }
        let mut speaker = Speaker::new().unwrap();
        speaker.encode(1, &tone(0));
        let packet = speaker.encode(1, &tone(1)).unwrap();
        assert!(listener.decode(&packet).is_some());
    }
}
