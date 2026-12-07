//! The launcher holds the groups' listeners and starts their children for the platform host
//! (docs/spec/launch.md "The launcher", RUNNER-SPEC §14.3–§14.5).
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
mod capture;
mod cgroup;
mod cli;
pub(crate) mod code_job;
pub(crate) mod code_publication;
mod control_session;
mod cutovers;
mod deleting;
pub(crate) mod dev;
mod embedded_host;
mod flight;
pub(crate) mod found;
mod grants;
pub(crate) mod group_dir;
#[cfg(test)]
mod incident_law;
mod ingress;
mod joining;
mod journal;
#[cfg(test)]
mod laws;
mod lifecycle;
mod link;
pub(crate) mod loopback;
pub(crate) mod objects;
mod operator_remote;
pub(crate) mod pack_host;
pub(crate) mod place_dir;
mod places;
mod ready;
mod reaping;
mod recovery;
pub(crate) use reaping::{wait_pid, wait_pid_until};
mod restoring;
pub(crate) mod runtime_stamp;
#[cfg(test)]
mod s1_assembly_laws;
pub(crate) mod sealed;
mod seat;
mod seat_erasure;
mod secret_rights;
pub(crate) mod session;
#[cfg(test)]
mod source_laws;
pub(crate) mod spawn;
#[cfg(test)]
mod staging_limit_laws;
mod stderr_tail;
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
pub(crate) use joining::OutcomeUnknown;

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
use cutovers::Cut;
#[cfg(test)]
use hirsel_core_ids::hex;
use lifecycle::ObjectLifecycle;
use ready::{READ, Readiness, ReadyEvent, Watch, pipe};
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
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, mpsc};
use std::time::Duration;
use supervision::Collection;
use supervision::{ChildNotice, ChildSupervisor, GroupAdmitState};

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
    /// The launched recipe R from the assembly record (none for `certs_host` or a record without R).
    pub(crate) recipe: Option<[u8; 32]>,
    pub(crate) n_place: u64,
    /// The program is a Place: only a Place takes its group's directory as its Store.
    place: bool,
    recording: bool,
    /// The recipe's runtime prefix words (`--hirsel-exec=` approvals).
    pub(crate) prefix: Vec<String>,
    /// For the `certs@1` host: where it runs and the `host.edge` sources of its secret rights.
    edge: Option<Arc<EdgeHost>>,
    /// The recipe's `Env` grant patterns: what a grant-binding child inherits (`crate::child_env`).
    env: Option<hirsel_core_net::EnvPatterns>,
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
    /// The admitted recipe and its listed length.
    root: hirsel_core_ir::release_recipe::ObjectRef,
    /// The admitting envelope's stated decode size.
    decoded_bytes: u64,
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
        checkpoint: &mut dyn FnMut(),
    ) -> io::Result<u64>;
}

pub(crate) struct Launcher<I> {
    poll: Readiness,
    supervisor: ChildSupervisor,
    pub(super) objects: ObjectLifecycle<I>,
    session: ControlSession,
    admitting: Option<Admissions>,
    deleting: deleting::Deletions,
    /// The open `STATE/groups`, beneath which every group's directory is derived.
    groups: group_dir::GroupDirs,
    restoring: restoring::Restoring,
    captures: capture::Captures,
    erasures: seat_erasure::Erasures,
    /// Assembled closures going to the Fleet's code prefix, each holding its answer.
    publications: code_publication::Publications,
    assets: assets::AssetStager,
    /// The Fleet link helper the host starts (fleet.md FLT-10).
    link: link::Link,
    /// The Fleet host journal helper the host starts (fleet.md FLT-10).
    journal: journal::Journal,
    controller: Option<found::Controller>,
    /// The platform host, when this launcher starts it; then only its process may hold the
    /// control session.
    pub(super) bootstrap: Option<bootstrap::Bootstrap>,
    /// The Telemetry Unit, when `host.telemetry` assigns an endpoint.
    telemetry: Option<telemetry::Unit>,
    remote_operator: Option<operator_remote::Remote>,
    local_bucket: Option<loopback::Bucket>,
    _stamp: runtime_stamp::RuntimeStampGuard,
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

impl<I: Images> Launcher<I> {
    /// A launcher over `state`, which it locks before it opens its objects with `open`;
    /// `state/scratch` holds each group's private scratch and export directories.
    #[cfg(test)]
    pub(crate) fn new(
        state: &Path,
        lifecycle: Lifecycle,
        open: impl FnOnce() -> io::Result<I>,
    ) -> io::Result<Self> {
        Self::new_with(state, None, lifecycle, open, cgroup::delegated)
    }

