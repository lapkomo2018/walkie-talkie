//! The running microphone and virtual cable.
use super::{
    FRAME, Frame, RATE,
    capture::{Capture, Worker},
    devices::{find, named, same_cable},
    inbox::Inbox,
    resampler::Resampler,
};
use anyhow::{Context, Result, anyhow, bail};
use cpal::{
    Device, ErrorKind, FromSample, I24, InputCallbackInfo, Sample, SampleFormat, SizedSample,
    Stream, StreamConfig,
    traits::{DeviceTrait, HostTrait, StreamTrait},
};
use std::{
    iter,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering::Relaxed},
    },
    time::{Duration, Instant},
};

/// No microphone is this late; a driver that says so is wrong.
const MAX_AGE: Duration = Duration::from_millis(500);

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
    mut capture: Capture,
) -> Result<Stream, cpal::Error>
where
    f32: FromSample<T>,
{
    let stats = inbox.stats.clone();
    let channels = usize::from(config.channels);
    let mut resampler = Resampler::new(config.sample_rate, RATE);
    let mut frame = [0; FRAME];
    let mut len = 0;
    let callback = move |data: &[T], info: &InputCallbackInfo| {
        let time = info.timestamp();
        let age = time.callback.duration_since(time.capture).min(MAX_AGE);
        let now = Instant::now();
        let recorded = now.checked_sub(age).unwrap_or(now);
        let mut mono = data
            .chunks_exact(channels)
            .map(|all| all.iter().map(|&s| f32::from_sample(s)).sum::<f32>() / channels as f32);
        while let Some(sample) = resampler.next(|| mono.next()) {
            frame[len] = i16::from_sample(sample);
            len += 1;
            if len == FRAME {
                len = 0;
                capture.submit(frame, recorded);
            }
        }
    };
    device.build_input_stream(config, callback, report(failed, stats), None)
}

fn playback<T: SizedSample + FromSample<f32>>(
    device: &Device,
    config: StreamConfig,
    inbox: Arc<Inbox>,
    failed: Arc<AtomicBool>,
) -> Result<Stream, cpal::Error> {
    let stats = inbox.stats.clone();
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
    device.build_output_stream(config, callback, report(failed, stats), None)
}

/// Remembers that a stream has stopped.
fn report(
    failed: Arc<AtomicBool>,
    stats: Arc<super::Stats>,
) -> impl FnMut(cpal::Error) + Send + 'static {
    move |e| {
        if matches!(e.kind(), ErrorKind::Xrun) {
            stats.xruns.add(1);
        }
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
    worker: Worker,
    failed: Arc<AtomicBool>,
}

impl Audio {
    /// True after a device went away. Then only a new `start` helps.
    pub fn failed(&self) -> bool {
        self.failed.load(Relaxed) || self.worker.failed()
    }
}

/// Starts capture and playback. `mic` and `output` are parts of device names; an empty `mic` means the default one.
/// `on_frame` gets every microphone frame with the time when it was recorded, and must not block.
pub fn start(
    mic: &str,
    output: &str,
    inbox: Arc<Inbox>,
    on_frame: impl FnMut(&Frame, Instant) + Send + 'static,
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

    let (worker, routing) = Worker::start(inbox.clone(), on_frame)?;
    let input = mic
        .default_input_config()
        .map_err(anyhow::Error::from)
        .and_then(|config| {
            let inbox = inbox.clone();
            Ok(with_sample_type!(config.sample_format(), T => {
                capture::<T>(&mic, config.config(), inbox, failed.clone(), routing)?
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
        worker,
        failed,
    })
}
