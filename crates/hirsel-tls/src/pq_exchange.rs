//! Host-only, one-shot TLS 1.3 exchanges over the pinned AWS-LC provider.

use super::OwnedKex;
use hirsel_core_net::{
    packet_epoch::{IssueError, tls13_labels},
    packet_nonce::NonceFormat,
    packet_schedule::Schedule,
    secret_aead::AeadAlg,
    tls_kdf::{Side, Tls13Handshake, TlsHash},
};
use rustls::{
    Error, PeerMisbehaved,
    crypto::{ActiveKeyExchange, SharedSecret},
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ExchangeError {
    Invalid,
    Capacity { need: usize, available: usize },
    Provider,
}

impl From<Error> for ExchangeError {
    fn from(error: Error) -> Self {
        match error {
            Error::PeerMisbehaved(PeerMisbehaved::InvalidKeyShare) => Self::Invalid,
            _ => Self::Provider,
        }
    }
}

impl OwnedKex {
    /// Exact width of the sender's TLS `key_exchange` field.
    pub const fn share_len(self, sender: Side) -> usize {
        match (self, sender) {
            (Self::Hybrid, Side::Client) => 1216,
            (Self::Hybrid, Side::Server) => 1120,
            (Self::Level5, _) => 1568,
        }
    }

    /// Generate a client offer using AWS-LC's host RNG. The trusted caller
    /// checks the host Random capability and admits the resource charge first.
    /// On success writes the client share at the start of `spare`.
    pub fn offer_client(self, spare: &mut [u8]) -> Result<ClientOffer, ExchangeError> {
        let out = share_output(spare, self.share_len(Side::Client))?;
        let state = self.provider_group().start()?;
        out.copy_from_slice(state.pub_key());
        Ok(ClientOffer { group: self, state })
    }

    /// Answer a client offer using AWS-LC's host RNG after the trusted caller
    /// admits the capability and charge. Only a successful reply writes `spare`.
    pub fn answer_server(
        self,
        client_share: &[u8],
        spare: &mut [u8],
    ) -> Result<HandshakeIkm, ExchangeError> {
        if client_share.len() != self.share_len(Side::Client) {
            return Err(ExchangeError::Invalid);
        }
        let out = share_output(spare, self.share_len(Side::Server))?;
        let reply = self.provider_group().start_and_complete(client_share)?;
        out.copy_from_slice(&reply.pub_key);
        Ok(HandshakeIkm {
            side: Side::Server,
            secret: reply.secret,
        })
    }
}

fn share_output(spare: &mut [u8], need: usize) -> Result<&mut [u8], ExchangeError> {
    let available = spare.len();
    spare
        .get_mut(..need)
        .ok_or(ExchangeError::Capacity { need, available })
}

/// A provider key for exactly one client-side completion attempt.
pub struct ClientOffer {
    group: OwnedKex,
    state: Box<dyn ActiveKeyExchange>,
}

impl ClientOffer {
    pub fn finish_client(self, server_share: &[u8]) -> Result<HandshakeIkm, ExchangeError> {
        if server_share.len() != self.group.share_len(Side::Server) {
            return Err(ExchangeError::Invalid);
        }
        let secret = self.state.complete(server_share)?;
        Ok(HandshakeIkm {
            side: Side::Client,
            secret,
        })
    }
}

/// A role-tagged, single-use contribution confined to the TLS key schedule.
/// Rustls wipes the underlying `SharedSecret` on drop.
pub struct HandshakeIkm {
    side: Side,
    secret: SharedSecret,
}

impl HandshakeIkm {
    pub fn into_schedule<C>(
        self,
        format: NonceFormat,
        algorithm: AeadAlg,
        side: Side,
        hello_hash: &[u8],
    ) -> Result<Schedule<C>, IssueError> {
        if side != self.side
            || algorithm != AeadAlg::Aes256Gcm
            || hello_hash.len() != TlsHash::Sha384.output_len()
        {
            return Err(IssueError::Invalid);
        }
        let labels = tls13_labels(format).ok_or(IssueError::Invalid)?;
        let handshake =
            Tls13Handshake::from_pq_exchange(labels, self.secret.secret_bytes(), hello_hash)
                .ok_or(IssueError::Invalid)?;
        Ok(Schedule::tls13(format, algorithm, side, Some(handshake)))
    }
}

#[cfg(test)]
mod tests;
