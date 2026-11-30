//! A pack host's install and invocation boundary for Runner Places.
use crate::binding::{Adapters, Storage};
pub use crate::runner_call::{RunnerCall, RunnerOperands, WriteOperands};
use crate::{
    ActivationError, BoundRow,
    bound_worker::{self, FrozenCaptures, RunError},
};
use hirsel_code::{BindingSlot, Bindings, Checkout, Loader, Refusal, Worker};
use hirsel_core_ids::module_build::ExportSelection;
use hirsel_core_rt::run_stop::{ContainedWorker, DormantExecution, Execution};
use hirsel_mod::{BindingCandidate, Module, RegistrationKind, ServingRecipe};
use std::sync::{Arc, Mutex, Weak};

/// A checked registration root and its private candidates, shared by every
/// Place installed from these admitted bytes.
pub struct PackedImage {
    bindings: Arc<Bindings>,
    routes: Mutex<Vec<Weak<Routes>>>,
}

impl PackedImage {
    pub fn open(
        installer: &hirsel_code::ServingInstaller,
        recipe: &ServingRecipe,
        bytes: &[u8],
        assembly_digest: hirsel_core_ids::ContentHash,
    ) -> Result<Self, Refusal> {
        let module = Module::parse(bytes).map_err(Refusal::Malformed)?;
        if module.header.coreir != recipe.root {
            return Err(Refusal::Mismatch("release recipe"));
        }
        if module.registration().map_err(Refusal::Malformed)?
            != Some(recipe.registration.descriptor())
        {
            return Err(Refusal::Mismatch("registration"));
        }
        if module.serving_factory().map_err(Refusal::Malformed)?
            != Some(recipe.factory.descriptor())
        {
            return Err(Refusal::Mismatch("serving factory"));
        }
        if module
            .binding_table()
            .map_err(Refusal::Malformed)?
            .and_then(|table| table.schema)
            != Some(recipe.schema)
        {
            return Err(Refusal::Mismatch("Store schema"));
        }
        let installed = installer.install(bytes, assembly_digest)?;
        let bindings = installed.bindings(bytes)?.ok_or(Refusal::NoEntry)?;
        Ok(Self {
            bindings: Arc::new(bindings),
            routes: Mutex::default(),
        })
    }

    pub fn registration(&self) -> &ExportSelection {
        &self.bindings.registration
    }

    fn routes(&self, rows: Vec<BoundRow>, frozen: bool) -> (Arc<Routes>, Box<[Capture]>) {
        let mut entries = Vec::with_capacity(rows.len());
        let mut captures = Vec::new();
        let mut offset = 0;
        for row in rows {
            let capture_offset = offset;
            if frozen {
                // FrozenCaptures has already checked the total of these slot sizes.
                offset += row.candidate.size as usize + row.candidate.align as usize - 1;
            } else {
                captures.push(Capture {
                    address: row.capture,
                    declarations: row.declarations,
                });
            }
            entries.push(Entry {
                capture_offset,
                key: row.key,
                candidate: row.candidate,
                adapters: row.adapters,
                bytes: row.bytes,
                steps: row.steps,
            });
        }
        let mut held = self.routes.lock().unwrap();
        held.retain(|r| r.strong_count() != 0);
        if let Some(routes) = held
            .iter()
            .filter_map(Weak::upgrade)
            .find(|r| r.entries == entries)
        {
            return (routes, captures.into());
        }
        let mut by_key: Vec<_> = (0..entries.len()).collect();
        by_key.sort_unstable_by(|&a, &b| entries[a].key.cmp(&entries[b].key));
        let routes = Arc::new(Routes {
            entries,
            by_key,
            image: self.bindings.clone(),
        });
        held.push(Arc::downgrade(&routes));
        (routes, captures.into())
    }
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
}

