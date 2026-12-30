//! Microphone capture, per-friend jitter buffers and the mix into the virtual cable.
use anyhow::{Context, Result, anyhow, bail};
use cpal::{
    Device, ErrorKind, FromSample, I24, Sample, SampleFormat, SizedSample, Stream, StreamConfig,
    traits::{DeviceTrait, HostTrait, StreamTrait},
};
use std::{
    collections::VecDeque,
    iter, mem,
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicBool, Ordering::Relaxed},
    },
    time::{Duration, Instant},
};

pub const RATE: u32 = 48_000;
/// 10 ms of mono audio.
pub const FRAME: usize = 480;
pub type Frame = [i16; FRAME];

/// How much is mixed at once. Small, because the mixed rest waits for the next device callback.
const CHUNK: usize = FRAME / 4;
const VOICE_PREBUFFER: usize = 6 * FRAME;
const VOICE_CAP: usize = 20 * FRAME;
const MIC_PREBUFFER: usize = 3 * FRAME;
const MIC_CAP: usize = 10 * FRAME;
/// A longer gap is a new talk burst, not a loss.
const MAX_LOST: i32 = 20;
/// A frame further behind than this comes from a new sender, not from a slow network.
const MAX_LATE: i32 = 100;
/// Samples without a frame after which an empty slot accepts any `seq`.
const IDLE: usize = 15 * FRAME;
/// Covers the latency of the device and the cable.
const TAIL: Duration = Duration::from_millis(150);
/// Microphone frames that may still hold sound from before the microphone was opened.
const STALE_FRAMES: usize = 2;

/// Samples waiting for playback. Collects `prebuffer` of them before it starts and after it ran dry.
struct Queue {
    samples: VecDeque<i16>,
    prebuffer: usize,
    cap: usize,
    playing: bool,
    /// Samples mixed since the last push.
    waited: usize,
}

