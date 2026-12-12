//! A pack host's install and invocation boundary for Runner Places.
use crate::binding::{Adapters, Storage};
pub use crate::runner_call::{RunnerCall, RunnerOperands, WriteOperands};
use crate::{
    ActivationError, BoundRow,
    bound_worker::{self, FrozenCaptures, RunError},
};
use hirsel_code::{BindingPublication, BindingSlot, Bindings, Checkout, Loader, Refusal, Worker};
use hirsel_core_ids::module_build::ExportSelection;
use hirsel_mod::{BindingCandidate, RegistrationKind, ServingRecipe};
use hirsel_rt_host::entry::ServingExecution as _;
use hirsel_rt_host::runner_bindings::{RegistrationLease, StageRefusal, StagedRegistration};
use hirsel_rt_kernel::run_stop::{ContainedWorker, DormantExecution, Execution};
use std::sync::{Arc, Mutex, Weak};

/// The launch words of a Place served from the module `digest` names. Its entry
/// is the admitted serving factory, so that factory's revision is the launch's
/// revision, and the host names the registration allowance.
pub fn serving_launch(
    recipe: &ServingRecipe,
    digest: [u8; 32],
    target: &str,
    n_place: u64,
) -> hirsel_core_ids::launch::Metadata {
    hirsel_core_ids::launch::Metadata::embedded(Some(digest), target, n_place, false)
        .with_launch_identity(Some(recipe.factory.revision.0), true)
}

/// A pool's last published registration, without its captures or a pin on
/// either its directory or its code. A miss always takes ordinary registration.
#[derive(Default)]
pub struct PreparedRoutes(Weak<Routes>);

/// A checked registration root and its private candidates, shared by every
/// Place installed from these admitted bytes.
pub struct PackedImage {
    bindings: Arc<Bindings>,
    // The runtime's handle for the installer's pool, where every Place of this image runs.
    pool: u64,
    routes: Mutex<Vec<Weak<Routes>>>,
}

impl PackedImage {
    pub fn open(
        installer: &hirsel_code::ServingInstaller,
        recipe: &ServingRecipe,
        source: &(impl hirsel_mod::Source + ?Sized),
        assembly_digest: hirsel_core_ids::ContentHash,
    ) -> Result<Self, Refusal> {
        let pool = crate::loader_handle(installer.loader())
            .ok_or(Refusal::Mismatch("unregistered pool"))?;
        let installed = installer.install_place(recipe, source, assembly_digest)?;
        Ok(Self {
            bindings: installed.bindings().clone(),
            pool,
            routes: Mutex::default(),
        })
    }

    /// The image of `assembly_digest` from the binding directory a live generation
    /// of this pool holds for exactly `recipe`, without reading the module. `None`
    /// when no generation holds one; [`Self::open`] then installs cold.
    pub fn live(
        installer: &hirsel_code::ServingInstaller,
        recipe: &ServingRecipe,
        assembly_digest: hirsel_core_ids::ContentHash,
    ) -> Result<Option<Self>, Refusal> {
        let pool = crate::loader_handle(installer.loader())
            .ok_or(Refusal::Mismatch("unregistered pool"))?;
        Ok(installer
            .live_place(recipe, assembly_digest)?
            .map(|installed| Self {
                bindings: installed.bindings().clone(),
                pool,
                routes: Mutex::default(),
            }))
    }

    pub fn registration(&self) -> &ExportSelection {
        self.bindings.registration()
    }

    /// Seed a fresh live-image handle before registration. A digest alone
    /// cannot authorize reuse across pools, retirement or a new installation.
    pub fn prestage(&mut self, prepared: &PreparedRoutes, n_place: u64, limit: u64) {
        if let Some(routes) = prepared.0.upgrade()
            && Arc::ptr_eq(&routes.image, &self.bindings)
            && routes.n_place == n_place
            && routes.limit == limit
        {
            self.routes.get_mut().unwrap().push(prepared.0.clone());
        }
    }

