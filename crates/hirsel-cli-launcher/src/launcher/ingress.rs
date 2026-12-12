//! The launcher's ingress Execution (docs/spec/launch.md "Ingress rights"): a second
//! process of the platform host image that holds the host-side Front of every attached
//! serving child. The launcher keeps each group listener and sends a duplicate, with the
//! Front end of one child's stream, under a transfer number it never reuses. A host with
//! public sockets binds TCP 443/80 and UDP 443 once and passes a duplicate of each to
//! every start; its own copies keep their queues across an ingress restart.
use std::fs::File;
use std::io;
use std::net::{TcpListener, UdpSocket};
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus};
use std::time::{Duration, Instant};

use super::control_session::Conn;
use super::ready::{NONE, READ, Readiness, ReadyEvent, WRITE, Watch};
use super::reaping::try_wait_pid;
use super::secret_rights::SecretDelivery;
use super::session::EdgeRefused;
use super::spawn::layout::Ingress as IngressSlot;
use super::telemetry::{self, Kind, Lease, Sinks};
use super::{above_launch_slots, spawn, wait_pid};
use crate::launch_settings::edge_kek_rights;
use hirsel_core_ids::launch::FIRST_INHERITED_FD;
use hirsel_core_net::ingress::{
    CONTROL_FD, EDGE_HTTP_FD, EDGE_HTTPS_FD, EDGE_QUIC_FD, INGRESS_ENV, IngressStart, RIGHTS_FD,
    ingress_designation,
};
use hirsel_core_net::secret_rights;

mod order;
pub(super) use order::Route;

const WITHDRAW: u8 = 2;
const FOUND: u8 = 3;
const ROUTES: u8 = 4;
const LINK: u8 = 5;
/// The longest delay before a lost ingress is started again.
const RESTART_MAX: Duration = Duration::from_secs(8);

/// What the ingress reports about one transfer, or the key it asks the host about.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Notice {
    Attached(u64),
    Refused(u64),
    FrontCapacity(u64, u64, u64),
    Withdrawn(u64),
    Ended(u64),
    /// No Place is live under this key while an exchange waits on it.
    Sought(String),
    /// The ingress's whole refused certificate row set, after it changed.
    RowsRefused(Vec<EdgeRefused>),
    /// The Front directory's answer to the Link order under this ticket: `00 00` Public,
    /// `00 01 ‖ registration` local, or one status byte.
    Linked(u64, Vec<u8>),
}

/// The rows of a refused-set frame after its count: each row's snapshot version, then its
/// name and reason, each a u32 length and UTF-8 bytes.
fn refused_rows(count: u64, mut rest: &[u8]) -> Option<Vec<EdgeRefused>> {
    fn take<'a>(rest: &mut &'a [u8], n: usize) -> Option<&'a [u8]> {
        let (head, tail) = rest.split_at_checked(n)?;
        *rest = tail;
        Some(head)
    }
    fn text(rest: &mut &[u8]) -> Option<String> {
        let n = u32::from_le_bytes(take(rest, 4)?.try_into().ok()?) as usize;
        String::from_utf8(take(rest, n)?.to_vec()).ok()
    }
    // Each row is at least its version and two lengths.
    if count > (rest.len() / 16) as u64 {
        return None;
    }
    let mut rows = Vec::with_capacity(count as usize);
    for _ in 0..count {
        let version = u64::from_le_bytes(take(&mut rest, 8)?.try_into().ok()?);
        let name = text(&mut rest)?;
        let reason = text(&mut rest)?;
        rows.push(EdgeRefused {
            name,
            version,
            reason,
        });
    }
    rest.is_empty().then_some(rows)
}

struct Running {
    secret_delivery: Option<SecretDelivery>,
    process: spawn::Spawned,
    exit: Watch,
    start: IngressStart,
    /// Readable until the ingress has answered its challenge.
    rights: Watch,
    confirmed: bool,
    control: Conn,
    _telemetry: Option<Lease>,
}

/// The host's shared public edge sockets: 80 (TCP) always, and 443 (TCP and UDP)
/// unless TLS ends upstream.
pub struct Edge {
    pub https: Option<TcpListener>,
    pub http: TcpListener,
    /// UDP on the 443 address, present exactly when `https` is.
    pub(crate) quic: Option<UdpSocket>,
}

