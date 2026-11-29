use crate::launch_settings::DevTiming;
use crate::launcher::{
    dev::{self as launcher, DevChild, Open, StoreId},
    session::{HostReply, InstallRefusal, PlaceReady},
};
use hirsel_cli_args::{DevOption as Opt, Request};
use hirsel_core_ids::ContentHash;
use hirsel_pkg::package_workspace::Workspace;
use hirsel_sdk::{Describe, Reader};
use serde::{Deserialize, Serialize};
use std::{
    ffi::OsString,
    fs,
    io::{self, Write},
    net::{SocketAddr, TcpListener},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::Duration,
};

#[path = "dev_compile.rs"]
pub(crate) mod compiler;
#[path = "dev_control.rs"]
pub(crate) mod control;
#[path = "dev_directory.rs"]
mod directory;
#[path = "dev_link.rs"]
mod link;
#[path = "dev_proxy.rs"]
mod proxy;
#[path = "dev_session.rs"]
mod session;
#[path = "dev_transport.rs"]
mod transport;

#[path = "dev_watch.rs"]
pub(crate) mod notifications;

type Error = Box<dyn std::error::Error>;

#[derive(Debug)]
struct HeldStore;

impl std::fmt::Display for HeldStore {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        out.write_str("store is Held by another process")
    }
}

impl std::error::Error for HeldStore {}
const CONTROL_POLL: Duration = Duration::from_millis(100);
static STOP: AtomicBool = AtomicBool::new(false);

extern "C" fn stop(_: libc::c_int) {
    STOP.store(true, Ordering::Relaxed);
}

struct Options {
    timing: DevTiming,
    server: PathBuf,
    listen: SocketAddr,
    workdir: PathBuf,
    build: Vec<OsString>,
    limit: bool,
    net: bool,
    arguments: Vec<String>,
    store: Option<PathBuf>,
    fresh: bool,
    n_place: u64,
    json: bool,
    link: Option<SocketAddr>,
}

impl Options {
    fn read(invocation: Request<Opt>) -> Result<Self, Error> {
        use crate::launch_settings as settings;
        let mut settings = settings::Assignments::default();
        let mut timing_file = None;
        for option in &invocation.options {
            match option {
                Opt::SettingsFile(path) => {
                    if timing_file.is_some() {
                        return Err("repeated --settings for dev".into());
                    }
                    timing_file = Some(hirsel_config_schema::read_file::<
                        hirsel_config_schema::host_v1::DevSession,
                    >(Path::new(path))?);
                }
                Opt::Setting(assignment) => settings.insert(assignment)?,
                _ => {}
            }
        }
        let mut options = Self {
            timing: DevTiming::resolve(
                &mut settings,
                timing_file.as_ref().and_then(|s| s.host.dev.as_ref()),
            )?,
            server: fs::canonicalize(invocation.positional.as_deref().unwrap_or("."))?,
            listen: ([127, 0, 0, 1], 7700).into(),
            workdir: std::env::current_dir()?,
            build: Vec::new(),
            limit: false,
            net: false,
            arguments: invocation.arguments,
            store: None,
            fresh: false,
            n_place: settings::PLACE_DEFAULT_BYTES,
            json: false,
            link: None,
        };
        for option in invocation.options {
            let (flag, value) = match option {
                Opt::SettingsFile(_) | Opt::Setting(_) => continue,
                Opt::Json => {
                    options.json = true;
                    continue;
                }
                Opt::Listen(value) => {
                    options.listen = value.parse()?;
                    continue;
                }
                Opt::Store(value) => {
                    options.store = Some(PathBuf::from(value));
                    continue;
                }
                Opt::Link(value) => {
                    options.link = Some(value.parse()?);
                    continue;
                }
                Opt::Fresh => {
                    options.fresh = true;
                    continue;
                }
                Opt::Grant(value) => {
                    options.net |= value.starts_with("Net");
                    ("--grant", Some(value))
                }
                Opt::Dir(value) => ("--dir", Some(value)),
                Opt::Backend(value) => ("--backend", Some(value)),
                Opt::Libraries(value) => ("--libraries", Some(value)),
                Opt::Runtime(value) => ("--runtime", Some(value)),
                Opt::SourceCore => ("--source-core", None),
                Opt::SourceStd => ("--source-std", None),
            };
            options.build.push(flag.into());
            options.build.extend(value.map(OsString::from));
        }
        let manifest = hirsel_pkg::package_workspace::launch_settings(&options.server)?;
        let place = settings.number(settings::PLACE_BYTES)?;
        options.n_place = settings::merge(settings::PLACE_BYTES.key, place, manifest.n_place)?
            .unwrap_or(settings::PLACE_DEFAULT_BYTES);
        let root = settings.number(settings::BUILD_ROOT)?;
        settings.finish()?;
        options.limit = root.is_some();
        if let Some(bytes) = place {
            options.build.extend([
                "--set".into(),
                format!("{}={bytes}", settings::PLACE_BYTES.key).into(),
            ]);
        }
        if let Some(root) = root {
            options.build.extend([
                "--set".into(),
                format!("{}={root}", settings::BUILD_ROOT.key).into(),
            ]);
        }
        settings::check_place_budget(
            options.n_place,
            root.or(manifest.root_limit)
                .unwrap_or(settings::DEV_PLACE_ROOT),
        )?;
        if options.fresh && options.store.is_some() {
            return Err(
                "--fresh starts a dev-owned store; it cannot be combined with --store".into(),
            );
        }
        if options.arguments.iter().any(|arg| {
            arg == "--hirsel-install"
                || arg.starts_with("--hirsel-activation=")
                || arg.starts_with("--hirsel-held")
        }) {
            return Err("dev chooses the store activation; remove the launch selection from the program arguments".into());
        }
        if !options.listen.ip().is_loopback() {
            return Err("dev listens on a loopback address".into());
        }
        if options.link.is_some_and(|link| !link.ip().is_loopback()) {
            return Err("dev link listens on a loopback address".into());
        }
        Ok(options)
    }

