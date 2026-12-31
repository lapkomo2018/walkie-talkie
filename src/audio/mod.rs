//! Microphone capture, per-friend jitter buffers and the mix into the virtual cable.
mod buffer;
mod capture;
mod devices;
mod inbox;
mod resampler;
mod stats;
mod streams;

pub use devices::devices;
pub use inbox::Inbox;
pub use stats::Stats;
pub use streams::{Audio, start};

pub const RATE: u32 = 48_000;
/// 10 ms of mono audio.
pub const FRAME: usize = 480;
pub type Frame = [i16; FRAME];

/// How much is mixed at once. Small, because the mixed rest waits for the next device callback.
const CHUNK: usize = FRAME / 4;
