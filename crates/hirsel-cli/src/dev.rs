use crate::launch_settings::DevTiming;
use crate::launcher::{
    dev::{self as launcher, DevChild, Open},
    session::{HostReply, InstallRefusal, PlaceReady},
    store_open::{CurrentStore, StoreId},
};
use hirsel_cli_args::{DevOption as Opt, Request};
use hirsel_core_ids::ContentHash;
use hirsel_pkg::package_workspace::Workspace;
use hirsel_sdk::Describe;
use serde::{Deserialize, Serialize};
use std::{
    ffi::OsString,
    fs,
    io::{self, Seek, Write},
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
/// Every dev listener binds this address, so the OS assigns its port.
const LOOPBACK: SocketAddr = SocketAddr::V4(std::net::SocketAddrV4::new(
    std::net::Ipv4Addr::LOCALHOST,
    0,
));
/// The session's bound addresses, beside its other state in the Place's dev directory.
const ADDRESSES: &str = "addresses.json";
static STOP: AtomicBool = AtomicBool::new(false);

extern "C" fn stop(_: libc::c_int) {
    STOP.store(true, Ordering::Relaxed);
}

#[path = "dev_options.rs"]
mod options;
use options::Options;
#[path = "dev_workspace.rs"]
mod workspace;

#[derive(Clone, PartialEq)]
struct Sources {
    files: Vec<PathBuf>,
    protected: Vec<PathBuf>,
    has_grants: bool,
    has_root: bool,
}

fn sources(server: &Path) -> Result<Sources, Error> {
    let workspace = Workspace::discover(server)?.ok_or("dev requires a Hirsel package")?;
    let mut files = vec![workspace.directory.join(hirsel_pkg::package_dir::MANIFEST)];
    let mut visited = std::collections::BTreeSet::new();
    let mut pending = vec![workspace.selected()?];
    while let Some(id) = pending.pop() {
        if !visited.insert(id) {
            continue;
        }
        let member = &workspace.members[id];
        pending.extend(
            member
                .edges
                .keys()
                .filter(|id| workspace.members.contains_key(*id)),
        );
    }
    let mut protected = files.clone();
    for (id, member) in &workspace.members {
        let mut paths = Vec::new();
        paths.push(member.manifest_path.clone());
        let directory = workspace.directory.join(&member.directory);
        paths.extend(member.content.files.keys().map(|path| directory.join(path)));
        paths.extend(member.tests.keys().map(|path| directory.join(path)));
        for foreign in member.content.foreign.values() {
            match &foreign.code {
                hirsel_core_resolve::ForeignCode::Native(archives) => paths.extend(
                    archives
                        .values()
                        .map(|archive| directory.join(&archive.path)),
                ),
                hirsel_core_resolve::ForeignCode::Wasm(module) => {
                    paths.push(directory.join(&module.path));
                }
            }
        }
        let canonical: Vec<_> = paths
            .iter()
            .filter_map(|path| path.canonicalize().ok())
            .collect();
        paths.extend(canonical);
        if visited.contains(id) {
            files.extend_from_slice(&paths);
        }
        protected.extend(paths);
    }
    files.sort();
    files.dedup();
    protected.sort();
    protected.dedup();
    let selected = workspace
        .selected()
        .ok()
        .and_then(|id| workspace.members.get(id));
    Ok(Sources {
        files,
        protected,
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
    describe: Option<Arc<Describe>>,
    build: Option<ContentHash>,
}

impl Image {
    fn read(path: &Path, options: &Options, number: u64) -> Result<Self, Error> {
        use hirsel_core_driver::native_entry::launch_config;

        let mut file = fs::File::open(path)?;
        let (describe, identity) = if launch_config::is_place(&file) {
            let response = crate::sdk_command::describe_at(
                path,
                options.n_place,
                Duration::from_secs(10),
                Some(&options.workdir),
            )?;
            let (describe, identity) = Describe::read_with_identity(&response)?;
            (Some(Arc::new(describe)), identity)
        } else {
            if !launch_config::is_executable(&file) {
                return Err("missing native launch metadata".into());
            }
            file.rewind()?;
            let identity = ContentHash::of_stream(
                "hirsel.dev.program.v1",
                file.metadata()?.len(),
                |mut out| io::copy(&mut file, &mut out).map(|_| ()),
            )?;
            (None, identity.0)
        };
        Ok(Self {
            reference: ImageRef { number, identity },
            describe,
            build: None,
        })
    }

    fn same_executable(&self, candidate: &Self) -> bool {
        match (&self.describe, &candidate.describe) {
            (Some(active), Some(next)) => active.digest == next.digest,
            (None, None) => self.reference.identity == candidate.reference.identity,
            _ => false,
        }
    }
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
    proof: Option<PlaceReady>,
}

impl Serving {
    fn store(&self) -> (Option<StoreId>, Option<u64>) {
        self.proof.as_ref().map_or((None, None), |proof| {
            let store = (proof.version != 0).then_some((proof.store_hi, proof.store_lo));
            (store, Some(proof.version))
        })
    }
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
    sdk_image: Option<Vec<u8>>,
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
        let executable = self.directory.image(image.reference.number);
        if image.describe.is_none() {
            let mut child = launcher::start_plain(
                &executable,
                &self.options.arguments,
                &self.options.workdir,
                &self.listener,
                self.options.timing,
            )?;
            if let Some(status) = child.exited()? {
                self.lifecycle(
                    "PlaceCrashed",
                    serde_json::json!({"reason": format!("{status:?}")}),
                )?;
                return Ok(Open::Unproved(format!(
                    "program exited during launch: {status:?}"
                )));
            }
            return Ok(Open::Ready(child, None));
        }
        self.directory.verify_path()?;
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
            |ready| {
                ready.check_registration(
                    version,
                    store,
                    self.options.n_place,
                    image.reference.identity,
                )
            },
            self.options.timing,
            stopped,
        )?)
    }

    fn serve(
        &mut self,
        image: Image,
        child: DevChild,
        proof: Option<PlaceReady>,
    ) -> Result<(), Error> {
        self.directory.sync_image(image.reference.number)?;
        self.locator.active = Some(image.reference);
        self.locator.pending = None;
        self.directory.save(&self.locator)?;
        let number = image.reference.number;
        let release = image
            .describe
            .clone()
            .map_or(session::Release::Plain, session::Release::Place);
        *self.current.lock().unwrap() = Some(Arc::new(release));
        if let Some(proof) = &proof {
            let backing = if proof.version == 0 {
                "temporary"
            } else if CurrentStore::read(&proof.read).is_ok_and(|read| read.claimed) {
                "objects@1"
            } else {
                "local directory"
            };
            eprintln!(
                "hirsel dev: serving generation {number}, activation {}, store {} ({backing}), allowance {}",
                proof.version,
                self.directory.store.display(),
                self.options.n_place,
            );
        } else {
            eprintln!(
                "hirsel dev {}: serving generation {number}",
                self.options.name
            );
        }
        let pid = child.pid();
        self.active = Some(Serving {
            image,
            child,
            proof,
        });
        self.control.active(Some(image_ref_json(
            self.active.as_ref().unwrap().image.reference,
        )));
        self.publish_sdk()?;
        self.lifecycle(
            "Serving",
            serde_json::json!({"pid":pid,"generation":number.to_string()}),
        )?;
        if !self.announced {
            self.announce()?;
            self.announced = true;
        }
        Ok(())
    }

    /// One stdout line (or `address` record under `--json`) per bound service.
    fn announce(&self) -> Result<(), Error> {
        let services =
            std::iter::once(("public", self.public)).chain(self.link.map(|link| ("link", link)));
        for (service, address) in services {
            if self.options.json {
                control::record(
                    Some(&self.options.name),
                    "address",
                    None,
                    serde_json::json!({"service":service,"address":address.to_string()}),
                )?;
            } else {
                println!(
                    "hirsel dev listen service={service} address={address} place={}",
                    self.options.name
                );
            }
        }
        io::stdout().flush()?;
        Ok(())
    }

    fn lifecycle(&self, state: &str, mut payload: serde_json::Value) -> Result<(), Error> {
        payload["state"] = state.into();
        payload["listen"] = self.public.to_string().into();
        if self.options.json {
            control::record(Some(&self.options.name), "event", None, payload)?;
        } else if self.options.workspace || state != "Serving" {
            eprintln!("hirsel dev {}: {payload}", self.options.name);
        }
        Ok(())
    }

    fn publish_sdk(&mut self) -> Result<(), Error> {
        if self.options.sdk.is_empty() {
            return Ok(());
        }
        let Some(describe) = self
            .active
            .as_ref()
            .and_then(|active| active.image.describe.as_ref())
        else {
            return self.lifecycle(
                "SdkFailed",
                serde_json::json!({"error":"SDK output requires a Runner Place"}),
            );
        };
        // Both remote clients verify the executable digest during the handshake.
        if self.sdk_image.as_ref() == Some(&describe.digest) {
            return Ok(());
        }
        for output in &self.options.sdk {
            if let Err(error) = output.write(describe) {
                self.lifecycle("SdkFailed", serde_json::json!({"error":error.to_string()}))?;
                return Ok(());
            }
        }
        self.sdk_image = Some(describe.digest.clone());
        Ok(())
    }

    fn stop_place(&mut self) {
        *self.current.lock().unwrap() = None;
        self.control.active(None);
        drop(self.active.take());
    }

    fn retained(&self, image: ImageRef) -> Result<Image, Error> {
        let executable = self.directory.image(image.number);
        let found = Image::read(&executable, self.options, image.number)?;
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

    fn reap(&mut self) -> Result<(), Error> {
        if let Some(active) = self.active.as_mut()
            && let Some(status) = active.child.exited()?
        {
            let active = self.active.take().expect("exited Place");
            let (store, version) = active.store();
            drop(active.child);
            self.stop_place();
            self.lifecycle(
                "PlaceCrashed",
                serde_json::json!({"reason": format!("{status:?}")}),
            )?;
            if !stopped() {
                match self.try_reopen(active.image, store, version)? {
                    Ok(()) => {
                        let pid = self.active.as_ref().unwrap().child.pid();
                        self.lifecycle("Restarted", serde_json::json!({"pid":pid}))?;
                    }
                    Err(error) => {
                        self.lifecycle("RestartFailed", serde_json::json!({"reason":error}))?
                    }
                }
            }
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
            if active.image.same_executable(&candidate) {
                self.directory.discard(candidate.reference.number)?;
                active.image.build = candidate.build;
                return Ok(true);
            }
            let old = active.image.reference;
            if let Some(id) = active.store().0
                && candidate.describe.is_some()
                && old.identity != candidate.reference.identity
            {
                self.migrate(
                    candidate,
                    CurrentStore {
                        id,
                        binding: old.identity,
                        n_place: self.options.n_place,
                        claimed: false,
                    },
                    Some(old),
                )?;
                return Ok(false);
            }
        }
        let previous = self
            .active
            .as_ref()
            .map(|active| (active.image.reference, active.store()));
        let (store, version) = previous
            .filter(|_| candidate.describe.is_some())
            .map_or((None, None), |(_, selection)| selection);
        self.stop_place();
        match self.open(&candidate, store, version) {
            Ok(Open::Ready(child, proof)) => self.serve(candidate, child, proof),
            Ok(Open::Refused(HostReply::Current(_, read))) if version.is_none() => {
                match CurrentStore::read(&read) {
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
                }
            }
            Ok(Open::Refused(HostReply::Refused(reason)))
                if reason == "Held" && !self.announced =>
            {
                Err(HeldStore.into())
            }
            other => {
                self.broken("start failed", open_problem(other));
                if let Some((old, (store, version))) = previous {
                    let recovered = match self.retained(old) {
                        Ok(old) => self.try_reopen(old, store, version)?,
                        Err(error) => Err(error.to_string()),
                    };
                    if let Err(error) = recovered {
                        self.broken("previous place could not reopen", error);
                    }
                }
                Ok(())
            }
        }?;
        Ok(false)
    }

    /// Returns whether the candidate and the serving image are the same.
    fn build(&mut self, inputs: &Sources) -> Result<bool, Error> {
        use compiler::ResultKind;
        if let Err(error) = self.directory.verify(&inputs.protected) {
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
                let image = {
                    let _phase = trace::span("assemble/admit");
                    Image::read(&path, self.options, number)
                };
                match image {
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
                self.publish_sdk()?;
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
    control::record(None, "end", None, serde_json::to_value(&env)?)?;
    Ok(env.exit)
}

fn supervise(invocation: Request<Opt>) -> Result<i32, Error> {
    hirsel_core_driver::diagnostics::DiagnosticPaths::from_env(
        invocation.options.contains(&Opt::Json),
    )?;
    if hirsel_core_driver::working_sets::serving() {
        return Err("dev must run in the terminal process".into());
    }
    // SAFETY: the handler only writes an atomic flag.
    unsafe {
        for signal in [libc::SIGTERM, libc::SIGHUP, libc::SIGINT, libc::SIGQUIT] {
            if libc::signal(signal, stop as *const () as libc::sighandler_t) == libc::SIG_ERR {
                return Err(io::Error::last_os_error().into());
            }
        }
    }
    workspace::run(invocation)
}

fn serve_place(options: Options, public: TcpListener, listener: TcpListener) -> Result<i32, Error> {
    let discovery = sources(&options.server);
    let directory = directory::Directory::open(
        &options.server,
        options.store.as_deref(),
        options.fresh,
        discovery
            .as_ref()
            .ok()
            .map(|inputs| inputs.protected.as_slice()),
    )?;
    let locator = directory.load()?;
    public.set_nonblocking(true)?;
    let address = public.local_addr()?;
    let backend = listener.local_addr()?;
    let relay = options
        .link
        .then(|| link::Relay::start(backend))
        .transpose()?;
    let link_address = relay.as_ref().map(link::Relay::address);
    let addresses = serde_json::json!({
        "place": options.name,
        "public": address.to_string(),
        "link": link_address.map(|link| link.to_string()),
    });
    let control = control::State::new(relay.as_ref().map(link::Relay::control), addresses.clone());
    let state = directory.root.join(ADDRESSES);
    let mut recorded = addresses;
    recorded["session"] = control.session().into();
    recorded["pid"] = std::process::id().into();
    hirsel_pkg::fs::atomic_write(&state, &serde_json::to_vec(&recorded)?)?;
    let control_server = control::Server::start(&options.server, control.clone())?;
    let current: session::Current = Arc::new(Mutex::new(None));
    let proxy = proxy::Proxy::start(public, backend, Arc::clone(&current))?;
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
        sdk_image: None,
    };
    let result = watch(&mut dev, discovery);
    dev.stop_place();
    let interrupted = stopped();
    let proxy_result = proxy.stop();
    let link_result = relay.map_or(Ok(()), link::Relay::stop);
    drop(control_server);
    let _ = fs::remove_file(&state);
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
                control::record(
                    Some(&dev.options.name),
                    kind,
                    Some(attempt),
                    dev.control.snapshot(),
                )?;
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
            if dev.options.workspace && !dev.options.json {
                eprintln!("hirsel dev {}: {outcome}", dev.options.name);
            }
            let receipt = dev.control.finish(outcome, superseded);
            if tracing {
                trace::finish();
            }
            if dev.options.json {
                control::record(Some(&dev.options.name), "event", Some(attempt), receipt)?;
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