pub(crate) struct Ingress {
    program: PathBuf,
    cwd: PathBuf,
    edge: Option<Edge>,
    keks: Vec<u32>,
    sinks: Option<Sinks>,
    waiters: u64,
    development: bool,
    running: Option<Running>,
    due: Option<Instant>,
    delay: Duration,
    next_transfer: u64,
    /// The latest edge routing table from the catalog host and its monotonic serial.
    routes: Option<(u64, Vec<u8>)>,
    next_routes_serial: u64,
    next_link: u64,
}

fn wrap_error(step: impl std::fmt::Display, error: io::Error) -> io::Error {
    io::Error::new(error.kind(), format!("{step}: {error}"))
}

fn describe_exit_status(status: ExitStatus) -> String {
    if let Some(code) = status.code() {
        format!("exited with status {code}")
    } else if let Some(signal) = status.signal() {
        format!("terminated by signal {signal}")
    } else {
        format!("ended ({status})")
    }
}

fn format_ingress_loss(
    pid: libc::pid_t,
    reason: &str,
    outcome: &str,
    restart_delay: Duration,
) -> String {
    format!(
        "hirsel launcher: ingress (pid {pid}) lost ({reason}; {outcome}); restarting in {}ms",
        restart_delay.as_millis()
    )
}

fn sealed_host_path(state: &Path) -> PathBuf {
    state.join("sealed").join("host")
}

fn edge_kek_path(state: &Path, generation: u32) -> PathBuf {
    state
        .join("sealed")
        .join("values")
        .join(format!("edge.{generation}"))
}

/// Resolve every configured `host.edge.kek` generation with concrete file path and step
/// diagnostics on failure. Returns an empty vector without touching `sealed/` when `keks`
/// is empty.
fn load_edge_kek_rights(keks: &[u32], state: &Path) -> io::Result<Vec<secret_rights::SecretRight>> {
    if keks.is_empty() {
        return Ok(Vec::new());
    }
    let host_path = sealed_host_path(state);
    // Check every configured KEK file first so a missing or unreadable `edge.<gen>`
    // always reports its exact path and provisioning instructions.
    for &generation in keks {
        let kek_path = edge_kek_path(state, generation);
        if let Err(error) = File::open(&kek_path) {
            let detail = if error.kind() == io::ErrorKind::NotFound {
                let host_hint = if !host_path.exists() {
                    format!(
                        " (host sealing store {} is also missing; initialize it with `hirsel secret init` first)",
                        host_path.display()
                    )
                } else {
                    String::new()
                };
                format!(
                    "edge KEK generation {generation} file {} is missing: {error}; \
                     provision it with `hirsel secret edge-key {generation} --recipient <HEX>` \
                     and `hirsel secret set edge.{generation} --encrypted`, \
                     or remove {generation} from host.edge.kek{host_hint}",
                    kek_path.display(),
                )
            } else {
                format!(
                    "open edge KEK generation {generation} file {}: {error}",
                    kek_path.display(),
                )
            };
            return Err(io::Error::new(error.kind(), detail));
        }
    }
    // Verify the host sealing store before unsealing individual KEKs so a missing,
    // unreadable, or refused host seal names `sealed/host` directly.
    if let Err(error) = File::open(&host_path) {
        let detail = if error.kind() == io::ErrorKind::NotFound {
            format!(
                "host sealing store {} is missing while loading host.edge.kek: {error}; \
                 initialize it with `hirsel secret init` or recover it with `hirsel secret recover`",
                host_path.display(),
            )
        } else {
            format!(
                "open host sealing store {} while loading host.edge.kek: {error}",
                host_path.display(),
            )
        };
        return Err(io::Error::new(error.kind(), detail));
    }
    crate::sealed_store::Vault::at(state)
        .host_status()
        .map_err(|error| {
            wrap_error(
                format!(
                    "open host sealing store {} while loading host.edge.kek",
                    host_path.display()
                ),
                error,
            )
        })?;
    let mut rights = Vec::with_capacity(keks.len());
    for &generation in keks {
        let kek_path = edge_kek_path(state, generation);
        let mut one = edge_kek_rights(&[generation], state).map_err(|error| {
            wrap_error(
                format!(
                    "unseal edge KEK generation {generation} from {}",
                    kek_path.display()
                ),
                error,
            )
        })?;
        rights.append(&mut one);
    }
    Ok(rights)
}

