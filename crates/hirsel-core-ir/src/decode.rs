//! Limits shared across the frames of one code-object decode.

use std::{cell::Cell, fmt, mem::size_of, time::Instant};

#[derive(Clone, Copy, Debug)]
pub struct DecodeLimits {
    pub bytes: usize,
    pub members: usize,
    pub slots: usize,
    pub depth: usize,
    pub deadline: Option<Instant>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DecodeLimit {
    Bytes { used: u64, limit: u64 },
    Members { used: u64, limit: u64 },
    Slots { used: u64, limit: u64 },
    Depth { used: u64, limit: u64 },
    Deadline,
}

impl fmt::Display for DecodeLimit {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Self::Bytes { used, limit } => write!(f, "Bytes (used={used}, limit={limit})"),
            Self::Members { used, limit } => write!(f, "Members (used={used}, limit={limit})"),
            Self::Slots { used, limit } => write!(f, "Slots (used={used}, limit={limit})"),
            Self::Depth { used, limit } => write!(f, "Depth (used={used}, limit={limit})"),
            Self::Deadline => f.write_str("Deadline"),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DecodeError {
    Malformed(&'static str),
    Unsupported(&'static str),
    Limit(DecodeLimit),
}

impl fmt::Display for DecodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Malformed(message) | Self::Unsupported(message) => f.write_str(message),
            Self::Limit(limit) => write!(f, "code decode limit: {limit}"),
        }
    }
}

impl std::error::Error for DecodeError {}

impl From<DecodeError> for std::io::Error {
    fn from(error: DecodeError) -> Self {
        let kind = match error {
            DecodeError::Malformed(_) => std::io::ErrorKind::InvalidData,
            DecodeError::Unsupported(_) => std::io::ErrorKind::Unsupported,
            DecodeError::Limit(DecodeLimit::Deadline) => std::io::ErrorKind::TimedOut,
            DecodeError::Limit(_) => std::io::ErrorKind::OutOfMemory,
        };
        Self::new(kind, error)
    }
}

pub type DecodeResult<T> = Result<T, DecodeError>;

/// The decoder nesting every code format admits, bounding recursive decoder stack use.
pub const NESTING: usize = 512;

/// The limits of one decode attempt. The byte limit bounds the memory the
/// attempt holds at once (launch.md "Admission", step 3): bytes are taken by a
/// [`Debit`] for the allocation it funds and given back when that debit drops.
/// Members, slots and nesting are cumulative or bounded work and never return.
pub struct DecodeBudget {
    bytes: Cell<usize>,
    members: Cell<usize>,
    slots: Cell<usize>,
    limit_bytes: usize,
    limit_members: usize,
    limit_slots: usize,
    depth: usize,
    deadline: Option<Instant>,
    checks_left: Cell<u8>,
    peak_bytes: Cell<usize>,
}

impl DecodeBudget {
    pub fn new(limits: DecodeLimits) -> Self {
        Self {
            bytes: Cell::new(limits.bytes),
            members: Cell::new(limits.members),
            slots: Cell::new(limits.slots),
            limit_bytes: limits.bytes,
            limit_members: limits.members,
            limit_slots: limits.slots,
            depth: limits.depth,
            deadline: limits.deadline,
            checks_left: Cell::new(0),
            peak_bytes: Cell::new(0),
        }
    }

    /// The budget for decoding one object of `len` listed bytes under the format's
    /// nesting limit. Each member, slot and count takes at least one byte of the
    /// object, so its length bounds them; live bytes stay under the process allowance.
    pub fn listed(len: usize) -> Self {
        Self::new(DecodeLimits {
            bytes: usize::MAX,
            members: len,
            slots: len,
            depth: NESTING,
            deadline: None,
        })
    }

    /// A finite budget for test fixtures, generous enough for any fixture they build. Only
    /// tests see it: production decodes are bounded by an envelope or a listed length.
    #[cfg(any(test, feature = "test-fixtures"))]
    pub fn fixture() -> Self {
        Self::new(DecodeLimits {
            bytes: 4 << 30,
            members: 1 << 26,
            slots: 1 << 26,
            depth: NESTING,
            deadline: None,
        })
    }

