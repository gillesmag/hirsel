//! The launcher's pack host (docs/spec/launch.md "Serving executor",
//! docs/spec/packing.md): a second process of this executable that serves every
//! packed Place as an Execution of one pool. The launcher orders each start with
//! the Place's lifecycle and Front streams; the host installs the assembled Place
//! module against the admitted recipe, stages and publishes it, and serves its
//! factory with grants opened from that recipe's launch plan. A replacement is
//! staged on the Execution of the Place it replaces and published in its slot;
//! the launcher relays each step to the Place's head once the host has taken it.
//! A candidate the head refuses is abandoned on the launcher's order. A
//! replacement whose launch plan names other grants than its head's Execution
//! was opened with is refused at Stage; the launcher replaces that Place cold.
mod admitted;
use admitted::same_grants;
mod describe;
mod notices;
pub use describe::{inspect_admitted_place, inspect_packed_place};
use notices::Board;
#[cfg(test)]
use notices::NoticesStalled;
mod prepare;
pub use prepare::run_packed_prepare;
#[cfg(test)]
mod open_place_law;
#[cfg(test)]
mod prepare_law;
#[cfg(test)]
pub(super) mod retirement_law;
mod wire;
mod workspace;
use workspace::Hold;
pub(super) use workspace::Overdue;
pub use workspace::WorkspaceSettings;
pub(super) use workspace::{SeatWorkspace, WorkspacePool};

use super::session::{Child, Launch, Mode, Reader, Status, Wire, Writer, malformed};
use crate::fd_message::read_message;
#[cfg(test)]
use crate::fd_message::write_message;
use hirsel_core_driver::code_admission::{
    NativeSemantics, VerifiedRelease, admit_local_serving, limits::local_admission_limits,
};
use hirsel_core_driver::code_store::CodeStore;
use hirsel_core_driver::native::recipe_build::ServingExecutor;
use hirsel_core_driver::{Link, NativeOptions};
use hirsel_core_ids::ContentHash;
use hirsel_core_ir::release_recipe::ObjectRef;
use hirsel_core_net::LaunchPlan;
use hirsel_pack::packed_place::{
    HeadCheckout, PackedError, PackedImage, PackedPlace, PackedSlot, PlaceStop, PreparedRoutes,
    ServedGeneration, StagedPlace, serving_launch,
};
use hirsel_rt_host::entry::{ExecutionGrants, ExecutionScope, ServingScope, StopRequest};
use hirsel_rt_host::{
    host::resolver::Resolver,
    secret::rights::{EntryRights, SeatRights},
};
use hirsel_rt_kernel::run_stop::ContainedWorker;
use hirsel_rt_kernel::units::HostPool;
use std::collections::BTreeMap;
use std::fs::File;
use std::io;
use std::os::fd::{FromRawFd, OwnedFd, RawFd};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

impl super::Image {
    /// Retain an admitted image for an `Images` that answers more than once.
    pub fn copy(&self) -> Option<Self> {
        let artifact = match &self.artifact {
            super::Artifact::Packed(place) => super::Artifact::Packed(super::PackedRelease {
                code: place.code.clone(),
                root: place.root,
                decoded_bytes: place.decoded_bytes,
                module: place.module.clone(),
            }),
            super::Artifact::Executable {
                path,
                file: super::ImageFile::Verified(file),
            } if self.sealed.is_empty() => super::Artifact::Executable {
                path: path.clone(),
                file: super::ImageFile::Verified(file.try_clone().ok()?),
            },
            _ => return None,
        };
        Some(Self {
            sealed: self.sealed.clone(),
            artifact,
            services: self.services.clone(),
            digest: self.digest,
            assembly: self.assembly,
            recipe: self.recipe,
            n_place: self.n_place,
            place: self.place,
            recording: self.recording,
            prefix: self.prefix.clone(),
            edge: self.edge.clone(),
            env: self.env.clone(),
        })
    }