/// Validate at launcher startup that every configured `host.edge.kek` generation exists
/// and can be unsealed, failing fast before holding bound sockets in a restart loop.
pub(super) fn validate_edge_keks(keks: &[u32], state: &Path) -> io::Result<()> {
    load_edge_kek_rights(keks, state).map(drop)
}

/// `host.wake.waiters`'s default: the exchanges the Front holds for one key whose Place is
/// not yet registered.
pub(crate) const WAKE_WAITERS: u64 = 64;

/// `host.wake.waiters` from the host file: the default when unset, else 1 through 4096.
pub(crate) fn wake_waiters(
    settings: Option<&hirsel_config_schema::host_v1::WakeSettings>,
) -> Result<u64, String> {
    match settings.and_then(|wake| wake.waiters) {
        None => Ok(WAKE_WAITERS),
        Some(n @ 1..=4096) => Ok(n),
        Some(_) => Err("host.wake.waiters accepts 1 through 4096".into()),
    }
}

/// The ingress `program`'s command: its environment, its designation and
/// `host.wake.waiters`.
pub(super) fn command(program: &Path, https: Option<bool>, waiters: u64, dev: bool) -> Command {
    let mut command = crate::child_env::platform_command(program, dev);
    command.arg("ingress").arg(waiters.to_string());
    // SAFETY: getpid has no failure.
    let parent = unsafe { libc::getpid() };
    command.env(INGRESS_ENV, ingress_designation(parent, https));
    command
}

impl Ingress {
    /// The platform host image at `program`, started on the launcher's next turn.
    pub fn new(
        program: PathBuf,
        cwd: PathBuf,
        edge: Option<Edge>,
        keks: Vec<u32>,
        sinks: Option<Sinks>,
        waiters: u64,
        development: bool,
    ) -> Self {
        Self {
            program,
            cwd,
            edge,
            keks,
            sinks,
            waiters,
            development,
            running: None,
            due: Some(Instant::now()),
            delay: Duration::ZERO,
            next_transfer: 1,
            routes: None,
            next_routes_serial: 1,
            next_link: 1,
        }
    }

    pub(super) fn timeout(&self) -> Option<Duration> {
        self.due
            .map(|at| at.saturating_duration_since(Instant::now()))
    }

    /// The ingress has proved it is the child this launcher started.
    pub(super) fn ready(&self) -> bool {
        self.running.as_ref().is_some_and(|r| r.confirmed)
    }

