//! The thin launcher: the one local process that holds the groups' listeners and starts
//! their children for the platform host (docs/spec/launch.md "The launcher", RUNNER-SPEC
//! §14.3-§14.5).
//!
//! Everything runs in one state loop ([`Launcher::wait_turn`]). The host talks to it over one
//! control session at a time; each request is answered, and each child end, arrival and
//! endpoint notice is reported, as one ordered event stream. The launcher keeps no record
//! that a decision reads again: what it knows of its children is in memory and reaches a
//! new host through the inventory that answers `Hello`.
mod activation;
pub(crate) mod admit;
mod admitting;
pub(crate) mod assets;
mod bootstrap;
mod cgroup;
mod cli;
mod control_session;
mod cutovers;
mod deleting;
pub(crate) mod dev;
mod embedded_host;
mod flight;
pub(crate) mod found;
mod grants;
#[cfg(test)]
mod incident_law;
mod ingress;
mod joining;
#[cfg(test)]
mod laws;
mod lifecycle;
mod link;
pub(crate) mod objects;
mod operator_remote;
pub(crate) mod pack_host;
mod places;
mod ready;
mod recovery;
mod restoring;
mod seat;
mod seat_erasure;
mod secret_rights;

#[cfg(test)]
mod s1_assembly_laws;
pub(crate) mod sealed;
pub(crate) mod session;
#[cfg(test)]
mod source_laws;
pub(crate) mod spawn;
#[cfg(test)]
mod staging_limit_laws;
pub(crate) mod store_open;
mod stores;
mod supervision;
#[cfg(test)]
mod supervision_laws;
mod telemetry;
pub(crate) mod up;

pub(crate) use cgroup::Lifecycle;
#[cfg(test)]
use cli::bind_control;
pub(crate) use cli::run;

/// A group or dev member can register its name under `/place/` when it is a key.
pub(crate) fn place_key(name: &str) -> Option<&str> {
    let routable = (1..=128).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~'));
    routable.then_some(name)
}

use admitting::Admissions;
use control_session::{Conn, ControlSession, PeerPolicy};
use cutovers::{Cutovers, Route};
#[cfg(test)]
use hirsel_core_ids::hex;
use lifecycle::ObjectLifecycle;
use ready::{READ, Readiness, ReadyEvent, Watch};
use session::{
    Approvals, Attempt, Child, Event, Failure, Group, HostCommand, HostReply, Input, Launch,
    Refusal, Request, Role, Status, Wire,
};
use spawn::RunningChild;
use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::io::{self, Read};
use std::net::TcpListener;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::net::{UnixListener, UnixStream};
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus};
use std::sync::{Arc, mpsc};
use std::time::Duration;
use supervision::{ChildNotice, ChildSupervisor, GroupAdmitState, StartCheck};

pub(crate) use admit::{Admission, Compiler, deploy_foreign_lines};
#[cfg(test)]
use hirsel_core_driver::code_admission::limits::control_limits as limits;

/// Create `path` as a directory only its owner can enter, or check that it is one.
pub(crate) fn private_dir(path: PathBuf) -> io::Result<PathBuf> {
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
    match std::fs::DirBuilder::new().mode(0o700).create(&path) {
        Ok(()) => (),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => (),
        Err(error) => return Err(error),
    }
    let meta = std::fs::symlink_metadata(&path)?;
    if !meta.is_dir() || meta.permissions().mode() & 0o077 != 0 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "host directory must be private",
        ));
    }
    path.canonicalize()
}

/// What the launcher runs for an assembly record: its image and the recipe's launch words.
pub(crate) struct Image {
    sealed: Vec<sealed::Entry>,
    artifact: Artifact,
    services: hirsel_launch::Services,
    pub(crate) digest: [u8; 32],
    /// The assembly this image was resolved from.
    pub(crate) assembly: [u8; 32],
    pub(crate) n_place: u64,
    recording: bool,
    /// The recipe's runtime prefix words (`--hirsel-exec=` approvals).
    pub(crate) prefix: Vec<String>,
    /// Set for the `certs@1` host: where it runs and the `host.edge` sources its secret
    /// rights are read from at each serving start.
    edge: Option<Arc<EdgeHost>>,
}

