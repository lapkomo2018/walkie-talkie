//! Links to every other member of the room.
mod link;
mod members;
#[cfg(test)]
mod tests;

use super::{ALPN_LASTING_ID, EVERYONE, Friend, RoomCode, Status, Targets, board::Board};
use iroh::{
    Endpoint, EndpointId, SecretKey,
    endpoint::{Connection, VarInt},
};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::Duration,
};
use tokio::{
    sync::{mpsc, watch},
    task::JoinSet,
    time::{self, Instant},
};

const FULL: VarInt = VarInt::from_u32(1);
const DUPLICATE: VarInt = VarInt::from_u32(2);

const OFFLINE: &str = "No internet connection. Trying again...";
const NO_SEAT: &str = "The room is full. Waiting for a free place...";

pub(super) struct Mesh<D> {
    endpoint: Endpoint,
    room: SecretKey,
    name: String,
    status: watch::Sender<Status>,
    deliver: D,
    stats: Arc<crate::audio::Stats>,
    state: Mutex<State>,
    /// Ids of everyone we are linked to, for telling the others.
    linked: watch::Sender<Vec<EndpointId>>,
}

#[derive(Default)]
struct State {
    links: HashMap<EndpointId, Link>,
    /// Members in the public record.
    listed: Vec<EndpointId>,
    /// Members that must not be dialed yet.
    retries: HashMap<EndpointId, Retry>,
    /// Whether the public record could be reached; `None` until the first attempt ends.
    online: Option<bool>,
    /// Someone has refused us because the room is full.
    full: bool,
}

struct Link {
    name: String,
    slot: usize,
    conn: Connection,
    /// Whom that member is linked to.
    knows: Vec<EndpointId>,
}

impl Link {
    fn friend(&self) -> Friend {
        let paths = self.conn.paths();
        let path = paths.iter().find(|path| path.is_selected());
        let lasting = self.conn.alpn() == ALPN_LASTING_ID;
        Friend {
            id: if lasting {
                self.conn.remote_id().to_string()
            } else {
                self.name.clone()
            },
            slot: self.slot,
            name: self.name.clone(),
            ping: path.as_ref().map(|path| path.rtt()),
            relay: path.is_some_and(|path| path.is_relay()),
        }
    }
}

struct Retry {
    failures: u32,
    at: Instant,
}

impl<D: Fn(usize, usize, u32, &[u8]) + Send + Sync + 'static> Mesh<D> {
    pub(super) fn new(
        endpoint: Endpoint,
        room: RoomCode,
        name: String,
        status: watch::Sender<Status>,
        deliver: D,
        stats: Arc<crate::audio::Stats>,
    ) -> Arc<Self> {
        Arc::new(Self {
            endpoint,
            room: room.0,
            name,
            status,
            deliver,
            stats,
            state: Mutex::default(),
            linked: watch::Sender::default(),
        })
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Shows the state to the window.
    fn publish(&self, state: &State) {
        let friends = state.links.values();
        let mut friends: Vec<_> = friends.map(Link::friend).collect();
        friends.sort_unstable_by_key(|f| f.slot);
        let problem = match state.online {
            _ if !friends.is_empty() => None,
            Some(false) => Some(OFFLINE.to_owned()),
            _ => state.full.then(|| NO_SEAT.to_owned()),
        };
        let status = Status {
            online: state.online == Some(true) || !friends.is_empty(),
            friends,
            problem,
        };
        self.status.send_if_modified(|shown| {
            let changed = *shown != status;
            *shown = status;
            changed
        });
    }

    pub(super) async fn stay(
        self: Arc<Self>,
        mut outgoing: mpsc::Receiver<(Targets, Vec<u8>)>,
        board: impl Board,
    ) {
        let mut tasks = JoinSet::new();
        let mut tick = time::interval(Duration::from_millis(500));
        let mut sequences = Sequences::default();
        let refresh = self.keep_listed(board);
        tokio::pin!(refresh);
        loop {
            tokio::select! {
                voice = outgoing.recv() => match voice {
                    Some((targets, voice)) => {
                        self.say(targets, &mut sequences, &voice);
                    }
                    None => break,
                },
                Some(incoming) = self.endpoint.accept() => {
                    tasks.spawn(self.clone().answer(incoming));
                }
                _ = tick.tick() => {
                    for id in self.due() {
                        tasks.spawn(self.clone().dial(id));
                    }
                    // The pings change all the time.
                    self.publish(&self.state());
                }
                Some(_) = tasks.join_next() => {}
                () = &mut refresh => break,
            }
        }
        // No voice and no new link may come in from here on.
        tasks.shutdown().await;
        let mut state = self.state();
        *state = State::default();
        self.publish(&state);
    }

    fn say(&self, targets: Targets, sequences: &mut Sequences, voice: &[u8]) {
        for link in self.state().links.values() {
            if targets == EVERYONE || targets >> link.slot & 1 == 1 {
                let seq = sequences.next(link.slot, voice);
                let packet = [&seq.to_le_bytes(), voice].concat();
                // A dead link is noticed by the task that reads from it.
                let size = packet.len() as u64;
                if link.conn.send_datagram(packet.into()).is_ok() {
                    self.stats.sent_bytes.add(size);
                } else {
                    self.stats.send_drops.add(1);
                }
            }
        }
    }
}

/// Each recipient sees a contiguous audio timeline even when the destination mask changes.
/// Keep counters across link replacements. End markers name the next audio packet and
/// repetitions must never advance that counter.
struct Sequences([u32; super::ROOM_SIZE]);

impl Default for Sequences {
    fn default() -> Self {
        Self([1; super::ROOM_SIZE])
    }
}

impl Sequences {
    fn next(&mut self, slot: usize, packet: &[u8]) -> u32 {
        let current = self.0[slot];
        if packet != super::OVER {
            self.0[slot] = current.wrapping_add(1);
        }
        current
    }
}
