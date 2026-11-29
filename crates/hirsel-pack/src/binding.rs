//! Run a Place's private activation and read the binding table it returns (PACK-17).
//!
//! The table is Hirsel's value. This host holds its storage and reaches it only
//! through the three functions the image's directory names, so it never reads a
//! guest layout. A stopped execution does not return here: its worker run reports
//! the end.
use hirsel_code::Bindings;
use hirsel_mod::BindingCandidate;
use hirsel_rt_kernel::Context;
use std::alloc::Layout;
use std::mem::ManuallyDrop;
use std::ptr::NonNull;

type Activate = unsafe extern "C" fn(*mut Context, *mut u8, u64) -> u8;
type Fact = unsafe extern "C" fn(*mut Context, *mut u64, *const u8, u64, u64) -> u8;
type Release = unsafe extern "C" fn(*mut Context, *mut (), *mut u8) -> u8;

/// Why registration refused, as the Place's `RegisterError` names it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RegisterRefusal {
    Full,
    AlreadyRegistered,
    Bounds,
    RoomBounds,
    InvalidBinding,
    Diverged,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ActivationError {
    /// Registration ran and refused. The refused table is already released.
    Refused(RegisterRefusal),
    /// Hirsel code failed with this status; no table exists.
    Failed(u8),
    /// The table broke its contract: an adapter the directory does not list, or a
    /// fact outside its range.
    Contract,
    /// The directory's table layout cannot be allocated.
    Layout,
}

/// One registration, in the order the Place made it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BoundRow {
    pub key: Vec<u8>,
    /// The checked candidate this row's adapter descriptor names.
    pub candidate: BindingCandidate,
    /// The adapter's address and its capture's, both owned by the table.
    pub adapter: usize,
    pub capture: usize,
    pub bytes: u64,
    pub steps: u64,
}

/// A live binding table. It keeps its image installed and owns every capture.
/// [`BoundTable::release`] ends it; dropping it unreleased leaks the captures and
/// keeps the image, because releasing runs Hirsel code.
pub struct BoundTable {
    bindings: ManuallyDrop<Bindings>,
    storage: NonNull<u8>,
    layout: Layout,
}

// SAFETY: the table is `send` in Hirsel and this owner has the only reference.
unsafe impl Send for BoundTable {}

impl BoundTable {
    /// Run the activation under `n_place` bytes.
    ///
    /// # Safety
    /// `context` is the running worker's, in the pool of `bindings`' image.
    pub unsafe fn activate(
        bindings: Bindings,
        context: *mut Context,
        n_place: u64,
    ) -> Result<Self, ActivationError> {
        let layout = Layout::from_size_align(bindings.size, bindings.align)
            .map_err(|_| ActivationError::Layout)?;
        // SAFETY: the directory's table size is nonzero.
        let storage =
            NonNull::new(unsafe { std::alloc::alloc(layout) }).ok_or(ActivationError::Layout)?;
        // SAFETY: the loader checked the activation span, and the image is held.
        let activate: Activate = unsafe { std::mem::transmute(bindings.activator) };
        // SAFETY: the storage has the table's layout and the caller gave the context.
        let status = unsafe { activate(context, storage.as_ptr(), n_place) };
        if status != 0 {
            // SAFETY: a failed call initialized nothing in the storage.
            unsafe { std::alloc::dealloc(storage.as_ptr(), layout) };
            return Err(ActivationError::Failed(status));
        }
        let table = Self {
            bindings: ManuallyDrop::new(bindings),
            storage,
            layout,
        };
        // SAFETY: as above.
        let refused = match unsafe { table.fact(context, 0, 0) } {
            Ok(0) => return Ok(table),
            Ok(1) => Ok(RegisterRefusal::Full),
            Ok(2) => Ok(RegisterRefusal::AlreadyRegistered),
            Ok(3) => Ok(RegisterRefusal::Bounds),
            Ok(4) => Ok(RegisterRefusal::RoomBounds),
            Ok(5) => Ok(RegisterRefusal::InvalidBinding),
            Ok(6) => Ok(RegisterRefusal::Diverged),
            Ok(_) => Err(ActivationError::Contract),
            Err(error) => Err(error),
        };
        // SAFETY: as above.
        unsafe { table.release(context) }?;
        Err(refused.map_or_else(|error| error, ActivationError::Refused))
    }

    unsafe fn word(
        &self,
        context: *mut Context,
        function: usize,
        row: u64,
        argument: u64,
    ) -> Result<u64, ActivationError> {
        // SAFETY: the directory names this function and the image is held.
        let function: Fact = unsafe { std::mem::transmute(function) };
        let mut out = 0;
        // SAFETY: the table is live and viewed for the call.
        match unsafe { function(context, &mut out, self.storage.as_ptr(), row, argument) } {
            0 => Ok(out),
            status => Err(ActivationError::Failed(status)),
        }
    }

    unsafe fn fact(
        &self,
        context: *mut Context,
        row: u64,
        field: u64,
    ) -> Result<u64, ActivationError> {
        // SAFETY: the caller's.
        unsafe { self.word(context, self.bindings.fact, row, field) }
    }

    /// The registrations in order, each resolved to its checked candidate.
    ///
    /// # Safety
    /// As [`BoundTable::activate`].
    pub unsafe fn rows(&self, context: *mut Context) -> Result<Vec<BoundRow>, ActivationError> {
        // SAFETY: the caller's, for every call below.
        let count = unsafe { self.fact(context, 0, 1) }?;
        let mut rows = Vec::new();
        for row in 0..count {
            let fact = |field| unsafe { self.fact(context, row, field) };
            let (kind, descriptor, capture) = (fact(2)?, fact(3)?, fact(4)?);
            let (candidate, adapter) = self
                .bindings
                .candidate(descriptor as usize)
                .filter(|(candidate, _)| candidate.kind as u64 == kind)
                .ok_or(ActivationError::Contract)?;
            let length = fact(7)?;
            let mut key = Vec::new();
            for at in (0..length).step_by(8) {
                // SAFETY: the caller's.
                let word = unsafe { self.word(context, self.bindings.key, row, at) }?;
                let take = (length - at).min(8) as usize;
                key.extend_from_slice(&word.to_le_bytes()[..take]);
            }
            rows.push(BoundRow {
                key,
                candidate: *candidate,
                adapter,
                capture: capture as usize,
                bytes: fact(5)?,
                steps: fact(6)?,
            });
        }
        Ok(rows)
    }

    /// End the table: its captures are cleaned in Hirsel and its image is let go.
    ///
    /// # Safety
    /// As [`BoundTable::activate`]. No adapter call on this table's captures runs.
    pub unsafe fn release(mut self, context: *mut Context) -> Result<(), ActivationError> {
        // SAFETY: the directory names this function and the image is held.
        let release: Release = unsafe { std::mem::transmute(self.bindings.release) };
        let mut unit = ();
        // SAFETY: the table is live and this call takes it.
        let status = unsafe { release(context, &raw mut unit, self.storage.as_ptr()) };
        // SAFETY: the storage came from this layout, and nothing names it now.
        unsafe {
            std::alloc::dealloc(self.storage.as_ptr(), self.layout);
            ManuallyDrop::drop(&mut self.bindings);
        }
        match status {
            0 => Ok(()),
            status => Err(ActivationError::Failed(status)),
        }
    }
}
