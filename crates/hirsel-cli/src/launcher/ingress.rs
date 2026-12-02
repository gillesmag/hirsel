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
use std::path::PathBuf;
use std::process::Command;
use std::time::{Duration, Instant};

use super::control_session::Conn;
use super::ready::{NONE, READ, Readiness, ReadyEvent, WRITE, Watch};
use super::secret_rights::SecretDelivery;
use super::telemetry::{self, Kind, Lease, Sinks};
use super::{above_launch_slots, spawn, wait_pid};
use crate::launch_settings::{KekSource, edge_kek_rights};
use hirsel_core_ids::launch::FIRST_INHERITED_FD;
use hirsel_core_net::ingress::{
    CONTROL_FD, EDGE_HTTP_FD, EDGE_HTTPS_FD, EDGE_QUIC_FD, INGRESS_ENV, IngressStart, RIGHTS_FD,
    ingress_designation,
};
use hirsel_core_net::secret_rights;

const ATTACH: u8 = 1;
const WITHDRAW: u8 = 2;
const FOUND: u8 = 3;
const ROUTES: u8 = 4;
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
pub(crate) struct Edge {
    pub(crate) https: Option<TcpListener>,
    pub(crate) http: TcpListener,
    /// UDP on the 443 address, present exactly when `https` is.
    pub(crate) quic: Option<UdpSocket>,
}

pub(crate) struct Ingress {
    program: PathBuf,
    cwd: PathBuf,
    edge: Option<Edge>,
    keks: Vec<KekSource>,
    sinks: Option<Sinks>,
    running: Option<Running>,
    due: Option<Instant>,
    delay: Duration,
    next_transfer: u64,
    /// The latest edge routing table from the catalog host and its monotonic serial.
    routes: Option<(u64, Vec<u8>)>,
    next_routes_serial: u64,
}

impl Ingress {
    /// The platform host image at `program`, started on the launcher's next turn.
    pub(crate) fn new(
        program: PathBuf,
        cwd: PathBuf,
        edge: Option<Edge>,
        keks: Vec<KekSource>,
        sinks: Option<Sinks>,
    ) -> Self {
        Self {
            program,
            cwd,
            edge,
            keks,
            sinks,
            running: None,
            due: Some(Instant::now()),
            delay: Duration::ZERO,
            next_transfer: 1,
            routes: None,
            next_routes_serial: 1,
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
        let (mut start, rights) = IngressStart::pair()?;
        let (ours, theirs) = UnixStream::pair()?;
        let mut command = Command::new(&self.program);
        command.arg("ingress");
        // SAFETY: getpid has no failure.
        let parent = unsafe { libc::getpid() };
        command.env(
            INGRESS_ENV,
            ingress_designation(parent, self.edge.as_ref().map(|edge| edge.https.is_some())),
        );
        command.env_remove(super::bootstrap::OPERATOR_ENV);
        command.env_remove(secret_rights::SECRET_RIGHTS_ENV);
        spawn::clear_activation(&mut command);
        let null = File::options().read(true).open("/dev/null")?;
        let mut slots = vec![
            (above_launch_slots(null.as_raw_fd())?, 0),
            (above_launch_slots(libc::STDOUT_FILENO)?, 1),
            (above_launch_slots(libc::STDERR_FILENO)?, 2),
            (above_launch_slots(rights.as_raw_fd())?, RIGHTS_FD),
            (above_launch_slots(theirs.as_raw_fd())?, CONTROL_FD),
        ];
        if let Some(edge) = &self.edge {
            if let Some(https) = &edge.https {
                slots.push((above_launch_slots(https.as_raw_fd())?, EDGE_HTTPS_FD));
            }
            slots.push((above_launch_slots(edge.http.as_raw_fd())?, EDGE_HTTP_FD));
            if let Some(quic) = &edge.quic {
                slots.push((above_launch_slots(quic.as_raw_fd())?, EDGE_QUIC_FD));
            }
        }
        let mut secret_delivery = if self.keks.is_empty() {
            None
        } else {
            Some(SecretDelivery::prepare(
                poll,
                &mut command,
                &mut slots,
                FIRST_INHERITED_FD,
                &edge_kek_rights(&self.keks)?,
            )?)
        };
        let lease = telemetry::inherit(
            self.sinks.as_ref(),
            Kind::Ingress,
            "",
            &mut command,
            &mut slots,
        )?;
        let process = spawn::start(&command, &self.cwd, slots, None, false)?;
        drop((rights, theirs));
        let kill = |process: &spawn::Spawned| {
            let _ = process.signal(libc::SIGKILL);
            let _ = wait_pid(process.pid());
        };
        let prepared = (|| {
            start.challenge(process.pid() as u32)?;
            if let Some(delivery) = &mut secret_delivery {
                delivery.watch.set(WRITE)?;
            }
            let exit = poll.watch_exit(&process)?;
            let mut rights = poll.watch(start.as_raw_fd());
            rights.set(READ)?;
            let mut control = Conn::new(poll, ours)?;
            control.watch()?;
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
        key: Option<&str>,
    ) -> io::Result<u64> {
        let Some(running) = self.running.as_mut().filter(|r| r.confirmed) else {
            return Err(io::ErrorKind::NotConnected.into());
        };
        let transfer = self.next_transfer;
        running.start.attach(transfer, listener, front)?;
        self.next_transfer += 1;
        let mut order = vec![ATTACH];
        for word in [transfer, generation, sockets_max] {
            order.extend_from_slice(&word.to_le_bytes());
        }
        order.extend_from_slice(key.unwrap_or_default().as_bytes());
        running.order(&order);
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
        let mut lost = false;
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
                        lost = true;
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
                    Err(_) => lost = true,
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
                        Err(_) => lost = true,
                    },
                    _ => lost = true,
                }
            }
            lost |= running.control.closed || running.exit.fired(events);
            if !lost {
                running.control.watch()?;
            }
        }
        if lost {
            let running = self.running.take().expect("checked above");
            let Running {
                process,
                exit,
                rights,
                control,
                ..
            } = running;
            drop((exit, rights, control));
            let _ = process.signal(libc::SIGKILL);
            let _ = wait_pid(process.pid());
            self.due = Some(Instant::now() + self.delay);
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
