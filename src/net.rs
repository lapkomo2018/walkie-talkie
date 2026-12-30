//! Rooms over the internet. Everyone in a room is linked to everyone else; nobody is the host.
//!
//! The room code is a key. It signs a small public record with the ids of a few members, which is
//! how newcomers find the room, and it signs every member's id, which is how members trust each other.
use crate::{
    audio::{Frame, Inbox},
    codec::{Listener, Speaker},
};
use anyhow::{Context, Result, bail, ensure};
use iroh::{
    Endpoint, EndpointId, SecretKey, Signature,
    address_lookup::{N0_DNS_PKARR_RELAY_PROD, PkarrError, PkarrRelayClient},
    endpoint::{
        Connection, ConnectionError, Incoming, QuicTransportConfig, RecvStream, SendStream, Side,
        VarInt, presets,
    },
};
use iroh_dns::pkarr::{SignedPacket, Timestamp};
use std::{
    collections::{HashMap, HashSet},
    fmt,
    future::Future,
    mem,
    str::FromStr,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::Duration,
};
use tokio::{
    sync::{mpsc, watch},
    task::JoinSet,
    time::{self, Instant},
};

/// Most people in one room, me included.
pub const ROOM_SIZE: usize = 16;

/// Who should hear a frame: bit `i` is the friend in `Inbox` slot `i`; `EVERYONE` is the whole room.
pub type Targets = u64;
pub const EVERYONE: Targets = u64::MAX;

const ALPN: &[u8] = b"walkie-talkie/1";
/// Keeps signatures made for this purpose from meaning anything elsewhere.
const PROOF: &[u8] = b"walkie-talkie/1 member ";
const MAX_NAME: usize = 32;
/// Most ids in the public record. It must fit in 1000 bytes.
const LISTED: usize = 8;

const HANDSHAKE: Duration = Duration::from_secs(10);
const RETRY: Duration = Duration::from_secs(3);
const REFRESH: Duration = Duration::from_secs(20);
/// Failed attempts in a row after which a listed member counts as gone.
const GONE: u32 = 3;

const FULL: VarInt = VarInt::from_u32(1);
const DUPLICATE: VarInt = VarInt::from_u32(2);

/// Opens a room. Whoever knows it is let in.
#[derive(Clone, Debug)]
pub struct RoomCode(SecretKey);

impl RoomCode {
    pub fn new() -> Self {
        Self(SecretKey::generate())
    }
}

impl fmt::Display for RoomCode {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        self.0
            .to_bytes()
            .iter()
            .try_for_each(|b| write!(f, "{b:02x}"))
    }
}

impl FromStr for RoomCode {
    type Err = anyhow::Error;
    fn from_str(code: &str) -> Result<Self> {
        let code = code.trim().to_ascii_lowercase();
        ensure!(
            code.len() == 64 && code.bytes().all(|b| b.is_ascii_hexdigit()),
            "this is not a full room code: it has 64 characters, only 0-9 and a-f"
        );
        Ok(Self(code.parse().context("this is not a room code")?))
    }
}

/// What the window shows about the room.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Status {
    /// The app has reached the room network, alone or not.
    pub online: bool,
    /// Linked friends (without me): `Inbox` slot and name, sorted by slot.
    pub friends: Vec<(usize, String)>,
    /// Something the user should know, e.g. the room is full. `None` when all is well.
    pub problem: Option<String>,
}

