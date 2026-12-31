//! Single producer (device) and single consumer (routing worker). No waiting for space.
use super::{Frame, Inbox, Stats};
use rtrb::{Producer, RingBuffer};
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering::Relaxed},
    },
    thread::{self, JoinHandle, Thread},
    time::{Duration, Instant},
};

/// Bound the extra time audio may wait for routing, separately from driver latency.
const MAX_WAIT: Duration = Duration::from_millis(20);
const FRAMES: usize = 4;

struct Recorded {
    samples: Frame,
    recorded: Instant,
    queued: Instant,
}

pub(super) struct Capture {
    frames: Producer<Recorded>,
    worker: Thread,
    stats: Arc<Stats>,
}

impl Capture {
    pub fn submit(&mut self, samples: Frame, recorded: Instant) {
        let frame = Recorded {
            samples,
            recorded,
            queued: Instant::now(),
        };
        if self.frames.push(frame).is_err() {
            self.stats.capture_drops.add(1);
        } else {
            self.worker.unpark();
        }
    }
}

pub(super) struct Worker {
    stop: Arc<AtomicBool>,
    task: Option<JoinHandle<()>>,
}

impl Worker {
    pub fn start(
        inbox: Arc<Inbox>,
        mut route: impl FnMut(&Frame, Instant) + Send + 'static,
    ) -> std::io::Result<(Self, Capture)> {
        let (frames, mut pending) = RingBuffer::<Recorded>::new(FRAMES);
        let stats = inbox.stats.clone();
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = stop.clone();
        let task = thread::Builder::new()
            .name("mic-routing".into())
            .spawn(move || {
                while !stopped.load(Relaxed) {
                    let Ok(frame) = pending.pop() else {
                        thread::park();
                        continue;
                    };
                    if frame.queued.elapsed() > MAX_WAIT {
                        inbox.stats.capture_drops.add(1);
                        continue;
                    }
                    inbox.push_mic(&frame.samples);
                    route(&frame.samples, frame.recorded);
                }
            })?;
        let capture = Capture {
            frames,
            worker: task.thread().clone(),
            stats,
        };
        Ok((
            Self {
                stop,
                task: Some(task),
            },
            capture,
        ))
    }

    pub fn failed(&self) -> bool {
        self.task.as_ref().is_none_or(JoinHandle::is_finished)
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.stop.store(true, Relaxed);
        if let Some(task) = self.task.take() {
            task.thread().unpark();
            let _ = task.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::FRAME;

    #[test]
    fn queue_is_bounded_even_when_routing_stops() {
        let (frames, _pending) = RingBuffer::new(FRAMES);
        let mut capture = Capture {
            frames,
            worker: thread::current(),
            stats: Arc::default(),
        };
        for _ in 0..FRAMES + 2 {
            capture.submit([0; FRAME], Instant::now());
        }
        assert_eq!(capture.stats.capture_drops.get(), 2);
    }

    #[test]
    fn worker_preserves_time_and_stops_while_idle() {
        let inbox = Arc::new(Inbox::new(1));
        let (tx, rx) = std::sync::mpsc::channel();
        let (worker, mut capture) =
            Worker::start(inbox, move |f, t| tx.send((f[0], t)).unwrap()).unwrap();
        let t = Instant::now();
        // A newly spawned worker can miss its first budget on a busy CI runner.
        for _ in 0..20 {
            capture.submit([42; FRAME], t);
            if let Ok(pair) = rx.recv_timeout(Duration::from_millis(50)) {
                assert_eq!(pair, (42, t));
                drop(worker);
                return;
            }
        }
        panic!("worker did not deliver audio");
    }
}
