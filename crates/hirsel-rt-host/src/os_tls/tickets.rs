//! Stateless tickets use only the keys lent by the caller for this handshake.
use hirsel_core_net::{secret_aead::SecretBytes, tls_ticket};
use rustls::server::ProducesTickets;
use std::{
    fmt,
    sync::Arc,
    time::{SystemTime, UNIX_EPOCH},
};

const ENCRYPT_MS: u64 = 12 * 60 * 60 * 1000;
const DECRYPT_MS: u64 = 2 * ENCRYPT_MS;

pub(crate) struct FleetTickets {
    pub keys: Vec<(u64, Arc<SecretBytes>)>,
    pub leaf: [u8; 32],
}

impl fmt::Debug for FleetTickets {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FleetTickets")
            .field("count", &self.keys.len())
            .finish()
    }
}

#[cfg(feature = "unit-check")]
pub static TEST_TICKET_TIME_MS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn now_ms() -> Option<u64> {
    #[cfg(feature = "unit-check")]
    {
        let now = TEST_TICKET_TIME_MS.load(std::sync::atomic::Ordering::Relaxed);
        if now != 0 {
            return Some(now);
        }
    }
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()?
        .as_millis()
        .try_into()
        .ok()
}

impl FleetTickets {
    fn scope(&self, issued_at: u64) -> [u8; 40] {
        let mut scope = [0; 40];
        scope[..32].copy_from_slice(&self.leaf);
        scope[32..].copy_from_slice(&issued_at.to_be_bytes());
        scope
    }

    fn newest(&self, now: u64) -> Option<&(u64, Arc<SecretBytes>)> {
        self.keys
            .iter()
            .filter(|(at, _)| now.checked_sub(*at).is_some_and(|age| age < ENCRYPT_MS))
            .max_by_key(|(at, _)| *at)
    }
}

impl ProducesTickets for FleetTickets {
    fn enabled(&self) -> bool {
        true
    }

    fn lifetime(&self) -> u32 {
        now_ms()
            .and_then(|now| {
                self.newest(now)
                    .map(|(at, _)| ((DECRYPT_MS - (now - at)) / 1000) as u32)
            })
            .unwrap_or(0)
    }

    fn encrypt(&self, plain: &[u8]) -> Option<Vec<u8>> {
        let (issued_at, key) = self.newest(now_ms()?)?;
        tls_ticket::seal(key, tls_ticket::SERVER, &self.scope(*issued_at), plain, &[])
    }

    fn decrypt(&self, ticket: &[u8]) -> Option<Vec<u8>> {
        let name = ticket.get(..16)?;
        let now = now_ms()?;
        let (issued_at, key) = self.keys.iter().find(|(at, key)| {
            now.checked_sub(*at).is_some_and(|age| age < DECRYPT_MS)
                && tls_ticket::key_name(key) == name
        })?;
        let mut plain = tls_ticket::open(key, tls_ticket::SERVER, &self.scope(*issued_at), ticket)?;
        Some(std::mem::take(&mut *plain))
    }
}
