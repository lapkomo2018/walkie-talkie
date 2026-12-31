//! One link: the handshake, the voice and the news about other members.
use super::{DUPLICATE, Mesh};
use crate::net::{ALPN_LASTING_ID, HANDSHAKE, RETRY, ROOM_SIZE, alpns};
use anyhow::{Result, bail, ensure};
use iroh::{
    EndpointId, Signature,
    endpoint::{
        ConnectOptions, Connection, ConnectionError, Incoming, RecvStream, SendStream, Side,
    },
};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering::Relaxed},
};
use tokio::time;

/// Keeps signatures made for this purpose from meaning anything elsewhere.
pub(super) const PROOF: &[u8] = b"walkie-talkie/1 member ";
const MAX_NAME: usize = 32;
/// Numbers the connections. `stable_id` is an address, which a later connection may get again.
static CONNECTIONS: AtomicUsize = AtomicUsize::new(0);

/// A handshake that succeeded.
struct Entered {
    id: EndpointId,
    slot: usize,
    send: SendStream,
    recv: RecvStream,
    /// What the other side still waits for.
    greeting: Vec<u8>,
}

impl<D: Fn(usize, usize, u32, &[u8]) + Send + Sync + 'static> Mesh<D> {
    pub(super) async fn dial(self: Arc<Self>, id: EndpointId) {
        let entered = time::timeout(HANDSHAKE, async {
            let options = ConnectOptions::new().with_additional_alpns(alpns());
            let connecting = self
                .endpoint
                .connect_with_opts(id, ALPN_LASTING_ID, options);
            let conn = connecting.await.map_err(|_| None)?;
            let conn = conn.await.map_err(|_| None)?;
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

    pub(super) async fn answer(self: Arc<Self>, incoming: Incoming) {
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

    /// Serves a link until it breaks.
    async fn talk(&self, conn: Connection, entered: Entered) {
        let Entered {
            id,
            slot,
            mut send,
            mut recv,
            greeting,
        } = entered;
        let number = CONNECTIONS.fetch_add(1, Relaxed);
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
                if let Some(link) = self.state().links.get_mut(&id)
                    && link.conn.stable_id() == conn.stable_id()
                {
                    link.knows = ids;
                }
            }
        };
        let hear = async {
            loop {
                let packet = conn.read_datagram().await?;
                // A connection that was replaced may outlive the link and its slot.
                // Until then its voice counts: the other side may switch a little later.
                let state = self.state();
                let linked = state.links.get(&id).is_some_and(|l| l.slot == slot);
                if let Some((seq, voice)) = packet.split_first_chunk().filter(|_| linked) {
                    (self.deliver)(slot, number, u32::from_le_bytes(*seq), voice);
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
pub(super) fn retire(conn: Connection, streams: impl Send + 'static) {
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
