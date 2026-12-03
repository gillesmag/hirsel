//! Evidence captured under the Store lock before Runner starts serving.
use super::session::{HostCommand, PlaceReady};
use crate::operator::{ArchiveBinding, ArchiveTarget};
use hirsel_sdk::Reader;

pub(crate) type StoreId = (u64, u64);
type Error = Box<dyn std::error::Error>;

pub(crate) struct CurrentStore {
    pub(crate) id: StoreId,
    pub(crate) binding: [u8; 32],
    pub(crate) n_place: u64,
    pub(crate) claimed: bool,
}

impl CurrentStore {
    pub(crate) fn read(bytes: &[u8]) -> Result<Self, Error> {
        let mut r = Reader::new(bytes);
        let id = (r.word()?, r.word()?);
        let binding = r
            .bytes()?
            .try_into()
            .map_err(|_| "store reply has no release identity")?;
        if r.count()? != 1 {
            return Err("store reply has no registration allowance".into());
        }
        let n_place = r.word()?;
        let _ = r.bytes()?; // Prepared release witness.
        if r.byte()? > 1 {
            return Err("invalid store witness".into());
        }
        let claimed = match r.count()? {
            0 => false,
            1 => {
                let _ = r.word()?;
                if r.bytes()?.len() != 16 {
                    return Err("invalid store claim holder".into());
                }
                let _attempt = r.bytes()?;
                true
            }
            _ => return Err("invalid store claim".into()),
        };
        r.done()?;
        Ok(Self {
            id,
            binding,
            n_place,
            claimed,
        })
    }
}

impl PlaceReady {
    /// Both supervisors require their caller's proof before issuing the Runner acknowledgement.
    pub(super) fn accept_with(
        &self,
        validate: impl FnOnce(&PlaceReady) -> Result<(), Error>,
    ) -> Result<HostCommand, Error> {
        validate(self)?;
        Ok(HostCommand::StoreAccepted)
    }

    pub(crate) fn check_registration(
        &self,
        version: Option<u64>,
        store: Option<StoreId>,
        n_place: u64,
        binding: [u8; 32],
    ) -> Result<(), Error> {
        match self.check_store(version, store, n_place)? {
            Some(read) if read.binding != binding => {
                Err("opened another registration binding".into())
            }
            None if store.is_some() => Err("expected a persistent Store".into()),
            _ => Ok(()),
        }
    }

    fn check_store(
        &self,
        version: Option<u64>,
        store: Option<StoreId>,
        n_place: u64,
    ) -> Result<Option<CurrentStore>, Error> {
        if version.is_some_and(|version| version != self.version) {
            return Err("opened another activation".into());
        }
        let id = (self.store_hi, self.store_lo);
        if store.is_some_and(|expected| expected != id) {
            return Err("opened another Store".into());
        }
        if self.version == 0 {
            if !self.read.is_empty() {
                return Err("temporary Store reported a persistent activation".into());
            }
            return Ok(None);
        }
        let read = CurrentStore::read(&self.read)?;
        if read.id != id || read.n_place != n_place {
            return Err(
                "Store read disagrees with the opened identity or registration allowance".into(),
            );
        }
        Ok(Some(read))
    }
}

/// The production launch supplies the selected activation, Store and admitted allowance.
/// The catalog verifies its durable binding before acknowledging this single open.
pub(super) struct ServingOpen {
    pub version: Option<u64>,
    pub store: Option<StoreId>,
    pub n_place: u64,
    pub archive: Option<ArchiveBinding>,
}

impl ServingOpen {
    /// Consume the launch's single expected open and issue its acknowledgement.
    pub fn accept(pending: &mut Option<Self>, ready: &PlaceReady) -> Result<HostCommand, Error> {
        ready.accept_with(|ready| {
            let open = pending.take().ok_or("unexpected second PlaceOpened")?;
            ready.check_store(open.version, open.store, open.n_place)?;
            match (&open.archive, &ready.archive) {
                (None, None) => Ok(()),
                (Some(binding), Some(receipt))
                    if binding.id != 0
                        && ready.version != 0
                        && receipt.binding == *binding
                        && receipt.base_ordinal != 0
                        && (receipt.store_id.hi, receipt.store_id.lo)
                            == (ready.store_hi, ready.store_lo)
                        && match &binding.target {
                            ArchiveTarget::Genesis => true,
                            ArchiveTarget::Existing(expected) => expected == &receipt.store_id,
                        } =>
                {
                    Ok(())
                }
                _ => Err("archive activation receipt differs from the serving launch".into()),
            }
        })
    }
}