    fn routes(&self, entries: Vec<Entry>, n_place: u64, limit: u64) -> Arc<Routes> {
        let mut held = self.routes.lock().unwrap();
        held.retain(|r| r.strong_count() != 0);
        if let Some(routes) = held
            .iter()
            .filter_map(Weak::upgrade)
            .find(|r| r.entries == entries && r.n_place == n_place && r.limit == limit)
        {
            return routes;
        }
        let mut by_key: Vec<_> = (0..entries.len()).collect();
        by_key.sort_unstable_by(|&a, &b| entries[a].key.cmp(&entries[b].key));
        let routes = Arc::new(Routes {
            entries,
            by_key,
            image: self.bindings.clone(),
            n_place,
            limit,
        });
        held.push(Arc::downgrade(&routes));
        routes
    }
}

/// The rows of one registration as shared entries and this table's captures.
/// `copied` rows take their captures from a host copy at the entry's offset.
fn entries(rows: Vec<BoundRow>, copied: bool) -> (Vec<Entry>, Box<[Capture]>) {
    let mut entries = Vec::with_capacity(rows.len());
    let mut captures = Vec::with_capacity(rows.len());
    let mut offset = 0;
    for row in rows {
        let capture_offset = offset;
        if copied {
            // FrozenCaptures has already checked the total of these slot sizes.
            offset += row.candidate.size as usize + row.candidate.align as usize - 1;
        }
        captures.push(Capture {
            address: row.capture,
            declarations: row.declarations,
        });
        entries.push(Entry {
            capture_offset,
            key: row.key,
            candidate: row.candidate,
            adapters: row.adapters,
            bytes: row.bytes,
            steps: row.steps,
        });
    }
    (entries, captures.into())
}

/// An immutable row in the activation's registration order.
#[derive(Eq, PartialEq)]
pub struct Entry {
    capture_offset: usize,
    pub key: Vec<u8>,
    pub candidate: BindingCandidate,
    pub bytes: u64,
    pub steps: u64,
    pub(super) adapters: Adapters,
}

#[derive(Clone, Copy)]
pub(super) struct Capture {
    pub(super) address: usize,
    pub(super) declarations: Option<std::num::NonZeroUsize>,
}

struct Routes {
    entries: Vec<Entry>,
    by_key: Vec<usize>,
    // Descriptor words in plain captures also borrow the installed image.
    image: Arc<Bindings>,
    // What registered these rows. A dormant handoff Place registers again with them at wake.
    n_place: u64,
    limit: u64,
}

impl From<std::io::Error> for PackedError {
    fn from(error: std::io::Error) -> Self {
        Self::Admission(error.kind())
    }
}

#[derive(Debug, Eq, PartialEq)]
pub enum PackedError {
    Entry(Refusal),
    Activation(ActivationError),
    Slot(hirsel_code::Stop),
    Worker(RunError),
    Adapter(u8),
    Admission(std::io::ErrorKind),
    /// The resident Runner has not yet retired the generation this handle names,
    /// so no replacement can stage.
    Draining(u64),
}

/// Owns publication permission for a packed Place. Calls on an old checkout
/// that have already acquired their worker pin can finish during replacement.
pub struct PackedSlot {
    slot: BindingSlot,
}

struct Activation {
    // The generation's Runner registration, dropped before the table it names.
    lease: Option<RegistrationLease>,
    // A stopped execution reclaims its guest owners before storage drops its image.
    execution: Arc<Execution>,
    storage: Storage,
    limit: u64,
}

impl Activation {
    fn close(&mut self, worker: &mut ContainedWorker) -> Result<(), PackedError> {
        drop(self.lease.take());
        if !self.storage.live || self.execution.is_ended() {
            return Ok(());
        }
        bound_worker::run(worker, &self.execution, self.limit, |ctx| {
            // SAFETY: this instance has exclusive custody during retirement.
            unsafe { self.storage.finish(ctx) }
        })
        .map_err(PackedError::Worker)?
        .map_err(PackedError::Activation)
    }
}

impl Drop for Activation {
    fn drop(&mut self) {
        drop(self.lease.take());
        if self.storage.live && !self.execution.is_ended() {
            let result = ContainedWorker::scope(|worker| self.close(worker));
            if !matches!(result, Ok(Ok(()))) {
                self.execution.request_host_stop();
            }
        }
    }
}

impl PackedSlot {
    pub fn new(loader: &Loader) -> Self {
        Self {
            slot: BindingSlot::new(loader),
        }
    }