    fn start(&mut self, poll: &Readiness) -> io::Result<()> {
        let (mut start, rights) = IngressStart::pair()
            .map_err(|error| wrap_error("create ingress rights socketpair", error))?;
        let (ours, theirs) = UnixStream::pair()
            .map_err(|error| wrap_error("create ingress control socketpair", error))?;
        let mut command = command(
            &self.program,
            self.edge.as_ref().map(|edge| edge.https.is_some()),
            self.waiters,
            self.development,
        );
        let null = File::options()
            .read(true)
            .open("/dev/null")
            .map_err(|error| wrap_error("open /dev/null for ingress stdin", error))?;
        let mut slots = vec![
            (
                above_launch_slots(null.as_raw_fd()).map_err(|error| {
                    wrap_error("duplicate /dev/null stdin descriptor (fd 0)", error)
                })?,
                IngressSlot::Stdin,
            ),
            (
                above_launch_slots(libc::STDOUT_FILENO).map_err(|error| {
                    wrap_error("duplicate ingress stdout descriptor (fd 1)", error)
                })?,
                IngressSlot::Stdout,
            ),
            (
                above_launch_slots(libc::STDERR_FILENO).map_err(|error| {
                    wrap_error("duplicate ingress stderr descriptor (fd 2)", error)
                })?,
                IngressSlot::Stderr,
            ),
            (
                above_launch_slots(rights.as_raw_fd()).map_err(|error| {
                    wrap_error(
                        format!("duplicate ingress rights descriptor (slot {RIGHTS_FD})"),
                        error,
                    )
                })?,
                IngressSlot::Rights,
            ),
            (
                above_launch_slots(theirs.as_raw_fd()).map_err(|error| {
                    wrap_error(
                        format!("duplicate ingress control descriptor (slot {CONTROL_FD})"),
                        error,
                    )
                })?,
                IngressSlot::Control,
            ),
        ];
        if let Some(edge) = &self.edge {
            if let Some(https) = &edge.https {
                slots.push((
                    above_launch_slots(https.as_raw_fd()).map_err(|error| {
                        wrap_error(
                            format!(
                                "duplicate edge HTTPS socket descriptor (slot {EDGE_HTTPS_FD})"
                            ),
                            error,
                        )
                    })?,
                    IngressSlot::Https,
                ));
            }
            slots.push((
                above_launch_slots(edge.http.as_raw_fd()).map_err(|error| {
                    wrap_error(
                        format!("duplicate edge HTTP socket descriptor (slot {EDGE_HTTP_FD})"),
                        error,
                    )
                })?,
                IngressSlot::Http,
            ));
            if let Some(quic) = &edge.quic {
                slots.push((
                    above_launch_slots(quic.as_raw_fd()).map_err(|error| {
                        wrap_error(
                            format!("duplicate edge QUIC socket descriptor (slot {EDGE_QUIC_FD})"),
                            error,
                        )
                    })?,
                    IngressSlot::Quic,
                ));
            }
        }
        let mut secret_delivery = if self.keks.is_empty() {
            None
        } else {
            let kek_rights = load_edge_kek_rights(&self.keks, &self.cwd)?;
            Some(
                SecretDelivery::prepare(
                    poll,
                    &mut command,
                    &mut slots,
                    IngressSlot::Secrets,
                    &kek_rights,
                )
                .map_err(|error| {
                    wrap_error(
                        format!("prepare ingress secret rights pipe (slot {FIRST_INHERITED_FD})"),
                        error,
                    )
                })?,
            )
        };
        let lease = telemetry::inherit(
            self.sinks.as_ref(),
            Kind::Ingress,
            IngressSlot::Telemetry,
            "",
            &mut command,
            &mut slots,
        )
        .map_err(|error| wrap_error("attach ingress telemetry sink", error))?;
        let process = spawn::start(&command, &self.cwd, slots, None, false).map_err(|error| {
            wrap_error(
                format!(
                    "spawn ingress binary {} in {}",
                    self.program.display(),
                    self.cwd.display()
                ),
                error,
            )
        })?;
        drop((rights, theirs));
        let kill = |process: &spawn::Spawned| {
            let _ = process.signal(libc::SIGKILL);
            let _ = wait_pid(process.pid());
        };
        let prepared = (|| {
            start.challenge(process.pid() as u32).map_err(|error| {
                wrap_error(
                    format!("send ingress challenge to pid {}", process.pid()),
                    error,
                )
            })?;
            if let Some(delivery) = &mut secret_delivery {
                delivery.watch.set(WRITE).map_err(|error| {
                    wrap_error("watch ingress secret rights pipe for write", error)
                })?;
            }
            let exit = poll.watch_exit(&process).map_err(|error| {
                wrap_error(
                    format!("watch ingress process exit (pid {})", process.pid()),
                    error,
                )
            })?;
            let rights = poll
                .watch(start.as_raw_fd(), READ)
                .map_err(|error| wrap_error("watch ingress rights socket for read", error))?;
            let mut control = Conn::new(poll, ours)
                .map_err(|error| wrap_error("initialize ingress control connection", error))?;
            control
                .watch()
                .map_err(|error| wrap_error("watch ingress control connection", error))?;
            Ok::<_, io::Error>((exit, rights, control))
        })();
        match prepared {
            Ok((exit, rights, control)) => {
                self.running = Some(Running {
                    secret_delivery,
                    process,
                    exit,
                    start,
                    rights,
                    confirmed: false,
                    control,
                    _telemetry: lease,
                });
                Ok(())
            }
            Err(error) => {
                kill(&process);
                Err(error)
            }
        }
    }

