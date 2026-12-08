use super::group_dir::GroupDirs;
use super::ready::Readiness;
use super::secret_rights::SecretDelivery;
use super::session::{InstallKind, Launch, Mode, Status, Wire};
use super::{
    Artifact, Conn, Image, ImageFile, above_launch_slots, cgroup, wait_pid, wait_pid_until,
};
use hirsel_core_ids::{hex, launch::LAUNCH_IMAGE_ENV};
use std::collections::BTreeMap;
use std::ffi::{CString, OsStr};
use std::fs::File;
use std::io::{self, Seek, Write};
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, OwnedFd, RawFd};
use std::os::unix::ffi::OsStrExt as _;
use std::os::unix::net::UnixStream;
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus};

use crate::host::spawn as platform;
pub(super) use crate::host::spawn::{ExecPoll, PendingSpawn, Spawned, StartOutcome};

/// Only verified application children receive the executable in this slot.
pub(crate) const IMAGE_FD: RawFd = Application::Image as RawFd;

pub mod layout;
use layout::{Application, Destination, FdTable, Stdio, StoreControl};

#[path = "spawn/packed_prepare.rs"]
mod packed_prepare;

pub(super) fn move_envelope(command: &mut Command, envelope: &[u8]) {
    if !envelope.is_empty() {
        command.arg(format!(
            "--hirsel-move-envelope={}",
            hirsel_core_ids::hex::encode(envelope)
        ));
    }
}

pub(super) fn launch_arguments(
    command: &mut Command,
    boundary: impl AsRef<OsStr>,
    arguments: &[String],
) {
    // Native entry parses only the leading host words. The selector is the last
    // native word for install and dev, and the first program word for serving.
    let prefix = arguments
        .iter()
        .take_while(|word| {
            matches!(
                word.split_once('=').map(|(key, _)| key),
                Some(
                    "--hirsel-set"
                        | "--hirsel-compiler-settings"
                        | "--hirsel-compiler-set"
                        | "--hirsel-exec"
                )
            )
        })
        .count();
    let (host, program) = arguments.split_at(prefix);
    command.args(host).arg(boundary).args(program);
}

/// What a child is started with: its absolute program path, its arguments
/// (the program first) and its environment, all as C strings. The host
/// provider adds the activation's `LISTEN_PID` for a serving child.
pub(crate) struct Prepared {
    pub program: CString,
    pub layout: FdTable,
    pub argv: Vec<CString>,
    pub env: Vec<CString>,
}

fn cstring(word: &OsStr) -> io::Result<CString> {
    CString::new(word.as_encoded_bytes()).map_err(|_| io::ErrorKind::InvalidInput.into())
}

fn prepare(command: &Command, layout: layout::FdTable) -> io::Result<Prepared> {
    let path = std::path::absolute(command.get_program())?;
    let program = cstring(path.as_os_str())?;
    let argv: Vec<_> = std::iter::once(Ok(program.clone()))
        .chain(command.get_args().map(cstring))
        .collect::<io::Result<_>>()?;
    // Only the names set on `command`: every child's environment is built
    // (`crate::child_env`), never this process's.
    let environment: BTreeMap<_, _> = command
        .get_envs()
        .filter_map(|(key, value)| Some((key.to_owned(), value?.to_owned())))
        .collect();
    let env: Vec<_> = environment
        .into_iter()
        .map(|(mut key, value)| {
            key.push("=");
            key.push(value);
            cstring(&key)
        })
        .collect::<io::Result<_>>()?;
    Ok(Prepared {
        program,
        argv,
        env,
        layout,
    })
}

/// Start `command` in `workdir` in a new session, with each slot's descriptor
/// at its target and nothing else open, and pin it until it is reaped.
pub(crate) fn start<D: Destination>(
    command: &Command,
    workdir: &Path,
    slots: Vec<(OwnedFd, D)>,
    cgroup: Option<&std::fs::File>,
    serving: bool,
) -> io::Result<Spawned> {
    let mut prepared = prepare(command, FdTable::program(slots)?)?;
    // A development slab runs as `HOST SCRIPT` (`hirsel_launch::command`); the
    // script path is already absolute, since the child changes directory first.
    let script = Path::new(OsStr::from_bytes(prepared.program.as_bytes()));
    let host = hirsel_launch::command(script)?;
    if host.get_program() != script.as_os_str() {
        prepared.program = cstring(host.get_program())?;
        prepared.argv.insert(0, prepared.program.clone());
    }
    platform::start(
        &prepared,
        platform::open_cwd(workdir)?.as_fd(),
        cgroup,
        serving,
    )
}