    /// Register under the candidate allowance while the current checkout remains callable.
    pub fn stage(
        &self,
        worker: &mut ContainedWorker,
        expected: u64,
        image: &PackedImage,
        root_limit: u64,
        n_place: u64,
    ) -> Result<StagedPlace, PackedError> {
        self.register(worker, expected, image, root_limit, n_place, None)
    }

    /// Stage a replacement on the same Execution that owns the typed Store.
    pub fn stage_replacement(
        &self,
        worker: &mut ContainedWorker,
        head: &HeadCheckout,
        image: &PackedImage,
        root_limit: u64,
        n_place: u64,
    ) -> Result<StagedPlace, PackedError> {
        if !self.slot.owns(&head.checkout) {
            return Err(PackedError::Entry(Refusal::Mismatch("resident head slot")));
        }
        self.register(
            worker,
            head.checkout.version(),
            image,
            root_limit,
            n_place,
            Some(&head.execution),
        )
    }

    fn register(
        &self,
        worker: &mut ContainedWorker,
        expected: u64,
        image: &PackedImage,
        root_limit: u64,
        n_place: u64,
        resident: Option<&Arc<Execution>>,
    ) -> Result<StagedPlace, PackedError> {
        let binding = self
            .slot
            .stage(expected, &image.bindings)
            .map_err(PackedError::Slot)?;
        let execution = match resident {
            Some(execution) => execution.clone(),
            None => Arc::new(
                Execution::in_pool(image.pool)
                    .ok_or(PackedError::Slot(hirsel_code::Stop::WrongPool))?,
            ),
        };
        let mut activation = Activation {
            lease: None,
            execution,
            storage: Storage::new(image.bindings.clone()).map_err(PackedError::Activation)?,
            limit: root_limit,
        };
        let mut rows = Vec::new();
        let mut frozen = None;
        let result = bound_worker::run(worker, &activation.execution, root_limit, |ctx| {
            // SAFETY: this worker is in the image's pool. All owners stay on its host stack.
            unsafe {
                activation.storage.initialize(ctx, n_place)?;
                activation.storage.read_rows(ctx, &mut rows)?;
                if resident.is_none() {
                    let captures = if activation.storage.keeps_registry(ctx)? {
                        None
                    } else {
                        FrozenCaptures::from_rows(&rows)?
                    };
                    // A handoff Place registers again at wake, so its table can go
                    // even when a row's capture cannot be copied.
                    if captures.is_some() || image.bindings.handoff().is_some() {
                        frozen = Some(captures);
                        activation.storage.finish(ctx)?;
                    }
                }
                Ok(())
            }
        })
        .map_err(PackedError::Worker)?
        .map_err(PackedError::Activation);
        if let Err(error) = result {
            activation.close(worker)?;
            return Err(error);
        }
        let (entries, captures) = entries(rows, matches!(frozen, Some(Some(_))));
        let routes = image.routes(entries, n_place, root_limit);
        let mut lease = None;
        let instance = match frozen {
            Some(captures) => Instance::Frozen {
                execution: Arc::new(activation.execution.dormant_successor()),
                captures,
            },
            None => {
                if resident.is_none() {
                    Arc::get_mut(&mut activation.execution)
                        .expect("cold registration owns its execution")
                        .park();
                } else if let Some(transfer) = image.bindings.handoff() {
                    let directory = ServingDirectory {
                        routes: routes.clone(),
                        captures: captures.clone(),
                        table: activation.storage.table() as usize,
                        transfer,
                    };
                    // SAFETY: the stage and its publication hold the table, its image
                    // and the lease together, and drop the lease first.
                    match unsafe {
                        StagedRegistration::stage(&activation.execution, Arc::new(directory))
                    } {
                        Ok(staged) => lease = Some(staged),
                        // A head called only by its host has no Runner dispatch to protect.
                        Err(StageRefusal::Refused(std::io::ErrorKind::NotFound)) => {}
                        Err(refusal) => {
                            activation.close(worker)?;
                            return Err(match refusal {
                                StageRefusal::Draining(generation) => {
                                    PackedError::Draining(generation)
                                }
                                StageRefusal::Refused(kind) => PackedError::Admission(kind),
                            });
                        }
                    }
                }
                Instance::Guest {
                    activation: Box::new(activation),
                    captures,
                }
            }
        };
        Ok(StagedPlace {
            lease,
            binding,
            routes,
            instance,
        })
    }
}

