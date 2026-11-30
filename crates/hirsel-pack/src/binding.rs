//! Run a Place's private activation and read the binding table it returns (PACK-17).
//!
//! The table is Hirsel's value. This host holds its storage and reaches it only
//! through the three functions the image's directory names, so it never reads a
//! guest layout. A stopped execution does not return here: its worker run reports
//! the end.
use hirsel_code::Bindings;
use hirsel_mod::{BindingCandidate, BindingOperation};
use hirsel_rt_kernel::Context;
use std::alloc::Layout;
use std::mem::ManuallyDrop;
use std::ptr::NonNull;
use std::sync::Arc;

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

/// Entry points resolved while the installation pins the image. Each write
/// member has the checked capture type of the registration's local member.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) enum Adapters {
    Compute(usize),
    Granted(usize),
    Query(usize),
    FencedAttempt(usize),
    Transact {
        local: usize,
        serve: usize,
        resume: usize,
        trigger: usize,
        attempt: usize,
    },
}

/// One registration, in the order the Place made it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BoundRow {
    pub key: Vec<u8>,
    /// The checked candidate this row's adapter descriptor names.
    pub candidate: BindingCandidate,
    /// The adapter's address and its capture's, both owned by the table.
    pub(super) adapters: Adapters,
    pub capture: usize,
    /// A query lends its registered Slots for this checkout.
    pub declarations: Option<std::num::NonZeroUsize>,
    pub bytes: u64,
    pub steps: u64,
}

/// Host-owned allocation for the guest value. The host keeps this owner outside
/// a contained fiber so a stop during activation or release cannot abandon it.
pub(crate) struct Storage {
    bindings: Arc<Bindings>,
    storage: NonNull<u8>,
    layout: Layout,
    pub(crate) live: bool,
}

// SAFETY: the table is send, and its owner serializes invocation and cleanup.
unsafe impl Send for Storage {}

impl Drop for Storage {
    fn drop(&mut self) {
        // SAFETY: the owner has joined every worker. On a stop, execution custody
        // reclaims abandoned guest allocations while this storage still pins the image.
        unsafe { std::alloc::dealloc(self.storage.as_ptr(), self.layout) };
    }
}

impl Storage {
    pub(crate) fn new(bindings: Arc<Bindings>) -> Result<Self, ActivationError> {
        let layout = Layout::from_size_align(bindings.size, bindings.align)
            .map_err(|_| ActivationError::Layout)?;
        // SAFETY: the directory's table size is nonzero.
        let storage =
            NonNull::new(unsafe { std::alloc::alloc(layout) }).ok_or(ActivationError::Layout)?;
        Ok(Self {
            bindings,
            storage,
            layout,
            live: false,
        })
    }

    pub(crate) fn table(&self) -> *mut u8 {
        self.storage.as_ptr()
    }

