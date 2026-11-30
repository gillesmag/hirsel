use crate::{Context, funding::Payer, limit::Capacity};

/// Bytes admitted from `payer` and held for the unit runtime; the limit
/// record stays live while they are outstanding. Dropping a part refunds it
/// at the unit.
pub struct Held {
    payer: Payer,
    bytes: u64,
}

impl Held {
    /// The channel transfers its original admission back at cleanup.
    /// # Safety
    /// The caller owns exactly these outstanding bytes on this payer.
    pub(super) unsafe fn from_channel(payer: Payer, bytes: u64) -> Self {
        Self { payer, bytes }
    }

    pub fn payer(&self) -> Payer {
        self.payer
    }
    pub fn bytes(&self) -> u64 {
        self.bytes
    }

    pub fn admit(context: &Context, bytes: u64) -> Result<Self, Capacity> {
        let payer = unsafe { context.current.payer() };
        payer.admit(Some(bytes))?;
        Ok(Held { payer, bytes })
    }

    /// A part of at most `bytes`, refunded on its own.
    pub fn split(&mut self, bytes: u64) -> Held {
        let bytes = bytes.min(self.bytes);
        self.bytes -= bytes;
        Held {
            payer: self.payer,
            bytes,
        }
    }

    /// Hand `bytes` to an owner that refunds them itself.
    pub fn partition(&mut self, bytes: u64) -> Payer {
        self.bytes -= bytes;
        self.payer
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        if self.bytes != 0 {
            self.payer.settle_at_unit(self.bytes);
        }
    }
}
