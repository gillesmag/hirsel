//! The launcher's pack host (docs/spec/launch.md "Serving executor",
//! docs/spec/packing.md): a second process of this executable that serves every
//! packed Place as an Execution of one pool. The launcher orders each start with
//! the Place's lifecycle and Front streams; the host installs the assembled Place
//! module against the admitted recipe, stages and publishes it, and serves its
//! factory with grants opened from that recipe's launch plan.
use super::session::{Child, Launch, Mode, Reader, Status, Wire, Writer, malformed};
use crate::resident::wire::{read_message, write_message};
use hirsel_core_driver::code_admission::{
    NativeSemantics, admit_local, limits::local_admission_limits,
};
use hirsel_core_driver::code_store::CodeStore;
use hirsel_core_driver::native::recipe_build::ServingExecutor;
use hirsel_core_driver::{Link, NativeOptions};
use hirsel_core_ids::ContentHash;
use hirsel_core_ids::launch::Metadata;
use hirsel_core_rt::entry::{ExecutionGrants, ExecutionScope, ServingScope, StopRequest};
use hirsel_pack::packed_place::{PackedImage, PackedSlot, PlaceStop};
use hirsel_rt_kernel::run_stop::ContainedWorker;
use hirsel_rt_kernel::units::HostPool;
use std::collections::BTreeMap;
use std::fs::File;
use std::io;
use std::os::fd::{FromRawFd, OwnedFd, RawFd};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

/// The one argument that selects the pack host in this executable.
pub(crate) const WORKER: &str = "launcher-pack-host";
/// The pack host's end of the launcher's order stream.
pub(super) const ORDER_FD: RawFd = 3;

/// One packed start: the launch as the host session ordered it, and where the
/// launcher keeps the admitted release and its assembled Place module.
pub(super) struct Start {
    pub(super) launch: Launch,
    pub(super) code: PathBuf,
    pub(super) root: ContentHash,
    pub(super) module: PathBuf,
    /// The digest of the release's executable image, as a dedicated child reports it.
    pub(super) digest: [u8; 32],
    pub(super) n_place: u64,
    pub(super) scratch: PathBuf,
}

