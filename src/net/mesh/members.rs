//! Who is in the room, whom to call and who is gone.
use super::{DUPLICATE, FULL, Link, Mesh, Retry, link::retire};
use crate::net::{
    HANDSHAKE, RETRY, ROOM_SIZE,
    board::{Board, LISTED},
};
use anyhow::Result;
use iroh::{
    EndpointId,
    endpoint::{Connection, Side, VarInt},
};
use std::{collections::HashSet, mem, time::Duration};
use tokio::time::{self, Instant};

const REFRESH: Duration = Duration::from_secs(20);
/// Failed attempts in a row after which a listed member counts as gone.
const GONE: u32 = 3;

impl<D: Fn(usize, usize, u32, &[u8]) + Send + Sync + 'static> Mesh<D> {
    /// Keeps at least one reachable member in the public record. Never returns.
    ///
    /// Whoever overwrites whom, everybody later reads the same list and dials the ids in it,
    /// so groups that missed each other always merge.
    pub(super) async fn keep_listed(&self, board: impl Board) {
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
    pub(super) fn due(&self) -> Vec<EndpointId> {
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

    pub(super) fn failed(&self, id: EndpointId, refusal: Option<VarInt>) {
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

    /// Makes `conn` the only link to that member, or returns why it must not be.
    pub(super) fn register(
        &self,
        id: EndpointId,
        name: String,
        conn: &Connection,
    ) -> Result<usize, VarInt> {
        let mut state = self.state();
        if let Some(link) = state.links.get_mut(&id) {
            // When both dial at once, the connection dialed by the lower id stays. A second one from
            // the same side means that this side has lost the first.
            let by_lower = (self.endpoint.id() < id) == (conn.side() == Side::Client);
            if !by_lower && link.conn.side() != conn.side() {
                return Err(DUPLICATE);
            }
            link.name = name;
            link.knows.clear();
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

    pub(super) fn unregister(&self, id: EndpointId, conn: &Connection) {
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
}