pub fn pointers(words: &[CString]) -> Vec<*const libc::c_char> {
    words
        .iter()
        .map(|word| word.as_ptr())
        .chain(std::iter::once(std::ptr::null()))
        .collect()
}

pub(super) struct RunningChild {
    pub(super) process: Spawned,
    pub(super) group: Option<cgroup::Group>,
    pub(super) status: Option<Status>,
    pub(super) oom_kills: Option<u64>,
}

impl RunningChild {
    pub(super) fn signal(&self, signal: i32) -> io::Result<()> {
        match (&self.group, signal, &self.status) {
            (Some(group), libc::SIGKILL, _) => group.kill(),
            (_, _, Some(_)) => Ok(()),
            _ => self.process.signal(signal),
        }
    }

    pub(super) fn terminate(mut self, deadline: std::time::Instant) -> io::Result<()> {
        if let Some(group) = self.group.take() {
            group.kill_and_wait_empty(deadline)?;
            self.wait_leader(Some(deadline))?;
            group.reap_and_remove(Some(deadline))
        } else {
            self.signal(libc::SIGKILL)?;
            self.wait_leader(Some(deadline))
        }
    }

    pub(super) fn wait_leader(&mut self, deadline: Option<std::time::Instant>) -> io::Result<()> {
        if self.status.is_none() {
            let pid = self.process.pid();
            let status = match deadline {
                Some(deadline) => wait_pid_until(pid, deadline),
                None => wait_pid(pid),
            }?;
            self.status = Some(status_of(status));
        }
        Ok(())
    }

    pub(super) fn reap_leader(&mut self) -> io::Result<()> {
        if self.status.is_none() {
            self.wait_leader(None)?;
            self.oom_kills = self.group.as_ref().and_then(cgroup::Group::oom_kills);
            if let Some(group) = &self.group {
                group.kill()?;
            }
        }
        Ok(())
    }

    pub(super) fn finish(self) -> io::Result<Status> {
        if let Some(group) = self.group {
            group.reap_and_remove(Some(cgroup::drain_deadline()))?;
        }
        Ok(self.status.expect("leader reaped"))
    }
}

fn status_of(status: ExitStatus) -> Status {
    match status.code() {
        Some(code) => Status::Code(code),
        None => Status::Signal(status.signal().unwrap_or(0)),
    }
}

pub(super) fn cleanup_cgroup(group: cgroup::Group) -> io::Result<()> {
    let deadline = cgroup::drain_deadline();
    group.kill_and_wait_empty(deadline)?;
    group.reap_and_remove(Some(deadline))
}

/// Reserve the child end in the launcher's private descriptor table.
pub(super) fn front_session_pair<D: Destination>(
    slots: &mut Vec<(OwnedFd, D)>,
    slot: D,
) -> io::Result<UnixStream> {
    let (front, place) = UnixStream::pair()?;
    slots.push((above_launch_slots(place.as_raw_fd())?, slot));
    Ok(front)
}

/// Prepared resources for a child whose exec acknowledgement is pending or just completed.
pub(super) struct PreparedChild {
    pub(super) secret_delivery: Option<SecretDelivery>,
    pub(super) opening: Option<super::store_open::ServingOpen>,
    pub(super) reattach_front: bool,
    pub(super) endpoint: Option<Conn>,
    pub(super) front: Option<UnixStream>,
    pub(super) answer: Option<(File, u64)>,
    pub(super) install_target: Option<u64>,
    pub(super) triggers: Option<(PathBuf, u64)>,
    pub(super) cgroup: Option<cgroup::Group>,
    /// A Hub's `places` stream, with each `Places` parameter's position and name.
    pub(super) places: Option<super::supervision::PlacesStream>,
    /// A dedicated serving child's sink region.
    pub(super) telemetry: Option<super::telemetry::Lease>,
    /// The tail of a child's standard error, logged if it fails.
    pub(super) stderr: Option<super::stderr_tail::StderrTail>,
}

const APPLICATION_JOURNAL: [Application; 3] = [
    Application::JournalData,
    Application::JournalControl,
    Application::JournalObject,
];

