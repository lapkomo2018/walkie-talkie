use super::{link::PROOF, *};
use crate::net::{ALPN, RETRY, ROOM_SIZE, alpns, codec::MAX_PACKET, transport};
use anyhow::{Result, bail};
use iroh::{address_lookup::MemoryLookup, endpoint::presets};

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
type Deliver = Box<dyn Fn(usize, usize, u32, &[u8]) + Send + Sync>;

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
            .alpns(alpns())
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
        let deliver: Deliver = Box::new(move |slot, _, seq, voice| {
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
            Arc::default(),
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
        let friend = status.friends.iter().find(|f| f.name == name);
        1 << friend.expect("not in the room").slot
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
            // During simultaneous dials both sides can briefly have only the incoming
            // link. Wait for the peer to acknowledge us on this particular connection.
            state.links.len() == members.len() - 1
                && others.map(|b| b.id()).all(|id| {
                    state
                        .links
                        .get(&id)
                        .is_some_and(|link| link.knows.contains(&a.id()))
                })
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
    // Packets for other people do not leave gaps in either timeline.
    assert_eq!((b.hears(7).await.1, c.hears(7).await.1), (3, 3));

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
    let status = a.status.borrow_and_update().clone();
    let friends = status.friends.iter().map(|f| (f.slot, f.name.as_str()));
    assert_eq!(friends.collect::<Vec<_>>(), [(1, "b"), (2, "b")]);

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

#[tokio::test]
async fn friends_have_ids_and_old_versions_only_names() {
    let id = |of: &Member| of.status.borrow().friends[0].id.clone();
    let place = Place::new();
    let mut old = place.join("old").await;
    old.mesh.endpoint.set_alpns(vec![ALPN.to_vec()]);
    // Once the old one is listed, it is the others who call.
    old.status.wait_for(|s| s.online).await.unwrap();
    let a = place.join("a").await;
    meet(&[&old, &a], 10).await;
    assert_eq!(id(&a), "old");
    old.leave().await;
    let b = place.join("b").await;
    meet(&[&a, &b], 10).await;
    assert_eq!(id(&a), b.id().to_string());
    assert_eq!(id(&b), a.id().to_string());
}

#[tokio::test]
async fn pings_are_measured() {
    let place = Place::new();
    let mut a = place.join("a").await;
    let b = place.join("b").await;
    meet(&[&a, &b], 10).await;
    // Before the first measurement QUIC assumes 333 ms.
    let limit = Duration::from_millis(100);
    let measured = a.status.wait_for(|s| {
        let friend = s.friends.first().filter(|f| !f.relay);
        let ping = friend.and_then(|f| f.ping);
        ping.is_some_and(|ping| !ping.is_zero() && ping < limit)
    });
    let measured = time::timeout(Duration::from_secs(5), measured).await;
    measured.expect("no ping within this PC").unwrap();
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
    let mesh = Mesh::new(
        endpoint,
        place.room,
        "a".to_owned(),
        show,
        |_, _, _, _| {},
        Arc::default(),
    );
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

#[test]
fn changing_targets_and_repeated_ends_do_not_add_silence() {
    let mut seq = Sequences::default();
    let voice = &[42];
    for slot in [1, 2] {
        assert_eq!(seq.next(slot, voice), 1);
    }
    for n in 2..=6 {
        assert_eq!(seq.next(2, crate::net::OVER), 2);
        assert_eq!(seq.next(1, voice), n);
    }
    assert_eq!(seq.next(2, voice), 2);
    seq.0[1] = u32::MAX;
    assert_eq!(seq.next(1, voice), u32::MAX);
    assert_eq!(seq.next(1, crate::net::OVER), 0);
    assert_eq!(seq.next(1, voice), 0);
}
