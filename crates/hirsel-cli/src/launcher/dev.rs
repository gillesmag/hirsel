use super::*;
use hirsel_core_ids::launch::LAUNCH_IMAGE_ENV;
use session::{PlaceReady, write_frame};
use std::io::Seek;
use std::time::Instant;

use crate::launch_settings::DevTiming;

use super::store_open::StoreId;

pub(crate) enum Open {
    Ready(DevChild, Option<PlaceReady>),
    Refused(HostReply),
    Unproved(String),
}

pub(crate) struct DevChild {
    timing: DevTiming,
    child: RunningChild,
    endpoint: Option<Conn>,
    _front: Option<UnixStream>,
}

impl DevChild {
    pub(crate) fn pid(&self) -> libc::pid_t {
        self.child.process.pid()
    }

    pub(crate) fn exited(&mut self) -> io::Result<Option<Status>> {
        if let Some(endpoint) = &mut self.endpoint {
            endpoint.fill();
            while endpoint.frame().is_some() {}
        }
        if self.child.status.is_none() && self.child.process.exited() {
            self.child.reap_leader()?;
        }
        Ok(self.child.status)
    }
}

impl Drop for DevChild {
    fn drop(&mut self) {
        let _ = self.child.signal(libc::SIGTERM);
        let deadline = Instant::now() + self.timing.stop_grace;
        while matches!(self.exited(), Ok(None)) && Instant::now() < deadline {
            std::thread::sleep(
                self.timing
                    .poll
                    .min(deadline.saturating_duration_since(Instant::now())),
            );
        }
        let _ = self.child.signal(libc::SIGKILL);
        let _ = self.child.reap_leader();
    }
}

fn spawn_child(
    mut command: Command,
    workdir: &Path,
    listener: Option<&TcpListener>,
    stdout: RawFd,
    store: Option<(&Path, RawFd)>,
    timing: DevTiming,
) -> io::Result<DevChild> {
    for name in [
        LAUNCH_IMAGE_ENV,
        hirsel_core_net::resolver::INSTANCE_ENV,
        "HIRSEL_CONTROL_FD",
        "HIRSEL_SCRATCH",
        "HIRSEL_HOST_PID",
        "HIRSEL_RECORD",
        "HIRSEL_RECORD_ID",
        "LISTEN_FDS",
        "LISTEN_PID",
        "LISTEN_FDNAMES",
    ] {
        command.env_remove(name);
    }
    command.env("HIRSEL_HOST_PID", std::process::id().to_string());
    let null = File::open("/dev/null")?;
    let mut slots = vec![
        (above_launch_slots(null.as_raw_fd())?, 0),
        (above_launch_slots(stdout)?, 1),
    ];
    let mut front = None;
    let services = hirsel_core_driver::native_entry::launch_config::services(Path::new(
        command.get_program(),
    ))?;
    services.designate(&mut command)?;
    let ceiling = services.resolver;
    if let Some(listener) = listener {
        slots.push((above_launch_slots(listener.as_raw_fd())?, 3));
        command.env("LISTEN_FDS", "1");
    }
    if let Some((_, fd)) = store {
        slots.push((above_launch_slots(fd)?, 5));
    }
    let endpoint = if let (Some(_), Some((scratch, _))) = (listener, store) {
        let (ours, theirs) = UnixStream::pair()?;
        let control = if ceiling.needed() {
            ceiling.start(&mut command, Some(&theirs))?
        } else {
            theirs
        };
        slots.push((above_launch_slots(control.as_raw_fd())?, 4));
        command
            .env("HIRSEL_CONTROL_FD", "4")
            .env("HIRSEL_SCRATCH", scratch);
        front = Some(spawn::front_session_pair(&mut slots)?);
        Some(Conn::new(&Readiness::new()?, ours)?)
    } else {
        if ceiling.needed() {
            let control = ceiling.start(&mut command, None)?;
            slots.push((above_launch_slots(control.as_raw_fd())?, 4));
        }
        None
    };
    let process = spawn::start(&command, workdir, &slots, None, listener.is_some())?;
    Ok(DevChild {
        timing,
        child: RunningChild {
            process,
            group: None,
            status: None,
        },
        endpoint,
        _front: front,
    })
}