/// The result of one registration. Dropping it abandons the candidate and releases its captures.
/// A replacement of a Runner head holds its generation's lease: the resident Runner takes its
/// typed owners once, and dispatch reaches them only after `publish`.
pub struct StagedPlace {
    // Dropped before the instance whose table it names.
    lease: Option<StagedRegistration>,
    binding: BindingPublication,
    routes: Arc<Routes>,
    instance: Instance,
}

impl StagedPlace {
    pub fn entries(&self) -> &[Entry] {
        &self.routes.entries
    }

    /// Make this registration callable only if its predecessor is still current.
    /// For a leased replacement, call this after the Store acknowledges the durable
    /// activation. The checkout and Runner dispatch switch together, and a candidate
    /// the resident Runner never took is refused.
    pub fn publish(mut self, worker: &mut ContainedWorker) -> Result<PackedPlace, PackedError> {
        let slot = || self.binding.publish().map_err(PackedError::Slot);
        let published = match self.lease.take() {
            Some(staged) => staged
                .publish(slot)
                .map(|(checkout, lease)| (checkout, Some(lease))),
            None => slot().map(|checkout| (checkout, None)),
        };
        let (checkout, lease) = match published {
            Ok(published) => published,
            Err(error) => {
                self.instance.close(worker)?;
                return Err(error);
            }
        };
        if let Instance::Guest { activation, .. } = &mut self.instance {
            activation.lease = lease;
        }
        Ok(PackedPlace {
            instance: self.instance,
            routes: self.routes,
            checkout,
        })
    }

    /// Give the candidate up while its Execution runs: release its lease, then
    /// finish its table on `worker`.
    pub fn abandon(mut self, worker: &mut ContainedWorker) -> Result<(), PackedError> {
        drop(self.lease.take());
        self.instance.close(worker)
    }
}

/// Identifies the dispatch version and execution of a resident Runner head.
pub struct HeadCheckout {
    checkout: Checkout,
    execution: Arc<Execution>,
}

enum Instance {
    /// The dormant form. It owns nothing in the guest.
    Frozen {
        execution: Arc<DormantExecution>,
        // None when a row's capture has guest owners. Only a handoff image freezes
        // then, and its table is registered again on first use.
        captures: Option<FrozenCaptures>,
    },
    Guest {
        activation: Box<Activation>,
        captures: Box<[Capture]>,
    },
}

/// The admitted root retains the live table until every caller has retired.
struct ServingDirectory {
    routes: Arc<Routes>,
    captures: Box<[Capture]>,
    table: usize,
    transfer: hirsel_code::BindingHandoff,
}

impl hirsel_rt_host::runner_bindings::Installed for ServingDirectory {
    fn handoff(&self) -> (usize, hirsel_core_ids::ContentHash) {
        (self.transfer.descriptor, self.transfer.output)
    }

    unsafe fn take(
        &self,
        ctx: *mut hirsel_rt_kernel::Context,
        out: *mut std::ffi::c_void,
        handle: u64,
    ) -> u8 {
        type Handoff = unsafe extern "C" fn(
            *mut hirsel_rt_kernel::Context,
            *mut std::ffi::c_void,
            *mut u8,
            u64,
        ) -> u8;
        let handoff: Handoff = unsafe { std::mem::transmute(self.transfer.entry) };
        // The host supplies this generation’s handle. The transfer keeps capture
        // owners in the table and moves exclusive hooks to their owning tasks.
        unsafe { handoff(ctx, out, self.table as *mut u8, handle) }
    }

