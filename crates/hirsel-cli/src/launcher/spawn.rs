use super::ready::Readiness;
use super::secret_rights::SecretDelivery;
use super::session::{InstallKind, Launch, Mode, Selection, Status, Wire};
use super::{Artifact, Conn, Image, ImageFile, above_launch_slots, cgroup, wait_pid};
use hirsel_core_ids::{hex, launch::LAUNCH_IMAGE_ENV};
use std::collections::BTreeMap;
use std::ffi::{CString, OsStr};
use std::fs::File;
use std::io::{self, Seek, Write};
use std::os::fd::{AsRawFd, OwnedFd, RawFd};
use std::os::unix::net::UnixStream;
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus};

use crate::host::spawn as platform;
pub(super) use crate::host::spawn::{ExecPoll, PendingSpawn, Spawned, StartOutcome};

/// Only verified application children receive the executable in this slot.
pub(crate) const IMAGE_FD: RawFd = 6;

pub(super) fn move_envelope(command: &mut Command, envelope: &[u8]) {
    if !envelope.is_empty() {
        command.arg(format!(
            "--hirsel-move-envelope={}",
            hirsel_core_ids::hex::encode(envelope)
        ));
    }
}

pub(super) fn clear_activation(command: &mut Command) {
    command
        .env_remove("LISTEN_FDS")
        .env_remove("LISTEN_PID")
        .env_remove("LISTEN_FDNAMES")
        .env_remove("LISTEN_PIDFDID");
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
    pub(crate) program: CString,
    // A descriptor at IMAGE_FD need not be an executable (e.g. an ingress socket).
    pub(crate) verified_image: Option<OwnedFd>,
    pub(crate) argv: Vec<CString>,
    pub(crate) env: Vec<CString>,
}

fn cstring(word: &OsStr) -> io::Result<CString> {
    CString::new(word.as_encoded_bytes()).map_err(|_| io::ErrorKind::InvalidInput.into())
}

fn prepare(
    command: &Command,
    slots: &mut [(OwnedFd, RawFd)],
    verified_image: Option<&File>,
) -> io::Result<(Prepared, Vec<(RawFd, RawFd)>)> {
    let path = std::path::absolute(command.get_program())?;
    let program = cstring(path.as_os_str())?;
    let argv: Vec<_> = std::iter::once(Ok(program.clone()))
        .chain(command.get_args().map(cstring))
        .collect::<io::Result<_>>()?;
    let mut environment: BTreeMap<_, _> = std::env::vars_os().collect();
    for (key, value) in command.get_envs() {
        if let Some(value) = value {
            environment.insert(key.to_owned(), value.to_owned());
        } else {
            environment.remove(key);
        }
    }
    let env: Vec<_> = environment
        .into_iter()
        .map(|(mut key, value)| {
            key.push("=");
            key.push(value);
            cstring(&key)
        })
        .collect::<io::Result<_>>()?;
    let mut targets = std::collections::BTreeSet::new();
    if verified_image.is_some() {
        targets.insert(IMAGE_FD);
    }
    for &(_, target) in slots.iter() {
        if target < 0 || !targets.insert(target) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("invalid or duplicate launch descriptor {target}"),
            ));
        }
    }
    let highest = targets
        .last()
        .copied()
        .unwrap_or(2)
        .max(hirsel_core_ids::launch::INGRESS_TELEMETRY_SINK_FD);
    let source_floor = highest.checked_add(1).ok_or(io::ErrorKind::InvalidInput)?;
    for (source, _) in slots.iter_mut() {
        if source.as_raw_fd() < source_floor {
            *source = super::duplicate_from(source.as_raw_fd(), source_floor)?;
        }
    }
    let verified_image = verified_image
        .map(|file| super::duplicate_from(file.as_raw_fd(), source_floor))
        .transpose()?;
    let raw: Vec<_> = slots
        .iter()
        .map(|(fd, slot)| (fd.as_raw_fd(), *slot))
        .collect();
    Ok((
        Prepared {
            program,
            argv,
            env,
            verified_image,
        },
        raw,
    ))
}

/// Start `command` in `workdir` in a new session, with each slot's descriptor
/// at its target and nothing else open, and pin it until it is reaped.
pub(super) fn start(
    command: &Command,
    workdir: &Path,
    mut slots: Vec<(OwnedFd, RawFd)>,
    cgroup: Option<&std::fs::File>,
    serving: bool,
) -> io::Result<Spawned> {
    let (prepared, raw) = prepare(command, &mut slots, None)?;
    platform::start(&prepared, workdir, raw, cgroup, serving)
}

pub(crate) fn pointers(words: &[CString]) -> Vec<*const libc::c_char> {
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
}

