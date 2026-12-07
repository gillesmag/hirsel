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
mod describe;
mod notices;
pub use describe::inspect_packed_place;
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
mod workspace;
pub(super) use workspace::SeatWorkspace;

use super::session::{Child, Launch, Mode, Reader, Status, Wire, Writer, malformed};
use crate::resident::wire::read_message;
#[cfg(test)]
use crate::resident::wire::write_message;
use hirsel_core_driver::code_admission::{
    NativeSemantics, VerifiedRelease, admit_local_serving, limits::local_admission_limits,
};
use hirsel_core_driver::code_store::CodeStore;
use hirsel_core_driver::native::recipe_build::{ServingExecutor, read_packed_launch};
use hirsel_core_driver::{Link, NativeOptions};
use hirsel_core_ids::ContentHash;
use hirsel_core_ir::release_recipe::ObjectRef;
use hirsel_core_net::{LaunchPlan, resolver};
use hirsel_pack::packed_place::{
    HeadCheckout, PackedError, PackedImage, PackedPlace, PackedSlot, PlaceStop, ServedGeneration,
    StagedPlace, serving_launch,
};
use hirsel_rt_host::entry::{ExecutionGrants, ExecutionScope, ServingScope, StopRequest};
use hirsel_rt_host::{host::resolver::Resolver, secret::rights::SeatRights};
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
    /// Another handle on a packed image, for an `Images` that answers it more than once.
    pub(crate) fn copy(&self) -> Option<Self> {
        let super::Artifact::Packed(place) = &self.artifact else {
            return None;
        };
        Some(Self {
            sealed: Vec::new(),
            artifact: super::Artifact::Packed(super::PackedRelease {
                code: place.code.clone(),
                root: place.root,
                module: place.module.clone(),
            }),
            services: self.services.clone(),
            digest: self.digest,
            assembly: self.assembly,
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
    pub(crate) fn packed(
        identity: hirsel_core_ids::CompilerIdentity,
        code: PathBuf,
        module: PathBuf,
        frames: Option<&mut hirsel_core_driver::code_admission::DevFrames>,
    ) -> Result<(Self, Vec<u8>, String), String> {
        // The launcher names the module by the digest its head and block table
        // compose to, reading no block. The pack host's open reads and checks
        // every block it does not already hold verified against that digest.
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
        let (release, plan) =
            admit_packed(identity, &code, root, frames).map_err(|error| error.to_string())?;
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
            sealed: Vec::new(),
            artifact: super::Artifact::Packed(super::PackedRelease { code, root, module }),
            services,
            assembly: digest,
            recording: false,
            prefix: Vec::new(),
            edge: None,
            env: None,
        };
        Ok((image, recipe.factory.revision.0.to_vec(), plan.target))
    }
}

pub(crate) fn dev_pack_service_refusal(services: &hirsel_launch::Services) -> Option<&'static str> {
    if services.resolver.needed() {
        return Some("the release needs the launcher's resolver in its own process");
    }
    if services.needs_places() {
        return Some("the Place takes the places stream");
    }
    None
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
    pub(super) module: PathBuf,
    /// The module digest verified by the launcher.
    pub(super) digest: [u8; 32],
    pub(super) n_place: u64,
    pub(super) scratch: PathBuf,
    pub(super) places: bool,
    pub(super) resolver: Option<resolver::Instance>,
    pub(super) journal: bool,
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
    pub(super) child: Child,
    pub(super) code: PathBuf,
    pub(super) root: hirsel_core_ir::release_recipe::ObjectRef,
    pub(super) module: PathBuf,
    pub(super) digest: [u8; 32],
    pub(super) n_place: u64,
}

pub(super) enum Order {
    /// Comes with the Place's lifecycle stream and its Front stream, in that order,
    /// then its `places` stream when its release has a `Places` or `places.Seed`
    /// parameter (launch.md "Serving executor").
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
}

fn path(r: &mut Reader<'_>) -> io::Result<PathBuf> {
    Ok(PathBuf::from(r.string()?))
}

fn hash(r: &mut Reader<'_>) -> io::Result<[u8; 32]> {
    r.bytes()?
        .try_into()
        .map_err(|_| malformed("pack host digest"))
}

fn text(path: &std::path::Path) -> &[u8] {
    path.as_os_str().as_encoded_bytes()
}