    unsafe fn invoke(
        &self,
        execution: &Execution,
        ctx: *mut hirsel_rt_kernel::Context,
        out: *mut std::ffi::c_void,
        slot: u64,
        operands: RunnerOperands,
    ) -> u8 {
        let Some(index) = usize::try_from(slot)
            .ok()
            .filter(|&i| i < self.captures.len())
        else {
            return unsafe { hirsel_rt_host::runner_bindings::no_entry(ctx) };
        };
        let mut call =
            RunnerCall::new(execution, &self.routes.entries[index], self.captures[index]);
        match unsafe { call.invoke(ctx, out, operands) } {
            Ok(()) => 0,
            Err(PackedError::Adapter(status)) => status,
            Err(_) => unsafe { hirsel_rt_host::runner_bindings::no_entry(ctx) },
        }
    }
}

/// A launcher may stop this checkout while its factory is running on a pool worker.
/// Taking a handle neither starts a dormant Place nor pins its image or its captures.
#[derive(Clone)]
pub struct PlaceStop(StopDomain);

#[derive(Clone)]
enum StopDomain {
    Frozen(Arc<DormantExecution>),
    Guest(Arc<Execution>),
}

impl PlaceStop {
    pub fn request_host_stop(&self) -> bool {
        match &self.0 {
            StopDomain::Frozen(domain) => domain.execution().request_host_stop(),
            StopDomain::Guest(execution) => execution.request_host_stop(),
        }
    }

    /// Ask the Place's Process grant to stop: its ordinary drain.
    pub fn request_drain(&self, request: &hirsel_rt_host::entry::StopRequest) {
        match &self.0 {
            StopDomain::Frozen(domain) => request.request(domain.execution()),
            StopDomain::Guest(execution) => request.request(execution),
        }
    }

    pub fn end_reason(&self) -> Option<hirsel_rt_kernel::run_stop::EndReason> {
        match &self.0 {
            StopDomain::Frozen(domain) => domain.end_reason(),
            StopDomain::Guest(execution) => execution.end_reason(),
        }
    }
}

impl Instance {
    fn share_execution(&self) -> Arc<Execution> {
        match self {
            Self::Frozen { execution, .. } => execution.share_execution(),
            Self::Guest { activation, .. } => activation.execution.clone(),
        }
    }

    /// Register again under the installed allowance before lending the table.
    fn wake(
        &mut self,
        runtime: &mut ContainedWorker,
        routes: &Routes,
    ) -> Result<(&mut Activation, &mut Box<[Capture]>), PackedError> {
        if let Self::Frozen {
            execution,
            captures,
        } = self
        {
            let copied = captures.is_some();
            let mut activation = Activation {
                lease: None,
                execution: execution.share_execution(),
                storage: Storage::new(routes.image.clone()).map_err(PackedError::Activation)?,
                limit: routes.limit,
            };
            let mut rows = Vec::new();
            let registered =
                bound_worker::run(runtime, &activation.execution, routes.limit, |ctx| {
                    // SAFETY: this worker is in the image's pool. All owners stay on its host stack.
                    unsafe {
                        activation.storage.initialize(ctx, routes.n_place)?;
                        activation.storage.read_rows(ctx, &mut rows)
                    }
                })
                .map_err(PackedError::Worker)?
                .map_err(PackedError::Activation);
            let captures = registered.and_then(|()| {
                let (woken, captures) = entries(rows, copied);
                if woken != routes.entries {
                    return Err(PackedError::Activation(ActivationError::Contract));
                }
                Ok(captures)
            });
            match captures {
                Ok(captures) => {
                    *self = Self::Guest {
                        activation: Box::new(activation),
                        captures,
                    }
                }
                Err(error) => {
                    activation.close(runtime)?;
                    return Err(error);
                }
            }
        }
        let Self::Guest {
            activation,
            captures,
        } = self
        else {
            unreachable!()
        };
        Ok((activation, captures))
    }

    fn close(&mut self, worker: &mut ContainedWorker) -> Result<(), PackedError> {
        match self {
            Self::Guest { activation, .. } => activation.close(worker),
            Self::Frozen { .. } => Ok(()),
        }
    }

    fn retired(&self) -> bool {
        match self {
            Self::Guest { activation, .. } => activation
                .lease
                .as_ref()
                .is_some_and(RegistrationLease::retired),
            Self::Frozen { .. } => false,
        }
    }
}

/// The root generation of a served Place: its Runner registration and table.
/// The host reaps it once the resident Runner retired it; otherwise the root's
/// retirement closes it.
#[derive(Clone)]
pub struct ServedGeneration(Arc<Mutex<Option<Instance>>>);