/// The code an image runs.
enum Artifact {
    /// A linked executable at `path`, verified against the image digest, served in a
    /// dedicated OS process.
    Executable { path: PathBuf, file: ImageFile },
    /// A packed Place release (`hirsel_mod` with no standalone executable), which a pack
    /// host serves.
    Packed(PackedRelease),
}

impl Image {
    /// A Place release that only a pack host serves: admitted from the code store at
    /// `code` exactly as the pack host admits it, with the launch services its plan
    /// needs. Its digest is its Place module's, which the pack host installs it under.
    pub(crate) fn packed(
        identity: hirsel_core_ids::CompilerIdentity,
        code: PathBuf,
        root: hirsel_core_ids::ContentHash,
        module: PathBuf,
        assembly: [u8; 32],
    ) -> Result<Self, String> {
        let (release, plan) =
            pack_host::admit_packed(identity, &code, root).map_err(|error| error.to_string())?;
        let services = hirsel_core_driver::native_entry::launch_config::services(&plan);
        if services.resolver.needed() {
            return Err("the release needs the launcher's resolver in its own process".into());
        }
        let bytes = std::fs::read(&module).map_err(|e| format!("module: {e}"))?;
        Ok(Self {
            digest: hirsel_mod::digest(&bytes).0,
            n_place: release.recipe().launch.n_place,
            sealed: Vec::new(),
            artifact: Artifact::Packed(PackedRelease { code, root, module }),
            services,
            assembly,
            recording: false,
            prefix: Vec::new(),
            edge: None,
        })
    }

    /// Where a pack host finds the release, for an image one can serve.
    fn place(&self) -> Option<&PackedRelease> {
        match &self.artifact {
            Artifact::Executable { .. } => None,
            Artifact::Packed(place) => Some(place),
        }
    }
}

/// The installation's `certs_host` helper as the launcher runs it (certs.md CERT-9).
pub(crate) struct EdgeHost {
    pub(crate) program: PathBuf,
    /// The host state directory: the helper's working directory, with its Store in `certs`.
    pub(crate) state: PathBuf,
    pub(crate) settings: crate::launch_settings::Edge,
    pub(crate) certs: Option<crate::launch_settings::CertSettings>,
}

/// The assembly name the catalog host starts `certs@1` under. It names no admitted
/// record: the launcher resolves it to its own installation's helper.
pub(crate) const CERTS_ASSEMBLY: [u8; 32] = {
    let mut name = [0; 32];
    let text = b"hirsel certs_host";
    let mut i = 0;
    while i < text.len() {
        name[i] = text[i];
        i += 1;
    }
    name
};

/// Where a pack host finds a packed assembly's admitted release and Place module.
struct PackedRelease {
    code: PathBuf,
    root: hirsel_core_ids::ContentHash,
    module: PathBuf,
}

enum ImageFile {
    Verified(File),
    #[cfg(test)]
    Script,
}

/// The launcher's content-addressed objects: assembly records, their images, and the code
/// objects their recipes list.
pub(crate) trait Images {
    fn resolve(&self, assembly: [u8; 32]) -> Result<Image, String>;
    /// The one retained assembly whose executable image has `digest`.
    fn for_image(&self, digest: [u8; 32]) -> Result<Image, String>;
    fn remember_description(
        &self,
        _assembly: [u8; 32],
        _ready: &session::PlaceReady,
    ) -> io::Result<()> {
        Ok(())
    }
    /// Remove every object that no kept assembly record reaches and that `reserved` does
    /// not hold for an admission in flight; answer how many.
    fn collect(
        &self,
        keep: &BTreeSet<[u8; 32]>,
        reserved: &dyn Fn(hirsel_core_driver::code_admission::ObjectKey) -> bool,
    ) -> io::Result<u64>;
}

pub(crate) fn wait_pid(pid: libc::pid_t) -> io::Result<ExitStatus> {
    let mut status = 0;
    loop {
        // SAFETY: the caller owns this child and waitpid writes one status.
        if unsafe { libc::waitpid(pid, &mut status, 0) } == pid {
            return Ok(ExitStatus::from_raw(status));
        }
        let error = io::Error::last_os_error();
        if error.kind() != io::ErrorKind::Interrupted {
            return Err(error);
        }
    }
}

