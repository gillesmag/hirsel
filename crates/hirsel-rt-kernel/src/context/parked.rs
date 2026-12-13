//! Custody of a helper's ABI state while its execution stack is empty.
use super::*;
use std::{
    cell::{Cell, OnceCell},
    mem::{self, ManuallyDrop},
    ptr,
    sync::Arc,
};

/// A stack-free helper owns its funding between worker turns. The next worker
/// installs it in its own aligned Context. The launch bindings come from the
/// spawn layout the helper pins, and the custody bits wait in its parked root.
/// Its owner settles parked custody with `abandon`; dropping never does.
pub struct HelperAbi {
    pub files: crate::unit::files::UnitFiles,
    current: std::cell::UnsafeCell<mem::MaybeUninit<Funding>>,
    primary: Cell<Option<causes::OwnedCell>>,
    steps: Cell<i64>,
}

/// Custody of a parked ABI. `HelperAbi::park` alone mints one, after it moves
/// the funding into the helper's slot, and `mount` or `abandon` consumes it.
/// Holding it is the proof that the slot holds funding no context owns, so it
/// is neither `Copy`, `Clone` nor `Default`.
#[must_use = "dropping parked custody leaks its funding"]
pub struct ParkedControl {
    allocation_custody: AllocationCustody,
    record_on_current: bool,
    cancel_requested: bool,
    // Only a helper with outstanding scope or cleanup state retains this storage.
    scopes: Option<Box<Scopes>>,
}

/// Which entry carries a parked context's allocations. It returns to the
/// context as the frozen `CONTEXT_ALLOCATION_CUSTODY` byte.
#[derive(Clone, Copy)]
enum AllocationCustody {
    /// Allocations charge the payer directly.
    Direct,
    /// Contained allocations use the entry that carries their exact charge.
    Contained,
}

impl AllocationCustody {
    fn of(byte: u8) -> Self {
        if byte == 0 {
            Self::Direct
        } else {
            Self::Contained
        }
    }

    fn byte(self) -> u8 {
        match self {
            Self::Direct => 0,
            Self::Contained => 1,
        }
    }
}

impl HelperAbi {
    /// # Safety
    /// The helper pins `launch` until it closes its files.
    pub unsafe fn new(launch: &HelperBindings) -> Self {
        Self {
            files: unsafe { crate::unit::files::UnitFiles::new(launch) },
            current: std::cell::UnsafeCell::new(mem::MaybeUninit::uninit()),
            primary: Cell::new(None),
            steps: Cell::new(0),
        }
    }

    /// Return ABI custody to the worker that claimed this Unit.
    /// # Safety
    /// `control` is the one `park` last returned for this ABI, and `launch`
    /// is the binding it was created with.
    pub unsafe fn mount(&self, control: ParkedControl, launch: &HelperBindings) -> Context {
        let custody = Custody {
            // SAFETY: park wrote this handle when it minted `control`, and
            // consuming `control` moves the handle out exactly once.
            current: unsafe { ptr::read(self.current.get().cast::<Funding>()) },
            steps: self.steps.get(),
            record_on_current: control.record_on_current,
            allocation_custody: control.allocation_custody,
            cancel_requested: control.cancel_requested,
            primary: self.primary.take(),
            scopes: control.scopes,
        };
        custody.mount(&self.files, launch)
    }

    /// # Safety
    /// The worker has detached its heap, and the helper pins every foreign
    /// binding and operation until the mounted context retires. The file slot
    /// also stays at its address through that context.
    pub unsafe fn park(&self, context: Context, launch: &HelperBindings) -> ParkedControl {
        let owner = unsafe { context.park(&self.files, launch) };
        // SAFETY: the claim owner holds no mounted custody, so this slot is vacant.
        unsafe { ptr::write(self.current.get().cast::<Funding>(), owner.current) };
        self.steps.set(owner.steps);
        self.primary.set(owner.primary);
        ParkedControl {
            allocation_custody: owner.allocation_custody,
            record_on_current: owner.record_on_current,
            cancel_requested: owner.cancel_requested,
            scopes: owner.scopes,
        }
    }

    /// Settle an abandoned parked ABI: close its files while its grants and
    /// loaded code still pin every registry close callback.
    /// # Safety
    /// As for `mount`. The last owner is abandoning this Unit.
    pub unsafe fn abandon(&self, control: ParkedControl, launch: &HelperBindings) {
        let mut context = unsafe { self.mount(control, launch) };
        unsafe { self.files.close(&mut context) };
    }
}