impl ServedGeneration {
    fn take(&self) -> Option<Instance> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
    }

    /// Whether the resident Runner retired this generation and it is still held.
    pub fn retired(&self) -> bool {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
            .is_some_and(Instance::retired)
    }

    /// Close a retired generation's table on `worker`. Returns whether it reaped one.
    pub fn reap(&self, worker: &mut ContainedWorker) -> Result<bool, PackedError> {
        let reaped = {
            let mut held = self
                .0
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if !held.as_ref().is_some_and(Instance::retired) {
                return Ok(false);
            }
            held.take()
        };
        match reaped {
            Some(mut instance) => instance.close(worker).map(|()| true),
            None => Ok(false),
        }
    }
}

/// A pinned checkout with its checked captures. A mutable borrow transfers
/// exclusive use of the send-only table to this invocation.
pub struct PackedPlace {
    instance: Instance,
    routes: Arc<Routes>,
    checkout: Checkout,
}

impl PackedPlace {
    pub fn prepared_routes(&self) -> PreparedRoutes {
        PreparedRoutes(Arc::downgrade(&self.routes))
    }

    pub fn version(&self) -> u64 {
        self.checkout.version()
    }
    pub fn entries(&self) -> &[Entry] {
        &self.routes.entries
    }
    pub fn head_checkout(&self) -> HeadCheckout {
        HeadCheckout {
            checkout: self.checkout.clone(),
            execution: self.instance.share_execution(),
        }
    }

    pub fn stop_handle(&self) -> PlaceStop {
        PlaceStop(match &self.instance {
            Instance::Frozen { execution, .. } => StopDomain::Frozen(execution.clone()),
            Instance::Guest { activation, .. } => StopDomain::Guest(activation.execution.clone()),
        })
    }

    /// Whether the resident Runner retired this generation; the host may then retire it.
    pub fn retired(&self) -> bool {
        self.instance.retired()
    }

    pub fn execution(&self) -> &Execution {
        match &self.instance {
            Instance::Frozen { execution, .. } => execution.execution(),
            Instance::Guest { activation, .. } => &activation.execution,
        }
    }

