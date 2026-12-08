use super::{Candidate, Code, EntryIndex, Image, Refusal, Shared, Signature, Stop};
use std::marker::PhantomData;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

#[cfg(test)]
#[path = "tests/worker.rs"]
mod tests;

/// Entry target stored in a slot or worker row: optional slab image pin (`None`
/// for process-lifetime statically linked entries) + entry code address.
type Raw = (Option<Arc<Image>>, usize);

struct Cell {
    shared: Arc<Shared>,
    version: AtomicU64,
    /// The slot's handles. Worker rows hold the cell without counting here.
    handles: AtomicUsize,
    current: Mutex<Option<Raw>>,
}

/// The version of a slot whose last handle is gone. No activation reaches it.
const CLOSED: u64 = u64::MAX;

/// One handle of a slot. Workers hold the cell and not this, so the last handle
/// to go closes the cell while their rows still name it. The count lives in the
/// cell, so a slot is one allocation.
struct Lease(Arc<Cell>);

impl Clone for Lease {
    fn clone(&self) -> Self {
        // A handle exists, so the count is nonzero and the cell is open.
        self.0.handles.fetch_add(1, Ordering::Relaxed);
        Self(self.0.clone())
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        if self.0.handles.fetch_sub(1, Ordering::Release) == 1 {
            std::sync::atomic::fence(Ordering::Acquire);
            self.0.close();
        }
    }
}

impl Lease {
    /// An empty version-0 slot of `shared`'s pool.
    fn new(shared: Arc<Shared>) -> Self {
        Self(Arc::new(Cell {
            shared,
            version: AtomicU64::new(0),
            handles: AtomicUsize::new(1),
            current: Mutex::new(None),
        }))
    }
}

impl Cell {
    /// Give up the slot's code and move its version to `CLOSED`, so every worker row
    /// for it is stale and goes at that worker's next park (PACK-6).
    fn close(&self) {
        let old = {
            let mut current = self.current.lock().unwrap();
            self.version.store(CLOSED, Ordering::Release);
            self.shared.updates.fetch_add(1, Ordering::Release);
            current.take()
        };
        let Some((Some(image), _)) = old else { return };
        {
            let mut retired = self.shared.retired.lock().unwrap();
            if image.slots.fetch_sub(1, Ordering::Relaxed) == 1 {
                image.retired.store(true, Ordering::Relaxed);
                retired.bytes += image.bytes;
            }
        }
        drop(image);
    }

    fn version(&self) -> u64 {
        self.version.load(Ordering::Acquire)
    }

    /// Check the version under the current lock, leaving room for `CLOSED`.
    fn next_version(&self, expected: u64) -> Result<u64, Stop> {
        let version = self.version.load(Ordering::Relaxed);
        if version != expected {
            return Err(Stop::Stale(version));
        }
        version
            .checked_add(1)
            .filter(|next| *next != CLOSED)
            .ok_or(Stop::Capacity)
    }