    /// Admit dev's Place module and retain its code store, root and exact digest for
    /// the pack host's Start and Stage orders. Dev keys its assembly by that digest.
    pub fn packed(
        identity: hirsel_core_ids::CompilerIdentity,
        code: PathBuf,
        module: PathBuf,
        frames: Option<&mut hirsel_core_driver::code_admission::DevFrames>,
    ) -> Result<(Self, hirsel_mod::ServingRecipe, String), String> {
        // The launcher names the module by its head/block-table digest; the pack host verifies blocks on open.
        let (header, digest) = File::open(&module)
            .map_err(hirsel_mod::Refused::from)
            .and_then(|file| hirsel_mod::named(&file))
            .map_err(|e| format!("module: {e:?}"))?;
        let (root, digest) = (header.coreir, digest.0);
        // Dev admits the recipe its own build just wrote, at its stored length.
        let root = CodeStore::new(&code)
            .open(hirsel_core_driver::code_store::ObjectKind::Recipe, root)
            .map(|recipe| ObjectRef {
                hash: root,
                len: recipe.len(),
            })
            .map_err(|e| format!("recipe: {e}"))?;
        let decoded_bytes =
            hirsel_core_driver::code_admission::limits::control_limits().decoded_bytes as u64;
        let (release, plan) = admit_packed(identity, &code, root, decoded_bytes, frames)
            .map_err(|error| error.to_string())?;
        let services = hirsel_core_driver::native_entry::launch_config::services(&plan);
        if let Some(why) = dev_pack_service_refusal(&services) {
            return Err(why.into());
        }
        let recipe = release
            .serving_recipe()
            .map_err(|error| error.to_string())?
            .ok_or("the release is no Place")?;
        let image = Self {
            digest,
            n_place: release.recipe().launch.n_place,
            place: true,
            sealed: super::sealed::Entry::packed_recipe(&release.recipe().launch.grants)
                .map_err(|e| e.to_string())?,
            artifact: super::Artifact::Packed(super::PackedRelease {
                code,
                root,
                decoded_bytes,
                module,
            }),
            services,
            assembly: digest,
            recipe: (root.hash.0 != [0; 32]).then_some(root.hash.0),
            recording: false,
            prefix: Vec::new(),
            edge: None,
            env: None,
        };
        Ok((image, recipe, plan.target))
    }
}

pub fn dev_pack_service_refusal(services: &hirsel_launch::Services) -> Option<&'static str> {
    if services.handover.is_some() {
        return Some("Handover requires a dedicated process");
    }
    if services.cores.is_some_and(|n| n > 0) {
        return Some("positive Cores requires a dedicated process");
    }
    services
        .has_places_grants()
        .then_some("the Place has places grants")
}

/// The pack host's end of the launcher's order stream.
pub(super) const ORDER_FD: RawFd = 3;

/// One packed start: the launch as the host session ordered it, and where the
/// launcher keeps the admitted release and its assembled Place module.
#[derive(Clone)]
pub(super) struct Start {
    pub(super) launch: Launch,
    pub(super) code: PathBuf,
    pub(super) root: hirsel_core_ir::release_recipe::ObjectRef,
    /// The admitting envelope's stated decode size.
    pub(super) decoded_bytes: u64,
    pub(super) module: PathBuf,
    /// The module digest verified by the launcher.
    pub(super) digest: [u8; 32],
    pub(super) n_place: u64,
    pub(super) scratch: PathBuf,
    pub(super) places: bool,
    pub(super) journal: bool,
    pub(super) entry_rights: bool,
    pub(super) resolver: Option<[u8; 16]>,
    /// The staged asset tree the Place's read-only Dir grants open in first, sent after
    /// the journal's streams.
    pub(super) assets: bool,
    /// The Place's Store directory, the last descriptor in the order: the group's directory
    /// for a start without a seat, dev's pinned directory under dev.
    pub(super) store: bool,
}

/// One replacement: the Place it replaces, and where the launcher keeps the
/// admitted release and its assembled Place module.
pub(super) struct Stage {
    pub(super) generation: [u8; 32],
    pub(super) child: Child,
    pub(super) code: PathBuf,
    pub(super) root: hirsel_core_ir::release_recipe::ObjectRef,
    pub(super) decoded_bytes: u64,
    pub(super) module: PathBuf,
    pub(super) digest: [u8; 32],
    pub(super) n_place: u64,
}

pub(super) enum Order {
    /// Comes with the Place's lifecycle stream, Front stream, working directory and
    /// stderr pipe, in that order, then its `places` stream when its release uses it
    /// (launch.md "Serving executor").
    Start(Box<Start>),
    /// The ordinary drain: the Place's Process grant is asked to stop.
    Stop(Child),
    /// A run stop on the Place's Execution.
    Kill(Child),
    /// Register a replacement on the Place's Execution, in place of any
    /// candidate still staged there. Its head takes the registration next.
    Stage(Box<Stage>),
    /// Make the staged replacement the Place's checkout and Runner dispatch.
    Publish(Child),
    /// Give up the candidate the Place's head refused: release its lease and
    /// finish its table now.
    Abandon(Child),
    /// Non-consuming bounded tail poll for one serving packed Place.
    Tail(u64, Child, Vec<u8>, u64),
}