    /// Use the package's grants when it supplies them, or grant the dev
    /// listener and store. Read the package's root setting at each build.
    fn grants(&self, store: &Path, inputs: &Sources) -> Vec<OsString> {
        if inputs.has_grants {
            return self.build.clone();
        }
        let mut build = vec!["--dir".into(), store.into()];
        build.extend(self.build.iter().cloned());
        if !self.limit && !inputs.has_root {
            use crate::launch_settings::{BUILD_ROOT, DEV_PLACE_ROOT};
            build.extend([
                "--set".into(),
                format!("{}={DEV_PLACE_ROOT}", BUILD_ROOT.key).into(),
            ]);
        }
        for grant in ["Clock", "Random", "Tasks", "Process", "Stderr"] {
            build.extend(["--grant".into(), grant.into()]);
        }
        if !self.net {
            build.extend(["--grant".into(), "Net=Listen 127.0.0.1/32 0-65535".into()]);
        }
        build
    }

    fn build_args(
        &self,
        directory: &directory::Directory,
        output: &Path,
        inputs: &Sources,
    ) -> Result<Vec<String>, Error> {
        [
            OsString::from("build"),
            self.server.clone().into(),
            "--store".into(),
            directory.root.join("compiler").into(),
        ]
        .into_iter()
        .chain(self.grants(&directory.store, inputs))
        .chain(["--output".into(), output.into()])
        .map(|arg| {
            arg.into_string()
                .map_err(|_| "dev build arguments must be UTF-8".into())
        })
        .collect()
    }
}

#[derive(Clone, PartialEq)]
struct Sources {
    files: Vec<PathBuf>,
    has_grants: bool,
    has_root: bool,
}

fn sources(server: &Path) -> Result<Sources, Error> {
    let workspace = Workspace::discover(server)?.ok_or("dev requires a Hirsel package")?;
    let mut files = vec![workspace.directory.join(hirsel_pkg::package_dir::MANIFEST)];
    for member in workspace.members.values() {
        files.push(member.manifest_path.clone());
        let directory = workspace.directory.join(&member.directory);
        files.extend(member.content.files.keys().map(|path| directory.join(path)));
        files.extend(member.tests.keys().map(|path| directory.join(path)));
        for foreign in member.content.foreign.values() {
            match &foreign.code {
                hirsel_core_resolve::ForeignCode::Native(archives) => files.extend(
                    archives
                        .values()
                        .map(|archive| directory.join(&archive.path)),
                ),
                hirsel_core_resolve::ForeignCode::Wasm(module) => {
                    files.push(directory.join(&module.path));
                }
            }
        }
    }
    let canonical: Vec<_> = files
        .iter()
        .filter_map(|path| path.canonicalize().ok())
        .collect();
    files.extend(canonical);
    files.sort();
    files.dedup();
    let selected = workspace
        .selected()
        .ok()
        .and_then(|id| workspace.members.get(id));
    Ok(Sources {
        files,
        has_grants: selected.is_some_and(|m| m.package.program.is_some()),
        has_root: selected.is_some_and(|m| m.package.launch.root_limit.is_some()),
    })
}