    /// Install `(image, entry)` at `expected` version. Checks pool identity
    /// before taking the slot lock or mutating state (PACK-14).
    fn activate(
        &self,
        expected: u64,
        image: Option<Arc<Image>>,
        entry: usize,
        reservation: Option<&mut u64>,
    ) -> Result<u64, Stop> {
        if let Some(ref img) = image
            && !Arc::ptr_eq(&img.shared, &self.shared)
        {
            return Err(Stop::WrongPool);
        }
        let old;
        let next_version;
        {
            let mut current = self.current.lock().unwrap();
            next_version = self.next_version(expected)?;
            let same = match (
                current.as_ref().and_then(|(h, _)| h.as_ref()),
                image.as_ref(),
            ) {
                (Some(held), Some(new)) => Arc::ptr_eq(held, new),
                (None, None) => true,
                _ => false,
            };
            if !same {
                let mut retired = self.shared.retired.lock().unwrap();
                let returns = image
                    .as_ref()
                    .is_some_and(|img| img.retired.load(Ordering::Relaxed));
                let new_bytes = image.as_ref().map_or(0, |img| img.bytes);
                let leaves = current
                    .as_ref()
                    .and_then(|(held, _)| held.as_ref())
                    .filter(|held| held.slots.load(Ordering::Relaxed) == 1);
                let after = retired.bytes - if returns { new_bytes } else { 0 }
                    + leaves.map_or(0, |held| held.bytes);
                if let Some(reserved) = reservation {
                    // A concurrent slot close can increase retired bytes after Stage.
                    // Publish consumes its reservation even if the pool is now over budget.
                    retired.reserved -= std::mem::take(reserved);
                } else if leaves.is_some()
                    && after.saturating_add(retired.reserved) > self.shared.config.retired_bytes
                {
                    return Err(Stop::Capacity);
                }
                if let Some(ref new) = image {
                    new.slots.fetch_add(1, Ordering::Relaxed);
                    new.retired.store(false, Ordering::Relaxed);
                }
                if let Some((Some(held), _)) = &*current {
                    held.slots.fetch_sub(1, Ordering::Relaxed);
                }
                if let Some(held) = leaves {
                    held.retired.store(true, Ordering::Relaxed);
                }
                retired.bytes = after;
            }
            old = current.replace((image, entry));
            self.version.store(next_version, Ordering::Release);
            self.shared.updates.fetch_add(1, Ordering::Release);
        }
        // The old code's count is given up outside every lock.
        drop(old);
        Ok(next_version)
    }
}

/// A shared `(version, Code)` that workers dispatch through (PACK-6).
pub struct Slot<F> {
    lease: Lease,
    callable: PhantomData<fn() -> F>,
}

impl<F> Clone for Slot<F> {
    fn clone(&self) -> Self {
        Self {
            lease: self.lease.clone(),
            callable: PhantomData,
        }
    }
}

/// A launch's selected native adapters in Runner registration order. A release
/// with a canonical order can activate any number of slots from this one value.
#[derive(Clone)]
pub struct Registered<F> {
    code: Code<F>,
    order: RegistrationOrder,
}

/// Consecutive ordinals borrow the image's own entry order. Only a selection
/// with gaps, repeats or reversals needs a separate array of indices.
#[derive(Clone)]
enum RegistrationOrder {
    Empty,
    Image { first: u32, last: u32 },
    Selected(Arc<[u32]>),
}

impl RegistrationOrder {
    fn new(mut indices: impl Iterator<Item = Result<u32, Refusal>>) -> Result<Self, Refusal> {
        let Some(first) = indices.next().transpose()? else {
            return Ok(Self::Empty);
        };
        let mut last = first;
        while let Some(index) = indices.next().transpose()? {
            if Some(index) != last.checked_add(1) {
                let selected = (first..=last)
                    .map(Ok)
                    .chain([Ok(index)])
                    .chain(indices)
                    .collect::<Result<_, _>>()?;
                return Ok(Self::Selected(selected));
            }
            last = index;
        }
        Ok(Self::Image { first, last })
    }

    fn get(&self, ordinal: usize) -> Option<u32> {
        match self {
            Self::Empty => None,
            Self::Image { first, last } => {
                let index = first.checked_add(u32::try_from(ordinal).ok()?)?;
                (index <= *last).then_some(index)
            }
            Self::Selected(indices) => indices.get(ordinal).copied(),
        }
    }
}

impl<F> Code<F> {
    fn candidate_index(&self, candidate: &Candidate) -> Result<u32, Refusal> {
        if !std::ptr::eq(candidate.image.as_ptr(), Arc::as_ptr(&self.image)) {
            return Err(Refusal::NoEntry);
        }
        u32::try_from(candidate.index).map_err(|_| Refusal::Capacity)
    }