pub(crate) fn command(
    executable: &Path,
    n_place: u64,
    store: Option<StoreId>,
    predecessor: Option<[u8; 32]>,
    arguments: &[String],
) -> Command {
    let mut command = Command::new(executable);
    command.arg(format!("--hirsel-n-place={n_place}"));
    if let Some((hi, lo)) = store {
        command.arg(format!("--hirsel-store-id={hi:016x}{lo:016x}"));
    }
    if let Some(predecessor) = predecessor {
        command.arg(format!(
            "--hirsel-install-predecessor={}",
            hirsel_core_ids::hex::encode(&predecessor)
        ));
    }
    spawn::launch_arguments(&mut command, "--hirsel-dev-store", arguments);
    command
}

pub(crate) fn start_plain(
    executable: &Path,
    arguments: &[String],
    workdir: &Path,
    listener: &TcpListener,
    timing: DevTiming,
) -> io::Result<DevChild> {
    let mut command = Command::new(executable);
    command.args(arguments);
    spawn_child(
        command,
        workdir,
        Some(listener),
        libc::STDERR_FILENO,
        None,
        timing,
    )
}

pub(crate) fn open(
    command: Command,
    workdir: &Path,
    listener: &TcpListener,
    scratch: &Path,
    store_fd: RawFd,
    validate: impl FnOnce(&PlaceReady) -> Result<(), Box<dyn std::error::Error>>,
    timing: DevTiming,
    stopped: impl Fn() -> bool,
) -> io::Result<Open> {
    let mut child = spawn_child(
        command,
        workdir,
        Some(listener),
        libc::STDERR_FILENO,
        Some((scratch, store_fd)),
        timing,
    )?;
    let deadline = Instant::now() + timing.ready;
    while !stopped() && Instant::now() < deadline {
        let endpoint = child.endpoint.as_mut().expect("serving endpoint");
        endpoint.fill();
        if let Some(frame) = endpoint.frame() {
            return match HostReply::decode(&frame)? {
                HostReply::Opened(ready) => {
                    let accepted = match ready.accept_with(validate) {
                        Ok(accepted) => accepted,
                        Err(why) => return Ok(Open::Unproved(why.to_string())),
                    };
                    let endpoint = child.endpoint.as_mut().expect("serving endpoint");
                    endpoint.stream.set_nonblocking(false)?;
                    hirsel_host_tools::socket_option(
                        endpoint.stream.set_write_timeout(Some(
                            timing
                                .poll
                                .min(deadline.saturating_duration_since(Instant::now())),
                        )),
                    )?;
                    write_frame(&mut endpoint.stream, &accepted)?;
                    endpoint.stream.set_nonblocking(true)?;
                    if child.exited()?.is_some() {
                        return Ok(Open::Unproved("place exited after its open reply".into()));
                    }
                    Ok(Open::Ready(child, Some(ready)))
                }
                reply @ (HostReply::Current(..)
                | HostReply::Refused(_)
                | HostReply::StoreMismatch(..)
                | HostReply::Deposed(..)) => Ok(Open::Refused(reply)),
                reply => Ok(Open::Unproved(format!("unexpected open reply: {reply:?}"))),
            };
        }
        if endpoint.closed {
            return Ok(Open::Unproved("place exited without an open reply".into()));
        }
        std::thread::sleep(
            timing
                .poll
                .min(deadline.saturating_duration_since(Instant::now())),
        );
    }
    Ok(Open::Unproved("place did not send an open reply".into()))
}

pub(crate) fn install(
    command: Command,
    workdir: &Path,
    scratch: &Path,
    store_fd: RawFd,
    timing: DevTiming,
    stopped: impl Fn() -> bool,
) -> io::Result<Option<HostReply>> {
    // HostReply::PlaceInstallRefused(InstallPredecessor) holds a 32-byte digest.
    const PROOF_BYTES: u64 = 44;
    let mut proof = tempfile::tempfile_in(scratch)?;
    let mut child = spawn_child(
        command,
        workdir,
        None,
        proof.as_raw_fd(),
        Some((scratch, store_fd)),
        timing,
    )?;
    while !stopped() {
        if let Some(status) = child.exited()? {
            proof.rewind()?;
            let mut bytes = Vec::new();
            proof.take(PROOF_BYTES + 1).read_to_end(&mut bytes)?;
            return Ok(places::install_reply(&bytes, status, None));
        }
        std::thread::sleep(timing.poll);
    }
    Ok(None)
}
