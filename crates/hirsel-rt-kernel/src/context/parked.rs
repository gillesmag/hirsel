//! Custody of a helper's ABI state while its execution stack is empty.
use super::*;
use std::{
    cell::{Cell, OnceCell},
    mem::{self, ManuallyDrop},
    ptr,
};

/// A stack-free helper owns its funding and live native resources between
/// worker turns. The next worker installs these in its own aligned Context.
pub struct ParkedContext(Option<Custody>);

struct Custody {
    current: Funding,
    keys: std::sync::Arc<MapKeys>,
    steps: i64,
    step_slice_tail: u64,
    execution: *const crate::execution::Generation,
    site_owner: *const crate::cause_data::CauseData,
    allocation_custody: u8,
    run: *const crate::process::Config,
    foreign: *const std::ffi::c_void,
    host_files: crate::unit::files::HostFiles,
    make_heap: fn() -> std::sync::Arc<crate::task_heap::Heap>,
    root_limit: u64,
    cancel_requested: bool,
    primary: Option<causes::OwnedCell>,
    task_record: Option<block::Block>,
    scopes: Option<Box<Scopes>>,
}

/// Only a helper with outstanding scope or cleanup state retains this storage.
#[derive(Default)]
struct Scopes {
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
    glue: Vec<[u64; 4]>,
    scratch: Option<Box<TaskScratch>>,
}

impl Context {
    /// Siblings normally inherit one set of prepared hash keys. A changed
    /// host binding starts a new owner while parked siblings retain theirs.
    pub fn share_map_keys(
        &self,
        cached: &mut Option<std::sync::Arc<MapKeys>>,
    ) -> std::sync::Arc<MapKeys> {
        let keys = self.map_keys();
        if let Some(owner) = cached
            && **owner == keys
        {
            return owner.clone();
        }
        let owner = std::sync::Arc::new(keys);
        *cached = Some(owner.clone());
        owner
    }

    /// # Safety
    /// Every guest activation has returned, the worker has detached its heap,
    /// and every remaining host operation borrows stable homes outside the ABI.
    /// The Unit retains the execution, host files and foreign run.
    pub unsafe fn park(self, cached_keys: &mut Option<std::sync::Arc<MapKeys>>) -> ParkedContext {
        debug_assert!(self.events == 0 && !self.owns_heap && self.heap.get().is_none());
        debug_assert!(self.heap_heads.is_null() && !self.executable_entry);
        let mut c = ManuallyDrop::new(self);
        let has_scopes = c.cancel_shield != 0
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
        ParkedContext(Some(Custody {
            // SAFETY: ManuallyDrop suppresses the old owner's retirement.
            // This is the single move of the non-optional funding handle.
            current: unsafe { ptr::read(&c.current) },
            keys: c.share_map_keys(cached_keys),
            steps: c.steps,
            step_slice_tail: c.step_slice_tail,
            execution: c.execution,
            site_owner: c.site_owner,
            allocation_custody: c.allocation_custody,
            run: c.run,
            foreign: c.foreign,
            host_files: c.host_files,
            make_heap: c.make_heap,
            root_limit: c.root_limit,
            cancel_requested: *c.cancel_requested.get_mut(),
            primary: c.primary.take(),
            task_record: c.task_record.take(),
            scopes,
        }))
    }
}

impl Custody {
    fn mount(self) -> Context {
        let scopes = self.scopes.map(|s| *s).unwrap_or_else(|| Scopes {
            // SAFETY: the Unit retains this generation through its last turn.
            frame_lists: crate::frame_list::FrameLists::new(
                unsafe { self.execution.as_ref() }
                    .and_then(crate::execution::Generation::frame_charges),
            ),
            ..Default::default()
        });
        let (map_hash_key, map_fast_salt, map_strong_key) = *self.keys;
        Context {
            current: self.current,
            events: 0,
            steps: self.steps,
            stack_limit: 0,
            map_fast_salt,
            heap_heads: ptr::null(),
            execution: self.execution,
            map_hash_key,
            map_strong_key,
            site_owner: self.site_owner,
            allocation_custody: self.allocation_custody,
            run: self.run,
            stack_floor: 0,
            cancel_requested: AtomicBool::new(self.cancel_requested),
            owns_heap: false,
            cancel_shield: scopes.cancel_shield,
            finalizing: scopes.finalizing,
            bound_depth: scopes.bound_depth,
            unwind_bounds: scopes.unwind_bounds,
            primary: self.primary,
            causes: scopes.causes,
            task_record: self.task_record,
            active_resource: scopes.active_resource,
            host_files: self.host_files,
            step_bounds: scopes.step_bounds,
            step_ids: scopes.step_ids,
            #[cfg(feature = "testing")]
            step_observation: scopes.step_observation,
            step_slice_tail: self.step_slice_tail,
            regions: scopes.regions,
            heap: OnceCell::new(),
            frame_lists: scopes.frame_lists,
            admitting: Cell::new(scopes.admitting),
            foreign: self.foreign,
            contained: scopes.contained,
            root_limit: self.root_limit,
            executable_entry: false,
            root_refusal: scopes.root_refusal,
            glue: scopes.glue,
            make_heap: self.make_heap,
            scratch: scopes.scratch,
        }
    }
}

impl ParkedContext {
    pub fn mount(mut self) -> Context {
        self.0.take().expect("parked helper context").mount()
    }
}

impl Drop for ParkedContext {
    fn drop(&mut self) {
        if let Some(owner) = self.0.take() {
            // The normal Context destructor settles journals, nested limits
            // and resources in their required order on terminal abandonment.
            drop(owner.mount());
        }
    }
}