/// Why a Stage or Publish order was not carried out. The Place serves on.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Unstaged {
    /// The replacement's launch plan names other grants than the plan the
    /// head's Execution was opened with. The grant table is fixed when an
    /// Execution opens, so the Place can only be replaced cold.
    Grants,
    /// Runner still owns the preceding generation's registration.
    Draining(u64),
    Failed(String),
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Notice {
    Started(Child),
    Refused(Child, String),
    /// After the Place's last Unit and its registration have retired.
    Ended(Child, Status),
    Staged(Child),
    Published(Child),
    /// A Stage or Publish order the host did not carry out.
    Unstaged(Child, Unstaged),
    Drain(Child),
    Tailed(u64, super::session::TailOutcome),
}

/// A Place between its start order and its end.
enum Phase {
    /// Its factory is being admitted; an end that arrives first waits here.
    Starting(Option<Status>),
    Serving {
        stop: PlaceStop,
        drain: Option<StopRequest>,
        /// What a streamed seat holds of the pack host's workspace pool.
        workspace: Option<Arc<Hold>>,
    },
}

/// Stop a serving Place: drain it, or end its Execution when `kill`. A Place the pack
/// host stops may take the workspace reserve for its close.
fn stop_place(board: &mut Board, child: &Child, kill: bool) {
    let Some(Phase::Serving {
        stop,
        drain,
        workspace,
    }) = board.places.get(child)
    else {
        return;
    };
    if let Some(hold) = workspace {
        hold.close();
    }
    match drain {
        Some(drain) if !kill => stop.request_drain(drain),
        None if !kill => board.tell(Notice::Drain(child.clone())),
        _ => {
            stop.request_host_stop();
        }
    }
}

/// Stop each Place that holds a workspace lend past `hold_ms`; one that still holds it
/// `hold_ms` after its stop began is ended. Returns when the pack host's board goes.
fn watch_holds(board: std::sync::Weak<Mutex<Board>>, hold: std::time::Duration) {
    let tick = (hold / 4).clamp(
        std::time::Duration::from_millis(10),
        std::time::Duration::from_secs(1),
    );
    while let Some(board) = board.upgrade() {
        let mut board = board.lock().unwrap();
        let now = std::time::Instant::now();
        let due: Vec<(Child, Overdue)> = board
            .places
            .iter()
            .filter_map(|(child, phase)| match phase {
                Phase::Serving {
                    workspace: Some(held),
                    ..
                } => Some((child.clone(), held.overdue(now, hold)?)),
                _ => None,
            })
            .collect();
        for (child, overdue) in due {
            stop_place(&mut board, &child, overdue == Overdue::Kill);
        }
        drop(board);
        std::thread::sleep(tick);
    }
}

type Error = Box<dyn std::error::Error + Send + Sync>;

fn null() -> io::Result<OwnedFd> {
    Ok(File::options().write(true).open("/dev/null")?.into())
}

/// The Place's program arguments as its dedicated process receives them: the
/// activation word, then the launch's arguments.
fn program_arguments(launch: &Launch, activation: u64) -> Vec<Vec<u8>> {
    std::iter::once(format!("--hirsel-activation={activation}"))
        .chain(launch.args.iter().cloned())
        .map(String::into_bytes)
        .collect()
}

/// What this thread holds for a live Place until its end has been seen.
/// Each registration pins its own image.
struct Held {
    generation: [u8; 32],
    /// The candidate the last Stage order registered, until it is published.
    staged: Option<StagedPlace>,
    /// The root generation's table, until its Runner retires it.
    root: ServedGeneration,
    /// Published replacements until the Runner releases them and an order reaps them.
    published: Vec<PackedPlace>,
    /// The checkout a replacement must succeed.
    head: HeadCheckout,
    /// The plan the Execution's grants were opened from.
    plan: LaunchPlan,
    slot: PackedSlot,
    execution: usize,
    tail_source: u64,
}

impl Held {
    /// Close the registrations the resident Runner released. The factory's
    /// checkout stays pinned by `serve` until the last Unit ends.
    fn reap(&mut self, runtime: &mut ContainedWorker) {
        let _ = self.root.reap(runtime);
        for place in self.published.extract_if(.., |place| place.retired()) {
            let _ = place.retire(runtime);
        }
    }
}