    /// Send the group's listener and the Front end of one serving child's stream, then
    /// order the attachment. The caller closes its copy of `front` after a success, so
    /// the Place sees the stream end when this ingress does. A `key` makes the group's
    /// Place reachable from every attached listener below `/place/<key>/`.
    pub(super) fn attach(
        &mut self,
        listener: Option<&TcpListener>,
        front: &UnixStream,
        generation: u64,
        sockets_max: u64,
        route: Route<'_>,
    ) -> io::Result<u64> {
        let Some(running) = self.running.as_mut().filter(|r| r.confirmed) else {
            return Err(io::ErrorKind::NotConnected.into());
        };
        let transfer = self.next_transfer;
        running.start.attach(transfer, listener, front)?;
        self.next_transfer += 1;
        running.order(&route.attach(transfer, generation, sockets_max));
        Ok(transfer)
    }

    /// Stop the transfer's Front from accepting. Its open exchanges finish.
    pub(super) fn withdraw(&mut self, transfer: u64) {
        if let Some(running) = &mut self.running {
            let mut order = vec![WITHDRAW];
            order.extend_from_slice(&transfer.to_le_bytes());
            running.order(&order);
        }
    }

    /// The host's answer about a key the ingress sought: 1 no Place is registered under
    /// it, 2 the Place cannot be woken, 3 the Place is waking.
    pub(super) fn found(&mut self, key: &str, finding: u64) {
        if let Some(running) = self.running.as_mut().filter(|r| r.confirmed) {
            let mut order = vec![FOUND];
            order.extend_from_slice(&finding.to_le_bytes());
            order.extend_from_slice(key.as_bytes());
            running.order(&order);
        }
    }

    /// Order `Link(5, ticket, end_ns, key)`: the directory's answer for a same-host link to
    /// `key`'s holder, which a cold key waits for until `end_ns`. Returns the ticket its
    /// Linked notice names, or None when no confirmed ingress takes orders.
    pub(super) fn link(&mut self, end_ns: u64, key: &[u8]) -> Option<u64> {
        let running = self.running.as_mut().filter(|r| r.confirmed)?;
        let ticket = self.next_link;
        self.next_link += 1;
        let mut order = Vec::with_capacity(17 + key.len());
        order.push(LINK);
        order.extend_from_slice(&ticket.to_le_bytes());
        order.extend_from_slice(&end_ns.to_le_bytes());
        order.extend_from_slice(key);
        running.order(&order);
        Some(ticket)
    }

    /// Keep the catalog's latest edge routing table under a raised serial and order
    /// `Routes(4, serial, table)` to a running ingress.
    pub(super) fn set_routes(&mut self, table: Vec<u8>) {
        let serial = self.next_routes_serial;
        self.next_routes_serial += 1;
        if let Some(running) = self.running.as_mut().filter(|r| r.confirmed) {
            running.routes(serial, &table);
        }
        self.routes = Some((serial, table));
    }

