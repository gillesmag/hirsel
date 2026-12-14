mod activation;
pub mod admit;
mod admitting;
pub mod assets;
mod bootstrap;
mod capture;
mod cgroup;
mod cli;
pub(crate) mod code_job;
pub(crate) mod code_publication;
mod control_session;
mod cores_settings;
mod cutovers;
mod deleting;
pub mod dev;
mod embedded_host;
mod flight;
pub mod found;
mod grants;
pub mod group_dir;
mod handover;
mod hub_calls;
#[cfg(test)]
mod incident_law;
mod ingress;
mod joining;
mod journal;
#[cfg(test)]
mod laws;
mod lifecycle;
mod link;
mod local_opener;
pub(crate) mod loopback;
mod net_allowances;
pub mod objects;
mod operator_remote;
pub mod pack_host;
mod package_staging;
pub mod place_dir;
mod places;
mod ready;
mod reaping;
mod recovery;
pub(crate) use reaping::{wait_pid, wait_pid_until};
mod fork_claim;
mod fork_job;
mod fork_target;
mod restoring;
pub(crate) mod runtime_stamp;
#[cfg(test)]
mod s1_assembly_laws;
pub mod sealed;
mod seat;
mod seat_erasure;
mod secret_rights;
pub mod session;
#[cfg(test)]
mod source_laws;
pub mod spawn;
#[cfg(test)]
mod staging_limit_laws;
mod stderr_tail;
pub mod store_open;
mod stores;
mod supervision;
#[cfg(test)]
mod supervision_laws;
mod telemetry;
pub mod up;

pub(crate) use cgroup::Lifecycle;
#[cfg(test)]
use cli::bind_control;
pub use cli::run;
pub use joining::OutcomeUnknown;

