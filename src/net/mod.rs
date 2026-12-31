//! Rooms over the internet. Everyone in a room is linked to everyone else; nobody is the host.
//!
//! The room code is a key. It signs a small public record with the ids of a few members, which is
//! how newcomers find the room, and it signs every member's id, which is how members trust each other.
mod board;
mod codec;
mod mesh;
mod room_code;

pub use room_code::RoomCode;

use crate::audio::{Frame, Inbox};
use anyhow::{Context, Result};
use board::Pkarr;
use codec::{Listener, Speaker};
use iroh::{
    Endpoint, SecretKey,
    address_lookup::{N0_DNS_PKARR_RELAY_PROD, PkarrRelayClient},
    endpoint::{QuicTransportConfig, VarInt, presets},
};
use mesh::Mesh;
use std::{
    sync::{Arc, Mutex, PoisonError},
    time::Duration,
};
use tokio::{
    sync::{mpsc, watch},
    time,
};

/// Most people in one room, me included.
pub const ROOM_SIZE: usize = 16;

/// Who should hear a frame: bit `i` is the friend in `Inbox` slot `i`; `EVERYONE` is the whole room.
pub type Targets = u64;
pub const EVERYONE: Targets = u64::MAX;

const ALPN: &[u8] = b"walkie-talkie/1";
/// The same protocol between versions whose endpoint ids outlive a restart.
const ALPN_LASTING_ID: &[u8] = b"walkie-talkie/1 lasting-id";
/// The packet after the last words. Versions that do not know it skip it.
const OVER: &[u8] = &[];
const HANDSHAKE: Duration = Duration::from_secs(10);
const RETRY: Duration = Duration::from_secs(3);

/// What the window shows about the room.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Status {
    /// The app has reached the room network, alone or not.
    pub online: bool,
    /// Linked friends (without me), sorted by slot.
    pub friends: Vec<Friend>,
    /// Something the user should know, e.g. the room is full. `None` when all is well.
    pub problem: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Friend {
    /// What the settings know the friend by: the endpoint id, or the name if the friend's version
    /// gets a new id every time.
    pub id: String,
    /// The friend's slot in `Inbox`.
    pub slot: usize,
    pub name: String,
    /// The round trip to the friend. `None` until the link has chosen its path.
    pub ping: Option<Duration>,
    /// The voice goes through a relay, not directly.
    pub relay: bool,
}

/// Stays in the room until `outgoing` closes. No frame means that the words are over.
pub async fn run(
    room: RoomCode,
    identity: SecretKey,
    my_name: String,
    mut outgoing: mpsc::Receiver<(Targets, Option<Frame>)>,
    inbox: Arc<Inbox>,
    status: watch::Sender<Status>,
) -> Result<()> {
    const FAILED: &str = "could not start the network";
    let endpoint = Endpoint::builder(presets::N0)
        .secret_key(identity)
        .alpns(alpns())
        .transport_config(transport())
        .bind()
        .await
        .context(FAILED)?;
    let result = async {
        let board = Pkarr {
            client: PkarrRelayClient::new(
                N0_DNS_PKARR_RELAY_PROD.parse()?,
                endpoint.tls_config().clone(),
                endpoint.dns_resolver()?.clone(),
            ),
            room: room.0.clone(),
            endpoint: endpoint.clone(),
        };
        let listeners = (0..ROOM_SIZE).map(|_| Listener::new());
        let listeners = Mutex::new(listeners.collect::<Result<Vec<_>>>()?);
        let deliver = move |slot: usize, seq: u32, packet: &[u8]| {
            if packet == OVER {
                return inbox.end(slot, seq.wrapping_mul(2));
            }
            let mut listeners = listeners.lock().unwrap_or_else(PoisonError::into_inner);
            let frames = listeners.get_mut(slot).and_then(|l| l.decode(packet));
            for (i, frame) in (0..).zip(frames.iter().flatten()) {
                inbox.push(slot, seq.wrapping_mul(2).wrapping_add(i), frame);
            }
        };
        let mut speaker = Speaker::new()?;
        let (packets, voice) = mpsc::channel(1);
        let compress = async move {
            while let Some((targets, frame)) = outgoing.recv().await {
                let packet = match frame {
                    Some(frame) => speaker.encode(targets, &frame),
                    None => Some(OVER.to_vec()),
                };
                if let Some(packet) = packet
                    && packets.send((targets, packet)).await.is_err()
                {
                    break;
                }
            }
        };
        let mesh = Mesh::new(endpoint.clone(), room, my_name, status, deliver);
        tokio::join!(mesh.stay(voice, board), compress);
        anyhow::Ok(())
    }
    .await;
    // Tells the others that we left; without it they notice after the idle timeout.
    let _ = time::timeout(Duration::from_millis(1500), endpoint.close()).await;
    result.context(FAILED)
}

/// The protocols that we answer to, the best first.
fn alpns() -> Vec<Vec<u8>> {
    vec![ALPN_LASTING_ID.to_vec(), ALPN.to_vec()]
}

fn transport() -> QuicTransportConfig {
    let idle = Duration::from_secs(10);
    let beat = Duration::from_secs(3);
    // 200 to 300 ms of one voice. Older packets are dropped when a connection cannot keep up.
    let voice = 1024;
    QuicTransportConfig::builder()
        .max_idle_timeout(Some(VarInt::from_u32(idle.as_millis() as u32).into()))
        .keep_alive_interval(beat)
        .default_path_max_idle_timeout(idle)
        .default_path_keep_alive_interval(beat)
        .max_concurrent_bidi_streams(VarInt::from_u32(1))
        .max_concurrent_uni_streams(VarInt::from_u32(0))
        .receive_window(VarInt::from_u32(4096))
        .datagram_send_buffer_size(voice)
        .datagram_receive_buffer_size(Some(16 * 1024))
        .build()
}