    /// Bind the installer-selected rows to this realization before activation.
    /// Several distinct routes can use one executable with different bindings.
    pub fn register<'a>(
        &self,
        candidates: impl IntoIterator<Item = &'a Candidate>,
    ) -> Result<Registered<F>, Refusal> {
        let indices = candidates.into_iter().map(|c| self.candidate_index(c));
        Ok(Registered {
            code: self.clone(),
            order: RegistrationOrder::new(indices)?,
        })
    }
}

impl<F> Registered<F> {
    /// Compare this launch's observed selection with the release's canonical
    /// order. Even a sparse canonical selection shares its index array. On a
    /// difference, retain exactly the launch's selected ordinals.
    pub fn rebind<'a>(
        &self,
        candidates: impl IntoIterator<Item = &'a Candidate>,
    ) -> Result<Self, Refusal> {
        let mut selected = candidates.into_iter().map(|c| self.code.candidate_index(c));
        let mut matched = 0;
        let order = loop {
            let observed = selected.next().transpose()?;
            if self.order.get(matched) != observed {
                let prefix = (0..matched).map(|at| Ok(self.order.get(at).unwrap()));
                break RegistrationOrder::new(prefix.chain(observed.map(Ok)).chain(selected))?;
            }
            if observed.is_none() {
                break self.order.clone();
            }
            matched += 1;
        };
        Ok(Self {
            code: self.code.clone(),
            order,
        })
    }
}

impl<F: Signature> Slot<F> {
    pub(super) fn new(shared: Arc<Shared>) -> Self {
        Self {
            lease: Lease::new(shared),
            callable: PhantomData,
        }
    }

    pub fn version(&self) -> u64 {
        self.lease.0.version()
    }

    /// Publish a complete installation and issue dispatch permission for exactly
    /// the version selected under the activation lock.
    pub fn activate_checkout(
        &self,
        expected: u64,
        registration: &Registered<F>,
    ) -> Result<Checkout, Stop> {
        let version = self.activate(expected, registration.code.clone())?;
        Ok(Checkout {
            lease: self.lease.clone(),
            version,
            order: registration.order.clone(),
        })
    }

    /// Store `code` when the slot is at version `expected`, and return the new version.
    /// It waits for no call, worker or unit that still uses the old code.
    pub fn activate(&self, expected: u64, code: Code<F>) -> Result<u64, Stop> {
        self.lease
            .0
            .activate(expected, Some(code.image), code.entry, None)
    }
}

/// Dispatch permission for one activation. Its holder can neither replace the
/// slot nor use bindings from a previous activation of the same image.
#[derive(Clone)]
pub struct Checkout {
    lease: Lease,
    version: u64,
    order: RegistrationOrder,
}

impl Checkout {
    pub fn version(&self) -> u64 {
        self.version
    }
}

/// Installation authority for activation-only images. The worker borrows their
/// generation to call a bound adapter. The activation address is never callable
/// through a public Code or RawSlot. A clone is another handle of the same slot.
#[derive(Clone)]
pub struct BindingSlot {
    lease: Lease,
}

impl BindingSlot {
    pub fn new(loader: &super::Loader) -> Self {
        Self {
            lease: Lease::new(loader.0.clone()),
        }
    }

    /// Keep a running factory's bindings installed independently of its dispatch slot.
    pub fn serving(bindings: &super::Bindings) -> Result<Self, Stop> {
        let slot = Self {
            lease: Lease::new(bindings.image().0.shared.clone()),
        };
        slot.stage(0, bindings)?.publish()?;
        Ok(slot)
    }

    pub fn owns(&self, checkout: &Checkout) -> bool {
        Arc::ptr_eq(&self.lease.0, &checkout.lease.0)
    }