use directory::source_state;

#[derive(Clone, Copy, Deserialize, Serialize)]
struct ImageRef {
    number: u64,
    identity: [u8; 32],
}

struct Image {
    reference: ImageRef,
    describe: Arc<Describe>,
    build: Option<ContentHash>,
}

#[derive(Clone, Copy, Deserialize, Serialize)]
struct Pending {
    old: Option<ImageRef>,
    predecessor: [u8; 32],
    new: ImageRef,
    store: StoreId,
    installed: Option<u64>,
}

struct Serving {
    image: Image,
    child: DevChild,
    proof: PlaceReady,
}

struct CurrentStore {
    id: StoreId,
    binding: [u8; 32],
    claimed: bool,
}

impl CurrentStore {
    fn read(bytes: &[u8]) -> Result<Self, Error> {
        let mut r = Reader::new(bytes);
        let id = (r.word()?, r.word()?);
        let binding = r
            .bytes()?
            .try_into()
            .map_err(|_| "store reply has no release identity")?;
        if r.count()? != 1 {
            return Err("store reply has no registration allowance".into());
        }
        let _ = r.word()?;
        let _ = r.bytes()?; // Prepared release witness.
        if r.byte()? > 1 {
            return Err("invalid store witness".into());
        }
        let claimed = match r.count()? {
            0 => false,
            1 => {
                let _ = r.word()?;
                if r.bytes()?.len() != 16 {
                    return Err("invalid store claim holder".into());
                }
                true
            }
            _ => return Err("invalid store claim".into()),
        };
        r.done()?;
        Ok(Self {
            id,
            binding,
            claimed,
        })
    }
}

fn describe(path: &Path, n_place: u64, number: u64) -> Result<Image, Error> {
    let response = crate::sdk_command::describe(path, n_place, Duration::from_secs(10))?;
    let (describe, identity) = Describe::read_with_identity(&response)?;
    Ok(Image {
        reference: ImageRef { number, identity },
        describe: Arc::new(describe),
        build: None,
    })
}

fn stopped() -> bool {
    STOP.load(Ordering::Relaxed)
}

struct Supervisor<'a> {
    options: &'a Options,
    directory: &'a directory::Directory,
    listener: TcpListener,
    public: SocketAddr,
    current: session::Current,
    active: Option<Serving>,
    locator: directory::Locator,
    announced: bool,
    control: control::State,
    compiler: Option<compiler::Compiler>,
    link: Option<SocketAddr>,
}