pub(super) enum Order {
    /// Comes with the Place's lifecycle stream and its Front stream, in that order.
    Start(Box<Start>),
    /// The ordinary drain: the Place's Process grant is asked to stop.
    Stop(Child),
    /// A run stop on the Place's Execution.
    Kill(Child),
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Notice {
    Started(Child),
    Refused(Child, String),
    /// After the Place's last Unit and its registration have retired.
    Ended(Child, Status),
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
                w.bytes(&start.root.0);
                w.bytes(text(&start.module));
                w.bytes(&start.digest);
                w.u64(start.n_place);
                w.bytes(text(&start.scratch));
            }
            Self::Stop(child) => {
                w.u32(2);
                child.put(w);
            }
            Self::Kill(child) => {
                w.u32(3);
                child.put(w);
            }
        }
    }
    fn get(r: &mut Reader<'_>) -> io::Result<Self> {
        Ok(match r.u32()? {
            1 => Self::Start(Box::new(Start {
                launch: Launch::get(r)?,
                code: path(r)?,
                root: ContentHash(hash(r)?),
                module: path(r)?,
                digest: hash(r)?,
                n_place: r.u64()?,
                scratch: path(r)?,
            })),
            2 => Self::Stop(Child::get(r)?),
            3 => Self::Kill(Child::get(r)?),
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
                };
                w.u32(tag);
                w.i32(value);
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

/// The notice stream and the Places it reports on. An end is reported from a
/// pool worker, so every notice is written under this one lock, and no pool
/// call is made while it is held.
struct Board {
    notices: UnixStream,
    places: BTreeMap<Child, Phase>,
}

impl Board {
    fn tell(&mut self, notice: Notice) {
        // A launcher that has gone ends this host at its next order read.
        let _ = write_message(&mut self.notices, &notice.encode(), &[]);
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

struct Host<'a> {
    pool: &'a HostPool,
    installer: &'static hirsel_code::ServingInstaller,
    board: Arc<Mutex<Board>>,
    /// Each live Place's slot, held on this thread until its end has been seen.
    slots: BTreeMap<Child, (PackedSlot, PackedImage)>,
}

impl Host<'_> {
    fn start(
        &mut self,
        runtime: &mut ContainedWorker,
        start: Start,
        control: OwnedFd,
        front: OwnedFd,
    ) -> Result<(), Error> {
        let child = start.launch.child();
        let Mode::Serving(generation, serve) = &start.launch.mode else {
            return Err("a pack host serves only a serving launch".into());
        };
        let store = CodeStore::new(&start.code);
        let release = admit_local(
            &store,
            start.root,
            &local_admission_limits(),
            &NativeSemantics,
        )?;
        // The plan takes every grant field from the admitted recipe.
        let plan = release
            .launch_plan(&NativeOptions::development(
                hirsel_compiler_id::IDENTITY,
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
        let recipe = release.serving_recipe()?.ok_or("the release is no Place")?;
        let bytes = std::fs::read(&start.module)?;
        let image = PackedImage::open(self.installer, &recipe, &bytes, hirsel_mod::digest(&bytes))
            .map_err(|refusal| format!("install: {refusal:?}"))?;
        let loader = self.installer.loader();
        let slot = PackedSlot::new(loader).map_err(|stop| format!("slot: {stop:?}"))?;
        let place = slot
            .stage(runtime, 0, &image, plan.root_limit, start.n_place)
            .and_then(|staged| staged.publish(runtime))
            .map_err(|error| format!("publish: {error:?}"))?;
        let launch = Metadata::embedded(Some(start.digest), &plan.target, start.n_place, false)
            .with_wake(serve.idle)
            .with_serving_generation(*generation)
            .with_store_id(serve.store_id)
            .with_witness(serve.witness)
            .with_move_envelope(serve.move_envelope.clone());
        let grants = ExecutionGrants::open(
            &plan,
            ExecutionScope {
                workdir: File::open(&start.launch.workdir)?.into(),
                args: program_arguments(&start.launch, serve.activation),
                launch,
                // As for a dedicated child, whose standard streams are /dev/null.
                stdout: Some(null()?),
                stderr: Some(null()?),
                serving: Some(ServingScope {
                    front: UnixStream::from(front),
                    control: UnixStream::from(control),
                    scratch: start.scratch,
                }),
            },
        )
        .map_err(|refusal| format!("grants: {refusal:?}"))?;
        let (stop, drain) = (place.stop_handle(), grants.stop_request());
        self.board
            .lock()
            .unwrap()
            .places
            .insert(child.clone(), Phase::Starting(None));
        let (board, ended) = (self.board.clone(), child.clone());
        // SAFETY: the grants come from the plan of the release this image was
        // assembled from, and nothing else enters its Execution.
        let served = unsafe {
            place.serve(&mut loader.worker(), self.pool, grants, move |result| {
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
            })
        };
        let mut board = self.board.lock().unwrap();
        let early = match board.places.remove(&child) {
            Some(Phase::Starting(early)) => early,
            _ => None,
        };
        served.map_err(|error| format!("serve: {error:?}"))?;
        board.tell(Notice::Started(child.clone()));
        match early {
            Some(status) => board.tell(Notice::Ended(child, status)),
            None => {
                board
                    .places
                    .insert(child.clone(), Phase::Serving { stop, drain });
                self.slots.insert(child, (slot, image));
            }
        }
        Ok(())
    }

    fn stop(&self, child: &Child, kill: bool) {
        let board = self.board.lock().unwrap();
        let Some(Phase::Serving { stop, drain }) = board.places.get(child) else {
            return;
        };
        match drain {
            // The Process grant ends the Place's own drain; without one the
            // Place has no way to learn of a stop.
            Some(drain) if !kill => stop.request_drain(drain),
            _ => {
                stop.request_host_stop();
            }
        }
    }

    fn orders(&mut self, runtime: &mut ContainedWorker, mut orders: UnixStream) -> io::Result<()> {
        loop {
            let (bytes, mut rights) = match read_message(&mut orders) {
                Ok(message) => message,
                Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => return Ok(()),
                Err(error) => return Err(error),
            };
            {
                let board = self.board.lock().unwrap();
                self.slots
                    .retain(|child, _| board.places.contains_key(child));
            }
            match Order::decode(&bytes)? {
                Order::Start(start) => {
                    let child = start.launch.child();
                    let (Some(front), Some(control), None) =
                        (rights.pop(), rights.pop(), rights.pop())
                    else {
                        return Err(malformed("pack host start rights"));
                    };
                    if let Err(error) = self.start(runtime, *start, control, front) {
                        let mut board = self.board.lock().unwrap();
                        board.tell(Notice::Refused(child, error.to_string()));
                    }
                }
                Order::Stop(child) => self.stop(&child, false),
                Order::Kill(child) => self.stop(&child, true),
            }
        }
    }
}

/// The pack host's process: one pool, and the launcher's orders until its
/// stream ends. The process's exit ends every Place it still serves.
pub(crate) fn run_worker() -> i32 {
    // SAFETY: the launcher starts this process with its order stream at this slot.
    let orders = UnixStream::from(unsafe { OwnedFd::from_raw_fd(ORDER_FD) });
    let workers = std::thread::available_parallelism().map_or(1, usize::from);
    let served = HostPool::scope(workers, POOL_BYTES, |pool| {
        let installer = hirsel_pack::start_serving(hirsel_pack::config(
            0,
            hirsel_mod::Mask::PROVIDER,
            BAND_BYTES,
            INSTALLED_BYTES,
            hirsel_compiler::DEFAULT_RETIRED_BYTES,
        ))
        .map_err(|refused| format!("{refused:?}"))?;
        let board = Arc::new(Mutex::new(Board {
            notices: orders.try_clone().map_err(|e| e.to_string())?,
            places: BTreeMap::new(),
        }));
        let mut host = Host {
            pool,
            installer,
            board,
            slots: BTreeMap::new(),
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
/// Address space for installed Place code, and the bytes it may hold.
const BAND_BYTES: usize = 4 << 30;
const INSTALLED_BYTES: u64 = 4 << 30;