impl Wire for Order {
    fn put(&self, w: &mut Writer) {
        match self {
            Self::Start(start) => {
                w.u32(1);
                start.launch.put(w);
                w.bytes(text(&start.code));
                w.bytes(&start.root.hash.0);
                w.u64(start.root.len);
                w.bytes(text(&start.module));
                w.bytes(&start.digest);
                w.u64(start.n_place);
                w.bytes(text(&start.scratch));
                w.bool(start.places);
                w.option(&start.resolver, |w, instance| w.bytes(instance));
                w.bool(start.journal);
                w.bool(start.assets);
                w.bool(start.store);
            }
            Self::Stop(child) => {
                w.u32(2);
                child.put(w);
            }
            Self::Kill(child) => {
                w.u32(3);
                child.put(w);
            }
            Self::Stage(stage) => {
                w.u32(4);
                stage.child.put(w);
                w.bytes(text(&stage.code));
                w.bytes(&stage.root.hash.0);
                w.u64(stage.root.len);
                w.bytes(text(&stage.module));
                w.bytes(&stage.digest);
                w.u64(stage.n_place);
            }
            Self::Publish(child) => {
                w.u32(5);
                child.put(w);
            }
            Self::Abandon(child) => {
                w.u32(6);
                child.put(w);
            }
        }
    }
    fn get(r: &mut Reader<'_>) -> io::Result<Self> {
        Ok(match r.u32()? {
            1 => Self::Start(Box::new(Start {
                launch: Launch::get(r)?,
                code: path(r)?,
                root: hirsel_core_ir::release_recipe::ObjectRef {
                    hash: ContentHash(hash(r)?),
                    len: r.u64()?,
                },
                module: path(r)?,
                digest: hash(r)?,
                n_place: r.u64()?,
                scratch: path(r)?,
                places: r.bool()?,
                resolver: r.option(|r| {
                    r.slice()?
                        .try_into()
                        .map_err(|_| malformed("resolver instance"))
                })?,
                journal: r.bool()?,
                assets: r.bool()?,
                store: r.bool()?,
            })),
            2 => Self::Stop(Child::get(r)?),
            3 => Self::Kill(Child::get(r)?),
            4 => Self::Stage(Box::new(Stage {
                child: Child::get(r)?,
                code: path(r)?,
                root: hirsel_core_ir::release_recipe::ObjectRef {
                    hash: ContentHash(hash(r)?),
                    len: r.u64()?,
                },
                module: path(r)?,
                digest: hash(r)?,
                n_place: r.u64()?,
            })),
            5 => Self::Publish(Child::get(r)?),
            6 => Self::Abandon(Child::get(r)?),
            _ => return Err(malformed("pack host order")),
        })
    }
}

impl Wire for Notice {
    fn put(&self, w: &mut Writer) {
        match self {
            Self::Started(child) => {
                w.u32(1);
                child.put(w);
            }
            Self::Refused(child, why) => {
                w.u32(2);
                child.put(w);
                w.bytes(why.as_bytes());
            }
            Self::Ended(child, status) => {
                w.u32(3);
                child.put(w);
                let (tag, value) = match *status {
                    Status::Code(code) => (0, code),
                    Status::Signal(signal) => (1, signal),
                    Status::Unconfirmed => unreachable!("a packed Place has no exec pipe"),
                };
                w.u32(tag);
                w.i32(value);
            }
            Self::Staged(child) => {
                w.u32(4);
                child.put(w);
            }
            Self::Published(child) => {
                w.u32(5);
                child.put(w);
            }
            Self::Drain(child) => {
                w.u32(7);
                child.put(w);
            }
            Self::Unstaged(child, why) => {
                w.u32(6);
                child.put(w);
                match why {
                    Unstaged::Grants => w.u32(0),
                    Unstaged::Failed(why) => {
                        w.u32(1);
                        w.bytes(why.as_bytes());
                    }
                    Unstaged::Draining(handle) => {
                        w.u32(2);
                        w.u64(*handle);
                    }
                }
            }
        }
    }
    fn get(r: &mut Reader<'_>) -> io::Result<Self> {
        Ok(match r.u32()? {
            1 => Self::Started(Child::get(r)?),
            2 => Self::Refused(Child::get(r)?, r.string()?),
            3 => {
                let child = Child::get(r)?;
                let status = match (r.u32()?, r.i32()?) {
                    (0, code) => Status::Code(code),
                    (1, signal) => Status::Signal(signal),
                    _ => return Err(malformed("pack host status")),
                };
                Self::Ended(child, status)
            }
            4 => Self::Staged(Child::get(r)?),
            5 => Self::Published(Child::get(r)?),
            6 => {
                let child = Child::get(r)?;
                let why = match r.u32()? {
                    0 => Unstaged::Grants,
                    1 => Unstaged::Failed(r.string()?),
                    2 => Unstaged::Draining(r.u64()?),
                    _ => return Err(malformed("pack host unstaged reason")),
                };
                Self::Unstaged(child, why)
            }
            7 => Self::Drain(Child::get(r)?),
            _ => return Err(malformed("pack host notice")),
        })
    }
}