    /// The budget of a metered walk over a module this process built, which reads no
    /// input: no limit applies to it.
    pub(crate) fn built() -> Self {
        Self::new(DecodeLimits {
            bytes: usize::MAX,
            members: usize::MAX,
            slots: usize::MAX,
            depth: usize::MAX,
            deadline: None,
        })
    }

    /// A payer holding no bytes yet.
    pub fn debit(&self) -> Debit<'_> {
        Debit {
            budget: self,
            bytes: Cell::new(0),
        }
    }

    pub fn used_bytes(&self) -> usize {
        self.limit_bytes.saturating_sub(self.bytes.get())
    }

    pub fn peak_bytes(&self) -> usize {
        self.peak_bytes.get()
    }

    pub fn used_members(&self) -> usize {
        self.limit_members - self.members.get()
    }

    pub fn used_slots(&self) -> usize {
        self.limit_slots - self.slots.get()
    }

    pub fn limit_bytes(&self) -> usize {
        self.limit_bytes
    }

    fn record_peak(&self) {
        let used = self.used_bytes();
        if used > self.peak_bytes.get() {
            self.peak_bytes.set(used);
        }
    }

    fn check(&self) -> DecodeResult<()> {
        if self.deadline.is_some_and(|end| Instant::now() >= end) {
            return Err(DecodeError::Limit(DecodeLimit::Deadline));
        }
        Ok(())
    }

    fn poll(&self) -> DecodeResult<()> {
        let Some(end) = self.deadline else {
            return Ok(());
        };
        if let Some(left) = self.checks_left.get().checked_sub(1) {
            self.checks_left.set(left);
            return Ok(());
        }
        let remaining = end.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(DecodeError::Limit(DecodeLimit::Deadline));
        }
        // The launch deadline has millisecond granularity. Shorten the interval
        // as it approaches and read the clock at every charge in the final ms.
        self.checks_left
            .set(u8::try_from(remaining.as_millis()).unwrap_or(u8::MAX));
        Ok(())
    }
}

/// Bytes of a [`DecodeBudget`] held for live allocations. Charge the
/// allocations an owner keeps to that owner's debit; dropping the debit with
/// them gives the bytes back. A growing vector is funded for both its old and
/// new buffers until the old one is freed.
#[must_use = "dropping a debit gives its bytes back"]
pub struct Debit<'b> {
    budget: &'b DecodeBudget,
    bytes: Cell<usize>,
}