    /// One launcher turn. Returns true when the ingress was lost on this turn: every
    /// transfer it held is gone, and a new ingress is due.
    pub(super) fn turn(
        &mut self,
        poll: &Readiness,
        events: &[ReadyEvent],
        notices: &mut Vec<Notice>,
    ) -> io::Result<bool> {
        let mut loss_reason: Option<String> = None;
        let mut set_lost = |reason: String| {
            if loss_reason.is_none() {
                loss_reason = Some(reason);
            }
        };
        if let Some(running) = &mut self.running {
            if let Some(delivery) = running.secret_delivery.as_mut()
                && delivery.watch.fired(events)
            {
                match delivery.send() {
                    Ok(false) => {}
                    Ok(true) => running.secret_delivery = None,
                    Err(error) => {
                        eprintln!("hirsel launcher: cannot deliver ingress secret rights: {error}");
                        running.secret_delivery = None;
                        set_lost(format!("secret rights delivery failed: {error}"));
                    }
                }
            }
            if !running.confirmed && running.rights.fired(events) {
                match running.start.confirm() {
                    Ok(()) => {
                        running.confirmed = true;
                        running.rights.set(NONE)?;
                        self.delay = Duration::ZERO;
                        if let Some((serial, table)) = &self.routes {
                            running.routes(*serial, table);
                        }
                    }
                    Err(error) if error.kind() == io::ErrorKind::WouldBlock => {}
                    Err(error) => set_lost(format!("rights confirmation failed: {error}")),
                }
            }
            running.control.flush();
            running.control.fill();
            while let Some(frame) = running.control.frame() {
                let word = frame
                    .get(1..9)
                    .map(|word| u64::from_le_bytes(word.try_into().unwrap()));
                let rest = frame.get(9..).unwrap_or_default();
                match (frame.first(), word, rest.is_empty()) {
                    (Some(1), Some(transfer), true) => notices.push(Notice::Attached(transfer)),
                    (Some(2), Some(transfer), true) => notices.push(Notice::Refused(transfer)),
                    (Some(6), Some(transfer), _) if rest.len() == 16 => {
                        let requested = u64::from_le_bytes(rest[..8].try_into().unwrap());
                        let available = u64::from_le_bytes(rest[8..].try_into().unwrap());
                        notices.push(Notice::FrontCapacity(transfer, requested, available));
                    }
                    (Some(3), Some(transfer), true) => notices.push(Notice::Withdrawn(transfer)),
                    (Some(4), Some(transfer), true) => notices.push(Notice::Ended(transfer)),
                    (Some(5), Some(0), false) => match std::str::from_utf8(rest) {
                        Ok(key) => notices.push(Notice::Sought(key.to_owned())),
                        Err(_) => set_lost("invalid UTF-8 in Sought frame from ingress".into()),
                    },
                    (Some(8), Some(ticket), false) => {
                        notices.push(Notice::Linked(ticket, rest.to_vec()))
                    }
                    (Some(7), Some(count), _) => match refused_rows(count, rest) {
                        Some(rows) => notices.push(Notice::RowsRefused(rows)),
                        None => set_lost("invalid refused rows frame from ingress".into()),
                    },
                    _ => set_lost(format!(
                        "invalid control frame (tag={:?}, len={})",
                        frame.first(),
                        frame.len()
                    )),
                }
            }
            if running.exit.fired(events) {
                set_lost("process exited".into());
            } else if running.control.closed {
                set_lost("control stream closed".into());
            }
            if loss_reason.is_none() {
                running.control.watch()?;
            }
        }
        let lost = loss_reason.is_some();
        if let Some(reason) = loss_reason {
            let running = self.running.take().expect("checked above");
            let Running {
                process,
                exit,
                rights,
                control,
                ..
            } = running;
            let pid = process.pid();
            drop((exit, rights, control));
            let outcome = match try_wait_pid(pid) {
                Ok(Some(status)) => describe_exit_status(status),
                Ok(None) => {
                    let _ = process.signal(libc::SIGKILL);
                    match wait_pid(pid) {
                        Ok(status) => format!("sent SIGKILL ({})", describe_exit_status(status)),
                        Err(error) => format!("sent SIGKILL (waitpid failed: {error})"),
                    }
                }
                Err(error) => {
                    let _ = process.signal(libc::SIGKILL);
                    match wait_pid(pid) {
                        Ok(status) => format!(
                            "waitpid check failed ({error}); sent SIGKILL ({})",
                            describe_exit_status(status)
                        ),
                        Err(_) => format!("waitpid failed ({error}); sent SIGKILL"),
                    }
                }
            };
            let restart_delay = self.delay;
            eprintln!(
                "{}",
                format_ingress_loss(pid, &reason, &outcome, restart_delay)
            );
            self.due = Some(Instant::now() + restart_delay);
            self.delay = (self.delay * 2).clamp(Duration::from_millis(250), RESTART_MAX);
        }
        if self.running.is_none() && self.due.is_some_and(|at| at <= Instant::now()) {
            self.due = None;
            if let Err(error) = self.start(poll) {
                eprintln!("hirsel launcher: cannot start the ingress: {error}");
                self.delay = (self.delay * 2).clamp(Duration::from_millis(250), RESTART_MAX);
                self.due = Some(Instant::now() + self.delay);
            }
        }
        Ok(lost)
    }
}

impl Running {
    fn routes(&mut self, serial: u64, table: &[u8]) {
        let mut order = Vec::with_capacity(9 + table.len());
        order.push(ROUTES);
        order.extend_from_slice(&serial.to_le_bytes());
        order.extend_from_slice(table);
        self.order(&order);
    }

    fn order(&mut self, body: &[u8]) {
        self.control
            .output
            .extend_from_slice(&(body.len() as u32).to_le_bytes());
        self.control.output.extend_from_slice(body);
        self.control.flush();
        let _ = self.control.watch();
    }
}