    /// Admit the installed factory to a running pool with its Execution's
    /// grants. A handoff image registers again first, under its installed
    /// allowance. The retirement callback receives its status after its last Unit
    /// and its registration have retired, and the grants are released then.
    /// Returns the root generation, which the host reaps once its Runner retired
    /// it; the installed image stays until the root retires.
    ///
    /// # Safety
    /// `grants` must have been opened from the launch plan of the release this
    /// image was installed from. This root and its Units must have exclusive
    /// access to the checkout's Execution from admission through retirement,
    /// except for its stop handle and for a replacement's registration.
    /// [`PackedSlot::stage_replacement`], [`StagedPlace::publish`] and
    /// [`StagedPlace::abandon`] enter the same Execution from the thread that
    /// orders them, which is not one of its Units. That thread holds the
    /// Execution only for the call, and a replacement's launch plan must name
    /// the grants this one was opened with, because the grant table is fixed
    /// when the Execution opens.
    pub unsafe fn serve(
        mut self,
        runtime: &mut ContainedWorker,
        worker: &mut Worker,
        pool: &hirsel_rt_kernel::units::HostPool,
        grants: hirsel_rt_host::entry::ExecutionGrants,
        ended: impl FnOnce(Result<u8, PackedError>) + Send + 'static,
    ) -> Result<ServedGeneration, PackedError> {
        let entry = self
            .routes
            .image
            .serving_factory()
            .ok_or(PackedError::Entry(Refusal::NoEntry))?;
        let execution = self.instance.share_execution();
        let checkout = self.checkout.clone();
        worker
            .with_checkout(&checkout, move || {
                let config = grants.config();
                if let Some(startup) = grants.serving_startup() {
                    execution
                        .install_serving_startup(startup)
                        .map_err(|err| PackedError::Admission(err.kind()))?;
                }
                if let Some(transfer) = self.routes.image.handoff() {
                    let (activation, captures) = self.instance.wake(runtime, &self.routes)?;
                    let directory = ServingDirectory {
                        routes: self.routes.clone(),
                        captures: std::mem::take(captures),
                        table: activation.storage.table() as usize,
                        transfer,
                    };
                    // SAFETY: the activation holds the table and image through retirement.
                    activation.lease = Some(unsafe {
                        RegistrationLease::install(&execution, Arc::new(directory))
                    }?);
                }
                let PackedPlace {
                    instance,
                    routes,
                    checkout,
                } = self;
                let factory_slot =
                    BindingSlot::serving(&routes.image).map_err(PackedError::Slot)?;
                let generation = ServedGeneration(Arc::new(Mutex::new(Some(instance))));
                let root = generation.clone();
                let exec_key = std::ptr::from_ref(&*execution) as usize;
                // SAFETY: the loader checked the factory ABI. The retirement callback
                // retains the installed image and every grant through the last Unit.
                let admitted = unsafe {
                    pool.admit_entry(
                        execution,
                        config,
                        std::mem::transmute::<usize, hirsel_rt_kernel::process::Entry>(entry),
                        move |worker, status| {
                            if hirsel_rt_kernel::wake_phases::enabled() {
                                hirsel_rt_kernel::wake_phases::flush_execution(
                                    Some(exec_key),
                                    true,
                                );
                            }
                            let closed = match root.take() {
                                Some(mut instance) => instance.close(worker),
                                None => Ok(()),
                            };
                            let status = closed.and_then(|()| {
                                status.map_err(|end| PackedError::Worker(RunError::Ended(end)))
                            });
                            drop(root);
                            drop((routes, checkout, factory_slot));
                            drop(grants);
                            ended(status);
                        },
                    )
                };
                if admitted.is_ok() && hirsel_rt_kernel::wake_phases::enabled() {
                    hirsel_rt_kernel::wake_phases::record_phase_once(
                        Some(exec_key),
                        "activation_bound",
                    );
                }
                admitted
                    .map(|()| generation)
                    .map_err(|err| PackedError::Admission(err.kind()))
            })
            .map_err(PackedError::Entry)?
            .ok_or(PackedError::Entry(Refusal::NoEntry))?
    }

    /// Lend a selected row while Runner executes its Store operation. The pin
    /// stays on the host stack through worker return, including contained stops.
    pub fn with_entry<R>(
        &mut self,
        runtime: &mut ContainedWorker,
        worker: &mut Worker,
        kind: RegistrationKind,
        key: &[u8],
        run: impl FnOnce(&mut ContainedWorker, &mut RunnerCall<'_>) -> Result<R, PackedError>,
    ) -> Result<R, PackedError> {
        if let Some(end) = self.execution().end_reason() {
            return Err(PackedError::Worker(RunError::Ended(end)));
        }
        let routes = &self.routes;
        let pos = routes
            .by_key
            .binary_search_by(|&i| routes.entries[i].key.as_slice().cmp(key))
            .map_err(|_| PackedError::Entry(Refusal::NoEntry))?;
        let index = routes.by_key[pos];
        let entry = &routes.entries[index];
        if entry.candidate.operation.kind() != kind {
            return Err(PackedError::Entry(Refusal::NoEntry));
        }
        let instance = &mut self.instance;
        worker
            .with_checkout(&self.checkout, || {
                let (execution, capture) = match instance {
                    Instance::Frozen {
                        execution,
                        captures: Some(captures),
                    } => (
                        execution.execution(),
                        Capture {
                            address: captures
                                .capture(entry.capture_offset, entry.candidate.align as usize),
                            declarations: None,
                        },
                    ),
                    instance => {
                        let (activation, captures) = instance.wake(runtime, routes)?;
                        (activation.execution.as_ref(), captures[index])
                    }
                };
                let mut call = RunnerCall::new(execution, entry, capture);
                let result = run(runtime, &mut call);
                if let Some(end) = execution.end_reason() {
                    return Err(PackedError::Worker(RunError::Ended(end)));
                }
                result
            })
            .map_err(PackedError::Entry)?
            .ok_or(PackedError::Entry(Refusal::NoEntry))?
    }

    pub fn retire(mut self, worker: &mut ContainedWorker) -> Result<(), PackedError> {
        self.instance.close(worker)
    }
}