/// Hand a seated child its journal slot (data, control, object link) at `targets` and the
/// seat rights that name each descriptor, so its seat opens streamed.
fn push_journal<D: Destination>(
    slot: &super::journal::SlotStreams,
    targets: [D; 3],
    slots: &mut Vec<(OwnedFd, D)>,
    rights: &mut Vec<hirsel_core_net::secret_rights::SecretRight>,
) -> io::Result<()> {
    use hirsel_core_net::secret_rights::{
        FLEET_SEAT, SEAT_JOURNAL_CONTROL, SEAT_JOURNAL_DATA, SEAT_JOURNAL_OBJECT, SecretRight,
        label,
    };
    let [data, control, object] = targets;
    for (fd, target, field) in [
        (slot.data.as_raw_fd(), data, SEAT_JOURNAL_DATA),
        (slot.control.as_raw_fd(), control, SEAT_JOURNAL_CONTROL),
        (slot.object.as_raw_fd(), object, SEAT_JOURNAL_OBJECT),
    ] {
        slots.push((above_launch_slots(fd)?, target));
        rights.push(SecretRight {
            label: label(FLEET_SEAT, field),
            policy: "fd".into(),
            material: target.number().to_string().into_bytes().into(),
        });
    }
    Ok(())
}

/// Start only the installed Runner helper, with the selected Store and group scratch
/// descriptors and the lifecycle stream. The OLD assembly is never resolved here.
#[expect(clippy::too_many_arguments, reason = "Store control launch context")]
pub(super) fn spawn_store_control(
    poll: &Readiness,
    cgroup_root: Option<&Path>,
    state: &Path,
    groups: &GroupDirs,
    open_place: impl FnOnce(u64, u64) -> io::Result<(OwnedFd, PathBuf)>,
    scratch: &Path,
    launch: &Launch,
    bucket: Option<&super::seat::Credentials>,
    journal: Option<super::journal::SlotStreams>,
    program: &Path,
) -> io::Result<(StartOutcome, PreparedChild)> {
    let Mode::StoreControl(_, selected) = &launch.mode else {
        unreachable!("Store control launch")
    };
    std::fs::create_dir_all(scratch)?;
    // Seated Places work in STATE/places/<P>/<I>/; standalone Bucket groups keep their
    // group directory; a Directory Store-control start never makes a missing Store dir.
    let store = File::from(match launch.place {
        Some((place, incarnation)) => open_place(place, incarnation)?.0,
        None if launch.seat.is_some() => groups.create(&launch.group.name)?,
        None => groups.existing(&launch.group.name)?,
    });
    let scratch = File::open(scratch)?;
    let (ours, theirs) = UnixStream::pair()?;
    let (stderr_tail, stderr_write) = super::stderr_tail::StderrTail::pipe(poll)?;
    let mut slots = vec![
        (above_launch_slots(theirs.as_raw_fd())?, StoreControl::Stdin),
        (
            above_launch_slots(theirs.as_raw_fd())?,
            StoreControl::Stdout,
        ),
        (
            above_launch_slots(stderr_write.as_raw_fd())?,
            StoreControl::Stderr,
        ),
        (above_launch_slots(store.as_raw_fd())?, StoreControl::Store),
        (
            above_launch_slots(scratch.as_raw_fd())?,
            StoreControl::Scratch,
        ),
    ];
    let mut command = crate::child_env::command(program, crate::child_env::Kind::Helper);
    command.arg(hex::encode(&selected.encode()));
    let mut resolver = hirsel_launch::resolver::Ceiling::default();
    let mut rights = super::seat::rights(launch, bucket, &mut resolver, state, journal.is_some())?;
    if let Some(slot) = &journal {
        push_journal(
            slot,
            [
                StoreControl::JournalData,
                StoreControl::JournalControl,
                StoreControl::JournalObject,
            ],
            &mut slots,
            &mut rights,
        )?;
    }
    if resolver.needed() {
        let channel = resolver.start(&mut command, None)?;
        slots.push((
            above_launch_slots(channel.as_raw_fd())?,
            StoreControl::Resolver,
        ));
    }
    let secret_delivery = (!rights.is_empty())
        .then(|| {
            SecretDelivery::prepare(
                poll,
                &mut command,
                &mut slots,
                StoreControl::Rights,
                &rights,
            )
        })
        .transpose()?;
    let prepared = prepare(&command, FdTable::program(slots)?)?;
    drop(stderr_write);
    let endpoint = Conn::new(poll, ours)?;
    let group = cgroup_root
        .map(|root| cgroup::Group::create(root, &launch.child()))
        .transpose()?;
    let started = (|| {
        let directory = group.as_ref().map(cgroup::Group::directory).transpose()?;
        platform::begin(&prepared, store.as_fd(), directory.as_ref(), false)
    })();
    match started {
        Ok(outcome) => Ok((
            outcome,
            PreparedChild {
                secret_delivery,
                reattach_front: false,
                opening: Some(super::store_open::ServingOpen {
                    version: Some(selected.activation),
                    store: Some(selected.store),
                    n_place: selected.n_place,
                }),
                endpoint: Some(endpoint),
                front: None,
                answer: None,
                install_target: None,
                triggers: None,
                cgroup: group,
                places: None,
                telemetry: None,
                stderr: Some(stderr_tail),
            },
        )),
        Err(error) => {
            if let Some(group) = group {
                cleanup_cgroup(group)?;
            }
            Err(error)
        }
    }
}