pub(crate) struct Launcher<I> {
    poll: Readiness,
    supervisor: ChildSupervisor,
    pub(super) objects: ObjectLifecycle<I>,
    session: ControlSession,
    admitting: Option<Admissions>,
    cutovers: Cutovers,
    deleting: deleting::Deletions,
    restoring: restoring::Restoring,
    erasures: seat_erasure::Erasures,
    assets: assets::AssetStager,
    /// The Fleet link helper the host starts (fleet.md FLT-10).
    link: link::Link,
    controller: Option<found::Controller>,
    /// The platform host, when this launcher starts it; then only its process may hold the
    /// control session.
    pub(super) bootstrap: Option<bootstrap::Bootstrap>,
    /// The Telemetry Unit, when `host.telemetry` assigns an endpoint.
    telemetry: Option<telemetry::Unit>,
    remote_operator: Option<operator_remote::Remote>,
    _lock: File,
}

/// Take the launcher lock in `state`: the OS lock that fences a lost launcher. The lock is
/// released when its holder dies.
pub(crate) fn lock(state: &Path) -> io::Result<File> {
    let file = File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(state.join("launcher.lock"))?;
    file.try_lock().map_err(|_| {
        io::Error::new(
            io::ErrorKind::WouldBlock,
            "another launcher holds this state directory",
        )
    })?;
    Ok(file)
}

/// Whether `fd` is readable now, without waiting.
fn readable(fd: RawFd) -> bool {
    let mut record = libc::pollfd {
        fd,
        events: libc::POLLIN,
        revents: 0,
    };
    // SAFETY: poll borrows one initialized record and does not wait.
    unsafe { libc::poll(&raw mut record, 1, 0) > 0 && record.revents & libc::POLLIN != 0 }
}

pub(crate) fn above_launch_slots(fd: RawFd) -> io::Result<OwnedFd> {
    // Above the reserved launch slots, including the ingress KEK and telemetry sink.
    duplicate_from(fd, hirsel_core_ids::launch::INGRESS_TELEMETRY_SINK_FD + 1)
}

pub(crate) fn duplicate_from(fd: RawFd, minimum: RawFd) -> io::Result<OwnedFd> {
    // SAFETY: fcntl returns a fresh close-on-exec descriptor at or above minimum.
    let raw = unsafe { libc::fcntl(fd, libc::F_DUPFD_CLOEXEC, minimum) };
    if raw < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the descriptor is fresh and owned.
    Ok(unsafe { OwnedFd::from_raw_fd(raw) })
}