/// Stays in the room until `outgoing` closes.
pub async fn run(
    room: RoomCode,
    my_name: String,
    mut outgoing: mpsc::Receiver<(Targets, Frame)>,
    inbox: Arc<Inbox>,
    status: watch::Sender<Status>,
) -> Result<()> {
    const FAILED: &str = "could not start the network";
    let endpoint = Endpoint::builder(presets::N0)
        .alpns(vec![ALPN.to_vec()])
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
                if let Some(packet) = speaker.encode(targets, &frame)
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

/// The public record of a room. The write with the highest version wins.
trait Board {
    fn read(&self) -> impl Future<Output = Result<(Vec<EndpointId>, u64)>> + Send;
    /// Replaces the record that had this `version`.
    fn write(&self, ids: &[EndpointId], version: u64) -> impl Future<Output = Result<()>> + Send;
}

/// Keeps the record on the same public service that iroh uses to look up addresses.
struct Pkarr {
    client: PkarrRelayClient,
    room: SecretKey,
    endpoint: Endpoint,
}

const RECORD: &str = "_walkie-talkie";

impl Board for Pkarr {
    async fn read(&self) -> Result<(Vec<EndpointId>, u64)> {
        // Nobody can reach us before that, so it is too early to be listed.
        self.endpoint.online().await;
        let packet = match self.client.resolve(self.room.public()).await {
            Ok(packet) => packet,
            Err(e) => {
                let e = anyhow::Error::from(e);
                let missing = e.chain().any(|e| {
                    matches!(e.downcast_ref(), Some(PkarrError::HttpRequest { status, .. }) if status.as_u16() == 404)
                });
                return if missing { Ok((Vec::new(), 0)) } else { Err(e) };
            }
        };
        let ids = packet.txt_records(RECORD);
        let ids = ids.iter().filter_map(|id| id.parse().ok()).collect();
        Ok((ids, packet.timestamp().as_micros()))
    }

    async fn write(&self, ids: &[EndpointId], version: u64) -> Result<()> {
        let ids = ids.iter().map(EndpointId::to_string);
        let packet = signed(&self.room, ids, version)?;
        Ok(self.client.publish(&packet).await?)
    }
}

/// The service silently ignores a record that is older than the one it has, so a clock that runs
/// behind must not decide the timestamp.
fn signed(
    room: &SecretKey,
    ids: impl IntoIterator<Item = String>,
    version: u64,
) -> Result<SignedPacket> {
    let packet = SignedPacket::from_txt_strings(room, RECORD, ids, 30)?;
    let at = packet
        .timestamp()
        .as_micros()
        .max(version.saturating_add(1));
    let body = packet.encoded_packet();
    let mut message = format!("3:seqi{at}e1:v{}:", body.len()).into_bytes();
    message.extend(body);
    Ok(SignedPacket::from_parts_unchecked(
        room.public().as_bytes(),
        &room.sign(&message).to_bytes(),
        Timestamp::from_micros(at),
        body,
    )?)
}

struct Mesh<D> {
    endpoint: Endpoint,
    room: SecretKey,
    name: String,
    status: watch::Sender<Status>,
    deliver: D,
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

struct Retry {
    failures: u32,
    at: Instant,
}

const OFFLINE: &str = "No internet connection. Trying again...";
const NO_SEAT: &str = "The room is full. Waiting for a free place...";

/// A handshake that succeeded.
struct Entered {
    id: EndpointId,
    slot: usize,
    send: SendStream,
    recv: RecvStream,
    /// What the other side still waits for.
    greeting: Vec<u8>,
}

impl<D: Fn(usize, u32, &[u8]) + Send + Sync + 'static> Mesh<D> {
    fn new(
        endpoint: Endpoint,
        room: RoomCode,
        name: String,
        status: watch::Sender<Status>,
        deliver: D,
    ) -> Arc<Self> {
        Arc::new(Self {
            endpoint,
            room: room.0,
            name,
            status,
            deliver,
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
        let mut friends: Vec<_> = friends.map(|l| (l.slot, l.name.clone())).collect();
        friends.sort_unstable();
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

    async fn stay(
        self: Arc<Self>,
        mut outgoing: mpsc::Receiver<(Targets, Vec<u8>)>,
        board: impl Board,
    ) {
        let mut tasks = JoinSet::new();
        let mut tick = time::interval(Duration::from_millis(500));
        let mut seq = 0u32;
        let refresh = self.keep_listed(board);
        tokio::pin!(refresh);
        loop {
            tokio::select! {
                voice = outgoing.recv() => match voice {
                    Some((targets, voice)) => {
                        seq = seq.wrapping_add(1);
                        self.say(targets, seq, &voice);
                    }
                    None => break,
                },
                Some(incoming) = self.endpoint.accept() => {
                    tasks.spawn(self.clone().answer(incoming));
                }
                _ = tick.tick() => for id in self.due() {
                    tasks.spawn(self.clone().dial(id));
                },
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

    fn say(&self, targets: Targets, seq: u32, voice: &[u8]) {
        let packet = [&seq.to_le_bytes(), voice].concat();
        for link in self.state().links.values() {
            if targets == EVERYONE || targets >> link.slot & 1 == 1 {
                // A dead link is noticed by the task that reads from it.
                let _ = link.conn.send_datagram(packet.clone().into());
            }
        }
    }

    /// Keeps at least one reachable member in the public record. Never returns.
    ///
    /// Whoever overwrites whom, everybody later reads the same list and dials the ids in it,
    /// so groups that missed each other always merge.
    async fn keep_listed(&self, board: impl Board) {
        let mut pause = RETRY;
        loop {
            let result = time::timeout(HANDSHAKE, self.refresh(&board)).await;
            let result = result.map_err(anyhow::Error::from).flatten();
            {
                let mut state = self.state();
                state.online = Some(result.is_ok());
                self.publish(&state);
            }
            if let Ok(false) = result {
                pause = RETRY;
                time::sleep(REFRESH).await;
            } else {
                time::sleep(pause).await;
                pause = (pause * 2).min(REFRESH);
            }
        }
    }

    /// Returns true if the record had to be changed, which is worth checking soon:
    /// someone else may have changed it at the same time.
    async fn refresh(&self, board: &impl Board) -> Result<bool> {
        let (mut listed, version) = board.read().await?;
        listed.truncate(LISTED);
        let update = {
            let mut state = self.state();
            state.listed.clone_from(&listed);
            let me = self.endpoint.id();
            let here = |id: &EndpointId| *id == me || state.links.contains_key(id);
            let gone = |id: &EndpointId| {
                !here(id) && state.retries.get(id).is_some_and(|r| r.failures >= GONE)
            };
            (!listed.iter().any(here) || listed.iter().any(gone)).then(|| {
                let mut ids = vec![me];
                ids.extend(state.links.keys());
                ids.extend(listed.iter().filter(|id| !here(id) && !gone(id)));
                ids.truncate(LISTED);
                ids
            })
        };
        if let Some(ids) = &update {
            board.write(ids, version).await?;
        }
        Ok(update.is_some())
    }

    /// Members to dial now. They count as being dialed until `failed` or `register`.
    fn due(&self) -> Vec<EndpointId> {
        let mut state = self.state();
        let state = &mut *state;
        let now = Instant::now();
        let me = self.endpoint.id();
        let known = state.links.values().flat_map(|link| &link.knows);
        let mut missing: HashSet<_> = known.chain(&state.listed).copied().collect();
        missing.retain(|id| *id != me && !state.links.contains_key(id));

        state
            .retries
            .retain(|id, retry| missing.contains(id) || retry.at > now);
        let failed = |id| state.retries.get(id).is_some_and(|r| r.failures > 0);
        if state.full && missing.iter().all(failed) {
            state.full = false;
            self.publish(state);
        }
        if state.links.len() + 1 >= ROOM_SIZE {
            return Vec::new();
        }
        missing.retain(|id| state.retries.get(id).is_none_or(|r| r.at <= now));
        for id in &missing {
            let retry = state.retries.entry(*id);
            retry
                .or_insert(Retry {
                    failures: 0,
                    at: now,
                })
                .at = now + 2 * HANDSHAKE;
        }
        missing.into_iter().collect()
    }

    async fn dial(self: Arc<Self>, id: EndpointId) {
        let entered = time::timeout(HANDSHAKE, async {
            let conn = self.endpoint.connect(id, ALPN).await.map_err(|_| None)?;
            match self.enter(&conn).await {
                Ok(entered) => Ok((conn, entered)),
                Err(_) => Err(match conn.close_reason() {
                    Some(ConnectionError::ApplicationClosed(close)) => Some(close.error_code),
                    _ => None,
                }),
            }
        });
        match entered.await {
            Ok(Ok((conn, entered))) => self.talk(conn, entered).await,
            Ok(Err(refusal)) => self.failed(id, refusal),
            Err(_) => self.failed(id, None),
        }
    }

    fn failed(&self, id: EndpointId, refusal: Option<VarInt>) {
        let mut state = self.state();
        let failures = state.retries.get(&id).map_or(0, |r| r.failures);
        let (failures, pause) = if refusal == Some(FULL) {
            state.full = true;
            self.publish(&state);
            (0, 5 * RETRY)
        } else if refusal == Some(DUPLICATE) {
            (0, RETRY)
        } else {
            // While we are offline ourselves, it says nothing about the others.
            let counts = state.online == Some(true);
            let pause = RETRY * (1 << failures.min(4));
            (failures + u32::from(counts), pause)
        };
        let at = Instant::now() + pause;
        state.retries.insert(id, Retry { failures, at });
    }

    async fn answer(self: Arc<Self>, incoming: Incoming) {
        let entered = time::timeout(HANDSHAKE, async {
            let conn = incoming.accept()?.await?;
            let entered = self.enter(&conn).await?;
            anyhow::Ok((conn, entered))
        });
        if let Ok(Ok((conn, entered))) = entered.await {
            self.talk(conn, entered).await;
        }
    }

    /// Both sides prove that they know the room before anything else is said.
    /// Registering is the last step, so a timeout cannot leave a half-open link behind.
    async fn enter(&self, conn: &Connection) -> Result<Entered> {
        let dialed = conn.side() == Side::Client;
        let id = conn.remote_id();
        let proof = |id: EndpointId| [PROOF, id.as_bytes()].concat();
        let mine = self.room.sign(&proof(self.endpoint.id())).to_bytes();
        let mut greeting = vec![self.name.len() as u8];
        greeting.extend(self.name.as_bytes());

        let (mut send, mut recv) = if dialed {
            conn.open_bi().await?
        } else {
            conn.accept_bi().await?
        };
        if dialed {
            send.write_all(&mine).await?;
        }
        let mut theirs = [0; Signature::LENGTH];
        recv.read_exact(&mut theirs).await?;
        let theirs = Signature::from_bytes(&theirs);
        self.room.public().verify(&proof(id), &theirs)?;
        // The name of the one who answers doubles as "you are in", so it is sent after registering.
        send.write_all(if dialed { &greeting } else { &mine })
            .await?;
        if dialed {
            greeting.clear();
        }
        let name = read_name(&mut recv).await?;

        match self.register(id, name, conn) {
            Ok(slot) => Ok(Entered {
                id,
                slot,
                send,
                recv,
                greeting,
            }),
            Err(code) => {
                if dialed && code == DUPLICATE {
                    retire(conn.clone(), (send, recv));
                } else {
                    conn.close(code, b"");
                }
                bail!("refused")
            }
        }
    }

    /// Makes `conn` the only link to that member, or returns why it must not be.
    fn register(&self, id: EndpointId, name: String, conn: &Connection) -> Result<usize, VarInt> {
        let mut state = self.state();
        if let Some(link) = state.links.get_mut(&id) {
            // When both dial at once, the connection dialed by the lower id stays. A second one from
            // the same side means that this side has lost the first.
            let by_lower = (self.endpoint.id() < id) == (conn.side() == Side::Client);
            if !by_lower && link.conn.side() != conn.side() {
                return Err(DUPLICATE);
            }
            link.name = name;
            retire(mem::replace(&mut link.conn, conn.clone()), ());
            return Ok(link.slot);
        }
        let taken: HashSet<_> = state.links.values().map(|link| link.slot).collect();
        let free = (1..ROOM_SIZE).find(|slot| !taken.contains(slot));
        let slot = free.ok_or(FULL)?;
        state.retries.remove(&id);
        state.full = false;
        let link = Link {
            name,
            slot,
            conn: conn.clone(),
            knows: Vec::new(),
        };
        state.links.insert(id, link);
        self.publish(&state);
        self.linked
            .send_replace(state.links.keys().copied().collect());
        Ok(slot)
    }

    fn unregister(&self, id: EndpointId, conn: &Connection) {
        let mut state = self.state();
        let current = state.links.get(&id).map(|link| link.conn.stable_id());
        if current != Some(conn.stable_id()) {
            return;
        }
        state.links.remove(&id);
        self.publish(&state);
        let at = Instant::now() + RETRY;
        state.retries.insert(id, Retry { failures: 0, at });
        self.linked
            .send_replace(state.links.keys().copied().collect());
    }

    /// Serves a link until it breaks.
    async fn talk(&self, conn: Connection, entered: Entered) {
        let Entered {
            id,
            slot,
            mut send,
            mut recv,
            greeting,
        } = entered;
        let tell_members = async {
            send.write_all(&greeting).await?;
            let mut linked = self.linked.subscribe();
            loop {
                let ids = linked.borrow_and_update().clone();
                let mut message = vec![ids.len() as u8];
                message.extend(ids.iter().flat_map(|id| id.as_bytes()));
                send.write_all(&message).await?;
                linked.changed().await?;
            }
        };
        let learn_members = async {
            loop {
                let ids = read_ids(&mut recv).await?;
                if let Some(link) = self.state().links.get_mut(&id) {
                    link.knows = ids;
                }
            }
        };
        let hear = async {
            loop {
                let packet = conn.read_datagram().await?;
                // A connection that was replaced may outlive the link and its slot.
                let state = self.state();
                let linked = state.links.get(&id).is_some_and(|l| l.slot == slot);
                if let Some((seq, voice)) = packet.split_first_chunk().filter(|_| linked) {
                    (self.deliver)(slot, u32::from_le_bytes(*seq), voice);
                }
            }
        };
        // Whatever ends first, the link is over.
        let _: Result<()> = tokio::select! {
            end = tell_members => end,
            end = learn_members => end,
            end = hear => end,
        };
        self.unregister(id, &conn);
    }
}

/// Closes a connection that was replaced, once the other side has surely switched too.
/// Until then its streams must stay open, or the other side takes the link for lost.
fn retire(conn: Connection, streams: impl Send + 'static) {
    tokio::spawn(async move {
        time::sleep(RETRY).await;
        conn.close(DUPLICATE, b"");
        drop(streams);
    });
}

async fn read_name(recv: &mut RecvStream) -> Result<String> {
    let mut len = [0];
    recv.read_exact(&mut len).await?;
    let len = usize::from(len[0]);
    ensure!((1..=MAX_NAME).contains(&len), "bad name");
    let mut name = vec![0; len];
    recv.read_exact(&mut name).await?;
    let name = String::from_utf8(name)?;
    ensure!(
        name.trim() == name && !name.contains(char::is_control),
        "bad name"
    );
    Ok(name)
}

async fn read_ids(recv: &mut RecvStream) -> Result<Vec<EndpointId>> {
    let mut len = [0];
    recv.read_exact(&mut len).await?;
    let len = usize::from(len[0]);
    ensure!(len < ROOM_SIZE, "too many members");
    let mut ids = Vec::with_capacity(len);
    for _ in 0..len {
        let mut id = [0; EndpointId::LENGTH];
        recv.read_exact(&mut id).await?;
        ids.push(EndpointId::from_bytes(&id)?);
    }
    Ok(ids)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::codec::MAX_PACKET;
    use iroh::address_lookup::MemoryLookup;

    #[test]
    fn room_code_round_trips_and_rejects_damage() {
        let code = RoomCode::new();
        let text = code.to_string();
        assert_eq!(text.len(), 64);
        let parsed: RoomCode = format!(" {}\r\n", text.to_uppercase()).parse().unwrap();
        assert_eq!(parsed.to_string(), text);
        assert!(text[1..].parse::<RoomCode>().is_err());
        assert!(text.replace(&text[..1], "x").parse::<RoomCode>().is_err());
        assert!("".parse::<RoomCode>().is_err());
        assert!(!format!("{code:?}").contains(&text[..8]));
    }

    #[test]
    fn record_beats_a_clock_that_runs_ahead() {
        let room = SecretKey::generate();
        let ids: Vec<_> = (0..LISTED)
            .map(|_| SecretKey::generate().public().to_string())
            .collect();
        let ahead = Timestamp::now().as_micros() + 3_600_000_000;
        let packet = signed(&room, ids.clone(), ahead).unwrap();
        let packet = SignedPacket::from_bytes(packet.as_bytes()).expect("the signature is valid");
        assert_eq!(packet.timestamp().as_micros(), ahead + 1);
        assert_eq!(packet.txt_records(RECORD), ids);
    }

    #[derive(Clone, Default)]
    struct Shared(Arc<Mutex<(Vec<EndpointId>, u64)>>);

    impl Board for Shared {
        async fn read(&self) -> Result<(Vec<EndpointId>, u64)> {
            Ok(self.0.lock().unwrap().clone())
        }
        async fn write(&self, ids: &[EndpointId], version: u64) -> Result<()> {
            let mut record = self.0.lock().unwrap();
            if version >= record.1 {
                *record = (ids.to_vec(), version + 1);
            }
            Ok(())
        }
    }

    /// A room on this PC that needs neither relays nor the internet.
    #[derive(Clone)]
    struct Place {
        room: RoomCode,
        board: Shared,
        lookup: MemoryLookup,
    }

    type Heard = (usize, u32, i16);
    type Deliver = Box<dyn Fn(usize, u32, &[u8]) + Send + Sync>;

    struct Member {
        mesh: Arc<Mesh<Deliver>>,
        voice: mpsc::Sender<(Targets, Vec<u8>)>,
        status: watch::Receiver<Status>,
        heard: mpsc::UnboundedReceiver<Heard>,
        stay: tokio::task::JoinHandle<()>,
    }

    impl Place {
        fn new() -> Self {
            Self {
                room: RoomCode::new(),
                board: Shared::default(),
                lookup: MemoryLookup::new(),
            }
        }

        async fn endpoint(&self) -> Endpoint {
            let endpoint = Endpoint::builder(presets::Minimal)
                .clear_ip_transports()
                .bind_addr("127.0.0.1:0")
                .unwrap()
                .address_lookup(self.lookup.clone())
                .alpns(vec![ALPN.to_vec()])
                .transport_config(transport())
                .bind()
                .await
                .unwrap();
            let addrs = endpoint.bound_sockets().into_iter();
            let addrs = addrs.map(iroh::TransportAddr::Ip);
            self.lookup
                .add_endpoint_info(iroh::EndpointAddr::from_parts(endpoint.id(), addrs));
            endpoint
        }

        async fn join(&self, name: &str) -> Member {
            let (heard_tx, heard) = mpsc::unbounded_channel();
            let deliver: Deliver = Box::new(move |slot, seq, voice| {
                let sample = i16::from_le_bytes(voice.try_into().unwrap());
                let _ = heard_tx.send((slot, seq, sample));
            });
            let (show, status) = watch::channel(Status::default());
            let mesh = Mesh::new(
                self.endpoint().await,
                self.room.clone(),
                name.to_owned(),
                show,
                deliver,
            );
            let (voice, outgoing) = mpsc::channel(20);
            let stay = tokio::spawn(mesh.clone().stay(outgoing, self.board.clone()));
            Member {
                mesh,
                voice,
                status,
                heard,
                stay,
            }
        }
    }

    impl Member {
        fn id(&self) -> EndpointId {
            self.mesh.endpoint.id()
        }

        /// The bit for a friend, found by name the way the window does it.
        fn bit(&self, name: &str) -> Targets {
            let status = self.status.borrow();
            let friend = status.friends.iter().find(|(_, n)| n == name);
            1 << friend.expect("not in the room").0
        }

        async fn say(&self, targets: Targets, sample: i16) {
            let packet = sample.to_le_bytes().to_vec();
            self.voice.send((targets, packet)).await.unwrap();
        }

        async fn hears(&mut self, sample: i16) -> Heard {
            let heard = time::timeout(Duration::from_secs(5), self.heard.recv());
            let heard = heard.await.expect("nothing was heard").unwrap();
            assert_eq!(heard.2, sample);
            heard
        }

        async fn hears_nothing(&mut self) {
            time::sleep(Duration::from_millis(300)).await;
            assert!(self.heard.try_recv().is_err());
        }

        async fn leave(self) {
            drop(self.voice);
            self.stay.await.unwrap();
            self.mesh.endpoint.close().await;
        }
    }

    /// Waits until everyone is linked to everyone else and to nobody more.
    async fn meet(members: &[&Member], seconds: u64) {
        let met = async {
            while !members.iter().all(|a| {
                let state = a.mesh.state();
                let others = members.iter().filter(|b| b.id() != a.id());
                state.links.len() == members.len() - 1
                    && others
                        .map(|b| b.id())
                        .all(|id| state.links.contains_key(&id))
            }) {
                time::sleep(Duration::from_millis(20)).await;
            }
        };
        let limit = Duration::from_secs(seconds);
        time::timeout(limit, met).await.expect("they did not meet");
    }

    #[tokio::test]
    async fn everyone_hears_everyone_but_themselves() {
        let place = Place::new();
        let mut a = place.join("Anna").await;
        let mut b = place.join("Zoë").await;
        let mut c = place.join("Carl").await;
        meet(&[&a, &b, &c], 10).await;

        a.say(EVERYONE, 1).await;
        let (from_b, from_c) = (b.hears(1).await.0, c.hears(1).await.0);
        assert!((1..ROOM_SIZE).contains(&from_b) && (1..ROOM_SIZE).contains(&from_c));
        a.hears_nothing().await;
        b.say(EVERYONE, 2).await;
        let slot_b = a.hears(2).await.0;
        c.hears(2).await;
        c.say(EVERYONE, 3).await;
        assert_ne!(a.hears(3).await.0, slot_b);
        b.hears(3).await;

        let (to_b, to_c) = (a.bit("Zoë"), a.bit("Carl"));
        a.say(to_b, 4).await;
        b.hears(4).await;
        a.say(to_c, 5).await;
        c.hears(5).await;
        a.say(!(to_b | to_c | 1 << 63), 6).await;
        a.say(to_b | to_c, 7).await;
        // One sequence for all frames: whoever missed some sees the gap.
        assert_eq!((b.hears(7).await.1, c.hears(7).await.1), (5, 5));

        let conn = a.mesh.state().links[&b.id()].conn.clone();
        let fits = conn.max_datagram_size().unwrap();
        assert!(fits >= 4 + MAX_PACKET, "only {fits} bytes");
        for garbage in [vec![], vec![1; 3]] {
            conn.send_datagram(garbage.into()).unwrap();
        }
        a.say(EVERYONE, 8).await;
        b.hears(8).await;
        c.hears(8).await;
        for member in [&mut a, &mut b, &mut c] {
            member.hears_nothing().await;
        }
    }

    #[tokio::test]
    async fn status_follows_the_room() {
        let place = Place::new();
        let mut a = place.join("a").await;
        assert_eq!(*a.status.borrow(), Status::default());
        a.status.wait_for(|s| s.online).await.unwrap();
        assert_eq!(a.status.borrow().problem, None);
        let b = place.join("b").await;
        let c = place.join("b").await;
        meet(&[&a, &b, &c], 10).await;
        let two = [(1, "b".to_owned()), (2, "b".to_owned())];
        assert_eq!(a.status.borrow_and_update().friends, two);

        // Leaving is quick, and the same room can be entered again at once.
        let mut status = b.status.clone();
        let left = time::timeout(Duration::from_secs(2), b.leave()).await;
        left.expect("leaving takes too long");
        assert_eq!(*status.borrow_and_update(), Status::default());
        meet(&[&a, &c], 2).await;
        assert_eq!(a.status.borrow().friends.len(), 1);
        let mut b = place.join("b").await;
        meet(&[&a, &b, &c], 5).await;
        a.say(EVERYONE, 1).await;
        b.hears(1).await;
    }

    struct NoInternet;

    impl Board for NoInternet {
        async fn read(&self) -> Result<(Vec<EndpointId>, u64)> {
            bail!("no internet")
        }
        async fn write(&self, _: &[EndpointId], _: u64) -> Result<()> {
            bail!("no internet")
        }
    }

    #[tokio::test]
    async fn missing_internet_is_reported() {
        let place = Place::new();
        let (show, mut status) = watch::channel(Status::default());
        let (voice, outgoing) = mpsc::channel(1);
        let endpoint = place.endpoint().await;
        let mesh = Mesh::new(endpoint, place.room, "a".to_owned(), show, |_, _, _| {});
        let stay = tokio::spawn(mesh.stay(outgoing, NoInternet));
        status.changed().await.unwrap();
        let shown = status.borrow_and_update().clone();
        assert!(!shown.online && shown.problem.as_deref() == Some(OFFLINE));
        drop(voice);
        stay.await.unwrap();
    }

    #[tokio::test]
    async fn room_outlives_its_first_member() {
        let place = Place::new();
        let a = place.join("a").await;
        let mut b = place.join("b").await;
        let mut c = place.join("c").await;
        meet(&[&a, &b, &c], 10).await;
        // Only the first member can be found.
        place.board.0.lock().unwrap().0 = vec![a.id()];
        a.leave().await;
        meet(&[&b, &c], 5).await;
        b.say(EVERYONE, 1).await;
        c.hears(1).await;

        let d = place.join("d").await;
        meet(&[&b, &c, &d], 25).await;
        d.say(EVERYONE, 2).await;
        b.hears(2).await;
        c.hears(2).await;
    }

    #[tokio::test]
    async fn simultaneous_start_ends_in_one_room() {
        let place = Place::new();
        let (a, b) = tokio::join!(place.join("a"), place.join("b"));
        meet(&[&a, &b], 10).await;
        // Both have dialed. After the spare connection is retired, one link must be left and work.
        time::sleep(2 * RETRY).await;
        meet(&[&a, &b], 0).await;
        let (mut a, mut b) = (a, b);
        a.say(EVERYONE, 1).await;
        b.hears(1).await;
        b.say(EVERYONE, 2).await;
        a.hears(2).await;
        a.hears_nothing().await;
        b.hears_nothing().await;
    }

    #[tokio::test]
    async fn groups_that_missed_each_other_merge() {
        let place = Place::new();
        let a = place.join("a").await;
        let b = place.join("b").await;
        meet(&[&a, &b], 10).await;
        let other = Place {
            board: Shared::default(),
            ..place.clone()
        };
        let c = other.join("c").await;
        let d = other.join("d").await;
        meet(&[&c, &d], 10).await;
        // From now on both groups see the record of the second one.
        *place.board.0.lock().unwrap() = other.board.0.lock().unwrap().clone();
        meet(&[&a, &b, &c, &d], 25).await;
    }

    #[tokio::test]
    async fn dead_members_expire() {
        let place = Place::new();
        let a = place.join("a").await;
        let b = place.join("b").await;
        meet(&[&a, &b], 10).await;
        // A crash: nobody is told.
        b.stay.abort();
        let _ = b.stay.await;
        drop(b.mesh);
        meet(&[&a], 15).await;

        let dead = SecretKey::generate().public();
        place.board.0.lock().unwrap().0 = vec![dead, a.id()];
        let expired = async {
            let listed = || place.board.0.lock().unwrap().0.contains(&dead);
            while listed() || a.mesh.state().retries.contains_key(&dead) {
                time::sleep(Duration::from_millis(100)).await;
            }
        };
        time::timeout(Duration::from_secs(70), expired)
            .await
            .expect("still listed");
        assert!(a.mesh.due().is_empty());
    }

    #[tokio::test]
    async fn broken_link_comes_back() {
        let place = Place::new();
        let mut a = place.join("a").await;
        let b = place.join("b").await;
        meet(&[&a, &b], 10).await;
        let conn = a.mesh.state().links[&b.id()].conn.clone();
        conn.close(VarInt::from_u32(0), b"");
        meet(&[&a], 2).await;
        b.say(EVERYONE, 1).await;
        meet(&[&a, &b], 15).await;
        // The frame spoken in between is gone, not late.
        b.say(EVERYONE, 2).await;
        a.hears(2).await;
    }

    #[tokio::test]
    async fn strangers_get_nothing_and_harm_nobody() {
        let place = Place::new();
        let mut a = place.join("a").await;
        let stranger = place.endpoint().await;
        let wrong = SecretKey::generate().sign(&[PROOF, stranger.id().as_bytes()].concat());
        // A real proof, but made for another member.
        let stolen = place.room.0.sign(&[PROOF, a.id().as_bytes()].concat());
        let mut hello = wrong.to_bytes().to_vec();
        hello.extend(b"\x01x");
        for hello in [
            hello,
            stolen.to_bytes().to_vec(),
            vec![0xff; 4000],
            vec![1; 5],
        ] {
            let conn = stranger.connect(a.id(), ALPN).await.unwrap();
            conn.send_datagram(vec![1; 6].into()).unwrap();
            let (mut send, mut recv) = conn.open_bi().await.unwrap();
            let _ = send.write_all(&hello).await;
            let _ = send.finish();
            let answer = time::timeout(Duration::from_secs(5), recv.read_to_end(1000)).await;
            assert!(answer.expect("still waiting").is_err(), "it was answered");
        }
        // One that proves nothing and stays silent.
        let _silent = stranger.connect(a.id(), ALPN).await.unwrap();

        // One that knows the room, but sends a bad name or a bad member list.
        let real = place
            .room
            .0
            .sign(&[PROOF, stranger.id().as_bytes()].concat());
        for rest in [&b"\x00"[..], b"\x21", b"\x02a\n", b"\x01\xff", b"\x01x\xff"] {
            let conn = stranger.connect(a.id(), ALPN).await.unwrap();
            let (mut send, _recv) = conn.open_bi().await.unwrap();
            send.write_all(&real.to_bytes()).await.unwrap();
            send.write_all(rest).await.unwrap();
            let closed = time::timeout(Duration::from_secs(5), conn.closed()).await;
            closed.expect("still connected");
        }

        a.hears_nothing().await;
        let b = place.join("b").await;
        meet(&[&a, &b], 10).await;
        b.say(EVERYONE, 2).await;
        a.hears(2).await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn full_room_lets_in_whoever_waits() {
        let place = Place::new();
        let mut members = Vec::new();
        for i in 0..ROOM_SIZE {
            members.push(place.join(&format!("m{i}")).await);
        }
        meet(&members.iter().collect::<Vec<_>>(), 60).await;
        let mut late = place.join("late").await;
        time::timeout(Duration::from_secs(10), async {
            let full = |s: &Status| s.problem.as_deref() == Some(NO_SEAT);
            late.status.wait_for(full).await.unwrap();
        })
        .await
        .expect("it was not told");
        assert!(late.mesh.state().links.is_empty());
        members.swap_remove(3).leave().await;
        members.push(late);
        meet(&members.iter().collect::<Vec<_>>(), 60).await;
    }
}