impl Drop for Ingress {
    fn drop(&mut self) {
        if let Some(running) = self.running.take() {
            let _ = running.process.signal(libc::SIGKILL);
            let _ = wait_pid(running.process.pid());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn ingress_start_wraps_missing_edge_kek_with_path_and_remediation() {
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path();
        let poll = Readiness::new().unwrap();
        let mut ingress = Ingress::new(
            PathBuf::from("/bin/true"),
            state.to_path_buf(),
            None,
            vec![1],
            None,
            WAKE_WAITERS,
            false,
        );
        let error = ingress.start(&poll).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::NotFound);
        let message = error.to_string();
        let expected_path = edge_kek_path(state, 1);
        assert!(
            message.contains(&expected_path.display().to_string()),
            "expected missing KEK path {} in error: {message}",
            expected_path.display()
        );
        assert!(
            message.contains("edge KEK generation 1"),
            "expected generation context in error: {message}"
        );
        assert!(
            message.contains("hirsel secret set edge.1 --encrypted"),
            "expected provisioning guidance in error: {message}"
        );
        assert!(
            message.contains("host.edge.kek"),
            "expected host.edge.kek guidance in error: {message}"
        );
    }

    #[test]
    fn ingress_start_wraps_missing_host_seal_with_concrete_path() {
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path();
        let kek_path = edge_kek_path(state, 1);
        fs::create_dir_all(kek_path.parent().unwrap()).unwrap();
        fs::write(&kek_path, b"{}").unwrap();

        let poll = Readiness::new().unwrap();
        let mut ingress = Ingress::new(
            PathBuf::from("/bin/true"),
            state.to_path_buf(),
            None,
            vec![1],
            None,
            WAKE_WAITERS,
            false,
        );
        let error = ingress.start(&poll).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::NotFound);
        let message = error.to_string();
        let expected_host = sealed_host_path(state);
        assert!(
            message.contains(&expected_host.display().to_string()),
            "expected sealed host path {} in error: {message}",
            expected_host.display()
        );
        assert!(
            message.contains("host sealing store"),
            "expected host sealing store step in error: {message}"
        );
    }

    #[test]
    fn ingress_start_wraps_missing_binary_and_missing_cwd_with_paths() {
        let dir = tempfile::tempdir().unwrap();
        let poll = Readiness::new().unwrap();

        let missing_bin = dir.path().join("no-such-ingress-binary");
        let mut ingress = Ingress::new(
            missing_bin.clone(),
            dir.path().to_path_buf(),
            None,
            Vec::new(),
            None,
            WAKE_WAITERS,
            false,
        );
        let error = ingress.start(&poll).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::NotFound);
        let message = error.to_string();
        assert!(
            message.contains("spawn ingress binary")
                && message.contains(&missing_bin.display().to_string())
                && message.contains(&dir.path().display().to_string()),
            "expected binary and cwd path context in error: {message}"
        );