pub fn place_key(name: &str) -> Option<&str> {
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
    Attempt, Child, Event, Failure, Group, HostCommand, HostReply, Launch, Refusal, Request, Role,
    Status, Wire,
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

pub use admit::deploy_foreign_lines;
pub use admit::{Admission, Compiler};
#[cfg(test)]
use hirsel_core_driver::code_admission::limits::control_limits as limits;

pub fn private_dir(path: PathBuf) -> io::Result<PathBuf> {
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

pub struct Image {
    sealed: Vec<sealed::Entry>,
    artifact: Artifact,
    services: hirsel_launch::Services,
    pub digest: [u8; 32],
    pub assembly: [u8; 32],
    pub recipe: Option<[u8; 32]>,
    pub n_place: u64,
    place: bool,
    recording: bool,
    pub prefix: Vec<String>,
    edge: Option<Arc<EdgeHost>>,
    env: Option<hirsel_core_net::EnvPatterns>,
}

enum Artifact {
    Executable { path: PathBuf, file: ImageFile },
    Packed(PackedRelease),
}

impl Image {
    fn place(&self) -> Option<&PackedRelease> {
        match &self.artifact {
            Artifact::Executable { .. } => None,
            Artifact::Packed(place) => Some(place),
        }
    }
}

pub(crate) struct EdgeHost {
    pub program: PathBuf,
    pub state: PathBuf,
    pub settings: crate::launch_settings::Edge,
    pub certs: Option<crate::launch_settings::CertSettings>,
}

pub const CERTS_ASSEMBLY: [u8; 32] = {
    let mut name = [0; 32];
    let text = b"hirsel certs_host";
    let mut i = 0;
    while i < text.len() {
        name[i] = text[i];
        i += 1;
    }
    name
};

struct PackedRelease {
    code: PathBuf,
    root: hirsel_core_ir::release_recipe::ObjectRef,
    decoded_bytes: u64,
    module: PathBuf,
}

enum ImageFile {
    Verified(File),
    #[cfg(test)]
    Script,
}

pub(crate) trait Images {
    fn resolve(&self, assembly: [u8; 32]) -> Result<Image, String>;
    fn for_image(&self, digest: [u8; 32]) -> Result<Image, String>;
    fn remember_description(
        &self,
        _assembly: [u8; 32],
        _ready: &session::PlaceReady,
    ) -> io::Result<()> {
        Ok(())
    }
    fn collect(
        &self,
        keep: &BTreeSet<[u8; 32]>,
        reserved: &dyn Fn(hirsel_core_driver::code_admission::ObjectKey) -> bool,
        checkpoint: &mut dyn FnMut(),
    ) -> io::Result<u64>;
}

pub struct Launcher<I> {
    poll: Readiness,
    supervisor: ChildSupervisor,
    pub(super) objects: ObjectLifecycle<I>,
    session: ControlSession,
    hub_calls: hub_calls::HubCalls,
    admitting: Option<Admissions>,
    deleting: deleting::Deletions,
    groups: group_dir::GroupDirs,
    restoring: restoring::Restoring,
    forks: fork_job::DirectoryForks,
    captures: capture::Captures,
    erasures: seat_erasure::Erasures,
    publications: code_publication::Publications,
    assets: assets::AssetStager,
    packages: package_staging::PackageStager,
    link: link::Link,
    journal: journal::Journal,
    controller: Option<found::Controller>,
    pub(super) bootstrap: Option<bootstrap::Bootstrap>,
    telemetry: Option<telemetry::Unit>,
    remote_operator: Option<operator_remote::Remote>,
    local_bucket: Option<loopback::Bucket>,
    dev: Option<dev::CatalogLink>,
    _stamp: runtime_stamp::RuntimeStampGuard,
    _lock: File,
}

pub fn lock(state: &Path) -> io::Result<File> {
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

fn readable(fd: RawFd) -> bool {
    let mut record = libc::pollfd {
        fd,
        events: libc::POLLIN,
        revents: 0,
    };
    // SAFETY: poll borrows one initialized record and does not wait.
    unsafe { libc::poll(&raw mut record, 1, 0) > 0 && record.revents & libc::POLLIN != 0 }
}

pub fn above_launch_slots(fd: RawFd) -> io::Result<OwnedFd> {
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
    #[cfg(test)]
    pub fn new(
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
        fork_claim::reset_scratch(state)?;
        let groups = group_dir::GroupDirs::open(state)?;
        let places = place_dir::PlaceDirs::open(state)?;
        let deleting = deleting::Deletions::new(&poll, groups.clone(), places.clone())?;
        let captures = capture::Captures::new(&poll, scratch.clone())?;
        let restoring = restoring::Restoring::new(&poll, state)?;
        Ok(Self {
            supervisor: ChildSupervisor::new(
                &poll,
                cgroup_root,
                hirsel_rt_host::os::launcher_paths::LauncherPaths {
                    state: state.canonicalize()?,
                    operator: std::path::absolute(endpoint.unwrap_or(&default_endpoint))?,
                },
                scratch,
                groups.clone(),
                places,
            )?,
            forks: fork_job::DirectoryForks::new(state, groups.clone()),
            groups,
            poll,
            deleting,
            restoring,
            captures,
            erasures: seat_erasure::Erasures::new(state),
            publications: code_publication::Publications::new(state),
            assets: assets::AssetStager::new(state),
            packages: package_staging::PackageStager::new(state),
            objects: ObjectLifecycle::new(images),
            session: ControlSession::default(),
            hub_calls: Default::default(),
            admitting: None,
            controller: None,
            link: link::Link::new(None, state.to_path_buf()),
            journal: journal::Journal::new(None, state.to_path_buf()),
            bootstrap: None,
            telemetry: None,
            remote_operator: None,
            local_bucket: None,
            dev: None,
            _stamp: stamp,
            _lock: lock,
        })
    }

    pub fn listen(&mut self, listener: UnixListener) -> io::Result<()> {
        self.session.listen(&self.poll, listener)
    }

    pub fn reserve(&mut self, attempt: Attempt, objects: BTreeSet<[u8; 32]>) {
        self.objects.reserve(attempt, objects);
    }

    #[cfg(test)]
    pub(crate) fn take_events(&mut self) -> Vec<Event> {
        self.session.take_events()
    }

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
    pub(super) fn pack_host_pid(&self) -> Option<libc::pid_t> {
        self.supervisor.pack_host_pid()
    }

    pub(crate) fn listener_addr(&self, group: &Group) -> Option<std::net::SocketAddr> {
        self.supervisor.listener_addr(group)
    }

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

    fn apply_notices(&mut self, notices: Vec<ChildNotice>) {
        for notice in notices {
            match notice {
                ChildNotice::Event(event) => {
                    if let Event::Refused(child, _) = &event {
                        self.supervisor.record_refusal(child);
                    }
                    self.emit(event);
                }
                ChildNotice::ClaimReleased(child) => self.supervisor.release_claim(&child),
                ChildNotice::Reply(child, HostReply::CallAnswer(ticket, body)) => {
                    self.hub_answer(child, ticket, body);
                }
                ChildNotice::Reply(child, reply) => {
                    let reply = self.capture_answer(&child, reply);
                    if let HostReply::MailboxDepth(at, depth) = reply {
                        self.supervisor.record_mailbox_depth(&child, at, depth);
                        continue;
                    }
                    if let HostReply::Opened(ready) = &reply
                        && let Some(assembly) = self.supervisor.serving_assembly(&child)
                        && let Err(error) =
                            self.objects.images.remember_description(assembly, ready)
                    {
                        eprintln!("hirsel host: could not retain Packed Describe: {error}");
                    }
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
                        self.emit(Event::Placed(child, reply));
                    }
                }
                ChildNotice::Exited(child) => {
                    self.hub_exited(&child);
                    self.settle_cut(Cut::Lost(&child));
                }
                ChildNotice::Restart(launch) => {
                    self.supervisor.acknowledge(&launch.child());
                    self.start(launch);
                }
            }
        }
    }

    pub fn handle(&mut self, request: Request) {
        match request {
            Request::Hello => self.hello(),
            Request::Bind(group, address) => self.bind_group(group, &address),
            Request::Close(group) => {
                let ev = self.supervisor.close(group);
                self.emit(ev);
            }
            Request::Start(launch) => self.start(launch),
            Request::StartClaim(launch) => self.start_mode(launch, true),
            Request::WarmOverlap(old, new, id) => {
                let mut notices = Vec::new();
                self.supervisor
                    .handover(&self.poll, old, Some(new), id, None, &mut notices);
                self.apply_notices(notices);
            }
            Request::ExportToEscrow(old, id, target) => {
                let version = self
                    .objects
                    .images
                    .resolve(target)
                    .ok()
                    .filter(|image| !image.recording)
                    .and_then(|image| image.services.handover)
                    .map(|(w, t, _)| (w, t));
                let mut notices = Vec::new();
                self.supervisor
                    .handover(&self.poll, old, None, id, version, &mut notices);
                self.apply_notices(notices);
            }
            Request::ClaimEscrow(new, id) => {
                let event = self.supervisor.claim_escrow(new, id);
                self.emit(event);
            }
            Request::StartCapture(launch, a, ordinary) => self.start_capture(launch, a, &ordinary),
            Request::ReadCapture(a, offset, room) => self.read_capture(a, offset, room),
            Request::SampleWorkloads(conn, children) => {
                let s = children
                    .into_iter()
                    .filter_map(|c| self.supervisor.sample_workload(c))
                    .collect();
                self.emit(Event::WorkloadsSampled(conn, s));
            }
            Request::TailTelemetry(conn, c, cur, max) => {
                if let Some(ev) = self.supervisor.tail_telemetry(conn, c, cur, max) {
                    self.emit(ev);
                }
            }
            Request::DropCapture(a) => self.captures.forget(a),
            Request::SelectServing(c, cut) => self.supervisor.select_serving(&c, cut),
            Request::SuspendServing(c) => self.supervisor.suspend_serving(&c),
            Request::Stop(c) => {
                let sig = match c.role {
                    Role::Install(_) => libc::SIGKILL,
                    _ => libc::SIGTERM,
                };
                self.signal_child(&c, sig);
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
                self.packages.cancel(attempt);
                self.collection(Collection::Release(attempt));
            }
            Request::HoldAdmission(attempt) => {
                if let Some(admitting) = &mut self.admitting {
                    admitting.hold(attempt);
                }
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
            Request::Assemble(attempt, prefix) => self.assemble(attempt, prefix, false),
            Request::AssembleDescribe(attempt, prefix) => self.assemble(attempt, prefix, true),
            Request::CutoverAck(child, attempt) => self.settle_cut(Cut::Ack(&child, attempt)),
            Request::CollectAbort => {
                self.collection(Collection::End);
                self.emit(Event::Collected(0));
            }
            Request::ReapFork(source, target, attempt, generation, hi, lo, fenced, discard) => self
                .reap_fork(
                    source,
                    target,
                    attempt,
                    generation,
                    (hi, lo),
                    fenced,
                    discard,
                ),
            Request::DrainForkReader(s, t, a, g) => self.drain_fork_reader(s, t, a, g),
            Request::ReadForkPoint(job) => self.read_fork_point(job),
            Request::FoundBucketFork(job) => self.found_bucket_fork(job),
            Request::FoundCutFork(job) => self.found_cut_fork(job),
            Request::RunFork(source, target, attempt, generation, job) => {
                self.run_fork(source, target, attempt, generation, job)
            }
            Request::EraseSeat(place, generation, seat, claim) => {
                self.erase_seat(place, generation, seat, claim)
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
            Request::ReadHubBindings(child) => self.read_hub_bindings(child),
            Request::PlacesAnswered(child, n, reply) => {
                let mut notices = Vec::new();
                self.supervisor
                    .places_answered(&child, n, &reply, &mut notices);
                self.apply_notices(notices);
            }
            Request::PlaceFound(key, finding) => self.supervisor.found_place(&key, finding.word()),
            Request::StartLink(listen, node, incarnation, roster) => {
                let failed = self
                    .link
                    .start(&self.poll, &listen, node, incarnation, &roster);
                self.session.extend(failed);
            }
            Request::EdgeRoutes(table) => self.supervisor.set_edge_routes(table),
            Request::StageAssets(_, attempt, roots, files, _, reuse) => {
                self.stage_assets(attempt, roots, files, reuse)
            }
            Request::StagePackages(attempt, manifest, held) => {
                self.stage_packages(attempt, manifest, held)
            }
            Request::StageAssetsData(attempt, bytes) => self.stage_data(attempt, &bytes),
            Request::StageAssetsEnd(attempt) => self.stage_end(attempt),
            Request::StartJournal(inc, endpoint, region, bucket, prefix) => {
                self.start_journal(inc, endpoint, region, bucket, prefix);
            }
            Request::JournalDecision(transfer, child, reason) => {
                self.journal_decision(transfer, child, reason);
            }
            Request::DevResult(id, child, why, place) => self.dev_result(id, child, why, place),
            Request::ForkLinkDecision(t, a, g, why) => self.fork_link_decision(t, a, g, why),
        }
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
        self.session.clear_out();
        self.collection(Collection::Reset);
        self.forks.clear();
        self.captures.clear();
        if let Some(admitting) = &mut self.admitting {
            admitting.clear();
        }
        self.publications.clear();
        self.assets.clear();
        self.packages.clear();
        self.hello_journal();
        self.detach_hubs(true);
    }

    fn command(&mut self, child: Child, command: &HostCommand) {
        if let Some(reply) = self.capture_request(&child, command) {
            self.emit(Event::Placed(child, reply));
            return;
        }
        if let Some(ask) = hub_calls::Ask::of(command) {
            return self.forward_hub(child, command, ask);
        }
        if let HostCommand::CallCancel(ticket) = command {
            return self.cancel_hub(&child, *ticket);
        }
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
        if *command == HostCommand::Drain {
            self.supervisor.drain(&child);
        } else if self.supervisor.send_command(&child, command) {
            if cutover {
                self.settle_cut(Cut::Forwarded(&child, command));
            }
        } else if *command != HostCommand::StoreAccepted {
            self.emit(Event::Placed(child, command.missing_endpoint()));
        }
    }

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

    pub(super) fn sinks(&self) -> Option<telemetry::Sinks> {
        self.supervisor.sinks.clone()
    }

    pub(crate) fn supervise_ingress(
        &mut self,
        program: PathBuf,
        cwd: PathBuf,
        edge: Option<ingress::Edge>,
        keks: Vec<u32>,
        waiters: u64,
    ) -> io::Result<()> {
        ingress::validate_edge_keks(&keks, &cwd)?;
        let front = ingress::Ingress::new(program, cwd, edge, keks, self.sinks(), waiters, false);
        self.supervisor.supervise_ingress(front);
        Ok(())
    }

    pub(super) fn supervise_link(&mut self, link: link::Link) {
        self.link = link;
    }

    pub(crate) fn supervise_pack_host(
        &mut self,
        program: PathBuf,
        workspace: pack_host::WorkspaceSettings,
        max_places: u64,
        cwd: PathBuf,
    ) {
        self.supervisor
            .supervise_pack_host(program, workspace, max_places, cwd);
    }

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
            self.supervisor.places_timeout(),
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
        if let Some(reply) = self.forks.turn(events) {
            self.emit(reply);
        }
        self.session.extend(self.link.turn(events));
        self.turn_journal(events)?;
        let policy = self
            .bootstrap
            .as_ref()
            .map_or(PeerPolicy::Any, |b| PeerPolicy::Only(b.pid()));
        if self.session.accept_if_ready(&self.poll, events, policy) {
            self.detach_hubs(false);
            self.collection(Collection::End);
            self.restoring.new_session();
            self.forks.clear();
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