/// Admit the release at `root` from the code store at `code` and take its launch plan,
/// for a release whose launch plan a pool Execution can serve. The recipe is read within
/// `root.len` and decoded within `decoded_bytes`, the bounds the admitting envelope stated
/// (launch.md). Dev's supervisor passes the `frames` of its last admitted release, so
/// unchanged bodies replay.
pub(super) fn admit_packed(
    compiler: hirsel_core_ids::CompilerIdentity,
    code: &std::path::Path,
    root: ObjectRef,
    decoded_bytes: u64,
    frames: Option<&mut hirsel_core_driver::code_admission::DevFrames>,
) -> Result<(VerifiedRelease, LaunchPlan), Error> {
    let store = CodeStore::new(code);
    let limits = hirsel_core_driver::code_admission::AdmissionLimits {
        recipe_bytes: usize::try_from(root.len).map_err(|_| "recipe length exceeds the host")?,
        decoded_bytes: usize::try_from(decoded_bytes)
            .map_err(|_| "decoded length exceeds the host")?,
        ..local_admission_limits()
    };
    let root = root.hash;
    let release = match frames {
        Some(frames) => frames.admit_serving(compiler, &store, root, &limits)?,
        None => admit_local_serving(compiler, &store, root, &limits, &NativeSemantics)?,
    };
    // The plan takes every grant field from the admitted recipe.
    let plan = release
        .launch_plan(&NativeOptions::development(
            compiler,
            String::new(),
            PathBuf::new(),
            Link::Driver(PathBuf::new()),
            PathBuf::new(),
            PathBuf::new(),
        ))
        .map_err(|stop| stop.to_string())?;
    if release.serving_executor(&plan) != ServingExecutor::Packed {
        return Err("the release serves in a dedicated process".into());
    }
    Ok((release, plan))
}

#[derive(Default)]
struct AdmittedCache {
    releases: admitted::AdmittedCache,
    // One weak hint per pool, never an additional resident image or Place.
    prepared: PreparedRoutes,
}

struct Host<'a> {
    compiler: hirsel_core_ids::CompilerIdentity,
    pool: &'a HostPool,
    /// The bytes this pack host keeps unspent for its streamed seats' phases.
    workspace: Arc<WorkspacePool>,
    installer: &'static hirsel_code::ServingInstaller,
    board: Arc<Mutex<Board>>,
    places: BTreeMap<Child, Held>,
    admitted: AdmittedCache,
}