impl<'b> Debit<'b> {
    /// Another payer on the same budget, for allocations with their own lifetime.
    pub fn scratch(&self) -> Debit<'b> {
        Debit {
            budget: self.budget,
            bytes: Cell::new(0),
        }
    }

    /// Local admission can distribute body work when members, slots and deadline
    /// are unbounded (live bytes and nesting may still be bounded, with each
    /// worker's share reserved from the shared budget and serial fallback on
    /// `DecodeLimit::Bytes`). Finite admission grants require disjoint work shares
    /// and serial fallback on the original debit for precise refusals.
    pub fn local_worker_limits(&self, bytes: usize) -> Option<DecodeLimits> {
        let b = self.budget;
        (b.limit_members == usize::MAX && b.limit_slots == usize::MAX && b.deadline.is_none())
            .then_some(DecodeLimits {
                bytes: bytes.min(b.bytes.get()),
                members: b.members.get(),
                slots: b.slots.get(),
                depth: b.depth,
                deadline: None,
            })
    }

    /// Split the remaining work for a pack wave. The caller reserves the
    /// live bytes and commits actual usage in order, or discards the wave
    /// and runs serially if any share was too small.
    pub fn pack_worker_limits(&self, bytes: usize, packs: usize) -> DecodeLimits {
        let b = self.budget;
        DecodeLimits {
            bytes: bytes.min(b.bytes.get() / packs),
            members: b.members.get() / packs,
            slots: b.slots.get() / packs,
            depth: b.depth,
            deadline: b.deadline,
        }
    }

    pub fn limit_depth(&self) -> usize {
        self.budget.depth
    }

    pub fn remaining_bytes(&self) -> usize {
        self.budget.bytes.get()
    }

    /// Keep `other`'s bytes for as long as this payer.
    pub fn absorb(&self, other: Debit<'b>) {
        debug_assert!(std::ptr::eq(self.budget, other.budget));
        self.bytes.set(self.bytes.get() + other.bytes.replace(0));
    }

    /// Bytes currently held by this debit.
    pub fn held_bytes(&self) -> usize {
        self.bytes.get()
    }

    /// Live bytes currently held across the shared budget.
    pub fn used_bytes(&self) -> usize {
        self.budget.used_bytes()
    }

    /// Peak live bytes observed across the shared budget.
    pub fn peak_bytes(&self) -> usize {
        self.budget.peak_bytes()
    }

    /// Byte cap of the shared budget.
    pub fn limit_bytes(&self) -> usize {
        self.budget.limit_bytes()
    }

    /// Return up to `amount` live bytes funded by this debit to the shared budget
    /// when their backing allocations have been freed or deduplicated.
    pub fn refund(&self, amount: usize) {
        let held = self.bytes.get();
        self.release(amount.min(held));
    }

    /// Construct a `DecodeLimit::Bytes` error for an overflowing size calculation.
    pub fn bytes_overflow(&self) -> DecodeLimit {
        DecodeLimit::Bytes {
            used: u64::MAX,
            limit: self.limit_bytes() as u64,
        }
    }

    pub fn check(&self) -> DecodeResult<()> {
        self.budget.check()
    }

    pub(crate) fn poll(&self) -> DecodeResult<()> {
        self.budget.poll()
    }

    pub fn check_depth(&self, depth: usize) -> DecodeResult<()> {
        self.poll()?;
        if depth > self.budget.depth {
            return Err(DecodeError::Limit(DecodeLimit::Depth {
                used: depth as u64,
                limit: self.budget.depth as u64,
            }));
        }
        Ok(())
    }

    pub fn charge_bytes(&self, amount: usize) -> DecodeResult<()> {
        let budget = self.budget;
        budget.poll()?;
        charge(&budget.bytes, budget.limit_bytes, amount, |used, limit| {
            DecodeLimit::Bytes { used, limit }
        })?;
        self.bytes.set(self.bytes.get() + amount);
        budget.record_peak();
        Ok(())
    }

    pub fn charge_members(&self, amount: usize) -> DecodeResult<()> {
        let budget = self.budget;
        budget.poll()?;
        charge(
            &budget.members,
            budget.limit_members,
            amount,
            |used, limit| DecodeLimit::Members { used, limit },
        )
    }

    pub fn charge_slots(&self, amount: usize) -> DecodeResult<()> {
        let budget = self.budget;
        budget.poll()?;
        charge(&budget.slots, budget.limit_slots, amount, |used, limit| {
            DecodeLimit::Slots { used, limit }
        })
    }

    pub fn allocation<T>(&self, count: usize) -> DecodeResult<()> {
        self.charge_bytes(bytes_of::<T>(count, self)?)
    }

    /// Replace a buffer this payer funds at `old` bytes by one of `new` bytes.
    /// Both are held while `grow` runs. The old bytes are given back once it
    /// succeeds, and the new ones if it fails.
    pub(crate) fn regrow(
        &self,
        old: usize,
        new: usize,
        grow: impl FnOnce() -> bool,
    ) -> DecodeResult<()> {
        self.charge_bytes(new)?;
        if !grow() {
            let used = self.used_bytes() as u64;
            let limit = self.limit_bytes() as u64;
            self.release(new);
            return Err(DecodeError::Limit(DecodeLimit::Bytes { used, limit }));
        }
        self.release(old);
        Ok(())
    }

    /// Make room for `additional` more items in a vector this payer funds,
    /// doubling its capacity so pushes stay amortised.
    pub fn reserve<T>(&self, vec: &mut Vec<T>, additional: usize) -> DecodeResult<()> {
        self.poll()?;
        if additional > vec.capacity() - vec.len() {
            let count = vec
                .len()
                .checked_add(additional)
                .ok_or_else(|| DecodeError::Limit(self.bytes_overflow()))?;
            let capacity = count.max(vec.capacity().saturating_mul(2));
            let old = bytes_of::<T>(vec.capacity(), self)?;
            self.regrow(old, bytes_of::<T>(capacity, self)?, || {
                vec.try_reserve_exact(capacity - vec.len()).is_ok()
            })?;
        }
        Ok(())
    }

    fn release(&self, amount: usize) {
        let budget = self.budget;
        let held = self.bytes.get();
        assert!(amount <= held, "a debit gives back only bytes it holds");
        self.bytes.set(held - amount);
        budget.bytes.set(budget.bytes.get() + amount);
    }
}

