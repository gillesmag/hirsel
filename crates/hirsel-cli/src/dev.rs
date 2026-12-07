use crate::launch_settings::DevTiming;
use crate::launcher::{
    dev::{self as launcher, DevChild, DevIngress, Open, Packed, Packing},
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

#[path = "dev_calls.rs"]
pub(crate) mod calls;
#[cfg(test)]
#[path = "dev_calls_tests.rs"]
mod calls_tests;
#[path = "dev_channel.rs"]
mod channel;
#[cfg(test)]
#[path = "dev_channel_tests.rs"]
mod channel_tests;
#[path = "dev_checkpoint.rs"]
mod checkpoint;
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
#[path = "dev_served.rs"]
pub(crate) mod served;
#[path = "dev_session.rs"]
mod session;
#[cfg(test)]
#[path = "dev_session_tests.rs"]
mod session_tests;
#[path = "dev_sse.rs"]
mod sse;
#[path = "dev_telemetry.rs"]
pub(crate) mod telemetry;
#[path = "dev_transport.rs"]
mod transport;

#[path = "dev_cycle.rs"]
mod cycle;
#[path = "dev_watch.rs"]
pub(crate) mod notifications;
use cycle::watch;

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
/// The default dev listener address, with an OS-assigned port.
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
#[path = "dev_packed.rs"]
mod packed;
#[path = "dev_workspace.rs"]
mod workspace;
use packed::Stageable;
#[path = "dev_sources.rs"]
mod sources;
use sources::{Sources, fallback_sources, sources, web_assets};

use directory::source_state;

#[derive(Clone, Copy, Deserialize, Serialize)]
struct ImageRef {
    root_limit: u64,
    number: u64,
    identity: [u8; 32],
    /// The serving artifact's build inputs, known within this dev session.
    #[serde(skip)]
    build: Option<ContentHash>,
}

struct Image {
    reference: ImageRef,
    describe: Option<Arc<Describe>>,
    /// A Place that dev's pack host serves.
    packed: Option<Stageable>,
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
    /// None for a Place dev's pack host serves.
    child: Option<DevChild>,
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
    /// Started for the member's first Place that serves in a process of its own.
    ingress: Option<DevIngress>,
    /// Started for the member's first packed Place.
    packed: Option<Packed>,
    /// The arguments that build the cycle's image as an executable.
    executable_args: Vec<String>,
    public: SocketAddr,
    current: session::Current,
    channel: channel::DevChannel,
    cycle_started: Option<std::time::Instant>,
    last_describe: Option<Arc<Describe>>,
    active: Option<Serving>,
    locator: directory::Locator,
    announced: bool,
    sdk_image: Option<Vec<u8>>,
    control: control::State,
    telemetry: telemetry::Session,
    compiler: Arc<std::sync::Mutex<Option<compiler::Compiler>>>,
    link: Option<SocketAddr>,
    /// The session's `places` harness, started for the first image that needs it.
    places: std::cell::OnceCell<hirsel_launch::places::Harness>,
    /// Verified facts of the last admitted Place release, so the next generation's
    /// admission replays its unchanged bodies and packs.
    admission: std::cell::RefCell<hirsel_core_driver::code_admission::DevFrames>,
}

impl<'a> Supervisor<'a> {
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
        image: &mut Image,
        store: Option<StoreId>,
        version: Option<u64>,
    ) -> Result<Open, Error> {
        if image.packed.is_some() {
            return self.open_packed(image, store, version);
        }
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
            return Ok(Open::Ready(Some(child), None));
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
            Some(self.telemetry.clone()),
            stopped,
        )?)
    }

    fn serve(
        &mut self,
        image: Image,
        child: Option<DevChild>,
        proof: Option<PlaceReady>,
        generation: Option<directory::Generation<'a>>,
    ) -> Result<(), Error> {
        let previous = self.locator.generations();
        self.locator.active = Some(image.reference);
        self.locator.pending = None;
        self.directory.save(&self.locator)?;
        if let Some(generation) = generation {
            generation.keep();
        }
        let number = image.reference.number;
        let schema_changed = match (self.last_describe.as_deref(), image.describe.as_deref()) {
            (Some(old), Some(new)) => session::schema_changed(old, new),
            _ => false,
        };
        if let Some(describe) = &image.describe {
            self.last_describe = Some(Arc::clone(describe));
        }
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
        let pid = match &child {
            Some(child) => child.pid(),
            None => self.packed.as_ref().map_or(0, Packed::pid),
        };
        let desk_endpoint = proof.as_ref().and_then(|_| match &child {
            Some(child) => Some(child.desk_endpoint()),
            None => self.packed.as_ref().and_then(Packed::desk_endpoint),
        });
        self.active = Some(Serving {
            image,
            child,
            proof,
        });
        self.directory.prune_superseded(&previous, number);
        self.control.set_desk(desk_endpoint);
        let active = self.active.as_ref().unwrap();
        self.control
            .active(Some(image_ref_json(active.image.reference)));
        self.control
            .served(active.image.packed.as_ref().zip(active.proof.as_ref()).map(
                |(packed, proof)| served::Served {
                    digest: packed.digest,
                    n_place: self.options.n_place,
                    describe: proof.describe.as_slice().into(),
                },
            ));
        self.publish_sdk()?;
        let elapsed_ms = self
            .cycle_started
            .take()
            .map_or(0, |started| started.elapsed().as_millis() as u64);
        if schema_changed {
            // The open page holds the old codecs; this generation already serves.
            self.channel.emit_schema_changed(number);
            self.channel.emit_reload("schema-changed", Some(number));
        }
        self.channel.emit_activated(number, elapsed_ms);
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

    fn announce_build(&self, first: bool) {
        let activity = if first {
            "Building the first release"
        } else {
            "Rebuilding after a save"
        };
        if self.options.workspace {
            eprintln!("hirsel dev {}: {activity}...", self.options.name);
        } else {
            eprintln!("hirsel dev: {activity}...");
        }
    }

    /// One stdout line (or `address` record under `--json`) per bound service.
    fn announce(&self) -> Result<(), Error> {
        let services =
            std::iter::once(("public", self.public)).chain(self.link.map(|link| ("link", link)));
        for (service, address) in services {
            if self.options.json {
                control::record(
                    Some(&self.options.name),
                    hirsel_envelope::StreamKind::Event,
                    None,
                    serde_json::json!({"event":"address","service":service,"address":address.to_string()}),
                )?;
            } else {
                println!(
                    "hirsel dev listen service={service} address={address} place={}",
                    self.options.name
                );
            }
        }
        if !self.options.json {
            let origin = format!("http://{}", self.public);
            println!("Open {origin}/");
            if self.sdk_image.is_some() {
                crate::cli_tools::place_starter::announce_sign_in(
                    &self.options.server,
                    &origin,
                    &self.options.arguments,
                );
            }
        }
        hirsel_guard::output::stdout().flush()?;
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

    fn stop_place(&mut self) -> Result<(), Error> {
        self.current.lock().unwrap().publish(None);
        self.control.set_desk(None);
        self.control.active(None);
        self.control.served(None);
        if let Some(active) = self.active.take()
            && active.child.is_none()
            && let Some(packed) = &mut self.packed
        {
            packed.stop(&stopped)?;
        }
        Ok(())
    }

    fn retained(&self, image: ImageRef) -> Result<Image, Error> {
        let mut found = self.load(image.number, image.root_limit)?;
        if found.packed.is_some() {
            // Its Place proves the identity when it opens.
            found.reference.identity = image.identity;
        } else if found.reference.identity != image.identity {
            return Err("retained executable has another release identity".into());
        }
        found.reference.build = image.build;
        Ok(found)
    }

    fn broken(&self, cause: &'static str, detail: impl std::fmt::Display) {
        self.control
            .failed(control::Cause::Failure { summary: cause });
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
        let packed_end = match &mut self.packed {
            Some(packed) => packed.turn()?,
            None => None,
        };
        // A Place whose ingress ended has no Front left. It is stopped and started again.
        if let Some(ingress) = &mut self.ingress
            && ingress.lost()?
            && let Some(Serving {
                child: Some(child), ..
            }) = &self.active
        {
            child.stop();
        }
        let ended = match self.active.as_mut() {
            Some(Serving {
                child: Some(child), ..
            }) => child.exited()?,
            Some(Serving { child: None, .. }) => packed_end,
            None => None,
        };
        if let Some(status) = ended {
            let active = self.active.take().expect("exited Place");
            let (store, version) = active.store();
            drop(active.child);
            self.stop_place()?;
            if self.ended(status)? && !stopped() {
                match self.try_reopen(active.image, store, version)? {
                    Ok(()) => {
                        let pid = self.serving_pid();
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

    /// The process that serves the active image.
    fn serving_pid(&self) -> libc::pid_t {
        match self
            .active
            .as_ref()
            .and_then(|active| active.child.as_ref())
        {
            Some(child) => child.pid(),
            None => self.packed.as_ref().map_or(0, Packed::pid),
        }
    }

    fn try_reopen(
        &mut self,
        mut image: Image,
        store: Option<StoreId>,
        version: Option<u64>,
    ) -> Result<Result<(), String>, Error> {
        let result = self.open(&mut image, store, version);
        match result {
            Ok(Open::Ready(child, proof)) => {
                self.serve(image, child, proof, None)?;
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
            self.control.failed(control::Cause::InstallRefused {
                reason: refusal.clone(),
            });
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
        generation: directory::Generation<'a>,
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
        generation.keep();
        self.stop_place()?;
        if stopped() {
            return Ok(());
        }
        self.directory.verify_path()?;
        // A packed candidate installs from its executable, built for this transition.
        let executable = if candidate.packed.is_some() {
            let number = candidate.reference.number;
            let executable = self.directory.executable(number);
            let args = std::mem::take(&mut self.executable_args);
            if let Err(error) = self.compile_executable(&args) {
                self.broken("install build failed", &error);
                self.recover(pending, None)?;
                return Ok(());
            }
            executable
        } else {
            self.directory.image(candidate.reference.number)
        };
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

    /// Returns whether the candidate and the serving image are the same.
    fn activate(
        &mut self,
        mut candidate: Image,
        generation: directory::Generation<'a>,
    ) -> Result<bool, Error> {
        self.reap()?;
        if let Some(active) = &mut self.active
            && active.image.same_executable(&candidate)
        {
            active.image.reference.build = candidate.reference.build;
            self.locator.active = Some(active.image.reference);
            return Ok(true);
        }
        if let Some(memory) = self.options.release_memory {
            let old = self
                .active
                .as_ref()
                .map_or(0, |s| s.image.reference.root_limit);
            if candidate.reference.root_limit > memory
                || old > memory - candidate.reference.root_limit
            {
                self.broken(
                    "admission refused",
                    "OLD and NEW exceed deploy.memory_bytes",
                );
                return Ok(false);
            }
        }
        if let Some(active) = &self.active {
            // An edit of a packed Place stages in its serving Runner.
            if active.child.is_none() && candidate.packed.is_some() {
                self.stage(candidate, generation)?;
                return Ok(false);
            }
            let old = active.image.reference;
            if let Some(id) = active.store().0
                && candidate.describe.is_some()
                && old.identity != candidate.reference.identity
            {
                self.migrate(
                    candidate,
                    generation,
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
            .filter(|_| candidate.is_place())
            .map_or((None, None), |(_, selection)| selection);
        self.stop_place()?;
        let packed = candidate.packed.is_some();
        match self.open(&mut candidate, store, version) {
            Ok(Open::Ready(child, proof)) => self.serve(candidate, child, proof, Some(generation)),
            Ok(Open::Refused(HostReply::Current(_, read))) if version.is_none() || packed => {
                match CurrentStore::read(&read) {
                    Ok(current) if current.binding != candidate.reference.identity => {
                        let old = self
                            .locator
                            .active
                            .filter(|old| old.identity == current.binding);
                        self.migrate(candidate, generation, current, old)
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
                if let Ok(Open::Refused(HostReply::InstallRefused(reason))) = &other {
                    self.control.failed(control::Cause::InstallRefused {
                        reason: reason.clone(),
                    });
                }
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

pub(in crate::request) fn run(
    compiler: hirsel_core_ids::CompilerIdentity,
    invocation: Request<Opt>,
) -> Result<i32, Error> {
    let structured = invocation.options.contains(&Opt::Json);
    let result = supervise(compiler, invocation);
    if !structured {
        return result;
    }
    use crate::operator_cli::finite::{ContractMode, Effect, Envelope, Failure, RefusalCode};
    let mut env = Envelope::read("dev");
    env.contract = ContractMode::Execute;
    match result {
        Ok(0) => env.set_outcome("Stopped", Effect::Committed),
        Ok(_) => env.fail(Failure::negative(
            RefusalCode::DevFailed,
            "dev session ended with a failure",
        )),
        Err(error) if error.is::<HeldStore>() => env.fail(Failure::blocked(
            RefusalCode::Held,
            "store is held by another process",
        )),
        Err(error) => env.fail(Failure::input("dev", error)),
    }
    Ok(hirsel_cli_args::render::emit_stream_end(
        serde_json::json!({"kind":"dev"}),
        &mut env.inner,
    ))
}

fn supervise(
    compiler: hirsel_core_ids::CompilerIdentity,
    invocation: Request<Opt>,
) -> Result<i32, Error> {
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
    workspace::run(compiler, invocation)
}

/// Serves one member. `current` is shared with the dev edges that route to
/// it; `edges` maps each such edge's name to its address.
fn serve_place(
    options: Options,
    public: TcpListener,
    listener: TcpListener,
    current: session::Current,
    channel: channel::DevChannel,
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
    let mut control =
        control::State::new(relay.as_ref().map(link::Relay::control), addresses.clone());
    control.set_timing(options.timing);
    let call_ring = calls::open_shared(&directory.root);
    current.lock().unwrap().set_calls(Arc::clone(&call_ring));
    control.set_calls(call_ring);
    let compiler_handle = control.compiler_handle();
    let telemetry = telemetry::Session::start(
        &directory.root,
        control.session(),
        options.name.clone(),
        options.json,
    )?;
    let mut recorded = addresses;
    recorded["session"] = control.session().into();
    recorded["pid"] = std::process::id().into();
    let state = directory.write_addresses(&recorded)?;
    if let Some(digest) = &options.desired_digest {
        eprintln!("hirsel dev desired plan {digest}");
    }
    let control_server = control::Server::start(&options.server, control.clone())?;
    let proxy_channel = (!options.no_reload).then(|| channel.clone());
    let proxy = proxy::Proxy::start(
        public,
        proxy::Front::Member(backend, Arc::clone(&current), proxy_channel),
    )?;
    let mut dev = Supervisor {
        options: &options,
        directory: &directory,
        listener,
        ingress: None,
        packed: None,
        executable_args: Vec::new(),
        public: address,
        current,
        channel,
        cycle_started: None,
        last_describe: None,
        active: None,
        locator,
        announced: false,
        control,
        telemetry,
        compiler: compiler_handle,
        link: link_address,
        sdk_image: None,
        places: std::cell::OnceCell::new(),
        admission: Default::default(),
    };
    let mut result = watch(&mut dev, discovery);
    dev.control.close_jobs();
    if let Err(error) = dev.stop_place()
        && result.is_ok()
    {
        result = Err(error);
    }
    let interrupted = stopped();
    let proxy_result = proxy.stop();
    let link_result = relay.map_or(Ok(()), link::Relay::stop);
    drop(control_server);
    let state_result: Result<(), Error> = state.remove().map_err(Into::into);
    match (result, proxy_result, link_result, state_result) {
        (Ok(()), Ok(()), Ok(()), Ok(())) => Ok(0),
        (Err(_), Ok(()), Ok(()), Ok(())) if interrupted => Ok(0),
        (Err(error), _, _, _) if error.is::<HeldStore>() => Err(error),
        (Err(error), _, _, _)
        | (_, Err(error), _, _)
        | (_, _, Err(error), _)
        | (_, _, _, Err(error)) => {
            eprintln!("hirsel dev: {error}");
            Ok(1)
        }
    }
}

fn image_ref_json(image: ImageRef) -> serde_json::Value {
    serde_json::json!({"generation":image.number.to_string(),"release":hirsel_core_ids::hex::encode(&image.identity)})
}