        let missing_cwd = dir.path().join("no-such-cwd");
        let mut ingress = Ingress::new(
            PathBuf::from("/bin/true"),
            missing_cwd.clone(),
            None,
            Vec::new(),
            None,
            WAKE_WAITERS,
            false,
        );
        let error = ingress.start(&poll).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::NotFound);
        let message = error.to_string();
        assert!(
            message.contains("spawn ingress binary")
                && message.contains(&missing_cwd.display().to_string()),
            "expected missing cwd path context in error: {message}"
        );
    }

    #[test]
    fn validate_edge_keks_accepts_empty_and_valid_and_rejects_missing_or_corrupt() {
        const TEST: &str = "launcher::ingress::tests::validate_edge_keks_accepts_empty_and_valid_and_rejects_missing_or_corrupt";
        if std::env::var_os("HIRSEL_TEST_INGRESS_KEK_VALIDATE").is_none() {
            let config = tempfile::tempdir().unwrap();
            let mut child = hirsel_test_platform::process::command();
            child
                .env("HIRSEL_TEST_INGRESS_KEK_VALIDATE", "1")
                .env("XDG_CONFIG_HOME", config.path());
            hirsel_test_platform::process::run_exactly(child, TEST);
            return;
        }

        let dir = tempfile::tempdir().unwrap();
        let state = dir.path();

        // Empty `edge.kek: []` must succeed even when no sealed store exists.
        validate_edge_keks(&[], state).unwrap();

        // Missing KEK generation fails fast naming the exact missing KEK path.
        let missing = validate_edge_keks(&[1], state).unwrap_err();
        assert_eq!(missing.kind(), io::ErrorKind::NotFound);
        assert!(
            missing
                .to_string()
                .contains(&edge_kek_path(state, 1).display().to_string()),
            "missing path absent: {missing}"
        );

        // Provision a real sealed vault with generation 1.
        let vault = crate::sealed_store::Vault::at(state);
        vault
            .init(hirsel_core_net::host_envelope::public(&[41; 32]).unwrap())
            .unwrap();
        let recipient = vault.recipient().unwrap();
        let ciphertext = crate::sealed_store::encrypt("edge.1", 1, &recipient, &[7; 32]).unwrap();
        vault.install("edge.1", &ciphertext, false).unwrap();

        // Valid single KEK succeeds.
        validate_edge_keks(&[1], state).unwrap();

        // Second missing generation names generation 2 specifically.
        let missing_second = validate_edge_keks(&[1, 2], state).unwrap_err();
        assert_eq!(missing_second.kind(), io::ErrorKind::NotFound);
        let msg = missing_second.to_string();
        assert!(
            msg.contains(&edge_kek_path(state, 2).display().to_string()),
            "expected edge.2 path in error: {msg}"
        );

        // Corrupt KEK payload fails with unseal step and exact KEK path.
        fs::write(edge_kek_path(state, 1), b"not-valid-json").unwrap();
        let corrupt = validate_edge_keks(&[1], state).unwrap_err();
        assert_eq!(corrupt.kind(), io::ErrorKind::PermissionDenied);
        let msg = corrupt.to_string();
        assert!(
            msg.contains("unseal edge KEK generation 1")
                && msg.contains(&edge_kek_path(state, 1).display().to_string()),
            "expected unseal step and edge.1 path in error: {msg}"
        );
    }

    #[test]
    fn ingress_loss_formats_exit_status_and_sigkill_reasons() {
        use std::io::Write;

        let exited = format_ingress_loss(
            4242,
            "process exited",
            &describe_exit_status(ExitStatus::from_raw(75 << 8)),
            Duration::from_millis(250),
        );
        assert!(
            exited.contains("pid 4242")
                && exited.contains("process exited")
                && exited.contains("exited with status 75")
                && exited.contains("restarting in 250ms"),
            "unexpected exit loss log: {exited}"
        );

        let killed = format_ingress_loss(
            4243,
            "control stream closed",
            &format!(
                "sent SIGKILL ({})",
                describe_exit_status(ExitStatus::from_raw(libc::SIGKILL))
            ),
            Duration::from_millis(500),
        );
        assert!(
            killed.contains("pid 4243")
                && killed.contains("control stream closed")
                && killed.contains("sent SIGKILL (terminated by signal 9)")
                && killed.contains("restarting in 500ms"),
            "unexpected sigkill loss log: {killed}"
        );

        // Live child exiting with status 75 is detected and reaped cleanly via `Ingress::turn`.
        let dir = tempfile::tempdir().unwrap();
        let helper = dir.path().join("exit75.sh");
        fs::write(
            &helper,
            format!("#!/bin/sh\nread -r _ <&{CONTROL_FD} || exit 1\nexit 75\n"),
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&helper, fs::Permissions::from_mode(0o755)).unwrap();
        }
        let poll = Readiness::new().unwrap();
        let mut ingress = Ingress::new(
            helper,
            dir.path().to_path_buf(),
            None,
            Vec::new(),
            None,
            WAKE_WAITERS,
            false,
        );
        let mut notices = Vec::new();
        assert!(!ingress.turn(&poll, &[], &mut notices).unwrap());
        let running = ingress.running.as_mut().expect("ingress child must start");
        running.control.stream.write_all(b"exit\n").unwrap();
        let mut events = [ReadyEvent::EMPTY; 8];
        let mut lost = false;
        for _ in 0..10 {
            let count = poll
                .wait(Some(Duration::from_secs(2)), &mut events)
                .unwrap();
            if ingress.turn(&poll, &events[..count], &mut notices).unwrap() {
                lost = true;
                break;
            }
        }
        assert!(lost, "exiting ingress child must be reported as lost");
        assert!(
            ingress.delay >= Duration::from_millis(250),
            "restart backoff must advance after ingress loss"
        );
    }
}