/// Build the mode-specific command, fd slots, and optional cgroup, then start the child
/// via `begin` (nonblocking exec-ack on Linux, synchronous `posix_spawn` on Darwin).
#[expect(clippy::too_many_arguments, reason = "child launch context")]
pub(super) fn spawn_child(
    poll: &Readiness,
    cgroup_root: Option<&Path>,
    state: &Path,
    groups: &GroupDirs,
    open_place: impl FnOnce(u64, u64) -> io::Result<(OwnedFd, PathBuf)>,
    scratch: &Path,
    launch: &Launch,
    image: &Image,
    pack_host: Option<&Path>,
    sinks: Option<&super::telemetry::Sinks>,
    bucket: Option<&super::seat::Credentials>,
    journal: Option<super::journal::SlotStreams>,
    assets: Option<OwnedFd>,
    #[cfg(test)] stderr: Option<&File>,
) -> io::Result<(StartOutcome, PreparedChild)> {
    // An edge child works in the edge's own state; a seated Place works in
    // STATE/places/<P>/<I>/; a describe or preview of a group with no Place binds no grant
    // and holds no Store, so it works in the launch's scratch and creates no group
    // directory; every other child works in its group's directory.
    // A Place's seatless install or serving start also receives that directory as its
    // Store, whatever path its first `Dir` names (a seated start's seat backs its Store).
    // A program that is not a Place has no Store, and its runtime refuses one.
    let name = &launch.group.name;
    let holds_store = image.place
        && image.edge.is_none()
        && launch.seat.is_none()
        && matches!(&launch.mode, Mode::Install(..) | Mode::Serving(..));
    let (workdir, shown) = match (&image.edge, launch.place) {
        (Some(edge), _) => {
            std::fs::create_dir_all(&edge.state)?;
            (platform::open_cwd(&edge.state)?, edge.state.clone())
        }
        (None, Some((place, incarnation))) => open_place(place, incarnation)?,
        (None, None) if matches!(launch.mode, Mode::Describe(_) | Mode::Preview(..)) => {
            std::fs::create_dir_all(scratch)?;
            (platform::open_cwd(scratch)?, scratch.to_path_buf())
        }
        (None, None) if holds_store => (groups.create_store(name)?, groups.path(name)?),
        (None, None) => (groups.create(name)?, groups.path(name)?),
    };
    let (path, file) = match &image.artifact {
        Artifact::Executable { path, file } => (path, file),
        Artifact::Packed(packed) if matches!(launch.mode, Mode::Prepare(..)) => {
            return packed_prepare::spawn(
                poll,
                cgroup_root,
                workdir.as_fd(),
                scratch,
                launch,
                image,
                packed,
                pack_host,
                #[cfg(test)]
                stderr,
            );
        }
        Artifact::Packed(packed)
            if matches!(launch.mode, Mode::Describe(_) | Mode::Preview(..)) =>
        {
            return spawn_packed_inspection(
                poll,
                cgroup_root,
                workdir.as_fd(),
                launch,
                image.n_place,
                packed,
                pack_host,
                #[cfg(test)]
                stderr,
            );
        }
        Artifact::Packed(_) => {
            return Err(io::Error::other(
                "the release has no executable: only a pack host serves it",
            ));
        }
    };
    let n_place = format!("--hirsel-n-place={}", image.n_place);
    // Only a child that binds the program's grants inherits what its `Env` grant covers
    // and resolves `xdg-*` directories, under its own working directory. The `certs@1`
    // host is the installation's own helper, which runs in the host's state directory
    // and binds no grant of an image.
    let shown = std::path::absolute(&shown)?;
    let kind = if matches!(launch.mode, Mode::Describe(_) | Mode::Preview(..)) {
        crate::child_env::Kind::Inspection
    } else if image.edge.is_some() {
        crate::child_env::Kind::Helper
    } else {
        crate::child_env::make_xdg_bases(workdir.as_fd(), &shown)?;
        crate::child_env::Kind::Application {
            env: image.env.as_ref(),
            workdir: &shown,
        }
    };
    let mut command = crate::child_env::command(path, kind);
    let mut slots = Vec::new();
    let mut endpoint = None;
    let mut front = None;
    let mut answer = None;
    let mut install_target = None;
    let mut input = None;
    let mut triggers = None;
    let mut places = None;
    let mut secret_delivery = None;
    let host_pid = std::process::id();
    use hirsel_core_net::resolver::FRONT_REATTACH_ENV;
    let reattach_front = matches!(&launch.mode, Mode::Serving(..))
        && launch.assembly == super::CERTS_ASSEMBLY
        && launch.recording.is_none();
    image.services.designate(&mut command)?;
    move_envelope(&mut command, launch.mode.move_envelope());
    layout::designate_retention(&mut command, &mut slots, &launch.mode.retention_delivery())?;
    // Every child that binds the program's grants (install, prepare and serving; launch.md
    // "Child modes") gets its own `places` stream, relayed alike (RUNNER-SPEC §14.5). None
    // of these modes has an inherited slot, so the stream takes the first. Describe and
    // preview bind no grant.
    if !matches!(launch.mode, Mode::Describe(_) | Mode::Preview(..))
        && let Some(params) = &image.services.places
    {
        let (ours, theirs) = UnixStream::pair()?;
        let slot = Application::Places;
        slots.push((above_launch_slots(theirs.as_raw_fd())?, slot));
        command.env(
            hirsel_core_ids::launch::PLACES_ENV,
            slot.number().to_string(),
        );
        places = Some(super::supervision::PlacesStream::new(
            Conn::new(poll, ours)?,
            params.clone(),
        ));
    }
    if holds_store {
        let slot = Application::Store;
        slots.push((workdir.try_clone()?, slot));
        command.env(
            hirsel_core_ids::launch::STORE_ENV,
            slot.number().to_string(),
        );
    }
    if let Some(tree) = assets {
        let slot = Application::Assets;
        slots.push((tree, slot));
        command.env(
            hirsel_core_ids::launch::ASSETS_ENV,
            slot.number().to_string(),
        );
    }
    let mut rights = Vec::new();
    if !image.sealed.is_empty() && !matches!(launch.mode, Mode::Describe(_) | Mode::Preview(..)) {
        if launch.recording.is_some() {
            return Err(io::Error::other(
                "recorded starts cannot receive secret rights",
            ));
        }
        rights = super::sealed::rights(&image.sealed, state)?;
    }
    match &launch.mode {
        Mode::StoreControl(..) => unreachable!("a Store control launch has no app image"),
        Mode::Serving(generation, serve) => {
            if reattach_front {
                command.env(FRONT_REATTACH_ENV, host_pid.to_string());
            }
            command.arg("--hirsel-wake");
            if hirsel_rt_kernel::wake_phases::enabled() {
                command.arg(hirsel_rt_kernel::wake_phases::FLAG);
                if let Some(value) = hirsel_rt_kernel::wake_phases::sink_env_value() {
                    command.env(hirsel_rt_kernel::wake_phases::ENV, value);
                }
            }
            command.arg(format!("--hirsel-generation={generation}"));
            if serve.idle != 0 {
                command.arg(format!("--hirsel-idle={}", serve.idle));
            }
            if let Some((hi, lo)) = serve.store_id {
                command.arg(format!("--hirsel-store-id={hi:016x}{lo:016x}"));
            }
            if let Some(version) = serve.witness {
                command.arg(format!("--hirsel-witness={version}"));
            }
            for bound in &serve.classes {
                if bound.tag.len() == 5 {
                    command.arg(format!(
                        "--hirsel-class={}:{}:{}:{}:{}:{}:{}",
                        bound.param,
                        hex::encode(&bound.tag),
                        bound.bound,
                        hex::encode(&bound.fence),
                        bound.key_bytes,
                        bound.seed_bytes,
                        hex::encode(bound.front_origin.as_bytes())
                    ));
                }
            }
            command.args(&image.prefix).arg(&n_place);
            launch_arguments(
                &mut command,
                format!("--hirsel-activation={}", serve.activation),
                &launch.args,
            );
            std::fs::create_dir_all(scratch)?;
            command
                .env("HIRSEL_CONTROL_FD", "4")
                .env("HIRSEL_SCRATCH", scratch)
                .env("HIRSEL_HOST_PID", host_pid.to_string());
            if let Some(recording) = &launch.recording {
                let tape = match &recording.capture {
                    Some(tape) => tape.clone(),
                    None => groups
                        .recordings(name)?
                        .join(format!("{}.tape", hex::encode(&recording.id))),
                };
                command
                    .env("HIRSEL_RECORD", tape)
                    .env("HIRSEL_RECORD_ID", hex::encode(&recording.id));
            }
            let (ours, theirs) = UnixStream::pair()?;
            let mut resolver = image.services.resolver.clone();
            rights.extend(super::seat::rights(
                launch,
                bucket,
                &mut resolver,
                state,
                journal.is_some(),
            )?);
            if let Some(slot) = &journal {
                use hirsel_core_net::secret_rights::{
                    FLEET_SEAT, SEAT_WORKSPACE_CEILING, SecretRight, label,
                };
                // A dedicated streamed seat funds its phases from its own process, up
                // to the class line's `memory_bytes` (packing.md "Packed Places").
                let ceiling = launch.memory.unwrap_or(u64::MAX);
                rights.push(SecretRight {
                    label: label(FLEET_SEAT, SEAT_WORKSPACE_CEILING),
                    policy: "text".into(),
                    material: ceiling.to_string().into_bytes().into(),
                });
                push_journal(slot, APPLICATION_JOURNAL, &mut slots, &mut rights)?;
            }
            let control = if resolver.needed() {
                resolver.start(&mut command, Some(&theirs))?
            } else {
                theirs
            };
            slots.push((
                above_launch_slots(control.as_raw_fd())?,
                Application::Control,
            ));
            front = Some(front_session_pair(&mut slots, Application::Front)?);
            endpoint = Some(Conn::new(poll, ours)?);
            // The `certs@1` host takes the edge KEK generations and the DNS credentials
            // as secret rights, read from their sources at this start, and each
            // provider's public words as arguments (launch.md "Secret rights").
            if let Some(edge) = &image.edge {
                let (edge_rights, words) = crate::launch_settings::edge_start(
                    &edge.settings,
                    edge.certs.as_ref(),
                    &edge.state,
                )?;
                command.args(words);
                rights.extend(edge_rights);
            }
        }
        Mode::Describe(_) | Mode::Preview(_, _) => {
            let mut resolver = hirsel_launch::resolver::Ceiling::default();
            rights.extend(super::seat::rights(
                launch,
                bucket,
                &mut resolver,
                state,
                false,
            )?);
            if resolver.needed() {
                let channel = resolver.start(&mut command, None)?;
                slots.push((
                    above_launch_slots(channel.as_raw_fd())?,
                    Application::Control,
                ));
            }
            let flag = if let Mode::Preview(..) = launch.mode {
                "--hirsel-preview"
            } else {
                "--hirsel-describe"
            };
            command.args(&image.prefix).arg(&n_place).arg(flag);
            let out = tempfile::tempfile()?;
            answer = Some((out, image.n_place));
            if let Mode::Preview(_, old) = &launch.mode {
                let mut old_entries = tempfile::tempfile()?;
                old_entries.write_all(old)?;
                old_entries.rewind()?;
                input = Some(old_entries);
            }
        }
        Mode::Prepare(attempt, export, fates) => {
            let path = prepare_export(scratch, export)?;
            let (ours, theirs) = UnixStream::pair()?;
            let mut resolver = hirsel_launch::resolver::Ceiling::default();
            rights.extend(super::seat::rights(
                launch,
                bucket,
                &mut resolver,
                state,
                false,
            )?);
            let control = if resolver.needed() {
                resolver.start(&mut command, Some(&theirs))?
            } else {
                theirs
            };
            slots.push((
                above_launch_slots(control.as_raw_fd())?,
                Application::Control,
            ));
            command
                .env("HIRSEL_CONTROL_FD", "4")
                .env("HIRSEL_SCRATCH", &path)
                .env("HIRSEL_HOST_PID", host_pid.to_string());
            endpoint = Some(Conn::new(poll, ours)?);
            command
                .args(&image.prefix)
                .arg(&n_place)
                .arg("--hirsel-prepare")
                .arg(&path)
                .args([
                    hex::encode(&attempt.bytes()),
                    hex::encode(&image.digest),
                    hex::encode(fates),
                ]);
            triggers = Some((path.join("TRIGGERS"), image.n_place));
        }
        Mode::Install(_, kind, _) => {
            let mut resolver = hirsel_launch::resolver::Ceiling::default();
            rights.extend(super::seat::rights(
                launch,
                bucket,
                &mut resolver,
                state,
                journal.is_some(),
            )?);
            if let Some(slot) = &journal {
                push_journal(slot, APPLICATION_JOURNAL, &mut slots, &mut rights)?;
            }
            if resolver.needed() {
                let channel = resolver.start(&mut command, None)?;
                slots.push((
                    above_launch_slots(channel.as_raw_fd())?,
                    Application::Control,
                ));
            }
            let selection = match kind {
                InstallKind::Genesis => 0,
                InstallKind::Standalone(activation) => *activation,
                InstallKind::Class {
                    activation,
                    store: (hi, lo),
                    binding,
                    ..
                } => {
                    command.arg(format!("--hirsel-store-id={hi:016x}{lo:016x}"));
                    command.arg(format!(
                        "--hirsel-install-predecessor={}",
                        hex::encode(binding)
                    ));
                    *activation
                }
            };
            command.args(&image.prefix).arg(&n_place);
            launch_arguments(
                &mut command,
                format!("--hirsel-install-child={selection}"),
                &launch.args,
            );
            command.env("HIRSEL_HOST_PID", host_pid.to_string());
            let class_install = matches!(kind, InstallKind::Class { .. });
            install_target = Some(if class_install { 0 } else { selection.max(1) });
            // A class install can refuse a mismatched 32-byte predecessor.
            answer = Some((tempfile::tempfile()?, if class_install { 44 } else { 16 }));
        }
    }
    if !rights.is_empty() {
        let slot = if image.edge.is_some() {
            Application::EdgeRights
        } else {
            // Dedicated children have no activation listener on 3. Inherited
            // slots may already hold the places hub or a directory.
            Application::Rights
        };
        secret_delivery = Some(SecretDelivery::prepare(
            poll,
            &mut command,
            &mut slots,
            slot,
            &rights,
        )?);
    }
    let null = File::options().read(true).write(true).open("/dev/null")?;
    let stdin = input.as_ref().unwrap_or(&null);
    let stdout = answer.as_ref().map_or(&null, |(out, _)| out);
    // An edge image writes to the launcher's own log. Any other child's
    // standard error is a pipe whose bounded tail the launcher logs when the
    // child fails, so its startup refusal reaches the operator.
    #[cfg(test)]
    let edge = stderr.is_some();
    #[cfg(not(test))]
    let edge = image.edge.is_some();
    let (stderr_tail, stderr_write) = if edge {
        (None, None)
    } else {
        let (tail, write) = super::stderr_tail::StderrTail::pipe(poll)?;
        (Some(tail), Some(write))
    };
    let stderr_fd = match &stderr_write {
        Some(write) => write.as_raw_fd(),
        #[cfg(test)]
        None => stderr.unwrap_or(&null).as_raw_fd(),
        #[cfg(not(test))]
        None => libc::STDERR_FILENO,
    };
    for (source_fd, target) in [
        (stdin.as_raw_fd(), Application::Stdin),
        (stdout.as_raw_fd(), Application::Stdout),
        (stderr_fd, Application::Stderr),
    ] {
        slots.push((above_launch_slots(source_fd)?, target));
    }
    let serving = matches!(launch.mode, Mode::Serving(..));
    let telemetry = super::telemetry::inherit(
        sinks.filter(|_| serving),
        super::telemetry::Kind::Dedicated,
        Application::Telemetry,
        &launch.group.name,
        &mut command,
        &mut slots,
    )?;
    let verified_image = match file {
        ImageFile::Verified(file) => {
            let parent = std::process::id();
            let digest = hex::encode(&image.digest);
            command.env(LAUNCH_IMAGE_ENV, format!("{parent}:{IMAGE_FD}:{digest}"));
            Some(file)
        }
        #[cfg(test)]
        ImageFile::Script => None,
    };
    let prepared = prepare(&command, FdTable::application(slots, verified_image)?)?;
    drop(stderr_write);
    let group = cgroup_root
        .map(|root| cgroup::Group::create(root, &launch.child()))
        .transpose()?;
    let outcome = (|| {
        let directory = group.as_ref().map(cgroup::Group::directory).transpose()?;
        platform::begin(&prepared, workdir.as_fd(), directory.as_ref(), false)
    })();
    match outcome {
        Ok(outcome) => Ok((
            outcome,
            PreparedChild {
                secret_delivery,
                reattach_front,
                opening: match &launch.mode {
                    Mode::Serving(_, serve) => Some(super::store_open::ServingOpen {
                        version: (serve.activation != 0).then_some(serve.activation),
                        store: serve.store_id,
                        n_place: image.n_place,
                    }),
                    _ => None,
                },
                endpoint,
                front,
                answer,
                install_target,
                triggers,
                cgroup: group,
                places,
                telemetry,
                stderr: stderr_tail,
            },
        )),
        Err(error) => {
            if let Some(group) = group {
                cleanup_cgroup(group)?;
            }
            Err(error)
        }
    }
}

