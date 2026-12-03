use crate::launch_settings::DevTiming;
use crate::launcher::{
    dev::{self as launcher, DevChild, DevIngress, Open},
    session::{HostReply, InstallRefusal, PlaceReady, Status},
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
        Arc,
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

#[path = "dev_cycle.rs"]
mod cycle;
#[path = "dev_watch.rs"]
pub(crate) mod notifications;
use cycle::{Cycle, watch};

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
    root_limit: Option<u64>,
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
                hirsel_core_resolve::ForeignCode::Native { archives, .. } => paths.extend(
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
        root_limit: selected.and_then(|m| m.package.launch.root_limit),
    })
}

use directory::source_state;

#[derive(Clone, Copy, Deserialize, Serialize)]
struct ImageRef {
    root_limit: u64,
    number: u64,
    identity: [u8; 32],
}

struct Image {
    reference: ImageRef,
    describe: Option<Arc<Describe>>,
    build: Option<ContentHash>,
}

impl Image {
    fn read(path: &Path, options: &Options, number: u64, root_limit: u64) -> Result<Self, Error> {
        let mut file = fs::File::open(path)?;
        let (describe, identity) = if hirsel_launch::is_place(&file) {
            let response = crate::sdk_command::describe_at(
                path,
                options.n_place,
                Duration::from_secs(10),
                Some(&options.workdir),
            )?;
            let (describe, identity) = Describe::read_with_identity(&response)?;
            (Some(Arc::new(describe)), identity)
        } else {
            if !hirsel_launch::is_executable(&file) {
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
            reference: ImageRef {
                number,
                identity,
                root_limit,
            },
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
    /// Started for the member's first Place.
    ingress: Option<DevIngress>,
    public: SocketAddr,
    current: session::Current,
    active: Option<Serving>,
    locator: directory::Locator,
    announced: bool,
    sdk_image: Option<Vec<u8>>,
    control: control::State,
    compiler: Option<compiler::Compiler>,
    link: Option<SocketAddr>,
    /// The session's `places` harness, started for the first image that needs it.
    places: std::cell::OnceCell<hirsel_launch::places::Harness>,
}

impl Supervisor<'_> {
    /// The session's harness when `executable` needs the `places` stream.
    fn places(&self, executable: &Path) -> Result<Option<&hirsel_launch::places::Harness>, Error> {
        if !hirsel_launch::services(executable)?.needs_places() {
            return Ok(None);
        }
        if self.places.get().is_none() {
            let helper = crate::operator_cli::installed("places_harness")?;
            let _ = self.places.set(hirsel_launch::places::Harness::start(
                &helper,
                &[],
                &[],
                &[],
            )?);
        }
        Ok(self.places.get())
    }

    fn open(
        &mut self,
        image: &Image,
        store: Option<StoreId>,
        version: Option<u64>,
    ) -> Result<Open, Error> {
        let executable = self.directory.image(image.reference.number);
        let tape = if self.options.record {
            let tapes = crate::launcher::private_dir(self.directory.root.join("tapes"))?;
            Some(launcher::next_tape(&tapes)?)
        } else {
            None
        };
        if image.describe.is_none() {
            let mut child = launcher::start_plain(
                launcher::plain(&executable, &self.options.arguments),
                &self.options.workdir,
                &self.listener,
                self.options.timing,
                tape.as_deref(),
                self.places(&executable)?,
            )?;
            if let Some(status) = child.exited()? {
                self.ended(status)?;
                return Ok(Open::Unproved(format!(
                    "program exited during launch: {status:?}"
                )));
            }
            return Ok(Open::Ready(child, None));
        }
        self.directory.verify_path()?;
        let generation = image.reference.number;
        let command = launcher::command(
            &executable,
            self.options.n_place,
            store,
            Some(generation),
            None,
            &self.options.arguments,
        );
        // The harness and the ingress are separate fields, borrowed apart below.
        let places = match self.places(&executable)? {
            Some(_) => self.places.get(),
            None => None,
        };
        let ingress = match &mut self.ingress {
            Some(ingress) => ingress,
            ingress => ingress.insert(DevIngress::start(
                self.options.platform_host.as_deref(),
                &self.directory.root,
                crate::launcher::place_key(&self.options.name),
            )?),
        };
        Ok(launcher::open(
            command,
            &self.options.workdir,
            (ingress, &self.listener, generation),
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
            tape.as_deref(),
            places,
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
        self.current.lock().unwrap().publish(Some(release));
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
        let desk_endpoint = proof.is_some().then(|| child.endpoint());
        self.active = Some(Serving {
            image,
            child,
            proof,
        });
        self.control.set_desk(desk_endpoint);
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
        self.current.lock().unwrap().publish(None);
        self.control.set_desk(None);
        self.control.active(None);
        drop(self.active.take());
    }

    fn retained(&self, image: ImageRef) -> Result<Image, Error> {
        let executable = self.directory.image(image.number);
        let found = Image::read(&executable, self.options, image.number, image.root_limit)?;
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
        // A Place whose ingress ended has no Front left. It is stopped and started again.
        if let Some(ingress) = &mut self.ingress
            && ingress.lost()?
            && let Some(active) = &self.active
        {
            active.child.stop();
        }
        if let Some(active) = self.active.as_mut()
            && let Some(status) = active.child.exited()?
        {
            let active = self.active.take().expect("exited Place");
            let (store, version) = active.store();
            drop(active.child);
            self.stop_place();
            if self.ended(status)? && !stopped() {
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

    /// Reports a child's exit and returns whether dev restarts it. A startup
    /// refusal (`NOT_STARTED`) answers the session's inputs, so the same image
    /// would be refused again: dev waits for an input edit, whose cycle starts
    /// the Place once more. Any other exit is a crash.
    fn ended(&self, status: Status) -> Result<bool, Error> {
        let reason = serde_json::json!({"reason": format!("{status:?}")});
        if status == Status::Code(hirsel_rt_kernel::process::NOT_STARTED.into()) {
            self.lifecycle("NotStarted", reason)?;
            return Ok(false);
        }
        self.lifecycle("PlaceCrashed", reason)?;
        Ok(true)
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
            None,
            Some(current.binding),
            &self.options.arguments,
        );
        let reply = launcher::install(
            command,
            &self.options.workdir,
            &self.directory.root.join("scratch"),
            self.directory.store_fd(),
            self.options.timing,
            self.places(&executable)?,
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
        }
        if let Some(memory) = self.options.release_memory {
            let old = self
                .active
                .as_ref()
                .map_or(0, |s| s.image.reference.root_limit);
            if candidate.reference.root_limit > memory
                || old > memory - candidate.reference.root_limit
            {
                self.directory.discard(candidate.reference.number)?;
                self.broken(
                    "admission refused",
                    "OLD and NEW exceed deploy.memory_bytes",
                );
                return Ok(false);
            }
        }
        if let Some(active) = &self.active {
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
    /// One cycle over `inputs`. A cycle whose sources `changed` since its
    /// capture ends before Swapping, so a newer save never waits behind it.
    fn build(&mut self, inputs: &Sources, changed: &dyn Fn() -> bool) -> Result<Cycle, Error> {
        use compiler::ResultKind;
        if let Err(error) = self.directory.verify(&inputs.protected) {
            self.broken("store refused", error);
            return Ok(Cycle::Settled);
        }
        if let Some(pending) = self.locator.pending {
            self.recover(pending, None)?;
            return Ok(Cycle::Settled);
        }
        let (number, path) = self.directory.allocate()?;
        let args = self.options.build_args(self.directory, &path, inputs)?;
        if self.compiler.is_none() {
            self.compiler = Some(compiler::Compiler::start(self.options.timing)?);
        }
        let active = self.active.as_ref().and_then(|active| active.image.build);
        let mut answer = self.compiler.as_mut().unwrap().build(&args, active);
        if stopped() {
            return Ok(Cycle::Settled);
        }
        self.reap()?;
        if matches!(answer, Ok(ResultKind::Unchanged)) && self.active.is_none() {
            // The image may have exited while the compiler captured inputs.
            answer = self.compiler.as_mut().unwrap().build(&args, None);
            if stopped() {
                return Ok(Cycle::Settled);
            }
        }
        if answer.is_ok() && changed() {
            self.directory.discard(number)?;
            return Ok(Cycle::Superseded);
        }
        match answer {
            Ok(ResultKind::Built(build)) => {
                use hirsel_core_driver::meter::trace;
                let image = {
                    let _phase = trace::span("assemble/admit");
                    let root_limit = self
                        .options
                        .build_root
                        .or(inputs.root_limit)
                        .unwrap_or(crate::launch_settings::DEV_PLACE_ROOT);
                    Image::read(&path, self.options, number, root_limit)
                };
                match image {
                    Ok(_) if changed() => {
                        self.directory.discard(number)?;
                        Ok(Cycle::Superseded)
                    }
                    Ok(mut candidate) => {
                        let _phase = trace::span("activate");
                        candidate.build = build;
                        Ok(if self.activate(candidate)? {
                            Cycle::Unchanged
                        } else {
                            Cycle::Settled
                        })
                    }
                    Err(error) => {
                        self.directory.discard(number)?;
                        self.broken("identity refusal", error);
                        Ok(Cycle::Settled)
                    }
                }
            }
            Ok(ResultKind::Unchanged) => {
                self.directory.discard(number)?;
                self.publish_sdk()?;
                Ok(Cycle::Unchanged)
            }
            Ok(ResultKind::Failed) => {
                self.directory.discard(number)?;
                self.broken("build failed", "the compiler refused the package");
                Ok(Cycle::Settled)
            }
            Err(error) => {
                self.compiler = None;
                self.directory.discard(number)?;
                self.broken("build failed", error);
                Ok(Cycle::Settled)
            }
        }
    }
}

fn open_problem(result: Result<Open, Error>) -> String {
    match result {
        Ok(Open::Unproved(detail)) => detail,
        Ok(Open::FrontRefused(launcher::AttachFailure::Unavailable(reason))) => reason.to_owned(),
        Ok(Open::FrontRefused(launcher::AttachFailure::Capacity {
            requested,
            available,
        })) => format!("Front capacity: {requested} bytes requested, {available} available"),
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

/// Serves one member. `current` is shared with the dev edges that route to
/// it; `edges` maps each such edge's name to its address.
fn serve_place(
    options: Options,
    public: TcpListener,
    listener: TcpListener,
    current: session::Current,
    edges: serde_json::Value,
) -> Result<i32, Error> {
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
        "edges": edges,
    });
    let control = control::State::new(relay.as_ref().map(link::Relay::control), addresses.clone());
    let state = directory.root.join(ADDRESSES);
    let mut recorded = addresses;
    recorded["session"] = control.session().into();
    recorded["pid"] = std::process::id().into();
    hirsel_pkg::fs::atomic_write(&state, &serde_json::to_vec(&recorded)?)?;
    if let Some(digest) = &options.desired_digest {
        eprintln!("hirsel dev desired plan {digest}");
    }
    let control_server = control::Server::start(&options.server, control.clone())?;
    let proxy = proxy::Proxy::start(public, proxy::Front::Member(backend, Arc::clone(&current)))?;
    let mut dev = Supervisor {
        options: &options,
        directory: &directory,
        listener,
        ingress: None,
        public: address,
        current,
        active: None,
        locator,
        announced: false,
        control,
        compiler: None,
        link: link_address,
        sdk_image: None,
        places: std::cell::OnceCell::new(),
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