impl RunningChild {
    pub(super) fn signal(&self, signal: i32) -> io::Result<()> {
        match (&self.group, signal, &self.status) {
            (Some(group), libc::SIGKILL, _) => group.kill(),
            (_, _, Some(_)) => Ok(()),
            _ => self.process.signal(signal),
        }
    }

    pub(super) fn wait(mut self) -> io::Result<Status> {
        self.reap_leader()?;
        if let Some(group) = &self.group {
            group.wait_empty()?;
        }
        self.finish()
    }

    pub(super) fn reap_leader(&mut self) -> io::Result<()> {
        if self.status.is_none() {
            self.status = Some(status_of(wait_pid(self.process.pid())?));
            if let Some(group) = &self.group {
                group.kill()?;
            }
        }
        Ok(())
    }

    pub(super) fn finish(self) -> io::Result<Status> {
        if let Some(group) = self.group {
            group.reap_orphans()?;
            group.remove()?;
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
    group.kill()?;
    group.wait_empty()?;
    group.reap_orphans()?;
    group.remove()
}

/// Reserve the child end in the launcher's private descriptor table.
pub(super) fn front_session_pair(slots: &mut Vec<(OwnedFd, RawFd)>) -> io::Result<UnixStream> {
    let (front, place) = UnixStream::pair()?;
    slots.push((
        above_launch_slots(place.as_raw_fd())?,
        hirsel_core_ids::launch::FRONT_SESSION_FD,
    ));
    Ok(front)
}

/// Prepared resources for a child whose exec acknowledgement is pending or just completed.
pub(super) struct PreparedChild {
    pub(super) secret_delivery: Option<SecretDelivery>,
    pub(super) opening: Option<super::store_open::ServingOpen>,
    pub(super) selection: Option<Selection>,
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
}

/// Start only the installed Runner helper, with the selected Store and group scratch
/// descriptors and the lifecycle stream. The OLD assembly is never resolved here.
pub(super) fn spawn_store_control(
    poll: &Readiness,
    cgroup_root: Option<&Path>,
    scratch: &Path,
    launch: &Launch,
    program: &Path,
) -> io::Result<(StartOutcome, PreparedChild)> {
    let Mode::StoreControl(_, selected) = &launch.mode else {
        unreachable!("Store control launch")
    };
    let workdir = Path::new(&launch.workdir);
    std::fs::create_dir_all(scratch)?;
    let store = File::open(workdir)?;
    let scratch = File::open(scratch)?;
    let (ours, theirs) = UnixStream::pair()?;
    let null = File::options().write(true).open("/dev/null")?;
    let mut slots = [
        (above_launch_slots(theirs.as_raw_fd())?, 0),
        (above_launch_slots(theirs.as_raw_fd())?, 1),
        (above_launch_slots(null.as_raw_fd())?, 2),
        (
            above_launch_slots(store.as_raw_fd())?,
            hirsel_core_ids::launch::FIRST_INHERITED_FD,
        ),
        (
            above_launch_slots(scratch.as_raw_fd())?,
            hirsel_core_ids::launch::FIRST_INHERITED_FD + 1,
        ),
    ];
    let mut command = Command::new(program);
    for (name, _) in std::env::vars_os() {
        command.env_remove(name);
    }
    command.arg(hex::encode(&selected.encode()));
    let (prepared, raw) = prepare(&command, &mut slots, None)?;
    let endpoint = Conn::new(poll, ours)?;
    let group = cgroup_root
        .map(|root| cgroup::Group::create(root, &launch.child()))
        .transpose()?;
    let started = (|| {
        let directory = group.as_ref().map(cgroup::Group::directory).transpose()?;
        platform::begin(&prepared, workdir, raw, directory.as_ref(), false)
    })();
    match started {
        Ok(outcome) => Ok((
            outcome,
            PreparedChild {
                secret_delivery: None,
                reattach_front: false,
                opening: Some(super::store_open::ServingOpen {
                    archive: None,
                    version: Some(selected.activation),
                    store: Some(selected.store),
                    n_place: selected.n_place,
                }),
                selection: Some(Selection::new(selected.activation, launch.assembly.clone())),
                endpoint: Some(endpoint),
                front: None,
                answer: None,
                install_target: None,
                triggers: None,
                cgroup: group,
                places: None,
                telemetry: None,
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
    scratch: &Path,
    launch: &Launch,
    image: &Image,
    pack_host: Option<&Path>,
    sinks: Option<&super::telemetry::Sinks>,
    bucket: Option<&super::seat::Credentials>,
    journal: Option<(UnixStream, UnixStream)>,
    #[cfg(test)] stderr: Option<&File>,
) -> io::Result<(StartOutcome, PreparedChild)> {
    let workdir = match &image.edge {
        Some(edge) => edge.state.clone(),
        None => state.join(&launch.workdir),
    };
    let (path, file) = match &image.artifact {
        Artifact::Executable { path, file } => (path, file),
        Artifact::Packed(packed) if matches!(launch.mode, Mode::Describe(_)) => {
            return spawn_packed_describe(
                cgroup_root,
                &workdir,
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
    std::fs::create_dir_all(&workdir)?;
    let n_place = format!("--hirsel-n-place={}", image.n_place);
    let mut command = Command::new(path);
    crate::operator_cli::store_process::hide_credentials(&mut command);
    let mut slots: Vec<(OwnedFd, RawFd)> = Vec::new();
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
    command.env_remove(FRONT_REATTACH_ENV);
    let reattach_front = matches!(&launch.mode, Mode::Serving(..))
        && launch.assembly == super::CERTS_ASSEMBLY
        && launch.recording.is_none();
    command.env_remove(hirsel_core_net::resolver::INSTANCE_ENV);
    command.env_remove(hirsel_core_ids::launch::PLACES_ENV);
    command.env_remove(hirsel_core_net::secret_rights::SECRET_RIGHTS_ENV);
    image.services.designate(&mut command)?;
    move_envelope(&mut command, launch.mode.move_envelope());
    // Every child that binds the program's grants (install, prepare and serving; launch.md
    // "Child modes") gets its own `places` stream, relayed alike (RUNNER-SPEC §14.5). None
    // of these modes has an inherited slot, so the stream takes the first. Describe and
    // preview bind no grant.
    if !matches!(launch.mode, Mode::Describe(_) | Mode::Preview(..))
        && let Some(params) = &image.services.places
    {
        let (ours, theirs) = UnixStream::pair()?;
        let slot = hirsel_core_ids::launch::FIRST_INHERITED_FD;
        slots.push((above_launch_slots(theirs.as_raw_fd())?, slot));
        command.env(hirsel_core_ids::launch::PLACES_ENV, slot.to_string());
        places = Some(super::supervision::PlacesStream::new(
            Conn::new(poll, ours)?,
            params.clone(),
        ));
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
                command
                    .env("HIRSEL_RECORD", &recording.destination)
                    .env("HIRSEL_RECORD_ID", hex::encode(&recording.id));
            }
            let (ours, theirs) = UnixStream::pair()?;
            let mut resolver = image.services.resolver.clone();
            rights.extend(super::seat::rights(launch, bucket, &mut resolver, state)?);
            if let Some((data, control)) = journal {
                use hirsel_core_net::secret_rights::{
                    FLEET_SEAT, SEAT_JOURNAL_CONTROL, SEAT_JOURNAL_DATA, SecretRight, label,
                };
                const SEAT_JOURNAL_DATA_FD: RawFd = 10;
                const SEAT_JOURNAL_CONTROL_FD: RawFd = 11;
                slots.push((above_launch_slots(data.as_raw_fd())?, SEAT_JOURNAL_DATA_FD));
                slots.push((
                    above_launch_slots(control.as_raw_fd())?,
                    SEAT_JOURNAL_CONTROL_FD,
                ));
                rights.push(SecretRight {
                    label: label(FLEET_SEAT, SEAT_JOURNAL_DATA),
                    policy: "fd".into(),
                    material: SEAT_JOURNAL_DATA_FD.to_string().into_bytes().into(),
                });
                rights.push(SecretRight {
                    label: label(FLEET_SEAT, SEAT_JOURNAL_CONTROL),
                    policy: "fd".into(),
                    material: SEAT_JOURNAL_CONTROL_FD.to_string().into_bytes().into(),
                });
            }
            let control = if resolver.needed() {
                resolver.start(&mut command, Some(&theirs))?
            } else {
                theirs
            };
            slots.push((above_launch_slots(control.as_raw_fd())?, 4));
            front = Some(front_session_pair(&mut slots)?);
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
            if export.is_empty()
                || !export
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_')
            {
                return Err(io::Error::new(io::ErrorKind::InvalidInput, "export name"));
            }
            let path = scratch.join(export);
            let (ours, theirs) = UnixStream::pair()?;
            slots.push((above_launch_slots(theirs.as_raw_fd())?, 4));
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
            let selection = match kind {
                InstallKind::Genesis => 0,
                InstallKind::Standalone(activation) => *activation,
                InstallKind::Class {
                    activation,
                    store: (hi, lo),
                    binding,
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
            hirsel_core_ids::launch::FIRST_INHERITED_FD + 1
        } else {
            // Dedicated children have no activation listener on 3. Inherited
            // slots may already hold the places hub or a directory.
            3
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
    #[cfg(test)]
    let stderr_fd = stderr.unwrap_or(&null).as_raw_fd();
    #[cfg(not(test))]
    let stderr_fd = if image.edge.is_some() {
        libc::STDERR_FILENO
    } else {
        null.as_raw_fd()
    };
    for (source_fd, target) in [
        (stdin.as_raw_fd(), 0),
        (stdout.as_raw_fd(), 1),
        (stderr_fd, 2),
    ] {
        slots.push((above_launch_slots(source_fd)?, target));
    }
    let serving = matches!(launch.mode, Mode::Serving(..));
    let telemetry = super::telemetry::inherit(
        sinks.filter(|_| serving),
        super::telemetry::Kind::Dedicated,
        &launch.group.name,
        &mut command,
        &mut slots,
    )?;
    if !serving && !matches!(launch.mode, Mode::Prepare(..)) {
        command.env_remove("HIRSEL_SCRATCH");
        command.env_remove("HIRSEL_CONTROL_FD");
    }
    clear_activation(&mut command);
    if launch.recording.is_none() {
        command
            .env_remove("HIRSEL_RECORD")
            .env_remove("HIRSEL_RECORD_ID");
    }
    let verified_image = match file {
        ImageFile::Verified(file) => {
            let parent = std::process::id();
            let digest = hex::encode(&image.digest);
            command.env(LAUNCH_IMAGE_ENV, format!("{parent}:{IMAGE_FD}:{digest}"));
            Some(file)
        }
        #[cfg(test)]
        ImageFile::Script => {
            command.env_remove(LAUNCH_IMAGE_ENV);
            None
        }
    };
    let (prepared, raw) = prepare(&command, &mut slots, verified_image)?;
    let group = cgroup_root
        .map(|root| cgroup::Group::create(root, &launch.child()))
        .transpose()?;
    let outcome = (|| {
        let directory = group.as_ref().map(cgroup::Group::directory).transpose()?;
        platform::begin(&prepared, &workdir, raw, directory.as_ref(), false)
    })();
    match outcome {
        Ok(outcome) => Ok((
            outcome,
            PreparedChild {
                secret_delivery,
                reattach_front,
                opening: match &launch.mode {
                    Mode::Serving(_, serve) => Some(super::store_open::ServingOpen {
                        archive: serve.archive.as_ref().map(|plan| plan.binding.clone()),
                        version: (serve.activation != 0).then_some(serve.activation),
                        store: serve.store_id,
                        n_place: image.n_place,
                    }),
                    _ => None,
                },
                selection: match &launch.mode {
                    Mode::Serving(_, serve) => {
                        Some(Selection::new(serve.activation, launch.assembly.clone()))
                    }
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

/// Describe a packed Place release via `pack_host --describe`, with no standalone ELF.
fn spawn_packed_describe(
    cgroup_root: Option<&Path>,
    workdir: &Path,
    launch: &Launch,
    n_place: u64,
    packed: &super::PackedRelease,
    pack_host: Option<&Path>,
    #[cfg(test)] stderr: Option<&File>,
) -> io::Result<(StartOutcome, PreparedChild)> {
    std::fs::create_dir_all(workdir)?;
    let program = match pack_host {
        Some(path) => path.to_path_buf(),
        None => crate::operator_cli::installed("pack_host")
            .map_err(|why| io::Error::other(format!("pack host helper: {why}")))?,
    };
    let mut command = Command::new(&program);
    for (name, _) in std::env::vars_os() {
        command.env_remove(name);
    }
    command
        .arg("--describe")
        .arg(&packed.code)
        .arg(packed.root.to_string())
        .arg(&packed.module)
        .arg(n_place.to_string());
    let out = tempfile::tempfile()?;
    let null = File::options().read(true).write(true).open("/dev/null")?;
    #[cfg(test)]
    let stderr = stderr.unwrap_or(&null);
    #[cfg(not(test))]
    let stderr = &null;
    let mut slots: Vec<(OwnedFd, RawFd)> = vec![
        (above_launch_slots(null.as_raw_fd())?, 0),
        (above_launch_slots(out.as_raw_fd())?, 1),
        (above_launch_slots(stderr.as_raw_fd())?, 2),
    ];
    let (prepared, raw) = prepare(&command, &mut slots, None)?;
    let group = cgroup_root
        .map(|root| cgroup::Group::create(root, &launch.child()))
        .transpose()?;
    let outcome = (|| {
        let directory = group.as_ref().map(cgroup::Group::directory).transpose()?;
        platform::begin(&prepared, workdir, raw, directory.as_ref(), false)
    })();
    match outcome {
        Ok(outcome) => Ok((
            outcome,
            PreparedChild {
                secret_delivery: None,
                reattach_front: false,
                opening: None,
                selection: None,
                endpoint: None,
                front: None,
                answer: Some((out, n_place)),
                install_target: None,
                triggers: None,
                cgroup: group,
                places: None,
                telemetry: None,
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