#[derive(Debug, Eq, PartialEq)]
pub enum PackedError {
    Entry(Refusal),
    Activation(ActivationError),
    Slot(hirsel_code::Stop),
    Worker(RunError),
    Adapter(u8),
    Admission(std::io::ErrorKind),
}

/// Owns publication permission for a packed Place. Calls on an old checkout
/// that have already acquired their worker pin can finish during replacement.
pub struct PackedSlot {
    slot: BindingSlot,
    pool: u64,
}

struct Activation {
    // A stopped execution reclaims its guest owners before storage drops its image.
    execution: Arc<Execution>,
    storage: Storage,
    limit: u64,
}

impl Activation {
    fn close(&mut self, worker: &mut ContainedWorker) -> Result<(), PackedError> {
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
        if self.storage.live && !self.execution.is_ended() {
            let result = ContainedWorker::scope(|worker| self.close(worker));
            if !matches!(result, Ok(Ok(()))) {
                self.execution.request_host_stop();
            }
        }
    }
}

impl PackedSlot {
    pub fn new(loader: &Loader) -> Result<Self, hirsel_code::Stop> {
        Ok(Self {
            slot: BindingSlot::new(loader),
            pool: crate::loader_handle(loader).ok_or(hirsel_code::Stop::WrongPool)?,
        })
    }

    /// Register under the candidate allowance while the current checkout remains callable.
    pub fn stage(
        &self,
        worker: &mut ContainedWorker,
        expected: u64,
        image: &PackedImage,
        root_limit: u64,
        n_place: u64,
    ) -> Result<StagedPlace<'_>, PackedError> {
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
    ) -> Result<StagedPlace<'_>, PackedError> {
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
    ) -> Result<StagedPlace<'_>, PackedError> {
        if !self.slot.accepts(&image.bindings) {
            return Err(PackedError::Slot(hirsel_code::Stop::WrongPool));
        }
        let execution = match resident {
            Some(execution) => execution.clone(),
            None => Arc::new(
                Execution::in_pool(self.pool)
                    .ok_or(PackedError::Slot(hirsel_code::Stop::WrongPool))?,
            ),
        };
        let mut activation = Activation {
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
                if resident.is_none() && !activation.storage.keeps_registry(ctx)? {
                    frozen = FrozenCaptures::from_rows(&rows)?;
                }
                if frozen.is_some() {
                    activation.storage.finish(ctx)?;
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
        let (routes, captures) = image.routes(rows, frozen.is_some());
        let instance = match frozen {
            Some(data) => Instance::Frozen {
                execution: Arc::new(activation.execution.dormant_successor()),
                captures: data,
            },
            None => {
                if resident.is_none() {
                    Arc::get_mut(&mut activation.execution)
                        .expect("cold registration owns its execution")
                        .park();
                }
                Instance::Guest {
                    activation: Box::new(activation),
                    captures,
                }
            }
        };
        Ok(StagedPlace {
            slot: &self.slot,
            expected,
            routes,
            instance,
        })
    }
}

/// The result of one registration. Dropping it abandons the candidate and releases its captures.
pub struct StagedPlace<'a> {
    slot: &'a BindingSlot,
    expected: u64,
    routes: Arc<Routes>,
    instance: Instance,
}

impl StagedPlace<'_> {
    pub fn entries(&self) -> &[Entry] {
        &self.routes.entries
    }

    /// Make this registration callable only if its predecessor is still current.
    pub fn publish(mut self, worker: &mut ContainedWorker) -> Result<PackedPlace, PackedError> {
        let checkout = match self.slot.publish(self.expected, &self.routes.image) {
            Ok(checkout) => checkout,
            Err(error) => {
                self.instance.close(worker)?;
                return Err(PackedError::Slot(error));
            }
        };
        Ok(PackedPlace {
            instance: self.instance,
            routes: self.routes,
            checkout,
        })
    }
}

/// Identifies the dispatch version and execution of a resident Runner head.
pub struct HeadCheckout {
    checkout: Checkout,
    execution: Arc<Execution>,
}