    pub(crate) unsafe fn initialize(
        &mut self,
        context: *mut Context,
        n_place: u64,
    ) -> Result<(), ActivationError> {
        // SAFETY: the loader resolved this private activation and allocated its result place.
        let activate: Activate = unsafe { std::mem::transmute(self.bindings.activator) };
        let status = unsafe { activate(context, self.storage.as_ptr(), n_place) };
        if status != 0 {
            return Err(ActivationError::Failed(status));
        }
        self.live = true;
        // SAFETY: the successful activation initialized the result.
        let refused = match unsafe { self.fact(context, 0, 0) }? {
            0 => return Ok(()),
            1 => RegisterRefusal::Full,
            2 => RegisterRefusal::AlreadyRegistered,
            3 => RegisterRefusal::Bounds,
            4 => RegisterRefusal::RoomBounds,
            5 => RegisterRefusal::InvalidBinding,
            6 => RegisterRefusal::Diverged,
            _ => return Err(ActivationError::Contract),
        };
        Err(ActivationError::Refused(refused))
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

    /// Whether registration owns state beyond the checked adapter rows.
    pub(crate) unsafe fn keeps_registry(
        &self,
        context: *mut Context,
    ) -> Result<bool, ActivationError> {
        match unsafe { self.fact(context, 0, 9) }? {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err(ActivationError::Contract),
        }
    }

    pub(crate) unsafe fn read_rows(
        &self,
        context: *mut Context,
        rows: &mut Vec<BoundRow>,
    ) -> Result<(), ActivationError> {
        // SAFETY: the owner supplies a running worker and holds the table for the entire read.
        let count = unsafe { self.fact(context, 0, 1) }?;
        for row in 0..count {
            let fact = |field| unsafe { self.fact(context, row, field) };
            let (kind, descriptor, capture) = (fact(2)?, fact(3)?, fact(4)?);
            let (candidate, adapter) = self
                .bindings
                .candidate(descriptor as usize)
                .filter(|(candidate, _)| candidate.operation.kind() as u64 == kind)
                .ok_or(ActivationError::Contract)?;
            let member = |field, operation| {
                let descriptor = fact(field)?;
                self.bindings
                    .candidate(descriptor as usize)
                    .filter(|(m, _)| {
                        m.operation == operation && m.capture_type == candidate.capture_type
                    })
                    .map(|(_, entry)| entry)
                    .ok_or(ActivationError::Contract)
            };
            use BindingOperation as Op;
            let adapters = match candidate.operation {
                Op::Compute => Adapters::Compute(adapter),
                Op::Granted => Adapters::Granted(adapter),
                Op::Query => Adapters::Query(adapter),
                Op::FencedAttempt => Adapters::FencedAttempt(adapter),
                Op::TransactLocal => Adapters::Transact {
                    local: adapter,
                    serve: member(10, Op::TransactServe)?,
                    resume: member(11, Op::TransactResume)?,
                    trigger: member(12, Op::TransactTrigger)?,
                    attempt: member(13, Op::TransactAttempt)?,
                },
                _ => return Err(ActivationError::Contract),
            };
            let length = fact(7)?;
            rows.push(BoundRow {
                key: Vec::new(),
                candidate: *candidate,
                adapters,
                capture: capture as usize,
                declarations: std::num::NonZeroUsize::new(fact(8)? as usize),
                bytes: fact(5)?,
                steps: fact(6)?,
            });
            let key = &mut rows.last_mut().unwrap().key;
            for at in (0..length).step_by(8) {
                // SAFETY: the initialized row owns its key through every read.
                let word = unsafe { self.word(context, self.bindings.key, row, at) }?;
                let take = (length - at).min(8) as usize;
                key.extend_from_slice(&word.to_le_bytes()[..take]);
            }
        }
        Ok(())
    }

    pub(crate) unsafe fn finish(&mut self, context: *mut Context) -> Result<(), ActivationError> {
        if !std::mem::take(&mut self.live) {
            return Ok(());
        }
        // SAFETY: the checked release takes this table from its only owner.
        let release: Release = unsafe { std::mem::transmute(self.bindings.release) };
        let mut unit = ();
        let status = unsafe { release(context, &raw mut unit, self.storage.as_ptr()) };
        match status {
            0 => Ok(()),
            status => Err(ActivationError::Failed(status)),
        }
    }
}

/// Low-level access for a host that already holds a running worker. The owner
/// must call release on that worker before its execution retires.
pub struct BoundTable(ManuallyDrop<Storage>);

impl BoundTable {
    /// # Safety
    /// The worker context belongs to the image pool and remains live through release.
    pub unsafe fn activate(
        bindings: Bindings,
        context: *mut Context,
        n_place: u64,
    ) -> Result<Self, ActivationError> {
        let mut table = Storage::new(Arc::new(bindings))?;
        if let Err(error) = unsafe { table.initialize(context, n_place) } {
            unsafe { table.finish(context) }?;
            return Err(error);
        }
        Ok(Self(ManuallyDrop::new(table)))
    }

    /// # Safety
    /// The worker and the table satisfy the activation contract.
    pub unsafe fn rows(&self, context: *mut Context) -> Result<Vec<BoundRow>, ActivationError> {
        let mut rows = Vec::new();
        unsafe { self.0.read_rows(context, &mut rows) }?;
        Ok(rows)
    }

    /// # Safety
    /// The worker owns the last borrow and no call is running on any capture.
    pub unsafe fn release(self, context: *mut Context) -> Result<(), ActivationError> {
        let mut table = ManuallyDrop::into_inner(self.0);
        unsafe { table.finish(context) }
    }
}
