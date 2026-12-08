//! Host-only, one-shot TLS 1.3 exchanges over the pinned AWS-LC provider.

use crate::{
    packet_epoch::{IssueError, tls13_labels},
    packet_nonce::NonceFormat,
    packet_schedule::Schedule,
    secret_aead::AeadAlg,
    tls_kdf::{Side, Tls13Handshake, TlsHash},
};
pub use hirsel_tls::OwnedKex;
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

/// Logical bytes retained by a client offer: the encoded decapsulation key
/// and public offer, plus the hybrid X25519 private scalar.
pub const fn offer_charge(group: OwnedKex) -> u64 {
    match group {
        OwnedKex::Hybrid => 2400 + 1216 + 32,
        OwnedKex::Level5 => 3168 + 1568,
    }
}

/// Reserve the maximum TLS IKM (two 32-byte contributions) for either group.
pub const IKM_CHARGE: u64 = 64;

pub fn group_from_case(tag: u64) -> Option<OwnedKex> {
    match tag {
        0 => Some(OwnedKex::Hybrid),
        1 => Some(OwnedKex::Level5),
        _ => None,
    }
}

/// Exact width of the sender's TLS `key_exchange` field.
pub const fn share_len(group: OwnedKex, sender: Side) -> usize {
    match (group, sender) {
        (OwnedKex::Hybrid, Side::Client) => 1216,
        (OwnedKex::Hybrid, Side::Server) => 1120,
        (OwnedKex::Level5, _) => 1568,
    }
}

/// Generate a client offer using AWS-LC's host RNG. The trusted caller
/// checks the host Random capability and admits the resource charge first.
/// On success writes the client share at the start of `spare`.
pub fn offer_client(group: OwnedKex, spare: &mut [u8]) -> Result<ClientOffer, ExchangeError> {
    let out = share_output(spare, share_len(group, Side::Client))?;
    let state = group.provider_group().start()?;
    out.copy_from_slice(state.pub_key());
    Ok(ClientOffer { group, state })
}

/// Answer a client offer using AWS-LC's host RNG after the trusted caller
/// admits the capability and charge. Only a successful reply writes `spare`.
pub fn answer_server(
    group: OwnedKex,
    client_share: &[u8],
    spare: &mut [u8],
) -> Result<HandshakeIkm, ExchangeError> {
    if client_share.len() != share_len(group, Side::Client) {
        return Err(ExchangeError::Invalid);
    }
    let out = share_output(spare, share_len(group, Side::Server))?;
    let reply = group.provider_group().start_and_complete(client_share)?;
    out.copy_from_slice(&reply.pub_key);
    Ok(HandshakeIkm {
        side: Side::Server,
        secret: reply.secret,
    })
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
    pub fn charge(&self) -> u64 {
        offer_charge(self.group)
    }

    pub fn finish_client(self, server_share: &[u8]) -> Result<HandshakeIkm, ExchangeError> {
        if server_share.len() != share_len(self.group, Side::Server) {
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
#[test]
fn pq_exchange_ikm_erased_on_drop_refusal_and_schedule() {
    use crate::secret_aead::count_frees_with_key;
    const MARKER: [u8; 16] = *b"PQ test IKM only";
    let ikm = || HandshakeIkm {
        side: Side::Client,
        secret: SharedSecret::from(MARKER.repeat(4)),
    };
    assert!(count_frees_with_key(MARKER, || drop(std::hint::black_box(MARKER.to_vec()))) > 0);
    assert_eq!(
        count_frees_with_key(MARKER, || {
            drop(ikm());
            for side in [Side::Server, Side::Client] {
                let result = ikm().into_schedule::<()>(
                    NonceFormat::Quic,
                    AeadAlg::Aes256Gcm,
                    side,
                    &[1; 48],
                );
                assert_eq!(result.is_ok(), side == Side::Client);
            }
        }),
        0
    );
}
