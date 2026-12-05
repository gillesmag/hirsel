//! TLS-8's run-wide agreement uniqueness check.
use crate::tls_kdf::Side;
use ring::digest;
use std::{
    collections::BTreeSet,
    sync::{Arc, Mutex},
};
use subtle::ConstantTimeEq;
use zeroize::Zeroizing;

pub struct AgreementRegistry<Charge> {
    state: Mutex<State<Charge>>,
}

struct State<Charge> {
    next: u64,
    outstanding: BTreeSet<u64>,
    entries: Vec<Box<Entry<Charge>>>,
}

/// The charge lives until every share eligible for this record's verdict has
/// delivered a verdict of its own or been dropped.
struct Entry<Charge> {
    fingerprint: Option<Zeroizing<[u8; 32]>>,
    /// None for `secret.agree`, whose Secret can stand for either side.
    side: Option<Side>,
    count: u64,
    charge: Charge,
}

/// Held by a share and moved into its constructor at issue. The charge of the
/// share itself is separate and can be released at issue without releasing
/// the ticket's registry protection.
pub struct ShareTicket<Charge> {
    registry: Arc<AgreementRegistry<Charge>>,
    /// None for a share that arrived in a replaying unit: the sending unit's
    /// ticket counted it, so it takes no ordinal and holds no entry back.
    ordinal: Option<u64>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RegistryVerdict {
    Accepted,
    Issued,
}

impl<Charge> Default for AgreementRegistry<Charge> {
    fn default() -> Self {
        Self {
            state: Mutex::new(State {
                next: 0,
                outstanding: BTreeSet::new(),
                entries: Vec::new(),
            }),
        }
    }
}

impl<Charge> AgreementRegistry<Charge> {
    /// A share becomes visible only after key generation succeeds.
    pub fn new_share(self: &Arc<Self>) -> Option<ShareTicket<Charge>> {
        let ordinal = {
            let mut state = self.state.lock().unwrap();
            let ordinal = state.next;
            state.next = state.next.checked_add(1)?;
            state.outstanding.insert(ordinal);
            ordinal
        };
        Some(ShareTicket {
            registry: self.clone(),
            ordinal: Some(ordinal),
        })
    }

    /// The ticket of a share that arrives in a replaying unit.
    pub fn arrived_share(self: &Arc<Self>) -> ShareTicket<Charge> {
        ShareTicket {
            registry: self.clone(),
            ordinal: None,
        }
    }
}

impl<Charge> ShareTicket<Charge> {
    /// The share's number in its run; an arrived share's is never read.
    pub fn ordinal(&self) -> u64 {
        self.ordinal.unwrap_or(u64::MAX)
    }

    /// A `side` of None (`secret.agree`) collides with both sides.
    pub fn resolve(self, side: Option<Side>, shared: &[u8; 32], charge: Charge) -> RegistryVerdict {
        self.admit(side, shared, &mut Some(charge))
    }

    /// `resolve`, keeping the ticket, which its holder retires later, and
    /// taking the charge only into an entry it admits.
    pub fn admit(
        &self,
        side: Option<Side>,
        shared: &[u8; 32],
        charge: &mut Option<Charge>,
    ) -> RegistryVerdict {
        let mut hash = digest::Context::new(&digest::SHA256);
        hash.update(b"hirsel agreement 1\0");
        hash.update(shared);
        let fingerprint: Zeroizing<[u8; 32]> =
            Zeroizing::new(hash.finish().as_ref().try_into().unwrap());
        let mut state = self.registry.state.lock().unwrap();
        if state.entries.iter().any(|entry| {
            entry
                .side
                .zip(side)
                .is_none_or(|(held, asked)| held == asked)
                && entry
                    .fingerprint
                    .as_deref()
                    .is_some_and(|key| bool::from(key.ct_eq(&*fingerprint)))
        }) {
            return RegistryVerdict::Issued;
        }
        let count = state.next;
        let mut entry = Box::new(Entry {
            fingerprint: None,
            side,
            count,
            charge: charge.take().expect("a registry charge to admit"),
        });
        entry.fingerprint = Some(fingerprint);
        state.entries.push(entry);
        RegistryVerdict::Accepted
    }

    /// Replay has the recorded verdict. A replayed admission still lives
    /// until the last eligible share's verdict, even when the key is opaque.
    /// The holder keeps the ticket and retires it later; the charge goes
    /// only into an entry the verdict admits.
    pub fn admit_replayed(
        &self,
        side: Option<Side>,
        verdict: RegistryVerdict,
        charge: &mut Option<Charge>,
    ) -> RegistryVerdict {
        if verdict == RegistryVerdict::Accepted {
            let mut state = self.registry.state.lock().unwrap();
            let count = state.next;
            state.entries.push(Box::new(Entry {
                fingerprint: None,
                side,
                count,
                charge: charge.take().expect("a registry charge to admit"),
            }));
        }
        verdict
    }
}

impl<Charge> ShareTicket<Charge> {
    /// Drop the ticket, and give the charges of the entries no share is
    /// still eligible for, which its drop retires: the caller releases them.
    pub fn retire(mut self) -> Vec<Charge> {
        self.retired()
    }

    fn retired(&mut self) -> Vec<Charge> {
        let Some(ordinal) = self.ordinal.take() else {
            return Vec::new();
        };
        let mut state = self.registry.state.lock().unwrap();
        state.outstanding.remove(&ordinal);
        let oldest = state.outstanding.first().copied();
        state
            .entries
            .extract_if(.., |entry| oldest.is_none_or(|id| id >= entry.count))
            .map(|entry| entry.charge)
            .collect()
    }
}

impl<Charge> Drop for ShareTicket<Charge> {
    fn drop(&mut self) {
        // A refund can notify another unit. Only the registry owns its lock.
        drop(self.retired());
    }
}

#[cfg(test)]
mod tests;