impl Supervisor<'_> {
    fn open(
        &self,
        image: &Image,
        store: Option<StoreId>,
        version: Option<u64>,
    ) -> Result<Open, Error> {
        self.directory.verify_path()?;
        let executable = self.directory.image(image.reference.number);
        let command = launcher::command(
            &executable,
            self.options.n_place,
            store,
            None,
            &self.options.arguments,
        );
        Ok(launcher::open(
            command,
            &self.options.workdir,
            &self.listener,
            &self.directory.root.join("scratch"),
            self.directory.store_fd(),
            version,
            self.options.timing,
            stopped,
        )?)
    }

    fn serve(&mut self, image: Image, child: DevChild, proof: PlaceReady) -> Result<(), Error> {
        let backing = if proof.version == 0 {
            "temporary"
        } else if CurrentStore::read(&proof.read).is_ok_and(|read| read.claimed) {
            "objects@1"
        } else {
            "local directory"
        };
        self.directory.sync_image(image.reference.number)?;
        self.locator.active = Some(image.reference);
        self.locator.pending = None;
        self.directory.save(&self.locator)?;
        let number = image.reference.number;
        *self.current.lock().unwrap() = Some(Arc::new(session::Release {
            generation: number,
            describe: Arc::clone(&image.describe),
        }));
        eprintln!(
            "hirsel dev: serving generation {number}, activation {}, store {} ({backing}), allowance {}",
            proof.version,
            self.directory.store.display(),
            self.options.n_place,
        );
        self.active = Some(Serving {
            image,
            child,
            proof,
        });
        self.control.active(Some(image_ref_json(
            self.active.as_ref().unwrap().image.reference,
        )));
        if !self.announced {
            if !self.options.json {
                println!("hirsel dev listening on {}", self.public);
                if let Some(link) = self.link {
                    println!("hirsel dev link listening on {link}");
                }
                io::stdout().flush()?;
            }
            self.announced = true;
        }
        Ok(())
    }

    fn stop_place(&mut self) {
        *self.current.lock().unwrap() = None;
        self.control.active(None);
        drop(self.active.take());
    }

    fn retained(&self, image: ImageRef) -> Result<Image, Error> {
        let executable = self.directory.image(image.number);
        let found = describe(&executable, self.options.n_place, image.number)?;
        if found.reference.identity != image.identity {
            return Err("retained executable has another release identity".into());
        }
        Ok(found)
    }

    fn broken(&self, cause: &str, detail: impl std::fmt::Display) {
        if let Some(active) = &self.active {
            eprintln!(
                "hirsel dev: {cause}; generation {} still serving: {detail}",
                active.image.reference.number
            );
        } else {
            eprintln!("hirsel dev: {cause}: {detail}");
        }
    }

    fn pending(&self, pending: Pending, detail: impl std::fmt::Display) {
        eprintln!(
            "hirsel dev: recovery pending: NEW {}, OLD {}: {detail}",
            hirsel_core_ids::hex::encode(&pending.new.identity),
            hirsel_core_ids::hex::encode(&pending.predecessor)
        );
    }

    fn reap(&mut self) -> io::Result<()> {
        if let Some(active) = self.active.as_mut()
            && let Some(status) = active.child.exited()?
        {
            self.stop_place();
            self.broken("place crashed", format_args!("{status:?}"));
        }
        Ok(())
    }

    fn try_reopen(
        &mut self,
        image: Image,
        store: Option<StoreId>,
        version: Option<u64>,
    ) -> Result<Result<(), String>, Error> {
        let result = self.open(&image, store, version);
        match result {
            Ok(Open::Ready(child, proof)) => {
                self.serve(image, child, proof)?;
                Ok(Ok(()))
            }
            other => Ok(Err(open_problem(other))),
        }
    }

    fn recover(&mut self, pending: Pending, refusal: Option<&InstallRefusal>) -> Result<(), Error> {
        let mut detail = String::new();
        if refusal.is_none() {
            let result = match self.retained(pending.new) {
                Ok(image) => self.try_reopen(image, Some(pending.store), pending.installed)?,
                Err(error) => Err(error.to_string()),
            };
            match result {
                Ok(()) => return Ok(()),
                Err(error) => detail = format!("NEW: {error}"),
            }
            if pending.installed.is_some() {
                self.broken("start failed", &detail);
                self.pending(pending, detail);
                return Ok(());
            }
        }
        if let Some(refusal) = refusal {
            detail = format!("migration refused: {refusal:?}");
        }
        if let Some(old) = pending.old {
            let result = match self.retained(old) {
                Ok(image) => self.try_reopen(image, Some(pending.store), None)?,
                Err(error) => Err(error.to_string()),
            };
            match result {
                Ok(()) => {
                    self.broken("migration failed; OLD reopened", detail);
                    return Ok(());
                }
                Err(error) => detail.push_str(&format!("; OLD: {error}")),
            }
        }
        self.pending(pending, detail);
        Ok(())
    }

    fn migrate(
        &mut self,
        candidate: Image,
        current: CurrentStore,
        old: Option<ImageRef>,
    ) -> Result<(), Error> {
        let pending = Pending {
            old,
            predecessor: current.binding,
            new: candidate.reference,
            store: current.id,
            installed: None,
        };
        self.directory.sync_image(candidate.reference.number)?;
        self.locator.pending = Some(pending);
        self.directory.save(&self.locator)?;
        self.stop_place();
        if stopped() {
            return Ok(());
        }
        self.directory.verify_path()?;
        let executable = self.directory.image(candidate.reference.number);
        let command = launcher::command(
            &executable,
            self.options.n_place,
            Some(current.id),
            Some(current.binding),
            &self.options.arguments,
        );
        let reply = launcher::install(
            command,
            &self.options.workdir,
            &self.directory.root.join("scratch"),
            self.directory.store_fd(),
            self.options.timing,
            stopped,
        );
        if stopped() {
            return Ok(());
        }
        match reply {
            Ok(Some(HostReply::Installed(version, false))) => {
                eprintln!("hirsel dev: installed activation {version}");
                let pending = Pending {
                    installed: Some(version),
                    ..pending
                };
                self.locator.pending = Some(pending);
                self.directory.save(&self.locator)?;
                if let Err(error) = self.try_reopen(candidate, Some(current.id), Some(version))? {
                    self.broken("start failed", &error);
                    self.pending(pending, error);
                }
            }
            Ok(Some(HostReply::InstallRefused(refusal))) => {
                eprintln!("hirsel dev: migration refused: {refusal:?}");
                self.recover(pending, Some(&refusal))?;
            }
            result => {
                if let Err(error) = result {
                    eprintln!("hirsel dev: install outcome uncertain: {error}");
                }
                self.recover(pending, None)?;
            }
        }
        Ok(())
    }

    fn activate(&mut self, candidate: Image) -> Result<bool, Error> {
        self.reap()?;
        if let Some(active) = &mut self.active {
            let old = active.image.reference;
            let id = (active.proof.store_hi, active.proof.store_lo);
            let version = active.proof.version;
            if active.image.describe.digest == candidate.describe.digest {
                self.directory.discard(candidate.reference.number)?;
                active.image.build = candidate.build;
                return Ok(true);
            }
            if old.identity != candidate.reference.identity && version != 0 {
                self.migrate(
                    candidate,
                    CurrentStore {
                        id,
                        binding: old.identity,
                        claimed: false,
                    },
                    Some(old),
                )?;
                return Ok(false);
            }
            let store = (version != 0).then_some(id);
            self.stop_place();
            if let Err(error) = self.try_reopen(candidate, store, Some(version))? {
                self.broken("start failed", error);
                let recovered = match self.retained(old) {
                    Ok(old) => self.try_reopen(old, store, Some(version))?,
                    Err(error) => Err(error.to_string()),
                };
                if let Err(error) = recovered {
                    self.broken("previous place could not reopen", error);
                }
            }
            return Ok(false);
        }

        match self.open(&candidate, None, None) {
            Ok(Open::Ready(child, proof)) => self.serve(candidate, child, proof),
            Ok(Open::Refused(HostReply::Current(_, read))) => match CurrentStore::read(&read) {
                Ok(current) if current.binding != candidate.reference.identity => {
                    let old = self
                        .locator
                        .active
                        .filter(|old| old.identity == current.binding);
                    self.migrate(candidate, current, old)
                }
                Ok(_) => {
                    self.broken(
                        "identity refusal",
                        "candidate identity already matches the store",
                    );
                    Ok(())
                }
                Err(error) => {
                    self.broken("identity refusal", error);
                    Ok(())
                }
            },
            Ok(Open::Refused(HostReply::Refused(reason)))
                if reason == "Held" && !self.announced =>
            {
                Err(HeldStore.into())
            }
            other => {
                self.broken("start failed", open_problem(other));
                Ok(())
            }
        }?;
        Ok(false)
    }

    /// Returns whether the candidate and the serving image are the same.
    fn build(&mut self, inputs: &Sources) -> Result<bool, Error> {
        use compiler::ResultKind;
        if let Err(error) = self.directory.verify(&inputs.files) {
            self.broken("store refused", error);
            return Ok(false);
        }
        if let Some(pending) = self.locator.pending {
            self.recover(pending, None)?;
            return Ok(false);
        }
        let (number, path) = self.directory.allocate()?;
        let args = self.options.build_args(self.directory, &path, inputs)?;
        if self.compiler.is_none() {
            self.compiler = Some(compiler::Compiler::start(self.options.timing)?);
        }
        let active = self.active.as_ref().and_then(|active| active.image.build);
        let mut answer = self.compiler.as_mut().unwrap().build(&args, active);
        if stopped() {
            return Ok(false);
        }
        self.reap()?;
        if matches!(answer, Ok(ResultKind::Unchanged)) && self.active.is_none() {
            // The image may have exited while the compiler captured inputs.
            answer = self.compiler.as_mut().unwrap().build(&args, None);
            if stopped() {
                return Ok(false);
            }
        }
        match answer {
            Ok(ResultKind::Built(build)) => {
                use hirsel_core_driver::meter::trace;
                let described = {
                    let _phase = trace::span("assemble/admit");
                    describe(&path, self.options.n_place, number)
                };
                match described {
                    Ok(mut candidate) => {
                        let _phase = trace::span("activate");
                        candidate.build = build;
                        self.activate(candidate)
                    }
                    Err(error) => {
                        self.directory.discard(number)?;
                        self.broken("identity refusal", error);
                        Ok(false)
                    }
                }
            }
            Ok(ResultKind::Unchanged) => {
                self.directory.discard(number)?;
                Ok(true)
            }
            Ok(ResultKind::Failed) => {
                self.directory.discard(number)?;
                self.broken("build failed", "the compiler refused the package");
                Ok(false)
            }
            Err(error) => {
                self.compiler = None;
                self.directory.discard(number)?;
                self.broken("build failed", error);
                Ok(false)
            }
        }
    }
}