impl Queue {
    fn new(prebuffer: usize, cap: usize) -> Self {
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
    fn push(&mut self, lost: usize, frame: &Frame) {
        self.samples.extend(iter::repeat_n(0, lost));
        self.samples.extend(frame);
        let excess = self.samples.len().saturating_sub(self.cap);
        self.samples.drain(..excess);
        self.waited = 0;
    }

    /// Adds the next samples to `sum`. Returns false if there was nothing to play or wait for.
    fn mix(&mut self, sum: &mut [i32; CHUNK]) -> bool {
        self.waited = self.waited.saturating_add(CHUNK);
        let len = self.samples.len();
        // Nothing arrives any more: the burst was shorter than the prebuffer.
        let flush = self.waited >= self.prebuffer;
        self.playing = len > 0 && (self.playing || flush || len >= self.prebuffer);
        if self.playing {
            let next = self.samples.drain(..len.min(CHUNK));
            for (sum, sample) in sum.iter_mut().zip(next) {
                *sum += i32::from(sample);
            }
        }
        len > 0
    }
}

struct Slot {
    queue: Queue,
    next_seq: u32,
}

impl Slot {
    /// Returns false if the frame is late or a duplicate.
    fn push(&mut self, seq: u32, frame: &Frame) -> bool {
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
        true
    }
}

struct Mixer {
    slots: Vec<Slot>,
    mic: Queue,
    mic_open: bool,
    stale_frames: usize,
    active_until: Instant,
}

/// Voices received from friends, waiting to be mixed into the virtual cable.
pub struct Inbox(Mutex<Mixer>);

impl Inbox {
    pub fn new(slots: usize) -> Self {
        let slot = || Slot {
            queue: Queue::new(VOICE_PREBUFFER, VOICE_CAP),
            next_seq: 0,
        };
        Self(Mutex::new(Mixer {
            slots: iter::repeat_with(slot).take(slots).collect(),
            mic: Queue::new(MIC_PREBUFFER, MIC_CAP),
            mic_open: true,
            stale_frames: 0,
            active_until: Instant::now(),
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
            && slot.push(seq, frame)
        {
            mixer.active_until = now + TAIL;
        }
    }

    /// True from the first queued frame until the last one has left the speakers' buffer.
    pub fn active(&self) -> bool {
        self.active_at(Instant::now())
    }

    fn active_at(&self, now: Instant) -> bool {
        now < self.lock().active_until
    }

    /// Lets the local microphone through to the virtual cable, or mutes it there.
    pub fn set_mic_open(&self, open: bool) {
        let mut mixer = self.lock();
        if mixer.mic_open != open {
            mixer.mic_open = open;
            mixer.stale_frames = STALE_FRAMES;
            mixer.mic.samples.clear();
        }
    }

    fn push_mic(&self, frame: &Frame) {
        let mut mixer = self.lock();
        if !mixer.mic_open {
            return;
        }
        if mixer.stale_frames > 0 {
            mixer.stale_frames -= 1;
            return;
        }
        mixer.mic.push(0, frame);
    }

    /// The next samples for the virtual cable.
    fn mix(&self, now: Instant) -> [i16; CHUNK] {
        let mut sum = [0; CHUNK];
        let mut mixer = self.lock();
        mixer.mic.mix(&mut sum);
        let mut busy = false;
        for slot in &mut mixer.slots {
            busy |= slot.queue.mix(&mut sum);
        }
        if busy {
            mixer.active_until = now + TAIL;
        }
        sum.map(|s| s.clamp(i16::MIN.into(), i16::MAX.into()) as i16)
    }
}

/// Streaming linear interpolation between two sample rates.
struct Resampler {
    /// Input samples per output sample.
    step: f64,
    /// Where the next output sample lies between `prev` (0) and `next` (1).
    pos: f64,
    prev: f32,
    next: f32,
}

impl Resampler {
    fn new(from: u32, to: u32) -> Self {
        Self {
            step: f64::from(from) / f64::from(to),
            pos: 1.0,
            prev: 0.0,
            next: 0.0,
        }
    }

    /// Returns `None` when `input` runs out; the next call goes on from there.
    fn next(&mut self, mut input: impl FnMut() -> Option<f32>) -> Option<f32> {
        while self.pos >= 1.0 {
            self.prev = mem::replace(&mut self.next, input()?);
            self.pos -= 1.0;
        }
        let sample = self.prev + (self.next - self.prev) * self.pos as f32;
        self.pos += self.step;
        Some(sample)
    }
}

/// Runs `$body` with `$T` set to the sample type of `$format`.
macro_rules! with_sample_type {
    ($format:expr, $T:ident => $body:expr) => {
        with_sample_type!(@ $format, $T => $body, U8 u8, I16 i16, I24 I24, I32 i32, I64 i64, F32 f32, F64 f64)
    };
    (@ $format:expr, $T:ident => $body:expr, $($name:ident $type:ty),*) => {
        match $format {
            $(SampleFormat::$name => { type $T = $type; $body })*
            other => bail!("unsupported sample format {other}"),
        }
    };
}

fn capture<T: SizedSample>(
    device: &Device,
    config: StreamConfig,
    inbox: Arc<Inbox>,
    failed: Arc<AtomicBool>,
    mut on_frame: impl FnMut(&Frame) + Send + 'static,
) -> Result<Stream, cpal::Error>
where
    f32: FromSample<T>,
{
    let channels = usize::from(config.channels);
    let mut resampler = Resampler::new(config.sample_rate, RATE);
    let mut frame = [0; FRAME];
    let mut len = 0;
    let callback = move |data: &[T], _: &_| {
        let mut mono = data
            .chunks_exact(channels)
            .map(|all| all.iter().map(|&s| f32::from_sample(s)).sum::<f32>() / channels as f32);
        while let Some(sample) = resampler.next(|| mono.next()) {
            frame[len] = i16::from_sample(sample);
            len += 1;
            if len == FRAME {
                len = 0;
                inbox.push_mic(&frame);
                on_frame(&frame);
            }
        }
    };
    device.build_input_stream(config, callback, report(failed), None)
}

fn playback<T: SizedSample + FromSample<f32>>(
    device: &Device,
    config: StreamConfig,
    inbox: Arc<Inbox>,
    failed: Arc<AtomicBool>,
) -> Result<Stream, cpal::Error> {
    let channels = usize::from(config.channels);
    let mut resampler = Resampler::new(RATE, config.sample_rate);
    let mut mixed = iter::repeat_with(move || inbox.mix(Instant::now()))
        .flatten()
        .map(f32::from_sample);
    let callback = move |data: &mut [T], _: &_| {
        for all in data.chunks_exact_mut(channels) {
            let sample = resampler.next(|| mixed.next()).unwrap_or_default();
            all.fill(T::from_sample(sample));
        }
    };
    device.build_output_stream(config, callback, report(failed), None)
}

/// Remembers that a stream has stopped.
fn report(failed: Arc<AtomicBool>) -> impl FnMut(cpal::Error) + Send + 'static {
    move |e| {
        // The stream goes on after these.
        if !matches!(e.kind(), ErrorKind::Xrun | ErrorKind::RealtimeDenied) {
            failed.store(true, Relaxed);
        }
    }
}

/// Keeps the streams running; dropping it stops them.
pub struct Audio {
    _input: Stream,
    _output: Stream,
    failed: Arc<AtomicBool>,
}

impl Audio {
    /// True after a device went away. Then only a new `start` helps.
    pub fn failed(&self) -> bool {
        self.failed.load(Relaxed)
    }
}

/// Starts capture and playback. `mic` and `output` are parts of device names; an empty `mic` means the default one.
/// `on_frame` gets every microphone frame and must not block.
pub fn start(
    mic: &str,
    output: &str,
    inbox: Arc<Inbox>,
    on_frame: impl FnMut(&Frame) + Send + 'static,
) -> Result<Audio> {
    let failed = Arc::new(AtomicBool::new(false));
    let host = cpal::default_host();
    let outputs = host
        .output_devices()
        .context("Could not list the sound devices")?;
    let (output_name, output) = find(named(outputs, None), output).map_err(|names| {
        let hint = if output.to_lowercase().contains("cable") {
            " The virtual microphone is not installed."
        } else {
            ""
        };
        anyhow!("There is no device '{output}'.{hint} Available devices:\n  {names}")
    })?;

    let (mic_name, mic) = if mic.trim().is_empty() {
        // Pinned to the device itself: a stream from the "default" one could move to the cable later.
        let default = host.default_input_device();
        let mic = default.and_then(|d| host.device_by_id(&d.id().ok()?));
        let mic = mic.context("Windows has no default microphone")?;
        (mic.description()?.name().to_owned(), mic)
    } else {
        let inputs = host
            .input_devices()
            .context("Could not list the microphones")?;
        find(named(inputs, None), mic).map_err(|names| {
            anyhow!("There is no microphone '{mic}'. Available microphones:\n  {names}")
        })?
    };
    if same_cable(&mic_name, &output_name) {
        bail!("'{mic_name}' is the virtual microphone itself. Choose your real one.");
    }

    let input = mic
        .default_input_config()
        .map_err(anyhow::Error::from)
        .and_then(|config| {
            let inbox = inbox.clone();
            Ok(with_sample_type!(config.sample_format(), T => {
                capture::<T>(&mic, config.config(), inbox, failed.clone(), on_frame)?
            }))
        })
        .with_context(|| format!("Could not open the microphone '{mic_name}'"))?;
    let output = output
        .default_output_config()
        .map_err(anyhow::Error::from)
        .and_then(|config| {
            Ok(with_sample_type!(config.sample_format(), T => {
                playback::<T>(&output, config.config(), inbox, failed.clone())?
            }))
        })
        .with_context(|| format!("Could not open '{output_name}'"))?;
    input.play().context("Could not start the microphone")?;
    output
        .play()
        .context("Could not start the virtual microphone")?;
    Ok(Audio {
        _input: input,
        _output: output,
        failed,
    })
}

/// Names of all inputs and outputs, for the user to pick from. The Windows defaults come first.
pub fn devices() -> Result<(Vec<String>, Vec<String>)> {
    let host = cpal::default_host();
    let inputs = host
        .input_devices()
        .context("Could not list the microphones")?;
    let outputs = host
        .output_devices()
        .context("Could not list the sound devices")?;
    let names =
        |devices: Vec<(String, Device)>| devices.into_iter().map(|(name, _)| name).collect();
    Ok((
        names(named(inputs, host.default_input_device())),
        names(named(outputs, host.default_output_device())),
    ))
}

/// Puts `first` at the start. Skips devices that disappear while being listed.
fn named(devices: impl Iterator<Item = Device>, first: Option<Device>) -> Vec<(String, Device)> {
    let mut devices: Vec<_> = devices
        .filter_map(|d| Some((d.description().ok()?.name().to_owned(), d)))
        .collect();
    if let Some(first) = first.and_then(|d| d.id().ok()) {
        devices.sort_by_key(|(_, d)| d.id().ok().as_ref() != Some(&first));
    }
    devices
}

/// Finds the device with `part` in its name, or returns the list of names.
fn find<D>(devices: Vec<(String, D)>, part: &str) -> Result<(String, D), String> {
    let part = part.trim().to_lowercase();
    let names = devices.iter().map(|(name, _)| name.as_str());
    let names = names.collect::<Vec<_>>().join("\n  ");
    devices
        .into_iter()
        .filter_map(|d| Some((d.0.to_lowercase().find(&part)?, d)))
        // The match closest to the start, so that "CABLE Input" is not "Hi-Fi Cable Input".
        .min_by_key(|(at, _)| *at)
        .map(|(_, device)| device)
        .ok_or(names)
}

/// True if what is played into `output` comes out of `mic`. Both ends of a cable are called
/// "CABLE Input (VB-Audio Virtual Cable)", with the same part in the brackets.
fn same_cable(mic: &str, output: &str) -> bool {
    let driver = |name: &str| Some(name.split_once('(')?.1.to_lowercase());
    driver(output).is_some_and(|d| d.contains("cable") && driver(mic) == Some(d))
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
        assert!(!inbox.active_at(start), "no such slot");

        inbox.push_at(0, 0, &[1; FRAME], start);
        assert!(inbox.active_at(start));
        let mut last = 0;
        for ms in (0..1000).step_by(10) {
            if mix(&inbox, 1, at(ms)).iter().any(|&s| s != 0) {
                last = ms;
            }
            assert_eq!(inbox.active_at(at(ms)), ms < last + 150, "{ms}");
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
        assert!(inbox.active_at(start + Duration::from_millis(100)));
        assert!(!inbox.active_at(start + Duration::from_millis(150)));
    }

    #[test]
    fn muting_affects_only_the_mic_and_leaks_nothing() {
        let inbox = Inbox::new(1);
        for _ in 0..5 {
            inbox.push_mic(&[100; FRAME]);
        }
        push(&inbox, 0..6);
        assert_eq!(inbox.mix(Instant::now())[0], 101);
        inbox.set_mic_open(false);
        assert_eq!(inbox.mix(Instant::now())[0], 1, "muted at once");
        for _ in 0..5 {
            inbox.push_mic(&[200; FRAME]);
        }
        settle(&inbox);
        inbox.set_mic_open(true);
        for _ in 0..STALE_FRAMES {
            inbox.push_mic(&[200; FRAME]);
        }
        for _ in 0..3 {
            inbox.push_mic(&[300; FRAME]);
        }
        inbox.set_mic_open(true);
        assert_eq!(heard(&inbox, 20), [300]);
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

    #[test]
    fn finds_devices_by_part_of_the_name() {
        let devices = || {
            let names = [
                "Hi-Fi Cable Input (VB-Audio Hi-Fi Cable)",
                "CABLE Input (VB-Audio Virtual Cable)",
            ];
            names.map(|name| (name.to_owned(), ())).to_vec()
        };
        assert!(
            find(devices(), "cable input")
                .unwrap()
                .0
                .starts_with("CABLE")
        );
        assert!(find(devices(), "hi-fi").unwrap().0.starts_with("Hi-Fi"));
        let names = find(devices(), "Speakers").unwrap_err();
        assert_eq!(names.lines().count(), 2);
    }

    #[test]
    fn detects_the_cable_as_microphone() {
        let output = "CABLE Input (VB-Audio Virtual Cable)";
        assert!(same_cable("CABLE Output (VB-Audio Virtual Cable)", output));
        assert!(!same_cable("CABLE-A Output (VB-Audio Cable A)", output));
        assert!(!same_cable("Microphone (USB Headset)", output));
        assert!(!same_cable(
            "Microphone (USB Headset)",
            "Speakers (USB Headset)"
        ));
    }
}