impl Drop for Debit<'_> {
    fn drop(&mut self) {
        self.release(self.bytes.get());
    }
}

fn bytes_of<T>(count: usize, debit: &Debit<'_>) -> DecodeResult<usize> {
    count
        .checked_mul(size_of::<T>())
        .ok_or_else(|| DecodeError::Limit(debit.bytes_overflow()))
}

fn charge(
    remaining: &Cell<usize>,
    limit: usize,
    amount: usize,
    make: impl FnOnce(u64, u64) -> DecodeLimit,
) -> DecodeResult<()> {
    let rem = remaining.get();
    let Some(next) = rem.checked_sub(amount) else {
        let used = (limit.saturating_sub(rem) as u64).saturating_add(amount as u64);
        return Err(DecodeError::Limit(make(used, limit as u64)));
    };
    remaining.set(next);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scratch_drop_and_refund_bound_live_working_set_and_report_usage() {
        let budget = DecodeBudget::new(DecodeLimits {
            bytes: 128,
            members: 4,
            slots: 8,
            depth: 3,
            deadline: None,
        });
        let held = budget.debit();
        held.charge_bytes(32).unwrap();
        assert_eq!(budget.used_bytes(), 32);

        // 100 sequential per-body scratch charges of 96 bytes each stay under the 128-byte cap.
        for _ in 0..100 {
            let scratch = held.scratch();
            scratch.charge_bytes(96).unwrap();
            assert_eq!(budget.used_bytes(), 128);
        }
        assert_eq!(budget.used_bytes(), 32);
        assert_eq!(budget.peak_bytes(), 128);

        // Explicit refund returns freed/deduplicated bytes without dropping the debit.
        held.refund(16);
        assert_eq!(held.held_bytes(), 16);
        assert_eq!(budget.used_bytes(), 16);

        // Exceeding bytes reports exact (used, limit) in Display.
        let err = held.charge_bytes(120).unwrap_err();
        assert_eq!(
            err,
            DecodeError::Limit(DecodeLimit::Bytes {
                used: 136,
                limit: 128,
            })
        );
        assert!(err.to_string().contains("used=136, limit=128"), "{err}");

        // Exceeding depth reports exact (used, limit).
        let err = held.check_depth(4).unwrap_err();
        assert_eq!(
            err,
            DecodeError::Limit(DecodeLimit::Depth { used: 4, limit: 3 })
        );
        assert!(err.to_string().contains("used=4, limit=3"), "{err}");
    }

    // 62743769: a listed decode bounds members and slots by the object's length, which a
    // deep value does not exceed, so its nesting stops at NESTING alone: a static value
    // nested one level deeper than the format allows is refused, not recursed into.
    #[test]
    fn listed_decode_refuses_a_static_nested_past_the_format() {
        use crate::static_data::{StaticValue, decode_value_object, encode_value_object};
        // The frame is depth 1 and each value one more, so `depth` reaches that decoder depth.
        let nested = |depth: usize| {
            let value = (2..depth).fold(StaticValue::Bits(7), |inner, _| StaticValue::Fields {
                case: None,
                fields: vec![inner],
            });
            encode_value_object(hirsel_core_ids::ContentHash::default(), &value)
        };
        let decode = |bytes: &[u8]| {
            decode_value_object(bytes, &DecodeBudget::listed(bytes.len()).debit()).map(|_| ())
        };
        decode(&nested(NESTING)).unwrap();
        assert_eq!(
            decode(&nested(NESTING + 1)),
            Err(DecodeError::Limit(DecodeLimit::Depth {
                used: NESTING as u64 + 1,
                limit: NESTING as u64,
            }))
        );
    }
}