fn open_problem(result: Result<Open, Error>) -> String {
    match result {
        Ok(Open::Unproved(detail)) => detail,
        Ok(Open::Refused(reply)) => format!("{reply:?}"),
        Ok(Open::Ready(..)) => unreachable!("ready result is handled at its caller"),
        Err(error) => error.to_string(),
    }
}

pub(in crate::request) fn run(invocation: Request<Opt>) -> Result<i32, Error> {
    let structured = invocation.options.contains(&Opt::Json);
    let result = supervise(invocation);
    if !structured {
        return result;
    }
    use crate::operator_cli::finite::{Envelope, Failure};
    let mut env = Envelope::read("dev");
    env.contract = "execute";
    match result {
        Ok(0) => env.outcome = serde_json::json!({"kind":"Stopped","effect":"committed"}),
        Ok(_) => env.fail(Failure::negative(
            "DevFailed",
            "dev session ended with a failure",
        )),
        Err(error) if error.is::<HeldStore>() => {
            env.fail(Failure::blocked("Held", "store is held by another process"))
        }
        Err(error) => env.fail(Failure::input("dev", error)),
    }
    control::record("end", None, serde_json::to_value(&env)?)?;
    Ok(env.exit)
}

fn supervise(invocation: Request<Opt>) -> Result<i32, Error> {
    let options = Options::read(invocation)?;
    if hirsel_core_driver::working_sets::serving() {
        return Err("dev must run in the terminal process".into());
    }
    // SAFETY: the handler only writes an atomic flag.
    unsafe {
        libc::signal(libc::SIGTERM, stop as *const () as libc::sighandler_t);
        libc::signal(libc::SIGINT, stop as *const () as libc::sighandler_t);
    }
    let discovery = sources(&options.server);
    let directory = directory::Directory::open(
        &options.server,
        options.store.as_deref(),
        options.fresh,
        discovery
            .as_ref()
            .ok()
            .map(|inputs| inputs.files.as_slice()),
    )?;
    let locator = directory.load()?;
    let public = TcpListener::bind(options.listen)?;
    public.set_nonblocking(true)?;
    let address = public.local_addr()?;
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    let backend = listener.local_addr()?;
    let relay = options
        .link
        .map(|address| link::Relay::start(address, backend))
        .transpose()?;
    let control = control::State::new(relay.as_ref().map(link::Relay::control));
    let control_server = control::Server::start(&options.server, control.clone())?;
    let current: session::Current = Arc::new(Mutex::new(None));
    let proxy = proxy::Proxy::start(public, backend, Arc::clone(&current))?;
    let link_address = relay.as_ref().map(link::Relay::address);
    let mut dev = Supervisor {
        options: &options,
        directory: &directory,
        listener,
        public: address,
        current,
        active: None,
        locator,
        announced: false,
        control,
        compiler: None,
        link: link_address,
    };
    let result = watch(&mut dev, discovery);
    dev.stop_place();
    let interrupted = stopped();
    let proxy_result = proxy.stop();
    let link_result = relay.map_or(Ok(()), link::Relay::stop);
    drop(control_server);
    match (result, proxy_result, link_result) {
        (Ok(()), Ok(()), Ok(())) => Ok(0),
        (Err(_), _, _) if interrupted => Ok(0),
        (Err(error), _, _) if error.is::<HeldStore>() => Err(error),
        (Err(error), _, _) | (_, Err(error), _) | (_, _, Err(error)) => {
            eprintln!("hirsel dev: {error}");
            Ok(1)
        }
    }
}