/// A Place between its start order and its end.
enum Phase {
    /// Its factory is being admitted; an end that arrives first waits here.
    Starting(Option<Status>),
    Serving {
        stop: PlaceStop,
        drain: Option<StopRequest>,
    },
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
/// for a release whose launch plan a pool Execution can serve. The recipe is read
/// within `root.len`, the length the caller admitted (launch.md). Dev's supervisor
/// passes the `frames` of its last admitted release, so unchanged bodies replay.
pub(super) fn admit_packed(
    compiler: hirsel_core_ids::CompilerIdentity,
    code: &std::path::Path,
    root: ObjectRef,
    frames: Option<&mut hirsel_core_driver::code_admission::DevFrames>,
) -> Result<(VerifiedRelease, LaunchPlan), Error> {
    let store = CodeStore::new(code);
    let limits = hirsel_core_driver::code_admission::AdmissionLimits {
        recipe_bytes: usize::try_from(root.len).map_err(|_| "recipe length exceeds the host")?,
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

struct Host<'a> {
    compiler: hirsel_core_ids::CompilerIdentity,
    pool: &'a HostPool,
    installer: &'static hirsel_code::ServingInstaller,
    board: Arc<Mutex<Board>>,
    places: BTreeMap<Child, Held>,
    admitted: Option<AdmittedPacked>,
}

/// Keep the last checked launch and descriptor facts without retaining the
/// verified Core closure or pinning native code while the Place is idle.
struct AdmittedPacked {
    code: PathBuf,
    plan: LaunchPlan,
    recipe: hirsel_mod::ServingRecipe,
}

/// The wake phase that says whether a Start used a live generation's checked
/// binding directory or installed the module cold.
fn directory_phase(live: bool) -> &'static str {
    if live {
        "directory_hit"
    } else {
        "directory_built"
    }
}

impl Host<'_> {
    /// Install the launcher-admitted module whose exact digest the order names.
    fn install(
        &mut self,
        code: &std::path::Path,
        root: hirsel_core_ir::release_recipe::ObjectRef,
        module: &std::path::Path,
        digest: ContentHash,
    ) -> Result<(LaunchPlan, hirsel_mod::ServingRecipe, PackedImage, bool), Error> {
        if self
            .admitted
            .as_ref()
            .is_none_or(|admitted| admitted.code != code || admitted.recipe.root != root.hash)
        {
            let (recipe, plan) = read_packed_launch(&CodeStore::new(code), root, self.compiler)?;
            self.admitted = Some(AdmittedPacked {
                code: code.to_owned(),
                plan,
                recipe,
            });
        }
        let admitted = self.admitted.as_ref().expect("admitted above");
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

    fn start(
        &mut self,
        runtime: &mut ContainedWorker,
        start: Start,
        control: OwnedFd,
        front: OwnedFd,
        workdir: OwnedFd,
        places: Option<OwnedFd>,
        seat: Option<SeatRights>,
        resolver: Resolver,
        assets: Option<OwnedFd>,
        store: Option<OwnedFd>,
    ) -> Result<(), Error> {
        let child = start.launch.child();
        let Mode::Serving(generation, serve) = &start.launch.mode else {
            return Err("a pack host serves only a serving launch".into());
        };
        let trace_wake = hirsel_rt_kernel::wake_phases::enabled();
        let child_start_ns = trace_wake.then(hirsel_rt_kernel::wake_phases::now_ns);
        let (plan, recipe, image, live) = self.install(
            &start.code,
            start.root,
            &start.module,
            ContentHash(start.digest),
        )?;
        let pool_adopted_ns = trace_wake.then(hirsel_rt_kernel::wake_phases::now_ns);
        let loader = self.installer.loader();
        let slot = PackedSlot::new(loader);
        let place = slot
            .stage(runtime, 0, &image, plan.root_limit, start.n_place)
            .and_then(|staged| staged.publish(runtime))
            .map_err(|error| format!("publish: {error:?}"))?;
        if let (Some(child_start_ns), Some(pool_adopted_ns)) = (child_start_ns, pool_adopted_ns) {
            let image_slot_selected_ns = hirsel_rt_kernel::wake_phases::now_ns();
            hirsel_rt_kernel::wake_phases::register_execution(
                std::ptr::from_ref(place.execution()) as usize,
                "packed",
                &child.group.name,
                *generation,
                serve.store_id,
                &[
                    ("child_start", child_start_ns),
                    ("pool_adopted", pool_adopted_ns),
                    (directory_phase(live), pool_adopted_ns),
                    ("image_slot_selected", image_slot_selected_ns),
                ],
            );
        }
        let head = place.head_checkout();
        let launch = serving_launch(&recipe, start.digest, &plan.target, start.n_place)
            .with_wake(serve.idle)
            .with_serving_generation(*generation)
            .with_store_id(serve.store_id)
            .with_witness(serve.witness)
            .with_move_envelope(serve.move_envelope.clone());
        let scope = ExecutionScope {
            workdir,
            assets,
            args: program_arguments(&start.launch, serve.activation),
            launch,
            // As for a dedicated child, whose standard streams are /dev/null.
            stdout: Some(null()?),
            stderr: Some(null()?),
            serving: Some(ServingScope {
                front: UnixStream::from(front),
                control: UnixStream::from(control),
                places: places.map(UnixStream::from),
                scratch: start.scratch,
            }),
        };
        let mut seat = seat;
        if start.journal {
            let workspace = SeatWorkspace::new(&start.launch, plan.root_limit);
            seat.as_mut()
                .ok_or("a streamed seat without its rights")?
                .attach_workspace(Box::new(workspace))?;
        }
        let grants = ExecutionGrants::open_serving(&plan, scope, seat, resolver, store)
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
                board
                    .places
                    .insert(child.clone(), Phase::Serving { stop, drain });
                let held = Held {
                    staged: None,
                    root,
                    published: Vec::new(),
                    head,
                    plan,
                    slot,
                };
                self.places.insert(child, held);
            }
        }
        Ok(())
    }

    // Hirsel gap: a Stage names no asset generation, so a staged release keeps the tree its
    // head was started with, whether it serves hot here or the launcher replaces the Place
    // cold (`cold_launch` copies the head's launch); a new generation reaches a packed Place
    // only through a Start that names it.
    fn stage(&mut self, runtime: &mut ContainedWorker, stage: &Stage) -> Result<(), Unstaged> {
        let failed = |error: Error| Unstaged::Failed(error.to_string());
        if !self.places.contains_key(&stage.child) {
            return Err(failed("the pack host does not serve this Place".into()));
        }
        let (plan, _recipe, image, _live) = self
            .install(
                &stage.code,
                stage.root,
                &stage.module,
                ContentHash(stage.digest),
            )
            .map_err(failed)?;
        let held = self.places.get_mut(&stage.child).expect("checked above");
        if !same_grants(&held.plan, &plan) {
            return Err(Unstaged::Grants);
        }
        Self::abandon(runtime, held).map_err(failed)?;
        let staged = held
            .slot
            .stage_replacement(runtime, &held.head, &image, plan.root_limit, stage.n_place)
            .map_err(|error| match error {
                PackedError::Draining(handle) => Unstaged::Draining(handle),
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
        let mut board = self.board.lock().unwrap();
        let Some(Phase::Serving { stop, drain }) = board.places.get(child) else {
            return;
        };
        match drain {
            Some(drain) if !kill => stop.request_drain(drain),
            None if !kill => board.tell(Notice::Drain(child.clone())),
            _ => {
                stop.request_host_stop();
            }
        }
    }

    fn orders(&mut self, runtime: &mut ContainedWorker, mut orders: UnixStream) -> io::Result<()> {
        loop {
            self.board.lock().unwrap().check()?;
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
            {
                let board = self.board.lock().unwrap();
                self.places
                    .retain(|child, _| board.places.contains_key(child));
            }
            for held in self.places.values_mut() {
                held.reap(runtime);
            }
            match Order::decode(&bytes)? {
                Order::Start(start) => {
                    let child = start.launch.child();
                    let mut rights = rights.into_iter();
                    let absent = || malformed("pack host start rights");
                    let control = rights.next().ok_or_else(absent)?;
                    let front = rights.next().ok_or_else(absent)?;
                    let workdir = rights.next().ok_or_else(absent)?;
                    let places = start
                        .places
                        .then(|| rights.next().ok_or_else(absent))
                        .transpose()?;
                    let has_secret_rights = matches!(&start.launch.mode, Mode::Serving(..))
                        && start.launch.seat.is_some();
                    // A seat backs the Store itself, so a start with one takes no directory.
                    if start.store && start.launch.seat.is_some() {
                        return Err(absent());
                    }
                    let seat = has_secret_rights
                        .then(|| rights.next().ok_or_else(absent))
                        .transpose()?;
                    let resolver = if let Some(instance) = start.resolver {
                        let socket = UnixStream::from(rights.next().ok_or_else(absent)?);
                        socket.peer_addr()?;
                        Resolver::launcher(resolver::Client::new(socket, instance))
                    } else {
                        Resolver::default()
                    };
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
                    if rights.next().is_some() {
                        return Err(absent());
                    }
                    let started = seat
                        .map(|pipe| SeatRights::receive(pipe, start.journal))
                        .transpose()
                        .and_then(|mut seat| {
                            if let Some((data, control, object)) = journal {
                                seat.as_mut()
                                    .ok_or_else(absent)?
                                    .attach_journal(data, control, object)?;
                            }
                            Ok(seat)
                        })
                        .map_err(Error::from)
                        .and_then(|seat| {
                            self.start(
                                runtime, *start, control, front, workdir, places, seat, resolver,
                                assets, store,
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
            }
        }
    }
}

/// Whether two launch plans give an Execution the same grant table. The root
/// limit, Place allowance and target are not grants: a replacement registers
/// under its own.
fn same_grants(head: &LaunchPlan, next: &LaunchPlan) -> bool {
    let LaunchPlan {
        parameters,
        directories,
        grant_mask,
        net_rules,
        unix_roots,
        env_patterns,
        secret_grants,
        cred_grants,
        loader_pools,
        root_limit: _,
        place_allowance: _,
        target: _,
    } = head;
    *parameters == next.parameters
        && *directories == next.directories
        && *grant_mask == next.grant_mask
        && *net_rules == next.net_rules
        && *unix_roots == next.unix_roots
        && *env_patterns == next.env_patterns
        && *secret_grants == next.secret_grants
        && *cred_grants == next.cred_grants
        && *loader_pools == next.loader_pools
}

/// The pack host's process: one pool, and the launcher's orders until its
/// stream ends. The process's exit ends every Place it still serves.
///
/// # Safety
///
/// Call only at single-threaded process startup, with any telemetry descriptor
/// transferred by the launcher and still unowned in this process.
#[doc(hidden)]
pub unsafe fn run_worker(compiler: hirsel_core_ids::CompilerIdentity) -> i32 {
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
    let workers = std::thread::available_parallelism().map_or(1, usize::from);
    let served = HostPool::scope(workers, POOL_BYTES, |pool| {
        let installer = hirsel_pack::start_serving(hirsel_pack::config(
            0,
            hirsel_mod::Mask::PROVIDER,
            BAND_BYTES,
            INSTALLED_BYTES,
            RETIRED_BYTES,
        ))
        .map_err(|refused| format!("{refused:?}"))?;
        let notices = orders.try_clone().and_then(Board::new);
        let board = Arc::new(Mutex::new(notices.map_err(|e| e.to_string())?));
        let mut host = Host {
            compiler,
            pool,
            installer,
            board,
            places: BTreeMap::new(),
            admitted: None,
        };
        ContainedWorker::scope(|runtime| host.orders(runtime, orders))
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
/// Address space for installed Place code, and the bytes it may hold: the code slab's
/// largest band (`hirsel_code::Loader::new` refuses more than 1 GiB).
const BAND_BYTES: usize = 1 << 30;
const INSTALLED_BYTES: u64 = 1 << 30;
/// The code a switch may leave retired while live references hold it. A Place's dev
/// image places its cells at edit density, two to four times its packed size, so a
/// switch retires a 50-70 MB image where the release default allows 64 MiB in all.
const RETIRED_BYTES: u64 = 256 << 20;