    pub(super) fn new_with(
        state: &Path,
        endpoint: Option<&Path>,
        lifecycle: Lifecycle,
        open: impl FnOnce() -> io::Result<I>,
        delegate: impl FnOnce(&Path) -> io::Result<PathBuf>,
    ) -> io::Result<Self> {
        let lock = lock(state)?;
        let default_endpoint = state.join(hirsel_bundled::OPERATOR_SOCKET);
        let stamp = runtime_stamp::acquire(state, endpoint.unwrap_or(&default_endpoint))?;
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
        match std::fs::remove_dir_all(&scratch) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
            _ => {}
        }
        std::fs::create_dir_all(&scratch)?;
        let groups = group_dir::GroupDirs::open(state)?;
        let places = place_dir::PlaceDirs::open(state)?;
        let deleting = deleting::Deletions::new(&poll, groups.clone(), places.clone())?;
        let captures = capture::Captures::new(&poll, scratch.clone())?;
        let restoring = restoring::Restoring::new(&poll, state)?;
        Ok(Self {
            supervisor: ChildSupervisor::new(&poll, cgroup_root, scratch, groups.clone(), places)?,
            groups,
            poll,
            deleting,
            restoring,
            captures,
            erasures: seat_erasure::Erasures::new(state),
            publications: code_publication::Publications::new(state),
            assets: assets::AssetStager::new(state),
            objects: ObjectLifecycle::new(images),
            session: ControlSession::default(),
            admitting: None,
            controller: None,
            link: link::Link::new(None, state.to_path_buf()),
            journal: journal::Journal::new(None, state.to_path_buf()),
            bootstrap: None,
            telemetry: None,
            remote_operator: None,
            local_bucket: None,
            _stamp: stamp,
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

    /// The pack host's process id, while one runs.
    pub(crate) fn pack_host_pid(&self) -> Option<libc::pid_t> {
        self.supervisor.pack_host_pid()
    }

    pub(crate) fn listener_addr(&self, group: &Group) -> Option<std::net::SocketAddr> {
        self.supervisor.listener_addr(group)
    }

    /// Bind `group` to `listener`, which its caller already holds, as `Request::Bind`
    /// binds an address.
    pub(crate) fn bind_listener(&mut self, group: Group, listener: TcpListener, key: Option<&str>) {
        let event = self
            .supervisor
            .bind_listener(&self.poll, group, listener, key);
        self.emit(event);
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
                ChildNotice::Event(event) => {
                    if let Event::Refused(child, _) = &event {
                        self.supervisor.record_refusal(child);
                    }
                    self.session.emit(event);
                }
                ChildNotice::ClaimReleased(child) => self.supervisor.release_claim(&child),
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
                    if let HostReply::Cutover(id, outcome) = reply {
                        self.settle_cut(Cut::Answer(&child, &id, &outcome));
                    } else {
                        if matches!(reply, HostReply::Deposed(..)) {
                            // A deposed child's assignment is parked whether or not it opened.
                            self.supervisor.record_deposed(&child, &reply);
                        } else if matches!(reply, HostReply::Owed(_)) {
                            self.supervisor.record_owed(&child, &reply);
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
                ChildNotice::Exited(child) => self.settle_cut(Cut::Lost(&child)),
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
            Request::StartCapture(launch, a, ordinary) => self.start_capture(launch, a, &ordinary),
            Request::ReadCapture(a, offset, room) => self.read_capture(a, offset, room),
            Request::SampleResidents(conn, children) => {
                let samples = children
                    .into_iter()
                    .filter_map(|child| {
                        let (at, bytes) = self.supervisor.resident_memory(&child)?;
                        Some((child, at, bytes))
                    })
                    .collect();
                self.emit(Event::ResidentsSampled(conn, samples));
            }
            Request::DropCapture(a) => self.captures.forget(a),
            Request::SelectServing(child, cut) => self.supervisor.select_serving(&child, cut),
            Request::SuspendServing(child) => self.supervisor.suspend_serving(&child),
            Request::Stop(child) => {
                let sig = if matches!(child.role, Role::Install(_)) {
                    libc::SIGKILL
                } else {
                    libc::SIGTERM
                };
                self.signal_child(&child, sig);
            }
            Request::Kill(child) => self.signal_child(&child, libc::SIGKILL),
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
                self.publications.cancel(attempt);
                self.assets.cancel(attempt);
                self.collection(Collection::Release(attempt));
            }
            Request::CollectBegin => {
                if self.collection(Collection::Begin) {
                    self.assets.fence();
                    self.emit(Event::Fenced);
                }
            }
            Request::Collect(roots) => self.collect(&roots),
            Request::Admit(group, attempt, input, approvals, deadline_ms) => {
                self.admit(group, attempt, input, approvals, deadline_ms)
            }
            Request::AdmitData(attempt, bytes) => self.admit_data(attempt, &bytes),
            Request::AdmitEnd(attempt) => self.admit_end(attempt),
            Request::Assemble(attempt, prefix) => self.assemble(attempt, prefix),
            Request::CutoverAck(child, attempt) => self.settle_cut(Cut::Ack(&child, attempt)),
            Request::CollectAbort => {
                self.collection(Collection::End);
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
            Request::DropPlace(p, i) if !self.supervisor.is_place_live(p, i) => {
                self.deleting.drop_place(p, i)
            }
            Request::DropPlace(..) => (),
            Request::DeleteStore(name) => self.deleting.delete(name),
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
                let credential = self
                    .link
                    .install_bucket(&envelope, self.supervisor.bucket.as_ref());
                let opened = credential.is_ok();
                if let Ok(credential) = credential {
                    self.supervisor.bucket = Some(credential);
                    self.restart_journal();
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
            Request::StageAssets(group, attempt, roots, files, deadline_ms) => {
                let events = self.assets.start(group, attempt, roots, files, deadline_ms);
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
            Request::StartJournal(inc, endpoint, region, bucket, prefix) => {
                self.start_journal(inc, endpoint, region, bucket, prefix);
            }
            Request::JournalDecision(transfer, child, reason) => {
                self.journal_decision(transfer, child, reason);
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
        let policy_dir = match self.groups.policy_dir(&group.name) {
            Ok(dir) => dir,
            Err(why) => {
                self.emit(admitting::invalid(attempt, why));
                return;
            }
        };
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
                policy_dir,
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

    fn assemble(&mut self, attempt: Attempt, prefix: Option<session::CodePrefix>) {
        let failed = match &mut self.admitting {
            None => Some(admitting::invalid(attempt, "the attempt is not admitted")),
            Some(admitting) => admitting.assemble(attempt, prefix),
        };
        self.session.extend(failed);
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
        self.collection(Collection::Reset);
        self.captures.clear();
        if let Some(admitting) = &mut self.admitting {
            admitting.clear();
        }
        self.publications.clear();
        self.assets.clear();
        self.hello_journal();
        let Some((children, cold, replayed)) = self.supervisor.inventory_for_hello() else {
            return;
        };
        let Some(cutovers) = self.held_cuts() else {
            return;
        };
        self.emit(Event::Inventory(children, cold, cutovers));
        if self
            .telemetry
            .as_ref()
            .is_some_and(telemetry::Unit::refused_settings)
        {
            self.emit(Event::TelemetryRefusedSettings);
        }
        let refused = self.supervisor.edge_refused();
        if !refused.is_empty() {
            self.emit(Event::EdgeRowsRefused(refused.to_vec()));
        }
        for (child, reply) in replayed {
            self.session.emit(Event::Placed(child, reply));
        }
    }

    fn command(&mut self, child: Child, command: &HostCommand) {
        let cutover = matches!(command, HostCommand::Cutover(..));
        if cutover && !self.route_cut(&child, command) {
            return;
        }
        if let Some(ordered) = self.replace_packed(&child, command) {
            if let Err(why) = ordered {
                self.emit(Event::Placed(child, HostReply::Refused(why)));
            }
            return;
        }
        let accepting = *command == HostCommand::StoreAccepted;
        if self.supervisor.send_command(&child, command) {
            if cutover {
                self.settle_cut(Cut::Forwarded(&child, command));
            }
        } else if *command == HostCommand::Drain {
            // The generation cannot flush its report without a live endpoint.
            self.supervisor.signal(&child, libc::SIGKILL);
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
    /// `waiters` is `host.wake.waiters`. Fails fast if any configured `host.edge.kek` generation is missing or unreadable.
    pub(crate) fn supervise_ingress(
        &mut self,
        program: PathBuf,
        cwd: PathBuf,
        edge: Option<ingress::Edge>,
        keks: Vec<u32>,
        waiters: u64,
    ) -> io::Result<()> {
        ingress::validate_edge_keks(&keks, &cwd)?;
        let front = ingress::Ingress::new(program, cwd, edge, keks, self.sinks(), waiters);
        self.supervisor.supervise_ingress(front);
        Ok(())
    }

    /// Run the Fleet link helper when the host asks for it.
    pub(super) fn supervise_link(&mut self, link: link::Link) {
        self.link = link;
    }

    /// Serve packed Places in a pack host process of the executable at `program`.
    pub(crate) fn supervise_pack_host(
        &mut self,
        program: PathBuf,
        workspace: pack_host::WorkspaceSettings,
        cwd: PathBuf,
    ) {
        self.supervisor.supervise_pack_host(program, workspace, cwd);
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
            self.supervisor.cleanup_timeout(),
            self.telemetry.as_ref().and_then(telemetry::Unit::timeout),
            self.publications.timeout(),
        ]
        .into_iter()
        .flatten()
        .min();
        self.supervisor.check_control(&[])?;
        let count = self.poll.wait(timeout, &mut events)?;
        let events = &events[..count];
        if let Some(bucket) = &self.local_bucket {
            bucket.turn(events)?;
        }
        if let Some(controller) = &mut self.controller {
            controller.turn(&self.poll, events)?;
        }
        if let Some(bootstrap) = &mut self.bootstrap {
            bootstrap.turn(&self.poll, events)?;
        }
        self.supervisor.check_control(events)?;
        if self.supervisor.has_exec_observation(events) && self.session.request_ready(events) {
            self.read_requests();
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
        self.turn_publications(events);
        self.session.extend(self.link.turn(events));
        self.turn_journal(events)?;
        let policy = self
            .bootstrap
            .as_ref()
            .map_or(PeerPolicy::Any, |b| PeerPolicy::Only(b.pid()));
        if self.session.accept_if_ready(&self.poll, events, policy) {
            self.collection(Collection::End);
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
        self.session.extend(self.captures.completed(events));
        self.session.extend(self.deleting.ended());
        if let Some(restored) = self.restoring.reply() {
            self.emit(restored);
        }
        self.serve_session();
        Ok(())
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