    /// Reserve the outgoing image's bytes before the host stages a durable activation.
    /// The full image can retire even if another slot holds it when staging begins.
    pub fn stage(
        &self,
        expected: u64,
        bindings: &super::Bindings,
    ) -> Result<BindingPublication, Stop> {
        let cell = &self.lease.0;
        let image = &bindings.image().0;
        if !Arc::ptr_eq(&cell.shared, &image.shared) {
            return Err(Stop::WrongPool);
        }
        if expected != 0 {
            let _ = super::Loader(cell.shared.clone()).reclaim();
        }
        let current = cell.current.lock().unwrap();
        cell.next_version(expected)?;
        let bytes = current
            .as_ref()
            .and_then(|(held, _)| held.as_ref())
            .filter(|held| !Arc::ptr_eq(held, image))
            .map_or(0, |held| held.bytes);
        if bytes != 0 {
            let mut retired = cell.shared.retired.lock().unwrap();
            let available = cell
                .shared
                .config
                .retired_bytes
                .saturating_sub(retired.bytes)
                .saturating_sub(retired.reserved);
            if bytes > available {
                return Err(Stop::Capacity);
            }
            retired.reserved += bytes;
        }
        Ok(BindingPublication {
            lease: self.lease.clone(),
            expected,
            image: image.clone(),
            entry: bindings.activator(),
            reserved: bytes,
        })
    }
}

/// A checked binding switch and its retirement reservation. Dropping it
/// releases the reservation without changing the slot.
pub struct BindingPublication {
    lease: Lease,
    expected: u64,
    image: Arc<Image>,
    entry: usize,
    reserved: u64,
}

impl BindingPublication {
    pub fn publish(mut self) -> Result<Checkout, Stop> {
        let version = self.lease.0.activate(
            self.expected,
            Some(self.image.clone()),
            self.entry,
            Some(&mut self.reserved),
        )?;
        Ok(Checkout {
            lease: self.lease.clone(),
            version,
            order: RegistrationOrder::Empty,
        })
    }
}

impl Drop for BindingPublication {
    fn drop(&mut self) {
        if self.reserved != 0 {
            self.lease.0.shared.retired.lock().unwrap().reserved -= self.reserved;
        }
    }
}

/// Untyped slot handle for the runtime bridge (`CodeSlot[F]`, PACK-14).
#[derive(Clone)]
pub struct RawSlot {
    lease: Lease,
}

impl RawSlot {
    pub(super) fn new(shared: Arc<Shared>) -> Self {
        Self {
            lease: Lease::new(shared),
        }
    }

    pub fn version(&self) -> u64 {
        self.lease.0.version()
    }

    pub fn activate(&self, expected: u64, code: &super::RawCode) -> Result<u64, Stop> {
        self.lease
            .0
            .activate(expected, code.image.clone(), code.entry, None)
    }

    /// Check whether this slot belongs to `loader`'s pool.
    pub fn same_pool(&self, loader: &super::Loader) -> bool {
        Arc::ptr_eq(&self.lease.0.shared, &loader.0)
    }
}

/// Owning pin on a loaded image generation, used when a parked continuation
/// leaves worker custody or a Unit owns its generation through end publication.
#[derive(Clone)]
pub struct CodePin(pub(super) Option<Arc<Image>>);

impl CodePin {
    pub const fn static_pin() -> Self {
        Self(None)
    }
}

/// Token tracking one in-flight worker borrow from `begin_dispatch` to `end_dispatch`.
pub struct BorrowToken {
    worker: u64,
    kind: BorrowKind,
}

enum BorrowKind {
    /// Borrowed from worker-private row `index` (zero shared-line writes on hit).
    Row(usize),
    /// All worker rows were pinned by nested calls; this call holds its own pin.
    Owned(Option<Arc<Image>>),
    /// Promoted to a continuation's `CodePin` before leaving worker custody.
    Promoted,
}

struct Row {
    cell: Arc<Cell>,
    version: u64,
    code: Raw,
    used: u64,
    /// Worker-private count of active calls borrowing this row. Never written by
    /// another thread. Blocks eviction, in-place refresh, and `park` while > 0.
    borrows: u32,
}