fn pipe() -> io::Result<(File, OwnedFd)> {
    let (read, write) = hirsel_host_tools::pipe()?;
    // The writer is the child's; only the reader is nonblocking.
    // SAFETY: fcntl on an owned descriptor.
    if unsafe { libc::fcntl(read.as_raw_fd(), libc::F_SETFL, libc::O_NONBLOCK) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok((File::from(read), write))
}

impl<I: Images> Launcher<I> {
    /// A launcher over `state`, which it locks before it opens its objects with `open`;
    /// `state/scratch` holds each group's private scratch and export directories.
    #[cfg(test)]
    pub(crate) fn new(
        state: &Path,
        lifecycle: Lifecycle,
        open: impl FnOnce() -> io::Result<I>,
    ) -> io::Result<Self> {
        Self::new_with(state, lifecycle, open, cgroup::delegated)
    }

    pub(super) fn new_with(
        state: &Path,
        lifecycle: Lifecycle,
        open: impl FnOnce() -> io::Result<I>,
        delegate: impl FnOnce(&Path) -> io::Result<PathBuf>,
    ) -> io::Result<Self> {
        let lock = lock(state)?;
        let cgroup_root = match lifecycle {
            Lifecycle::Leader => None,
            Lifecycle::Managed if !hirsel_host_tools::CGROUPS => {
                return Err(io::Error::new(
                    io::ErrorKind::Unsupported,
                    "managed launcher requires a delegated cgroup v2 subtree",
                ));
            }
            Lifecycle::Managed => Some(delegate(state)?),
        };
        if let Some(root) = &cgroup_root {
            cgroup::recover(root)?;
            hirsel_host_tools::own_orphans()?;
        }
        let poll = Readiness::new()?;
        let images = open()?;
        let scratch = state.join("scratch");
        // A lost launcher's staging is not state: remove it.
        match std::fs::remove_dir_all(&scratch) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
            _ => {}
        }
        std::fs::create_dir_all(&scratch)?;
        let deleting = deleting::Deletions::new(&poll)?;
        let restoring = restoring::Restoring::new(&poll, state)?;
        Ok(Self {
            poll,
            deleting,
            restoring,
            erasures: seat_erasure::Erasures::new(state),
            assets: assets::AssetStager::new(state),
            supervisor: ChildSupervisor::new(cgroup_root, scratch),
            objects: ObjectLifecycle::new(images),
            session: ControlSession::default(),
            admitting: None,
            cutovers: Cutovers::default(),
            controller: None,
            link: link::Link::new(None, state.to_path_buf()),
            bootstrap: None,
            telemetry: None,
            remote_operator: None,
            _lock: lock,
        })
    }

    /// Serve the control session on `listener`; the socket's permission is the host's.
    pub(crate) fn listen(&mut self, listener: UnixListener) -> io::Result<()> {
        self.session.listen(&self.poll, listener)
    }

    /// Admit releases with `admission`'s stores; without it every `Admit` fails.
    pub(crate) fn admit_with(&mut self, admission: Admission) -> io::Result<()> {
        self.admitting = Some(Admissions::new(&self.poll, admission)?);
        Ok(())
    }

    /// Keep the objects that `attempt` synced until the host releases it. Admission calls
    /// this once steps 1-3 of "Durable publication" are synced.
    pub(crate) fn reserve(&mut self, attempt: Attempt, objects: BTreeSet<[u8; 32]>) {
        self.objects.reserve(attempt, objects);
    }

    /// The events not yet sent, for a caller that drives the launcher without a session.
    #[cfg(test)]
    pub(crate) fn take_events(&mut self) -> Vec<Event> {
        self.session.take_events()
    }

    /// Handle `request` and wait for any pending start reply (used by `laws.rs` `Rig::ask`).
    #[cfg(test)]
    pub(super) fn ask_request(&mut self, request: Request) -> Vec<Event> {
        let starting = match &request {
            Request::Start(launch) => Some(launch.child()),
            _ => None,
        };
        self.handle(request);
        match starting {
            Some(child) if self.has_pending_starts() => vec![self.wait_start_reply(&child)],
            _ => self.take_events(),
        }
    }

    /// Drive the event loop until `child`'s `Launched` or `Refused` reply arrives, leaving
    /// any other events queued.
    #[cfg(test)]
    pub(super) fn wait_start_reply(&mut self, child: &Child) -> Event {
        let end = std::time::Instant::now() + Duration::from_secs(10);
        loop {
            if let Some(ev) = self.session.take_start_reply(child) {
                return ev;
            }
            assert!(
                std::time::Instant::now() < end,
                "timed out waiting for start {child:?}"
            );
            self.turn(Duration::from_millis(20)).unwrap();
        }
    }

    /// The group's scratch directory, which a serving child gets as `HIRSEL_SCRATCH` and in
    /// which a prepare child's export directory lies.
    pub(crate) fn scratch_of(&self, group: &Group) -> PathBuf {
        self.supervisor.scratch_of(group)
    }

    #[cfg(test)]
    pub(super) fn has_pending_starts(&self) -> bool {
        self.supervisor.has_pending_starts()
    }

    #[cfg(test)]
    pub(super) fn has_cgroup_root(&self) -> bool {
        self.supervisor.has_cgroup_root()
    }

    #[cfg(test)]
    pub(super) fn listener_addr(&self, group: &Group) -> Option<std::net::SocketAddr> {
        self.supervisor.listener_addr(group)
    }

    #[cfg(test)]
    pub(super) fn is_child_live(&self, child: &Child) -> bool {
        self.supervisor.is_child_live(child)
    }

    #[cfg(test)]
    pub(super) fn has_session(&self) -> bool {
        self.session.has_session()
    }

    #[cfg(test)]
    pub(super) fn control_fd(&self) -> Option<RawFd> {
        self.session.control_fd()
    }

    fn emit(&mut self, event: Event) {
        self.session.emit(event);
    }

    fn apply_notices(&mut self, notices: Vec<ChildNotice>) {
        for notice in notices {
            match notice {
                ChildNotice::Event(event) => self.session.emit(event),
                ChildNotice::ClaimReleased(child) => self.objects.release_claim(&child),
                ChildNotice::Reply(child, reply) => {
                    if let HostReply::Opened(ready) = &reply
                        && let Some(assembly) = self.supervisor.serving_assembly(&child)
                        && let Err(error) =
                            self.objects.images.remember_description(assembly, ready)
                    {
                        eprintln!("hirsel host: could not retain Packed Describe: {error}");
                    }
                    // A round reply is framed twice. Its child identity must fit
                    // beside the reply when relaying the result to the host.
                    let reply = match reply {
                        HostReply::Rows(body) => {
                            let envelope =
                                Event::Placed(child.clone(), HostReply::Rows(Vec::new()));
                            if body.len()
                                > session::MAX_FRAME.saturating_sub(envelope.encode().len())
                            {
                                HostReply::Refused("Full".into())
                            } else {
                                HostReply::Rows(body)
                            }
                        }
                        other => other,
                    };
                    if let Some(result) = self.cutovers.answer(&child, &reply) {
                        self.session.emit(result);
                    } else {
                        if matches!(reply, HostReply::Deposed(..)) {
                            // A deposed child's assignment is parked whether or not it opened.
                            self.supervisor.record_deposed(&child, &reply);
                        } else if (matches!(child.role, Role::StoreControl(_))
                            && matches!(reply, HostReply::Opened(_)))
                            || matches!(
                                reply,
                                HostReply::Current(..)
                                    | HostReply::Refused(_)
                                    | HostReply::StoreMismatch(..)
                            )
                        {
                            self.supervisor.record_answer(&child, &reply);
                        }
                        self.session.emit(Event::Placed(child, reply));
                    }
                }
                ChildNotice::Exited(child) => self.session.extend(self.cutovers.exited(&child)),
                ChildNotice::Restart(launch) => {
                    self.supervisor.acknowledge(&launch.child());
                    self.start(launch);
                }
            }
        }
    }

    /// Answer one request. Its events follow every event already queued.
    pub(crate) fn handle(&mut self, request: Request) {
        match request {
            Request::Hello => self.hello(),
            Request::Bind(group, address) => {
                let event = self.supervisor.bind(&self.poll, group, &address);
                self.emit(event);
            }
            Request::Close(group) => {
                let event = self.supervisor.close(group);
                self.emit(event);
            }
            Request::Start(launch) => self.start(launch),
            Request::SelectServing(child, cut) => self.supervisor.select_serving(&child, cut),
            Request::SuspendServing(child) => self.supervisor.suspend_serving(&child),
            Request::Stop(child) => {
                let sig = if matches!(child.role, Role::Install(_)) {
                    libc::SIGKILL
                } else {
                    libc::SIGTERM
                };
                self.supervisor.signal(&child, sig);
            }
            Request::Kill(child) => self.supervisor.signal(&child, libc::SIGKILL),
            Request::Acknowledge(child) => self.supervisor.acknowledge(&child),
            Request::Command(child, command) => self.command(child, &command),
            Request::Retire(group) => {
                let mut notices = Vec::new();
                self.supervisor.retire(&group, &mut notices);
                self.apply_notices(notices);
            }
            Request::Release(attempt) => {
                if let Some(admitting) = &mut self.admitting {
                    admitting.cancel(attempt);
                }
                self.assets.cancel(attempt);
                self.objects.release(attempt);
            }
            Request::CollectBegin => {
                self.objects.fence();
                self.emit(Event::Fenced);
            }
            Request::Collect(roots) => self.collect(&roots),
            Request::Admit(group, attempt, input, approvals, deadline_ms) => {
                self.admit(group, attempt, input, approvals, deadline_ms)
            }
            Request::AdmitData(attempt, bytes) => self.admit_data(attempt, &bytes),
            Request::AdmitEnd(attempt) => self.admit_end(attempt),
            Request::Assemble(attempt) => self.assemble(attempt),
            Request::CutoverAck(child, attempt) => self.cutovers.ack(child, attempt),
            Request::CollectAbort => {
                self.objects.unfence();
                self.emit(Event::Collected(0));
            }
            Request::EraseSeat(place, generation, seat, claim) => {
                if let Err(e) = self.erasures.start(
                    &self.poll,
                    place,
                    generation,
                    &seat,
                    claim,
                    self.supervisor.bucket.as_ref(),
                ) {
                    eprintln!("hirsel launcher: cannot start seat eraser for Place {place}: {e}");
                }
            }
            Request::DeleteStore(name, store) => self.deleting.delete(name, store),
            Request::RestoreOperation(conn, ask) => {
                if let Some(reply) = self.restoring.start(conn, &ask) {
                    self.emit(reply);
                }
            }
            Request::PlacesAnswered(child, n, reply) => {
                let mut notices = Vec::new();
                self.supervisor
                    .places_answered(&child, n, &reply, &mut notices);
                self.apply_notices(notices);
            }
            Request::PlaceFound(key, finding) => self.supervisor.found_place(&key, finding.word()),
            Request::InstallWorkerBucket(conn, envelope) => {
                let credential = self.link.install_bucket(&envelope);
                let opened = credential.is_ok();
                if let Ok(credential) = credential {
                    self.supervisor.bucket = Some(credential);
                }
                self.emit(Event::WorkerBucketInstalled(conn, opened));
            }
            Request::StartLink(listen, node, incarnation, roster) => {
                let failed = self
                    .link
                    .start(&self.poll, &listen, node, incarnation, &roster);
                self.session.extend(failed);
            }
            Request::EdgeRoutes(table) => self.supervisor.set_edge_routes(table),
            Request::StageAssets(group, attempt, workdir, roots, files, deadline_ms) => {
                let events = self
                    .assets
                    .start(group, attempt, workdir, roots, files, deadline_ms);
                self.session.extend(events);
            }
            Request::StageAssetsData(attempt, bytes) => {
                let events = self.assets.data(attempt, &bytes);
                self.session.extend(events);
            }
            Request::StageAssetsEnd(attempt) => {
                let events = self.assets.end(attempt);
                self.session.extend(events);
            }
        }
    }

    fn admit(
        &mut self,
        group: Group,
        attempt: Attempt,
        input: Input,
        approvals: Approvals,
        deadline_ms: u64,
    ) {
        let failed = match &mut self.admitting {
            None => Some(admitting::invalid(
                attempt,
                "the launcher has no code store",
            )),
            Some(admitting) => admitting.admit(
                &self.poll,
                self.supervisor.group_admit_state(&group),
                attempt,
                input,
                approvals,
                deadline_ms,
            ),
        };
        self.session.extend(failed);
    }

    fn admit_data(&mut self, attempt: Attempt, bytes: &[u8]) {
        let failed = match &mut self.admitting {
            None => Some(admitting::invalid(
                attempt,
                "the launcher has no code store",
            )),
            Some(admitting) => admitting.data(attempt, bytes),
        };
        self.session.extend(failed);
    }

    fn admit_end(&mut self, attempt: Attempt) {
        let failed = match &mut self.admitting {
            None => Some(admitting::invalid(attempt, "unknown attempt")),
            Some(admitting) => admitting.end(attempt),
        };
        self.session.extend(failed);
    }

    fn assemble(&mut self, attempt: Attempt) {
        let failed = match &mut self.admitting {
            None => Some(admitting::invalid(attempt, "the attempt is not admitted")),
            Some(admitting) => admitting.assemble(attempt),
        };
        self.session.extend(failed);
    }

    /// Apply the workers' notes; an assembled record is its attempt's reservation.
    fn notes(&mut self) {
        let Some(admitting) = &mut self.admitting else {
            return;
        };
        let (events, reserved) = admitting.notes();
        for (attempt, key) in reserved {
            self.objects.reserve(attempt, BTreeSet::from([key]));
        }
        self.session.extend(events);
    }

    fn pump(&mut self) {
        if let Some(admitting) = &mut self.admitting {
            self.session.extend(admitting.pump());
        }
    }

    fn backlogged(&self) -> bool {
        self.admitting.as_ref().is_some_and(Admissions::backlogged)
    }

    fn hello(&mut self) {
        // Hello ends the old session: its unsent events are dropped, and its fence ends
        // without removing anything.
        self.session.clear_out();
        // A new session ends every reservation and admission of the old one (§14.5).
        self.objects.new_session();
        if let Some(admitting) = &mut self.admitting {
            admitting.clear();
        }
        self.assets.clear();
        let (children, cold, replayed) = self.supervisor.inventory_for_hello();
        let cutovers = self.cutovers.held();
        self.emit(Event::Inventory(children, cold, cutovers));
        if self
            .telemetry
            .as_ref()
            .is_some_and(telemetry::Unit::refused_settings)
        {
            self.emit(Event::TelemetryRefusedSettings);
        }
        for (child, reply) in replayed {
            self.session.emit(Event::Placed(child, reply));
        }
    }

    fn start(&mut self, launch: Launch) {
        let child = launch.child();
        let program = match self.supervisor.check_start(&launch, &mut self.objects) {
            StartCheck::Existing(phase, install_reply) => {
                self.emit(Event::Launched(child.clone(), phase));
                if let Some(reply) = install_reply {
                    self.emit(Event::Placed(child, reply));
                }
                return;
            }
            StartCheck::Pending => return,
            StartCheck::Refused(why) => return self.emit(Event::Refused(child, why)),
            StartCheck::Ready(program) => program,
        };
        let mut notices = Vec::new();
        self.supervisor
            .start_reserved(&self.poll, launch, program, &mut notices);
        self.apply_notices(notices);
    }

    fn command(&mut self, child: Child, command: &HostCommand) {
        let key = match self.cutovers.route(&child, command) {
            Route::Held(answer) => return self.session.extend(answer),
            Route::Forward(key) => key,
        };
        if let Some(ordered) = self.replace_packed(&child, command) {
            if let Err(why) = ordered {
                self.emit(Event::Placed(child, HostReply::Refused(why)));
            }
            return;
        }
        let accepting = *command == HostCommand::StoreAccepted;
        if self.supervisor.send_command(&child, command) {
            if let Some(key) = key {
                self.cutovers.forwarded(key, command);
            }
        } else if !accepting {
            self.emit(Event::Placed(
                child,
                HostReply::Refused("the child has no live endpoint".into()),
            ));
        }
    }

    /// A packed Place's replacement is registered and published by the pack host,
    /// and its head hears of each step only after the host has taken it. `None`
    /// is a command the launcher relays itself.
    fn replace_packed(
        &mut self,
        child: &Child,
        command: &HostCommand,
    ) -> Option<Result<(), String>> {
        let digest = match command {
            HostCommand::Stage { digest, .. } => Some(digest),
            HostCommand::Published => None,
            _ => return None,
        };
        if !self.supervisor.serves_packed(child) {
            return None;
        }
        let image = digest
            .map(|digest| {
                <[u8; 32]>::try_from(digest.as_slice())
                    .map_err(|_| "the staged image digest is not 32 bytes".to_string())
                    .and_then(|digest| self.objects.images.for_image(digest))
            })
            .transpose();
        Some(image.and_then(|image| self.supervisor.relay_packed(child, command, image.as_ref())))
    }

    fn collect(&mut self, roots: &[Vec<u8>]) {
        if !self.objects.is_fenced() {
            return self.emit(Event::Collected(0));
        }
        // No worker writes a record while the roots are read and removed, and every
        // record already written has its note applied, so its reservation is held.
        let admission = self.admitting.as_ref().map(Admissions::admission);
        let _publishing = admission
            .as_ref()
            .map(|a| a.publish.lock().unwrap_or_else(|e| e.into_inner()));
        self.notes();
        let removed = self.objects.collect(roots, admission.as_deref());
        self.emit(Event::Collected(removed));
    }

    /// Run the Telemetry Unit that `settings` select, built by the compiler at
    /// `compiler` and run in `cwd`, and give a sink region to every process started after
    /// this. Settings the launcher refuses refuse the host start.
    pub(super) fn supervise_telemetry(
        &mut self,
        identity: hirsel_core_ids::CompilerIdentity,
        settings: Option<&hirsel_config_schema::host_v1::TelemetrySettings>,
        compiler: PathBuf,
        cwd: PathBuf,
    ) -> Result<(), String> {
        let Some(plan) = settings
            .map(telemetry::Plan::resolve)
            .transpose()?
            .flatten()
        else {
            return Ok(());
        };
        let unit = telemetry::Unit::new(identity, plan, compiler, cwd);
        self.supervisor.sinks = Some(unit.sinks());
        self.telemetry = Some(unit);
        Ok(())
    }

    /// The host's sink regions, for a process the launcher starts itself.
    pub(super) fn sinks(&self) -> Option<telemetry::Sinks> {
        self.supervisor.sinks.clone()
    }

    /// Run the host-side Front in an ingress Execution of the platform host at `program`.
    /// With an `edge`, the ingress also holds the host's shared TCP 443/80 and UDP 443 sockets.
    /// Fails fast if any configured `host.edge.kek` generation is missing or unreadable.
    pub(super) fn supervise_ingress(
        &mut self,
        program: PathBuf,
        cwd: PathBuf,
        edge: Option<ingress::Edge>,
        keks: Vec<u32>,
    ) -> io::Result<()> {
        ingress::validate_edge_keks(&keks, &cwd)?;
        let sinks = self.sinks();
        self.supervisor
            .supervise_ingress(ingress::Ingress::new(program, cwd, edge, keks, sinks));
        Ok(())
    }

    /// Run the Fleet link helper at `program` when the host asks for it.
    pub(super) fn supervise_link(
        &mut self,
        program: PathBuf,
        cwd: PathBuf,
        listen: std::net::SocketAddr,
    ) {
        self.link = link::Link::new(Some((program, listen)), cwd);
    }

    /// Serve packed Places in a pack host process of the executable at `program`.
    pub(super) fn supervise_pack_host(&mut self, program: PathBuf, cwd: PathBuf) {
        self.supervisor.supervise_pack_host(program, cwd);
    }

    /// One wait for the host session, child lifecycle, endpoints and cold listeners.
    pub(super) fn wait_turn(&mut self, timeout: Option<Duration>) -> io::Result<()> {
        let backlogged = self.backlogged();
        self.session.prepare_watch(backlogged)?;
        if let Some(admitting) = &mut self.admitting {
            admitting.watch()?;
        }
        let mut events = [ReadyEvent::EMPTY; 64];
        let timeout = [
            timeout,
            self.bootstrap.as_ref().and_then(|b| b.timeout()),
            self.supervisor.ingress_timeout(),
            self.telemetry.as_ref().and_then(telemetry::Unit::timeout),
        ]
        .into_iter()
        .flatten()
        .min();
        let count = self.poll.wait(timeout, &mut events)?;
        let events = &events[..count];
        if let Some(controller) = &mut self.controller {
            controller.turn(events)?;
        }
        if let Some(bootstrap) = &mut self.bootstrap {
            bootstrap.turn(&self.poll, events)?;
        }
        let mut notices = Vec::new();
        self.supervisor.step(&self.poll, events, &mut notices)?;
        self.apply_notices(notices);
        if let Some(unit) = &mut self.telemetry
            && let Some(event) = unit.turn(&self.poll, events)?
        {
            self.session.emit(event);
        }
        self.session.extend(self.erasures.turn(events));
        let ended = self.link.turn(events);
        self.session.extend(ended);
        let policy = self
            .bootstrap
            .as_ref()
            .map_or(PeerPolicy::Any, |b| PeerPolicy::Only(b.pid()));
        if self.session.accept_if_ready(&self.poll, events, policy) {
            self.objects.unfence();
            self.restoring.new_session();
            if let Some(remote) = &mut self.remote_operator {
                remote.session(self.bootstrap.as_ref().and_then(bootstrap::Bootstrap::pid));
            }
        }
        if let Some(remote) = &self.remote_operator {
            self.session.extend(remote.offers(events));
        }
        self.pump();
        self.notes();
        let deleted = self.deleting.ended();
        self.session.extend(deleted);
        if let Some(restored) = self.restoring.reply() {
            self.emit(restored);
        }
        self.serve_session();
        Ok(())
    }

    fn serve_session(&mut self) {
        let backlogged = self.backlogged();
        self.session.fill(backlogged);
        // One request at a time: admission input past the window holds the rest back.
        while !self.backlogged() {
            let Some(request) = self.session.next_request() else {
                break;
            };
            self.handle(request);
            self.pump();
        }
        if self.session.flush() {
            if let Some(remote) = &mut self.remote_operator {
                remote.session(None);
            }
            // The session is lost: the children keep running, the fence ends without
            // removing anything, and the next host learns the rest from Hello.
            self.objects.unfence();
        }
    }
}

#[cfg(test)]
pub(crate) fn write_test_entry_rights(
    grants: &[hirsel_core_ir::release_recipe::GrantBinding],
    state: &Path,
    command: &mut std::process::Command,
    slots: &mut Vec<(OwnedFd, RawFd)>,
) {
    let rights = sealed::rights(&sealed::Entry::recipe(grants), state).unwrap();
    let poll = Readiness::new().unwrap();
    assert!(
        secret_rights::SecretDelivery::prepare(&poll, command, slots, 3, &rights)
            .unwrap()
            .send()
            .unwrap()
    );
}