fn prepare_export(scratch: &Path, export: &str) -> io::Result<PathBuf> {
    if export.is_empty()
        || !export
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_')
    {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "export name"));
    }
    Ok(scratch.join(export))
}

/// Run a Packed Place's grant-free Describe or Preview in a one-shot helper.
#[cfg_attr(
    test,
    expect(
        clippy::too_many_arguments,
        reason = "packed inspection launch context"
    )
)]
fn spawn_packed_inspection(
    poll: &Readiness,
    cgroup_root: Option<&Path>,
    workdir: BorrowedFd<'_>,
    launch: &Launch,
    n_place: u64,
    packed: &super::PackedRelease,
    pack_host: Option<&Path>,
    #[cfg(test)] stderr: Option<&File>,
) -> io::Result<(StartOutcome, PreparedChild)> {
    let program = match pack_host {
        Some(path) => path.to_path_buf(),
        None => crate::operator_cli::installed("pack_host")
            .map_err(|why| io::Error::other(format!("pack host helper: {why}")))?,
    };
    let mut command = crate::child_env::command(&program, crate::child_env::Kind::Helper);
    let null = File::options().read(true).write(true).open("/dev/null")?;
    let (flag, input) = if let Mode::Preview(_, old) = &launch.mode {
        let mut input = tempfile::tempfile()?;
        input.write_all(old)?;
        input.rewind()?;
        ("--preview", Some(input))
    } else {
        ("--describe", None)
    };
    command
        .arg(flag)
        .arg(&packed.code)
        .arg(packed.root.hash.to_string())
        .arg(packed.root.len.to_string())
        .arg(packed.decoded_bytes.to_string())
        .arg(&packed.module)
        .arg(n_place.to_string());
    let out = tempfile::tempfile()?;
    #[cfg(test)]
    let stderr_override = stderr;
    #[cfg(not(test))]
    let stderr_override: Option<&File> = None;
    let (stderr_tail, stderr_write) = if stderr_override.is_some() {
        (None, None)
    } else {
        let (tail, write) = super::stderr_tail::StderrTail::pipe(poll)?;
        (Some(tail), Some(write))
    };
    let stderr_fd = match &stderr_write {
        Some(write) => write.as_raw_fd(),
        None => stderr_override.unwrap_or(&null).as_raw_fd(),
    };
    let slots = vec![
        (
            above_launch_slots(input.as_ref().unwrap_or(&null).as_raw_fd())?,
            Stdio::Stdin,
        ),
        (above_launch_slots(out.as_raw_fd())?, Stdio::Stdout),
        (above_launch_slots(stderr_fd)?, Stdio::Stderr),
    ];
    let prepared = prepare(&command, FdTable::program(slots)?)?;
    drop(stderr_write);
    let group = cgroup_root
        .map(|root| cgroup::Group::create(root, &launch.child()))
        .transpose()?;
    let outcome = (|| {
        let directory = group.as_ref().map(cgroup::Group::directory).transpose()?;
        platform::begin(&prepared, workdir, directory.as_ref(), false)
    })();
    match outcome {
        Ok(outcome) => Ok((
            outcome,
            PreparedChild {
                secret_delivery: None,
                reattach_front: false,
                opening: None,
                endpoint: None,
                front: None,
                answer: Some((out, n_place)),
                install_target: None,
                triggers: None,
                cgroup: group,
                places: None,
                telemetry: None,
                stderr: stderr_tail,
            },
        )),
        Err(error) => {
            if let Some(group) = group {
                cleanup_cgroup(group)?;
            }
            Err(error)
        }
    }
}

#[cfg(test)]
#[path = "spawn_laws.rs"]
mod tests;