fn fallback_sources(server: &Path) -> Vec<PathBuf> {
    server
        .ancestors()
        .map(|path| path.join(hirsel_pkg::package_dir::MANIFEST))
        .collect()
}

fn image_ref_json(image: ImageRef) -> serde_json::Value {
    serde_json::json!({"generation":image.number.to_string(),"release":hirsel_core_ids::hex::encode(&image.identity)})
}

fn watch(dev: &mut Supervisor<'_>, discovery: Result<Sources, Error>) -> Result<(), Error> {
    use hirsel_core_driver::meter::trace;
    let tracing = trace::enabled();
    let fallback = fallback_sources(&dev.options.server);
    let mut inputs = discovery.map_err(|error| error.to_string());
    let mut files = inputs
        .as_ref()
        .map_or_else(|_| fallback.clone(), |s| s.files.clone());
    let watches = |files: &[PathBuf], missing| {
        notifications::Watch::open(files.iter().chain(&fallback), missing)
    };
    let mut watcher = watches(&files, inputs.is_err())?;
    let mut seen = source_state(&files);
    let mut build = true;
    let mut event = notifications::Wake::Timeout;
    let timing = dev.options.timing;
    let mut rescan = std::time::Instant::now() + timing.rescan;
    let mut first_change = None;
    let mut last_change = std::time::Instant::now();
    while !stopped() {
        dev.reap()?;
        if build {
            build = false;
            if tracing {
                trace::begin();
            }
            let edit = {
                let _phase = trace::span("capture");
                match &inputs {
                    Ok(_) => control::edit_state(&files, &seen),
                    Err(_) => control::edit(&fallback),
                }
            };
            let predecessor = dev.active.as_ref().map(|active| active.image.reference);
            let attempt = dev.control.begin(edit)?;
            if dev.options.json {
                let kind = if attempt == 1 { "snapshot" } else { "event" };
                control::record(kind, Some(attempt), dev.control.snapshot())?;
            }
            let result = match &inputs {
                Ok(found) => dev.build(found),
                Err(error) => {
                    dev.broken("discovery failed", error);
                    Ok(false)
                }
            };
            let current = dev.active.as_ref().map(|active| active.image.reference);
            let advanced =
                current.is_some_and(|new| predecessor.is_none_or(|old| new.number != old.number));
            let superseded = predecessor.filter(|_| advanced).map(image_ref_json);
            let outcome = if stopped() {
                "Interrupted"
            } else if matches!(result, Ok(true)) {
                eprintln!("hirsel dev: unchanged");
                "Unchanged"
            } else if result.is_ok() && advanced {
                "Activated"
            } else {
                "Failed"
            };
            let receipt = dev.control.finish(outcome, superseded);
            if tracing {
                trace::finish();
            }
            if dev.options.json {
                control::record("event", Some(attempt), receipt)?;
            }
            result?;
        }
        let now = std::time::Instant::now();
        let periodic = now >= rescan;
        if periodic || event != notifications::Wake::Timeout {
            let mut changed = false;
            if periodic || event == notifications::Wake::Reconcile || inputs.is_err() {
                let found = sources(&dev.options.server).map_err(|e| e.to_string());
                changed = found != inputs;
                if changed || event == notifications::Wake::Reconcile {
                    if let Ok(found) = &found {
                        files.clone_from(&found.files);
                    }
                    // Keep existing watches through a discovery failure. Register
                    // replacements before observing metadata for the next receipt.
                    watcher = watches(&files, found.is_err())?;
                }
                inputs = found;
                rescan = now + timing.rescan;
            }
            let current = source_state(&files);
            if changed || current != seen {
                seen = current;
                first_change.get_or_insert(now);
                last_change = now;
            }
        }
        let mut wake = rescan.min(now + timing.poll);
        if let Some(first) = first_change {
            let build_at = (first + timing.debounce_max).min(last_change + timing.debounce_quiet);
            if now >= build_at {
                first_change = None;
                build = true;
                event = notifications::Wake::Timeout;
                continue;
            }
            wake = wake.min(build_at);
        }
        event = watcher.wait(wake.saturating_duration_since(std::time::Instant::now()))?;
    }
    Ok(())
}