/// The launch bindings shared by sibling helper turns. The execution owns the
/// pointed-to host configuration through retirement of its last Unit.
pub struct HelperBindings {
    pub grants: Option<crate::unit::files::Grants>,
    pub keys: MapKeys,
    pub root_limit: u64,
    pub run: *const crate::process::Config,
    pub foreign: *const std::ffi::c_void,
    execution: *const crate::execution::Generation,
    make_heap: fn() -> Arc<crate::task_heap::Heap>,
}

// SAFETY: the snapshot only stores immutable words. Reading, comparing and
// dropping it never accesses the pointees. A dispatcher that installs them
// holds the execution and its grants through that helper's last guest turn.
unsafe impl Send for HelperBindings {}
unsafe impl Sync for HelperBindings {}

struct Custody {
    current: Funding,
    steps: i64,
    record_on_current: bool,
    allocation_custody: AllocationCustody,
    cancel_requested: bool,
    primary: Option<causes::OwnedCell>,
    // Only a helper with outstanding scope or cleanup state retains this storage.
    scopes: Option<Box<Scopes>>,
}

#[derive(Default)]
struct Scopes {
    site_owner: *const crate::cause_data::CauseData,
    record: Option<causes::RootRecord>,
    host_files: Option<crate::unit::files::HostFiles>,
    bindings: Option<Arc<HelperBindings>>,
    step_slice_tail: Option<u64>,
    cancel_shield: usize,
    finalizing: usize,
    bound_depth: usize,
    unwind_bounds: Option<fn(&mut Context)>,
    causes: causes::Causes,
    active_resource: *mut causes::Resource,
    step_bounds: steps::Bounds,
    step_ids: steps::Ids,
    #[cfg(feature = "testing")]
    step_observation: Option<steps::Observation>,
    regions: region::RegionCache,
    frame_lists: crate::frame_list::FrameLists,
    admitting: Option<(crate::funding::Payer, u64)>,
    contained: Option<crate::foreign::contained::TaskInstances>,
    root_refusal: *const crate::cause::Cause,
    glue: Vec<crate::glue::GlueEntry>,
    scratch: Option<std::ptr::NonNull<TaskScratch>>,
}

impl HelperBindings {
    fn matches(&self, context: &Context, root_limit: u64) -> bool {
        self.root_limit == root_limit
            && self.keys == context.map_keys()
            && self.execution == context.execution
            && self.run == context.run
            && self.foreign == context.foreign
            && std::ptr::fn_addr_eq(self.make_heap, context.make_heap)
    }
}

impl Context {
    pub fn helper_bindings(
        &self,
        root_limit: u64,
        grants: Option<crate::unit::files::Grants>,
        cached: Option<&Arc<HelperBindings>>,
    ) -> Arc<HelperBindings> {
        if let Some(owner) = cached
            && match (&grants, &owner.grants) {
                (Some(a), Some(b)) => Arc::ptr_eq(&a.0, &b.0),
                (None, None) => true,
                _ => false,
            }
            && owner.matches(self, root_limit)
        {
            return owner.clone();
        }
        Arc::new(HelperBindings {
            root_limit,
            grants,
            keys: self.map_keys(),
            execution: self.execution,
            run: self.run,
            foreign: self.foreign,
            make_heap: self.make_heap,
        })
    }