impl Host<'_> {
    /// Install the launcher-admitted module whose exact digest the order names.
    fn install(
        &mut self,
        code: &std::path::Path,
        root: hirsel_core_ir::release_recipe::ObjectRef,
        decoded_bytes: u64,
        module: &std::path::Path,
        digest: ContentHash,
    ) -> Result<(LaunchPlan, hirsel_mod::ServingRecipe, PackedImage, bool), Error> {
        let admitted =
            self.admitted
                .releases
                .get_or_load(self.compiler, code, root, decoded_bytes)?;
        let install = |refusal| format!("install: {refusal:?}");
        // A live generation's checked directory serves Start and Stage without
        // reading the module again.
        let (image, live) =
            match PackedImage::live(self.installer, &admitted.recipe, digest).map_err(install)? {
                Some(image) => (image, true),
                None => {
                    let file = File::open(module)?;
                    let image = PackedImage::open(self.installer, &admitted.recipe, &file, digest)
                        .map_err(install)?;
                    (image, false)
                }
            };
        Ok((admitted.plan.clone(), admitted.recipe.clone(), image, live))
    }

    #[expect(clippy::too_many_arguments, reason = "packed Place start rights")]
    fn start(
        &mut self,
        runtime: &mut ContainedWorker,
        start: Start,
        control: OwnedFd,
        front: OwnedFd,
        workdir: OwnedFd,
        stderr: OwnedFd,
        places: Option<OwnedFd>,
        seat: Option<SeatRights>,
        entries: EntryRights,
        resolver: Resolver,
        assets: Option<OwnedFd>,
        store: Option<OwnedFd>,
    ) -> Result<(), Error> {
        let child = start.launch.child();
        let Mode::Serving(generation, serve) = &start.launch.mode else {
            return Err("a pack host serves only a serving launch".into());
        };
        let mut trace = hirsel_rt_kernel::wake_phases::PackedStart::begin();
        let (plan, recipe, mut image, live) = self.install(
            &start.code,
            start.root,
            start.decoded_bytes,
            &start.module,
            ContentHash(start.digest),
        )?;
        if let Some(trace) = &mut trace {
            trace.adopted(live);
        }
        let loader = self.installer.loader();
        let slot = PackedSlot::new(loader);
        image.prestage(&self.admitted.prepared, start.n_place, plan.root_limit);
        if let Some(trace) = &mut trace {
            trace.staging();
        }
        let staged = slot
            .stage(runtime, 0, &image, plan.root_limit, start.n_place)
            .map_err(|error| format!("publish: {error:?}"))?;
        if let Some(trace) = &mut trace {
            trace.publishing();
        }
        let place = staged
            .publish(runtime)
            .map_err(|error| format!("publish: {error:?}"))?;
        self.admitted.prepared = place.prepared_routes();
        let execution_addr = std::ptr::from_ref(place.execution()).addr();
        if let Some(trace) = trace {
            let group = &child.group.name;
            trace.published(execution_addr, group, *generation, serve.store_id);
        }
        let head = place.head_checkout();
        let launch = serving_launch(&recipe, start.digest, &plan.target, start.n_place)
            .with_caller_birth(
                matches!(serve.room, super::session::ServingRoom::Required(_))
                    .then(|| child.group.name.clone()),
            )
            .with_wake(serve.idle)
            .with_serving_generation(*generation)
            .with_asset_generation(assets.as_ref().map(|_| start.launch.generation))
            .with_store_id(serve.store_id)
            .with_witness(serve.witness)
            .with_move_envelope(serve.move_envelope.clone())
            .with_retention(
                start
                    .launch
                    .mode
                    .retention_delivery(&start.launch.generation),
            )
            .with_hub_binding_bytes(serve.hub_bindings.clone())
            .with_classes(
                serve
                    .classes
                    .iter()
                    .filter_map(|c| {
                        <[u8; 5]>::try_from(c.tag.as_slice()).ok().map(|tag| {
                            hirsel_core_ids::launch::LaunchClass {
                                param: c.param,
                                tag,
                                bound: c.bound,
                                fence: c.fence.clone(),
                                key_bytes: c.key_bytes,
                                seed_bytes: c.seed_bytes,
                                front_origin: c.front_origin.clone(),
                                name: c.name.clone(),
                                incarnation: c.incarnation,
                                room: c.room.launch_room(),
                                tenant: c.tenant.clone(),
                                hub: c.hub.clone(),
                            }
                        })
                    })
                    .collect(),
            );
        let scope = ExecutionScope {
            workdir,
            assets,
            args: program_arguments(&start.launch, serve.activation),
            launch,
            // Standard output goes to /dev/null; standard error rides the launcher's
            // bounded tail pipe so a startup refusal reaches the host log.
            stdout: Some(null()?),
            stderr: Some(stderr),
            serving: Some(ServingScope {
                front: UnixStream::from(front),
                control: UnixStream::from(control),
                places: places.map(UnixStream::from),
                scratch: start.scratch,
            }),
        };
        let mut seat = seat;
        let hold = if start.journal {
            let workspace =
                SeatWorkspace::new(self.workspace.clone(), &start.launch, plan.root_limit);
            let hold = workspace.hold();
            seat.as_mut()
                .ok_or("a streamed seat without its rights")?
                .attach_workspace(Box::new(workspace))?;
            Some(hold)
        } else {
            None
        };
        let grants = ExecutionGrants::open_serving(&plan, scope, seat, resolver, store, entries)
            .map_err(|refusal| format!("grants: {refusal:?}"))?;
        let (stop, drain) = (place.stop_handle(), grants.stop_request());
        self.board
            .lock()
            .unwrap()
            .places
            .insert(child.clone(), Phase::Starting(None));
        let (board, ended) = (self.board.clone(), child.clone());
        // SAFETY: the grants come from the plan of the release this image was
        // assembled from. Apart from its stop handle, only this thread enters
        // its Execution besides the Place's own Units: to stage, publish or
        // abandon a replacement, between two order reads.
        let served = unsafe {
            place.serve(
                runtime,
                &mut loader.worker(),
                self.pool,
                grants,
                move |result| {
                    let status = match result {
                        Ok(code) => Status::Code(code.into()),
                        Err(_) => Status::Signal(libc::SIGKILL),
                    };
                    let mut board = board.lock().unwrap();
                    match board.places.get_mut(&ended) {
                        Some(Phase::Starting(early)) => *early = Some(status),
                        _ => {
                            board.places.remove(&ended);
                            board.tell(Notice::Ended(ended, status));
                            board.notify_reap();
                        }
                    }
                },
            )
        };
        let mut board = self.board.lock().unwrap();
        let early = match board.places.remove(&child) {
            Some(Phase::Starting(early)) => early,
            _ => None,
        };
        let root = served.map_err(|error| format!("serve: {error:?}"))?;
        board.tell(Notice::Started(child.clone()));
        match early {
            Some(status) => board.tell(Notice::Ended(child, status)),
            None => {
                board.places.insert(
                    child.clone(),
                    Phase::Serving {
                        stop,
                        drain,
                        workspace: hold,
                    },
                );
                static NEXT_TAIL_SOURCE: std::sync::atomic::AtomicU64 =
                    std::sync::atomic::AtomicU64::new(1);
                let held = Held {
                    generation: start.launch.generation,
                    staged: None,
                    root,
                    published: Vec::new(),
                    head,
                    plan,
                    slot,
                    execution: execution_addr,
                    tail_source: NEXT_TAIL_SOURCE
                        .fetch_add(1, std::sync::atomic::Ordering::Relaxed),
                };
                self.places.insert(child, held);
            }
        }
        Ok(())
    }

    fn stage(&mut self, runtime: &mut ContainedWorker, stage: &Stage) -> Result<(), Unstaged> {
        let failed = |error: Error| Unstaged::Failed(error.to_string());
        if !self.places.contains_key(&stage.child) {
            return Err(failed("the pack host does not serve this Place".into()));
        }
        let (plan, _recipe, image, _live) = self
            .install(
                &stage.code,
                stage.root,
                stage.decoded_bytes,
                &stage.module,
                ContentHash(stage.digest),
            )
            .map_err(failed)?;
        let held = self.places.get_mut(&stage.child).expect("checked above");
        if held.generation != stage.generation || !same_grants(&held.plan, &plan) {
            return Err(Unstaged::Grants);
        }
        Self::abandon(runtime, held).map_err(failed)?;
        let staged = held
            .slot
            .stage_replacement(runtime, &held.head, &image, plan.root_limit, stage.n_place)
            .map_err(|error| match error {
                PackedError::Draining(handle) => Unstaged::Draining(handle),
                PackedError::Slot(hirsel_code::Stop::Capacity) => Unstaged::Failed(format!(
                    "stage: Capacity ({})",
                    crate::launch_settings::MODULE_RETIRED.key,
                )),
                error => Unstaged::Failed(format!("stage: {error:?}")),
            })?;
        held.staged = Some(staged);
        Ok(())
    }

    /// Release the lease of the candidate still staged for `held`, if any, and
    /// finish its table.
    fn abandon(runtime: &mut ContainedWorker, held: &mut Held) -> Result<(), Error> {
        if let Some(candidate) = held.staged.take() {
            candidate
                .abandon(runtime)
                .map_err(|error| format!("abandon: {error:?}"))?;
        }
        Ok(())
    }

    fn publish(&mut self, runtime: &mut ContainedWorker, child: &Child) -> Result<(), Error> {
        let held = self
            .places
            .get_mut(child)
            .ok_or("the pack host does not serve this Place")?;
        let staged = held.staged.take().ok_or("no replacement is staged")?;
        let place = staged
            .publish(runtime)
            .map_err(|error| format!("publish: {error:?}"))?;
        held.head = place.head_checkout();
        held.published.push(place);
        Ok(())
    }

    fn stop(&self, child: &Child, kill: bool) {
        stop_place(&mut self.board.lock().unwrap(), child, kill);
    }

    fn reap_places(&mut self, runtime: &mut ContainedWorker) -> bool {
        let ended: Vec<Held> = {
            let board = self.board.lock().unwrap();
            let gone: Vec<Child> = self
                .places
                .keys()
                .filter(|c| !board.places.contains_key(*c))
                .cloned()
                .collect();
            gone.into_iter()
                .filter_map(|c| self.places.remove(&c))
                .collect()
        };
        let reaped = !ended.is_empty();
        drop(ended);
        for held in self.places.values_mut() {
            held.reap(runtime);
        }
        reaped
    }

    fn orders(
        &mut self,
        runtime: &mut ContainedWorker,
        mut orders: UnixStream,
        room: &super::session::PoolId,
    ) -> io::Result<()> {
        let mut reap_rx = self.board.lock().unwrap().take_reap_rx();
        let (mut dirty_reap, mut last_collect) = (false, std::time::Instant::now());
        loop {
            self.board.lock().unwrap().check()?;
            dirty_reap |= self.reap_places(runtime);
            if let Some(rx) = reap_rx.as_mut() {
                let polled = notices::poll_orders(&orders, rx, if dirty_reap { 500 } else { -1 })?;
                if polled.reap_woken {
                    dirty_reap |= self.reap_places(runtime);
                }
                if dirty_reap
                    && (polled.timed_out
                        || !polled.order_ready
                        || last_collect.elapsed() >= std::time::Duration::from_millis(500))
                {
                    hirsel_core_driver::working_sets::release_unused_pages();
                    dirty_reap = false;
                    last_collect = std::time::Instant::now();
                }
                if !polled.order_ready {
                    continue;
                }
            }
            let (bytes, rights) = match read_message(&mut orders) {
                Ok(message) => message,
                Err(error) => {
                    self.board.lock().unwrap().check()?;
                    if error.kind() == io::ErrorKind::UnexpectedEof {
                        return Ok(());
                    }
                    return Err(error);
                }
            };
            dirty_reap |= self.reap_places(runtime);
            match Order::decode(&bytes)? {
                Order::Start(start) => {
                    let child = start.launch.child();
                    if !matches!(&start.launch.mode, Mode::Serving(_, serve) if serve.room.pool().as_ref() == Some(room))
                    {
                        self.board.lock().unwrap().tell(Notice::Refused(
                            child,
                            "start outside the locked Room".into(),
                        ));
                        continue;
                    }
                    let mut rights = rights.into_iter();
                    let absent = || malformed("pack host start rights");
                    let control = rights.next().ok_or_else(absent)?;
                    let front = rights.next().ok_or_else(absent)?;
                    let workdir = rights.next().ok_or_else(absent)?;
                    let stderr = rights.next().ok_or_else(absent)?;
                    let places = start
                        .places
                        .then(|| rights.next().ok_or_else(absent))
                        .transpose()?;
                    let has_secret_rights = matches!(&start.launch.mode, Mode::Serving(..))
                        && start.launch.seat.is_some();
                    // A seat backs the Store itself; package dev still supplies its `<store>/app`
                    // directory so a manifest's `Dir(".")` does not cover `<store>/fleet`.
                    if has_secret_rights != start.journal {
                        return Err(absent());
                    }
                    let entry_pipe = (has_secret_rights || start.entry_rights)
                        .then(|| rights.next().ok_or_else(absent))
                        .transpose()?;
                    let journal = start
                        .journal
                        .then(|| {
                            Ok::<_, io::Error>((
                                rights.next().ok_or_else(absent)?,
                                rights.next().ok_or_else(absent)?,
                                rights.next().ok_or_else(absent)?,
                            ))
                        })
                        .transpose()?;
                    let assets = start
                        .assets
                        .then(|| rights.next().ok_or_else(absent))
                        .transpose()?;
                    let store = start
                        .store
                        .then(|| rights.next().ok_or_else(absent))
                        .transpose()?;
                    let resolver = match start.resolver {
                        None => Resolver::default(),
                        Some(instance) => {
                            Resolver::launcher(hirsel_core_net::resolver::Client::new(
                                UnixStream::from(rights.next().ok_or_else(absent)?),
                                instance,
                            ))
                        }
                    };
                    if rights.next().is_some() {
                        return Err(absent());
                    }
                    let started = entry_pipe
                        .map(|pipe| EntryRights::receive(pipe, has_secret_rights))
                        .transpose()
                        .map(Option::unwrap_or_default)
                        .and_then(|(entries, mut seat)| {
                            if let Some((data, control, object)) = journal {
                                seat.as_mut()
                                    .ok_or_else(absent)?
                                    .attach_journal(data, control, object)?;
                            }
                            Ok((entries, seat))
                        })
                        .map_err(Error::from)
                        .and_then(|(entries, seat)| {
                            self.start(
                                runtime, *start, control, front, workdir, stderr, places, seat,
                                entries, resolver, assets, store,
                            )
                        });
                    if let Err(error) = started {
                        let mut board = self.board.lock().unwrap();
                        board.tell(Notice::Refused(child, error.to_string()));
                    }
                }
                Order::Stop(child) => self.stop(&child, false),
                Order::Kill(child) => self.stop(&child, true),
                Order::Stage(stage) => {
                    let notice = match self.stage(runtime, &stage) {
                        Ok(()) => Notice::Staged(stage.child),
                        Err(why) => Notice::Unstaged(stage.child, why),
                    };
                    self.board.lock().unwrap().tell(notice);
                }
                Order::Publish(child) => {
                    let notice = match self.publish(runtime, &child) {
                        Ok(()) => Notice::Published(child),
                        Err(error) => Notice::Unstaged(child, Unstaged::Failed(error.to_string())),
                    };
                    self.board.lock().unwrap().tell(notice);
                }
                Order::Abandon(child) => {
                    // A Place that has ended dropped its candidate with it.
                    if let Some(held) = self.places.get_mut(&child)
                        && let Err(error) = Self::abandon(runtime, held)
                    {
                        let why = Unstaged::Failed(error.to_string());
                        self.board
                            .lock()
                            .unwrap()
                            .tell(Notice::Unstaged(child, why));
                    }
                }
                Order::Tail(req_id, child, cursor, max_bytes) => {
                    let outcome = self.tail_place(&child, &cursor, max_bytes as usize);
                    self.board
                        .lock()
                        .unwrap()
                        .tell(Notice::Tailed(req_id, outcome));
                }
            }
        }
    }
}