enum Instance {
    Frozen {
        execution: Arc<DormantExecution>,
        captures: FrozenCaptures,
    },
    Guest {
        activation: Box<Activation>,
        captures: Box<[Capture]>,
    },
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

    fn close(&mut self, worker: &mut ContainedWorker) -> Result<(), PackedError> {
        match self {
            Self::Guest { activation, .. } => activation.close(worker),
            Self::Frozen { .. } => Ok(()),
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

    pub fn execution(&self) -> &Execution {
        match &self.instance {
            Instance::Frozen { execution, .. } => execution.execution(),
            Instance::Guest { activation, .. } => &activation.execution,
        }
    }

    /// Admit the installed factory to a running pool. The retirement callback
    /// receives its status after its last Unit and its registration have retired.
    ///
    /// # Safety
    /// `configure` must return the checked factory's grant layout. All pointers
    /// in that configuration must remain valid across workers with the supplied
    /// backing until retirement. The backing owns cleanup on admission refusal.
    pub unsafe fn serve<T: Send + 'static>(
        mut self,
        worker: &mut Worker,
        pool: &hirsel_core_rt::HostPool,
        backing: T,
        configure: impl FnOnce(&mut T) -> hirsel_rt_kernel::process::Config,
        ended: impl FnOnce(Result<u8, PackedError>) + Send + 'static,
    ) -> Result<(), PackedError> {
        let entry = self
            .routes
            .image
            .serving_factory
            .ok_or(PackedError::Entry(Refusal::NoEntry))?;
        let execution = self.instance.share_execution();
        let checkout = self.checkout.clone();
        worker
            .with_checkout(&checkout, move || {
                let mut backing = Box::new(backing);
                let config = configure(&mut backing);
                // SAFETY: the loader checked the factory ABI. The retirement callback
                // retains the installed image and every grant through the last Unit.
                unsafe {
                    pool.admit_entry(
                        execution,
                        config,
                        std::mem::transmute::<usize, hirsel_rt_kernel::process::Entry>(entry),
                        move |worker, status| {
                            let status = self.instance.close(worker).and_then(|()| {
                                status.map_err(|end| PackedError::Worker(RunError::Ended(end)))
                            });
                            drop(self);
                            drop(backing);
                            ended(status);
                        },
                    )
                }
                .map_err(|err| PackedError::Admission(err.kind()))
            })
            .map_err(PackedError::Entry)?
            .ok_or(PackedError::Entry(Refusal::NoEntry))?
    }

    /// Lend a selected row while Runner executes its Store operation. The pin
    /// stays on the host stack through worker return, including contained stops.
    pub fn with_entry<R>(
        &mut self,
        worker: &mut Worker,
        kind: RegistrationKind,
        key: &[u8],
        run: impl FnOnce(&mut RunnerCall<'_>) -> Result<R, PackedError>,
    ) -> Result<R, PackedError> {
        let execution = self.execution();
        if let Some(end) = execution.end_reason() {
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
        let result = worker
            .with_checkout(&self.checkout, || {
                let capture = match &self.instance {
                    Instance::Frozen { captures, .. } => Capture {
                        address: captures
                            .capture(entry.capture_offset, entry.candidate.align as usize),
                        declarations: None,
                    },
                    Instance::Guest { captures, .. } => captures[index],
                };
                let mut call = RunnerCall::new(execution, entry, capture);
                run(&mut call)
            })
            .map_err(PackedError::Entry)?
            .ok_or(PackedError::Entry(Refusal::NoEntry))?;
        if let Some(end) = execution.end_reason() {
            return Err(PackedError::Worker(RunError::Ended(end)));
        }
        result
    }

    pub fn retire(mut self, worker: &mut ContainedWorker) -> Result<(), PackedError> {
        self.instance.close(worker)
    }
}