/// One worker's private table of the code it dispatches to (PACK-6, PACK-14).
pub struct Worker {
    shared: Arc<Shared>,
    id: u64,
    rows: Vec<Option<Row>>,
    clock: u64,
    seen: u64,
}

impl Worker {
    pub const ROWS: usize = 64;

    pub(super) fn new(shared: Arc<Shared>) -> Self {
        static NEXT_WORKER: AtomicU64 = AtomicU64::new(1);
        // The worker can move, and a token can outlive it. Never reuse an ID.
        let id = NEXT_WORKER
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |id| id.checked_add(1))
            .expect("worker ID exhausted");
        Self {
            shared,
            id,
            rows: Vec::with_capacity(Self::ROWS),
            clock: 0,
            seen: 0,
        }
    }

    fn token(&self, kind: BorrowKind) -> BorrowToken {
        BorrowToken {
            worker: self.id,
            kind,
        }
    }

    fn assert_owns(&self, token: &BorrowToken) {
        assert!(
            token.worker == self.id || matches!(token.kind, BorrowKind::Promoted),
            "dispatch token belongs to another worker"
        );
    }

    /// Begin a dispatch through `cell`, borrowing a worker-owned generation on hit
    /// with a single version load and zero shared-line writes or refcount increments.
    /// Returns `None` if the slot is empty.
    fn begin_cell(&mut self, cell: &Arc<Cell>) -> Option<(usize, u64, BorrowToken)> {
        let updates = self.shared.updates.load(Ordering::Relaxed);
        if updates != self.seen {
            self.seen = updates;
            self.drop_unborrowed(|row| row.cell.version.load(Ordering::Relaxed) != row.version);
        }
        self.clock += 1;
        let version = cell.version.load(Ordering::Acquire);
        if let Some(at) = self.rows.iter().position(|slot| {
            slot.as_ref()
                .is_some_and(|row| Arc::ptr_eq(&row.cell, cell) && row.version == version)
        }) {
            let row = self.rows[at].as_mut().unwrap();
            row.used = self.clock;
            row.borrows = row.borrows.checked_add(1).expect("worker borrow overflow");
            return Some((row.code.1, version, self.token(BorrowKind::Row(at))));
        }
        // Miss: acquire entry and version together under the slot lock.
        let (version, code) = {
            let current = cell.current.lock().unwrap();
            (cell.version.load(Ordering::Relaxed), current.clone()?)
        };
        let entry = code.1;
        let new_row = Row {
            cell: cell.clone(),
            version,
            code,
            used: self.clock,
            borrows: 1,
        };
        // Prefer replacing an unborrowed row for the same slot, then an empty slot,
        // then the LRU unborrowed row. Never overwrite or evict a borrowed row.
        if let Some(at) = self.rows.iter().position(|slot| {
            slot.as_ref()
                .is_some_and(|row| Arc::ptr_eq(&row.cell, cell) && row.borrows == 0)
        }) {
            self.rows[at] = Some(new_row);
            return Some((entry, version, self.token(BorrowKind::Row(at))));
        }
        if let Some(at) = self.rows.iter().position(Option::is_none) {
            self.rows[at] = Some(new_row);
            return Some((entry, version, self.token(BorrowKind::Row(at))));
        }
        if self.rows.len() < Self::ROWS {
            let at = self.rows.len();
            self.rows.push(Some(new_row));
            return Some((entry, version, self.token(BorrowKind::Row(at))));
        }
        if let Some(least) = self
            .rows
            .iter()
            .enumerate()
            .filter_map(|(i, slot)| {
                slot.as_ref()
                    .filter(|r| r.borrows == 0)
                    .map(|r| (i, r.used))
            })
            .min_by_key(|&(_, used)| used)
            .map(|(i, _)| i)
        {
            self.rows[least] = Some(new_row);
            return Some((entry, version, self.token(BorrowKind::Row(least))));
        }
        // All 64 rows are concurrently borrowed by nested calls: hold an owned pin.
        Some((
            entry,
            version,
            self.token(BorrowKind::Owned(new_row.code.0)),
        ))
    }

    /// Begin a dispatch through an untyped `RawSlot`.
    pub fn begin_dispatch(&mut self, slot: &RawSlot) -> Option<(usize, BorrowToken)> {
        self.begin_cell(&slot.lease.0)
            .map(|(entry, _, token)| (entry, token))
    }

    /// Release one dispatch borrow on return or unwind.
    /// Panics if an active token belongs to another worker.
    pub fn end_dispatch(&mut self, token: BorrowToken) {
        self.assert_owns(&token);
        match token.kind {
            BorrowKind::Row(at) => self.release_row(at, |_| ()),
            BorrowKind::Owned(image) => drop(image),
            BorrowKind::Promoted => {}
        }
    }

    /// Promote an active borrow into an owning [`CodePin`] before its activation
    /// leaves worker custody (suspension / worker migration). After this returns,
    /// the worker may freely evict or drop the row.
    /// Panics if an active token belongs to another worker.
    pub fn promote(&mut self, token: &mut BorrowToken) -> CodePin {
        self.assert_owns(token);
        let pin = match &mut token.kind {
            BorrowKind::Row(at) => self.release_row(*at, |row| CodePin(row.code.0.clone())),
            BorrowKind::Owned(image) => CodePin(image.take()),
            BorrowKind::Promoted => CodePin::static_pin(),
        };
        token.kind = BorrowKind::Promoted;
        pin
    }

    fn release_row<R>(&mut self, at: usize, keep: impl FnOnce(&Row) -> R) -> R {
        let slot = &mut self.rows[at];
        let row = slot.as_mut().expect("borrowed worker row");
        row.borrows = row.borrows.checked_sub(1).expect("worker borrow underflow");
        let kept = keep(row);
        if row.borrows == 0 && row.cell.version.load(Ordering::Relaxed) != row.version {
            *slot = None;
        }
        kept
    }

    /// Call `with` on the slot's current entry, or return `None` for an empty slot. A
    /// hit reads the slot's version and writes nothing another thread reads.
    pub fn dispatch<F: Signature, R>(
        &mut self,
        slot: &Slot<F>,
        with: impl FnOnce(F) -> R,
    ) -> Option<R> {
        self.with_borrow(&slot.lease.0, |entry, _, _, _| {
            // SAFETY: the slot admits only F and the worker pins its generation through with.
            with(unsafe { std::mem::transmute_copy(&entry) })
        })
    }

    /// Call a registration selected from the slot's installation. A replacement
    /// cannot pair an ordinal resolved in the old directory with text in the new one.
    pub fn dispatch_entry<F: Signature, R>(
        &mut self,
        checkout: &Checkout,
        ordinal: usize,
        selection: &EntryIndex<F>,
        with: impl FnOnce(F) -> R,
    ) -> Result<Option<R>, Refusal> {
        const { assert!(size_of::<F>() == size_of::<usize>()) };
        self.with_registration(checkout, ordinal, |image, index| {
            let candidate = selection.candidate();
            if !std::ptr::eq(image, candidate.image.as_ptr()) || index != candidate.index {
                return Err(Refusal::NoEntry);
            }
            let (entry, _) = image.addresses(index);
            // SAFETY: resolve checked F on this installation, pinned through the call.
            Ok(with(unsafe { std::mem::transmute_copy(&entry) }))
        })
    }

    /// Invoke the entry selected at this checkout's registration ordinal. The caller
    /// needs only the expected callable type, including its waits effect.
    pub fn dispatch_registered<F: Signature, R>(
        &mut self,
        checkout: &Checkout,
        ordinal: usize,
        with: impl FnOnce(F) -> R,
    ) -> Result<Option<R>, Refusal> {
        const { assert!(size_of::<F>() == size_of::<usize>()) };
        self.with_registration(checkout, ordinal, |image, index| {
            let (digest, waits) = match &image.entries {
                super::ImageEntries::Native { entries, .. } => {
                    let row = &entries[index];
                    (row.signature, row.waits)
                }
                super::ImageEntries::Prelinked(entries) => {
                    (entries[index].signature, entries[index].waits)
                }
            };
            if (digest, waits) != (F::DIGEST, F::WAITS) {
                return Err(Refusal::NoEntry);
            }
            let (entry, _) = image.addresses(index);
            // SAFETY: the selected row has F's checked signature. Its worker pin
            // covers execution and failure cleanup, including concurrent replacement.
            Ok(with(unsafe { std::mem::transmute_copy(&entry) }))
        })
    }

    /// Keep the generation current at entry pinned through the whole invocation.
    pub fn with_checkout<R>(
        &mut self,
        checkout: &Checkout,
        invoke: impl FnOnce() -> R,
    ) -> Result<Option<R>, Refusal> {
        self.with_image(checkout, |_| Ok(invoke()))
    }

    fn with_registration<R>(
        &mut self,
        checkout: &Checkout,
        ordinal: usize,
        with: impl FnOnce(&Image, usize) -> Result<R, Refusal>,
    ) -> Result<Option<R>, Refusal> {
        self.with_image(checkout, |image| {
            let index = checkout.order.get(ordinal).ok_or(Refusal::NoEntry)?;
            with(image, index as usize)
        })
    }

    fn with_image<R>(
        &mut self,
        checkout: &Checkout,
        with: impl FnOnce(&Image) -> Result<R, Refusal>,
    ) -> Result<Option<R>, Refusal> {
        if !Arc::ptr_eq(&self.shared, &checkout.lease.0.shared) {
            return Err(Refusal::NotAdmitted);
        }
        self.with_borrow(&checkout.lease.0, |_, version, worker, token| {
            if version != checkout.version {
                return Err(Refusal::NoEntry);
            }
            let image = match &token.kind {
                BorrowKind::Row(at) => worker.rows[*at]
                    .as_ref()
                    .and_then(|row| row.code.0.as_deref()),
                BorrowKind::Owned(image) => image.as_deref(),
                BorrowKind::Promoted => None,
            }
            .ok_or(Refusal::NoEntry)?;
            with(image)
        })
        .transpose()
    }

    fn with_borrow<R>(
        &mut self,
        cell: &Arc<Cell>,
        with: impl FnOnce(usize, u64, &Self, &BorrowToken) -> R,
    ) -> Option<R> {
        let (entry, version, token) = self.begin_cell(cell)?;
        struct Guard<'a> {
            worker: &'a mut Worker,
            token: Option<BorrowToken>,
        }
        impl Drop for Guard<'_> {
            fn drop(&mut self) {
                if let Some(token) = self.token.take() {
                    self.worker.end_dispatch(token);
                }
            }
        }
        let guard = Guard {
            worker: self,
            token: Some(token),
        };
        Some(with(
            entry,
            version,
            guard.worker,
            guard.token.as_ref().unwrap(),
        ))
    }

    /// Release idle pins before sleeping. A slot can retire after the worker
    /// parks, with no subsequent dispatch to observe its new version.
    pub fn park(&mut self) {
        self.drop_unborrowed(|_| true);
    }

    fn drop_unborrowed(&mut self, evict: impl Fn(&Row) -> bool) {
        for slot in &mut self.rows {
            if slot
                .as_ref()
                .is_some_and(|row| row.borrows == 0 && evict(row))
            {
                *slot = None;
            }
        }
    }

    /// Whether any row in this worker table currently has an active borrow.
    pub fn active_borrows(&self) -> u32 {
        self.rows
            .iter()
            .filter_map(|s| s.as_ref())
            .map(|r| r.borrows)
            .sum()
    }
}
