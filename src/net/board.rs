//! The public record that lets newcomers find a room.
use anyhow::Result;
use iroh::{
    Endpoint, EndpointId, SecretKey,
    address_lookup::{PkarrError, PkarrRelayClient},
};
use iroh_dns::pkarr::{SignedPacket, Timestamp};
use std::future::Future;

/// Most ids in the public record. It must fit in 1000 bytes.
pub(super) const LISTED: usize = 8;

/// The public record of a room. The write with the highest version wins.
pub(super) trait Board {
    fn read(&self) -> impl Future<Output = Result<(Vec<EndpointId>, u64)>> + Send;
    /// Replaces the record that had this `version`.
    fn write(&self, ids: &[EndpointId], version: u64) -> impl Future<Output = Result<()>> + Send;
}

/// Keeps the record on the same public service that iroh uses to look up addresses.
pub(super) struct Pkarr {
    pub(super) client: PkarrRelayClient,
    pub(super) room: SecretKey,
    pub(super) endpoint: Endpoint,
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

#[cfg(test)]
mod tests {
    use super::*;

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
}