    /// # Safety
    /// Every guest activation has returned, the worker has detached its heap,
    /// and every remaining host operation borrows stable homes outside the ABI.
    /// The Unit pins `files`, the execution and any replacement host bindings
    /// until the returned context is mounted or dropped.
    unsafe fn park(
        self,
        files: &crate::unit::files::UnitFiles,
        launch: &HelperBindings,
    ) -> Custody {
        debug_assert!(self.events == 0 && !self.owns_heap && self.heap.get().is_none());
        debug_assert!(self.heap_heads.is_null() && !self.executable_entry);
        debug_assert!(self.activation.is_none() && !self.contained_active);
        let mut c = ManuallyDrop::new(self);
        let host_files = match c.host_files {
            crate::unit::files::HostFiles::Helper(slot) if ptr::eq(slot, files) => None,
            other => Some(other),
        };
        let bindings = (!launch.matches(&c, c.root_limit))
            .then(|| c.helper_bindings(c.root_limit, launch.grants.clone(), None));
        let step_slice_tail = (c.step_slice_tail != steps::SLICE).then_some(c.step_slice_tail);
        let (record_on_current, record) = match c.task_record.take() {
            Some(record) => match record.park(unsafe { c.current.payer() }) {
                Ok(()) => (true, None),
                Err(record) => (false, Some(record)),
            },
            None => (false, None),
        };
        let has_scopes = record.is_some()
            || !c.site_owner.is_null()
            || host_files.is_some()
            || bindings.is_some()
            || step_slice_tail.is_some()
            || c.cancel_shield != 0
            || c.finalizing != 0
            || c.bound_depth != 0
            || !c.causes.is_empty()
            || !c.active_resource.is_null()
            || !c.step_bounds.is_empty()
            || c.step_ids.has_remaining()
            || c.regions.initialized()
            || c.frame_lists.has_backing()
            || c.admitting.get().is_some()
            || c.contained.is_some()
            || !c.root_refusal.is_null()
            || c.glue.capacity() != 0
            || c.scratch.is_some();
        #[cfg(feature = "testing")]
        let has_scopes = has_scopes || c.step_observation.is_some();
        let scopes = has_scopes.then(|| {
            Box::new(Scopes {
                record,
                site_owner: c.site_owner,
                host_files,
                bindings,
                step_slice_tail,
                cancel_shield: c.cancel_shield,
                finalizing: c.finalizing,
                bound_depth: c.bound_depth,
                unwind_bounds: c.unwind_bounds,
                causes: mem::take(&mut c.causes),
                active_resource: c.active_resource,
                step_bounds: mem::take(&mut c.step_bounds),
                step_ids: mem::take(&mut c.step_ids),
                #[cfg(feature = "testing")]
                step_observation: c.step_observation.take(),
                regions: mem::take(&mut c.regions),
                frame_lists: mem::take(&mut c.frame_lists),
                admitting: c.admitting.take(),
                contained: c.contained.take(),
                root_refusal: c.root_refusal,
                glue: mem::take(&mut c.glue),
                scratch: c.scratch.take(),
            })
        });
        // An emptied nested bounds vector can still own backing.
        drop(mem::take(&mut c.step_bounds));
        Custody {
            // SAFETY: ManuallyDrop suppresses the old owner's retirement.
            // This is the single move of the non-optional funding handle.
            current: unsafe { ptr::read(&c.current) },
            steps: c.steps,
            record_on_current,
            allocation_custody: AllocationCustody::of(c.allocation_custody),
            cancel_requested: *c.cancel_requested.get_mut(),
            primary: c.primary.take(),
            scopes,
        }
    }
}

impl Custody {
    fn mount(self, files: &crate::unit::files::UnitFiles, launch: &HelperBindings) -> Context {
        let bindings = self
            .scopes
            .as_ref()
            .and_then(|s| s.bindings.as_deref())
            .unwrap_or(launch);
        let (map_hash_key, map_fast_salt, map_strong_key) = bindings.keys;
        let (execution, run, foreign, root_limit, make_heap) = (
            bindings.execution,
            bindings.run,
            bindings.foreign,
            bindings.root_limit,
            bindings.make_heap,
        );
        let scopes = self.scopes.map(|s| *s).unwrap_or_else(|| Scopes {
            // SAFETY: the Unit retains this generation through its last turn.
            frame_lists: crate::frame_list::FrameLists::new(
                unsafe { execution.as_ref() }.and_then(crate::execution::Generation::frame_charges),
            ),
            ..Default::default()
        });
        let task_record = if self.record_on_current {
            // SAFETY: park compared this exact slot before transferring its
            // charge. The unmounted funding handle has not been rebound.
            Some(unsafe { causes::RootRecord::remount(self.current.payer()) })
        } else {
            scopes.record
        };
        Context {
            current: self.current,
            events: 0,
            steps: self.steps,
            stack_limit: 0,
            map_fast_salt,
            heap_heads: ptr::null(),
            execution,
            map_hash_key,
            map_strong_key,
            site_owner: scopes.site_owner,
            allocation_custody: self.allocation_custody.byte(),
            run,
            stack_floor: 0,
            cancel_requested: AtomicBool::new(self.cancel_requested),
            owns_heap: false,
            cancel_shield: scopes.cancel_shield,
            finalizing: scopes.finalizing,
            bound_depth: scopes.bound_depth,
            limit_fast: ptr::null_mut(),
            unwind_bounds: scopes.unwind_bounds,
            primary: self.primary,
            causes: scopes.causes,
            task_record,
            active_resource: scopes.active_resource,
            host_files: scopes
                .host_files
                .unwrap_or(crate::unit::files::HostFiles::Helper(files)),
            step_bounds: scopes.step_bounds,
            step_ids: scopes.step_ids,
            #[cfg(feature = "testing")]
            step_observation: scopes.step_observation,
            step_slice_tail: scopes.step_slice_tail.unwrap_or(steps::SLICE),
            import_credit: None,
            contained_active: false,
            activation: None,
            contained_release: false,
            regions: scopes.regions,
            heap: OnceCell::new(),
            frame_lists: scopes.frame_lists,
            admitting: Cell::new(scopes.admitting),
            foreign,
            contained: scopes.contained,
            root_limit,
            executable_entry: false,
            root_refusal: scopes.root_refusal,
            glue: scopes.glue,
            make_heap,
            scratch: scopes.scratch,
        }
    }
}