/// The pack host's process: one pool, and the launcher's orders until its
/// stream ends. The process's exit ends every Place it still serves.
///
/// # Safety
///
/// Call only at single-threaded process startup, with any telemetry descriptor
/// transferred by the launcher and still unowned in this process.
#[doc(hidden)]
pub unsafe fn run_worker(
    compiler: hirsel_core_ids::CompilerIdentity,
    workspace: WorkspaceSettings,
    room: &str,
    retired_code_bytes: u64,
) -> i32 {
    let Some(room) = super::session::PoolId::from_argument(room) else {
        eprintln!("hirsel pack host: invalid pool");
        return 1;
    };
    // SAFETY: fcntl duplicates an open descriptor without taking ownership.
    let order_fd = unsafe { libc::fcntl(ORDER_FD, libc::F_DUPFD_CLOEXEC, 0) };
    if order_fd < 0 {
        eprintln!("hirsel pack host: missing launcher order stream");
        return 1;
    }
    // SAFETY: fcntl returned a newly owned descriptor.
    let orders = UnixStream::from(unsafe { OwnedFd::from_raw_fd(order_fd) });
    if let Err(error) = orders.peer_addr() {
        eprintln!("hirsel pack host: invalid launcher order stream: {error}");
        return 1;
    }
    // SAFETY: the worker has started no thread yet.
    if let Err(error) = unsafe { hirsel_rt_kernel::telemetry::bootstrap() } {
        eprintln!("hirsel pack host: {error}");
        return 1;
    }
    let workers = hirsel_rt_kernel::units::resolve_workers(0, 0);
    let served = HostPool::scope(workers, POOL_BYTES, |pool| {
        let installer =
            start_installer(retired_code_bytes).map_err(|refused| format!("{refused:?}"))?;
        let notices = orders.try_clone().and_then(Board::new);
        let board = Arc::new(Mutex::new(notices.map_err(|e| e.to_string())?));
        let watched = Arc::downgrade(&board);
        let hold = std::time::Duration::from_millis(workspace.hold_ms);
        std::thread::Builder::new()
            .name("hirsel-pack-holds".into())
            .spawn(move || watch_holds(watched, hold))
            .map_err(|error| error.to_string())?;
        let mut host = Host {
            compiler,
            pool,
            workspace: WorkspacePool::new(workspace),
            installer,
            board,
            places: BTreeMap::new(),
            admitted: AdmittedCache::default(),
        };
        ContainedWorker::scope(|runtime| host.orders(runtime, orders, &room))
            .map_err(|stop| format!("{stop:?}"))?
            .map_err(|error| error.to_string())
    });
    match served.and_then(std::convert::identity) {
        Ok(()) => 0,
        Err(error) => {
            eprintln!("hirsel pack host: {error}");
            70
        }
    }
}

/// The pool's own root allowance, apart from each Place's.
const POOL_BYTES: u64 = 256 << 20;
/// Installed Place code slab band and capacity (`hirsel_code::Loader::new` caps at 1 GiB).
const BAND_BYTES: usize = 1 << 30;
const INSTALLED_BYTES: u64 = 1 << 30;

fn start_installer(
    retired_code_bytes: u64,
) -> Result<&'static hirsel_code::ServingInstaller, hirsel_pack::Refused> {
    hirsel_pack::start_serving(hirsel_pack::config(
        0,
        hirsel_mod::Mask::PROVIDER,
        BAND_BYTES,
        INSTALLED_BYTES,
        retired_code_bytes,
    ))
}

#[doc(hidden)]
pub fn parse_retired_code_bytes(arg: &std::ffi::OsStr) -> Option<u64> {
    crate::launch_settings::MODULE_RETIRED
        .parse(arg.to_str()?)
        .ok()
}
