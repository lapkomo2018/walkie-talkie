//! Reorder compressed packets before they touch the stateful Opus decoder.
use super::{OVER, ROOM_SIZE, codec::Listener};
use crate::audio::Inbox;
use anyhow::Result;
use std::time::{Duration, Instant};
use tokio::{sync::mpsc, time};

const WAIT: Duration = Duration::from_millis(30);
const WINDOW: usize = 4;
const MAX_CONCEAL: u32 = 3;

pub(super) struct Datagram {
    pub at: Instant,
    pub slot: usize,
    pub connection: usize,
    pub seq: u32,
    pub data: Vec<u8>,
}

struct Packet {
    seq: u32,
    at: Instant,
    data: Vec<u8>,
}

#[derive(Default)]
struct Reorder {
    next: Option<u32>,
    pending: Vec<Packet>,
}

impl Reorder {
    fn insert(&mut self, seq: u32, data: Vec<u8>, at: Instant) -> bool {
        if self
            .next
            .is_some_and(|n| seq.wrapping_sub(n).cast_signed() < 0)
            || self.pending.iter().any(|p| p.seq == seq)
        {
            return false;
        }
        // A new connection can resume mid-stream. Allow a predecessor to catch up.
        if self.next.is_none() && seq == 1 && self.pending.is_empty() {
            self.next = Some(seq);
        }
        self.pending.push(Packet { seq, at, data });
        true
    }

    /// None inside the pair requests one packet of Opus loss concealment.
    fn pop(&mut self, now: Instant) -> Option<(u32, Option<Vec<u8>>)> {
        let first = self.pending.first()?;
        let base = self.next.unwrap_or(first.seq);
        let (index, packet) = self
            .pending
            .iter()
            .enumerate()
            .min_by_key(|(_, p)| p.seq.wrapping_sub(base).cast_signed())?;
        let seq = packet.seq;
        let expected = self.next.unwrap_or(seq);
        if self.next != Some(seq)
            && self.pending.len() < WINDOW
            && self.pending.iter().all(|p| now.duration_since(p.at) < WAIT)
        {
            return None;
        }
        if (1..=MAX_CONCEAL).contains(&seq.wrapping_sub(expected)) {
            self.next = Some(expected.wrapping_add(1));
            return Some((expected, None));
        }
        self.next = Some(seq.wrapping_add(1));
        Some((seq, Some(self.pending.swap_remove(index).data)))
    }
}

struct Voice {
    connection: usize,
    decoder: Listener,
    order: Reorder,
}

impl Voice {
    fn drain(&mut self, now: Instant, inbox: &Inbox, slot: usize) {
        loop {
            let expected = self.order.next;
            let Some((seq, data)) = self.order.pop(now) else {
                break;
            };
            if let Some(n) = expected {
                inbox.stats.missing.add(u64::from(seq.wrapping_sub(n)));
            }
            let concealed = data.is_none();
            let frames = match data {
                Some(packet) => self.decoder.decode(&packet),
                None => self.decoder.conceal(),
            };
            if frames.is_none() {
                inbox.stats.invalid.add(1);
            } else if concealed {
                inbox.stats.concealed.add(1);
                inbox.stats.missing.add(1);
            } else {
                inbox.stats.decoded.add(1);
            }
            for (i, frame) in (0..).zip(frames.iter().flatten()) {
                inbox.push(slot, seq.wrapping_mul(2).wrapping_add(i), frame);
            }
        }
    }
}

pub(super) async fn play(mut incoming: mpsc::Receiver<Datagram>, inbox: &Inbox) -> Result<()> {
    let mut voices: [Option<Voice>; ROOM_SIZE] = std::array::from_fn(|_| None);
    let mut timer = time::interval(Duration::from_millis(5));
    timer.set_missed_tick_behavior(time::MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            packet = incoming.recv() => {
                let Some(Datagram { at, slot, connection, seq, data }) = packet else {
                    return Ok(());
                };
                let entry = &mut voices[slot];
                if entry.as_ref().is_none_or(|v| v.connection != connection) {
                    *entry = Some(Voice {
                        connection,
                        decoder: Listener::new()?,
                        order: Reorder::default(),
                    });
                    inbox.reset_voice(slot);
                }
                let Some(v) = entry else { continue };
                if data == OVER {
                    inbox.end(slot, seq.wrapping_mul(2));
                } else {
                    let now = Instant::now();
                    if v.order.insert(seq, data, at) {
                        inbox.arrived(slot, seq, at);
                    } else {
                        inbox.stats.rejected.add(1);
                    }
                    v.drain(now, inbox, slot);
                }
            }
            _ = timer.tick(), if voices.iter().flatten().any(|v| !v.order.pending.is_empty()) => {
                let now = Instant::now();
                for (slot, entry) in voices.iter_mut().enumerate() {
                    if let Some(v) = entry {
                        v.drain(now, inbox, slot);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn out_of_order_and_duplicates_never_reach_decoder() {
        let now = Instant::now();
        let mut q = Reorder::default();
        q.insert(1, vec![1], now);
        assert_eq!(q.pop(now), Some((1, Some(vec![1]))));
        q.insert(3, vec![3], now);
        q.insert(3, vec![99], now);
        assert_eq!(q.pop(now), None);
        q.insert(2, vec![2], now);
        assert_eq!(q.pop(now), Some((2, Some(vec![2]))));
        assert_eq!(q.pop(now), Some((3, Some(vec![3]))));
        q.insert(2, vec![99], now);
        assert_eq!(q.pop(now + WAIT), None);
    }

    #[test]
    fn timer_drains_last_packet_and_limits_concealment() {
        let now = Instant::now();
        let mut q = Reorder {
            next: Some(u32::MAX),
            ..Default::default()
        };
        q.insert(0, vec![1], now);
        assert_eq!(q.pop(now), None);
        assert_eq!(q.pop(now + WAIT), Some((u32::MAX, None)));
        assert_eq!(q.pop(now + WAIT), Some((0, Some(vec![1]))));
        q.insert(1000, vec![2], now);
        assert_eq!(q.pop(now + WAIT), Some((1000, Some(vec![2]))));
        assert!(Listener::new().unwrap().conceal().is_some());
    }

    #[test]
    fn first_pair_can_arrive_backwards() {
        let now = Instant::now();
        let mut q = Reorder::default();
        q.insert(2, vec![2], now);
        assert!(q.pop(now).is_none());
        q.insert(1, vec![1], now);
        assert_eq!(q.pop(now + WAIT), Some((1, Some(vec![1]))));
        assert_eq!(q.pop(now + WAIT), Some((2, Some(vec![2]))));
    }
}
