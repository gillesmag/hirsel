//! The launcher's Telemetry Unit (docs/spec/launch.md "The Telemetry Unit"). The launcher
//! derives the Unit's grants from `host.telemetry`, builds the installation's own
//! `telemetry` package with them, makes a sink region for each process it starts that
//! gets one, and transfers every live region to the Unit, which it starts and restarts
//! as it does the ingress.
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::fs::File;
use std::io;
use std::net::{Ipv4Addr, Ipv6Addr};
use std::os::fd::{AsFd, AsRawFd, OwnedFd, RawFd};
use std::os::unix::net::UnixStream;
use std::os::unix::process::ExitStatusExt;
use std::path::PathBuf;
use std::process::Command;
use std::rc::Rc;
use std::time::{Duration, Instant};

use super::control_session::Conn;
use super::ready::{NONE, READ, Readiness, ReadyEvent, Watch};
use super::session::Event;
use super::spawn::layout::Telemetry;
use super::{above_launch_slots, spawn, wait_pid};
use hirsel_config_schema::host_v1::TelemetrySettings;
use hirsel_core_ids::launch::{INGRESS_TELEMETRY_SINK_FD, TELEMETRY_SINK_ENV, TELEMETRY_SINK_FD};
use hirsel_core_net::ingress::{IngressStart, TELEMETRY_ENV, ingress_designation};
use hirsel_rt_kernel::telemetry::{Config, Mapping};

const ATTACH: u8 = 1;
const DETACH: u8 = 2;
const UNFUNDED: u8 = 3;
/// The longest delay before a lost Unit is started again.
const RESTART_MAX: Duration = Duration::from_secs(8);
/// The Unit's exit status for settings it refuses: it is not started again.
const REFUSED_SETTINGS: i32 = 64;

/// The process a region belongs to, as `Attach` names it.
#[derive(Clone, Copy)]
pub(super) enum Kind {
    PackHost = 1,
    Dedicated = 2,
    Ingress = 3,
    CatalogHost = 4,
}

/// What the launcher derives from `host.telemetry` at host start.
pub(super) struct Plan {
    sealed: Option<super::sealed::Entry>,
    geometry: Config,
    region_bytes: u64,
    /// `memory_bytes` less the Unit's batch: what every live region may take.
    allowance: u64,
    /// The compiler's arguments, without the output.
    build: Vec<String>,
    /// The Unit's arguments: endpoint, header, `batch_bytes`, `interval_ms`.
    args: Vec<String>,
}

/// The `Net` rules and the TLS peer name an endpoint `SCHEME://HOST[:PORT]` derives.
pub(super) fn endpoint_grant(
    setting: &str,
    endpoint: &str,
) -> Result<(String, bool, String), String> {
    let refused =
        || format!("{setting} {endpoint:?} is not http://HOST[:PORT] or https://HOST[:PORT]");
    let (tls, rest) = match (
        endpoint.strip_prefix("https://"),
        endpoint.strip_prefix("http://"),
    ) {
        (Some(rest), _) => (true, rest),
        (_, Some(rest)) => (false, rest),
        _ => return Err(refused()),
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let (host, port) = match authority.strip_prefix('[') {
        Some(literal) => {
            let (host, after) = literal.split_once(']').ok_or_else(refused)?;
            (host, Some(after).filter(|a| !a.is_empty()))
        }
        None => match authority.rsplit_once(':') {
            Some((host, port)) => (host, Some(port)),
            None => (authority, None),
        },
    };
    let port = match port {
        None => {
            if tls {
                443
            } else {
                80
            }
        }
        Some(port) => port
            .strip_prefix(':')
            .unwrap_or(port)
            .parse::<u16>()
            .ok()
            .filter(|&p| p != 0)
            .ok_or_else(refused)?,
    };
    let connect = if authority.starts_with('[') {
        host.parse::<Ipv6Addr>().map_err(|_| refused())?;
        format!("Connect {host}/128 {port}-{port}")
    } else if host.parse::<Ipv4Addr>().is_ok() {
        format!("Connect {host}/32 {port}-{port}")
    } else if !host.is_empty()
        && host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'.')
    {
        format!("Resolve {host};Connect 0.0.0.0/0 {port}-{port};Connect ::/0 {port}-{port}")
    } else {
        return Err(refused());
    };
    let rules = if tls {
        format!("{connect};Tls {host} {port}-{port} System")
    } else {
        connect
    };
    Ok((rules, tls, host.to_owned()))
}

impl Plan {
    /// The plan of `settings`, or none when no endpoint is assigned. A refusal is the
    /// host start's (SET-3).
    pub(super) fn resolve(settings: &TelemetrySettings) -> Result<Option<Self>, String> {
        let Some(endpoint) = &settings.endpoint else {
            return Ok(None);
        };
        let (rules, tls, host) = endpoint_grant("host.telemetry.endpoint", endpoint)?;
        let header = settings.header.as_deref().unwrap_or("authorization");
        if header.is_empty() {
            return Err("host.telemetry.header is empty".into());
        }
        let range = |name: &str| format!("host.telemetry.{name} is out of range");
        let ring_bytes = settings.ring_bytes.unwrap_or(65_536);
        if ring_bytes < 4096 {
            return Err(range("ring_bytes"));
        }
        let open_spans = settings.open_spans.unwrap_or(256);
        if open_spans == 0 {
            return Err(range("open_spans"));
        }
        let cells = settings.cells.unwrap_or(64);
        if cells == 0 {
            return Err(range("cells"));
        }
        let batch_bytes = settings.batch_bytes.unwrap_or(1_048_576);
        if batch_bytes < 65_536 {
            return Err(range("batch_bytes"));
        }
        let interval_ms = settings.interval_ms.unwrap_or(10_000);
        if interval_ms == 0 {
            return Err(range("interval_ms"));
        }
        let geometry = Config {
            units: settings.unit_sinks.unwrap_or(64),
            tied: settings.tied_sinks.unwrap_or(16),
            ring_bytes,
            open_spans,
            counters: cells,
            histograms: cells,
        };
        let region_bytes = geometry.region_bytes().ok_or_else(|| range("ring_bytes"))?;
        let memory_bytes = settings.memory_bytes.unwrap_or(268_435_456);
        let allowance = memory_bytes
            .checked_sub(batch_bytes)
            .filter(|&left| left >= region_bytes)
            .ok_or_else(|| {
                format!(
                    "host.telemetry.memory_bytes {memory_bytes} does not fund one region of \
                     {region_bytes} bytes and the batch of {batch_bytes} bytes"
                )
            })?;
        let mut grants = vec![
            "Clock".to_owned(),
            "Tasks".to_owned(),
            format!("Net={rules}"),
        ];
        let mut sealed = None;
        let entry = match &settings.credential {
            Some(_) if !tls => {
                return Err("host.telemetry.credential requires an https endpoint".into());
            }
            Some(source) => {
                let spec = format!("Secret:key={source} to {host}");
                let grant = hirsel_core_net::SecretGrant::parse(&spec)
                    .map_err(|error| error.to_string())?;
                if let Some(hirsel_core_net::SecretSource::Sealed(name)) =
                    hirsel_core_net::SecretSource::parse(source)
                {
                    if crate::sealed_store::is_host_reserved(name) {
                        return Err(format!(
                            "host.telemetry.credential cannot use host-reserved sealed secret `{name}`"
                        )
                        .into());
                    }
                    sealed = Some(super::sealed::Entry::secret(0, name, grant.policy));
                }
                grants.push(spec);
                "main_keyed"
            }
            None => "main",
        };
        let mut build = vec![
            "build".to_owned(),
            "telemetry@1".to_owned(),
            "--entry".to_owned(),
            format!("telemetry@1/exporter/{entry}"),
        ];
        for grant in grants {
            build.extend(["--grant".to_owned(), grant]);
        }
        Ok(Some(Self {
            sealed,
            geometry,
            region_bytes,
            allowance,
            build,
            args: vec![
                endpoint.clone(),
                header.to_owned(),
                batch_bytes.to_string(),
                interval_ms.to_string(),
            ],
        }))
    }
}

struct Region {
    fd: OwnedFd,
    kind: Kind,
    name: String,
    /// Its process has not ended.
    live: bool,
    /// The transfer the running Unit holds it under.
    transfer: Option<u64>,
    refused: bool,
    detaching: bool,
}

struct Regions {
    geometry: Config,
    bytes: u64,
    allowance: u64,
    charged: u64,
    /// Processes started with no region.
    unfunded: u64,
    next: u64,
    regions: BTreeMap<u64, Region>,
}

/// The host's sink regions, shared by every place that starts a process.
#[derive(Clone)]
pub(super) struct Sinks(Rc<RefCell<Regions>>);

/// A process's hold on its region: dropped when the process has ended.
pub(super) struct Lease {
    sinks: Sinks,
    id: u64,
}

impl Drop for Lease {
    fn drop(&mut self) {
        let mut regions = self.sinks.0.borrow_mut();
        let Some(region) = regions.regions.get_mut(&self.id) else {
            return;
        };
        region.live = false;
        if region.transfer.is_none() {
            regions.release(self.id);
        }
    }
}

impl Regions {
    fn release(&mut self, id: u64) {
        if self.regions.remove(&id).is_some() {
            self.charged -= self.bytes;
        }
    }
}

impl Sinks {
    fn new(plan: &Plan) -> Self {
        Self(Rc::new(RefCell::new(Regions {
            geometry: plan.geometry,
            bytes: plan.region_bytes,
            allowance: plan.allowance,
            charged: 0,
            unfunded: 0,
            next: 1,
            regions: BTreeMap::new(),
        })))
    }

    /// A charged region for a process of `kind`, or none when it does not fit.
    fn make(&self, kind: Kind, name: &str) -> Option<(u64, RawFd)> {
        let mut regions = self.0.borrow_mut();
        let made = (regions.charged + regions.bytes <= regions.allowance)
            .then(|| Mapping::create(regions.geometry))
            .and_then(|made| {
                made.inspect_err(|error| {
                    eprintln!("hirsel launcher: cannot make a telemetry sink region: {error}");
                })
                .ok()
            });
        let Some(fd) = made else {
            regions.unfunded += 1;
            return None;
        };
        let id = regions.next;
        regions.next += 1;
        regions.charged += regions.bytes;
        let raw = fd.as_raw_fd();
        regions.regions.insert(
            id,
            Region {
                fd,
                kind,
                name: name.to_owned(),
                live: true,
                transfer: None,
                refused: false,
                detaching: false,
            },
        );
        Some((id, raw))
    }
}

/// Give the process `command` starts its region on [`TELEMETRY_SINK_FD`] (the ingress on
/// [`INGRESS_TELEMETRY_SINK_FD`]), when the host
/// has telemetry and the region fits. Never refuses the start for telemetry.
pub(super) fn inherit<D: super::spawn::layout::Destination>(
    sinks: Option<&Sinks>,
    kind: Kind,
    slot: D,
    name: &str,
    command: &mut Command,
    slots: &mut Vec<(OwnedFd, D)>,
) -> io::Result<Option<Lease>> {
    command.env_remove(TELEMETRY_SINK_ENV);
    let Some((id, fd)) = sinks.and_then(|sinks| sinks.make(kind, name)) else {
        return Ok(None);
    };
    let lease = Lease {
        sinks: sinks.expect("made above").clone(),
        id,
    };
    slots.push((above_launch_slots(fd)?, slot));
    command.env(
        TELEMETRY_SINK_ENV,
        format!("{}:{}", std::process::id(), slot.number()),
    );
    Ok(Some(lease))
}

struct Building {
    process: spawn::Spawned,
    exit: Watch,
    part: PathBuf,
}

struct Running {
    secret_delivery: Option<super::secret_rights::SecretDelivery>,
    process: spawn::Spawned,
    exit: Watch,
    start: IngressStart,
    /// Readable until the Unit has answered its challenge.
    rights: Watch,
    confirmed: bool,
    control: Conn,
    /// The count of processes started with no region the Unit was last sent.
    unfunded: u64,
}

pub(super) struct Unit {
    plan: Plan,
    compiler: PathBuf,
    cwd: PathBuf,
    /// The content-addressed image the build writes.
    image: PathBuf,
    sinks: Sinks,
    building: Option<Building>,
    running: Option<Running>,
    due: Option<Instant>,
    delay: Duration,
    stopped: Option<StopReason>,
    next_transfer: u64,
}

enum StopReason {
    BuildFailed,
    RefusedSettings,
}

/// The telemetry image `image`'s command: a helper's environment and its designation.
pub(super) fn command(image: &std::path::Path) -> Command {
    let mut command = crate::child_env::command(image, crate::child_env::Kind::Helper);
    command.env(
        TELEMETRY_ENV,
        ingress_designation(std::process::id() as i32, None),
    );
    command
}

impl Unit {
    /// The Unit of `plan`, built with `compiler` and run in `cwd` (the state directory)
    /// from the launcher's next turn.
    pub(super) fn new(
        identity: hirsel_core_ids::CompilerIdentity,
        plan: Plan,
        compiler: PathBuf,
        cwd: PathBuf,
    ) -> Self {
        let mut key = ring::digest::Context::new(&ring::digest::SHA256);
        key.update(&identity.0.0);
        for word in &plan.build {
            key.update(&(word.len() as u64).to_le_bytes());
            key.update(word.as_bytes());
        }
        let key = hirsel_core_ids::hex::encode(key.finish().as_ref());
        let sinks = Sinks::new(&plan);
        Self {
            image: cwd.join("telemetry").join(key),
            plan,
            compiler,
            cwd,
            sinks,
            building: None,
            running: None,
            due: Some(Instant::now()),
            delay: Duration::ZERO,
            stopped: None,
            next_transfer: 1,
        }
    }

    pub(super) fn sinks(&self) -> Sinks {
        self.sinks.clone()
    }

    pub(super) fn refused_settings(&self) -> bool {
        matches!(self.stopped, Some(StopReason::RefusedSettings))
    }

    pub(super) fn timeout(&self) -> Option<Duration> {
        self.due
            .map(|at| at.saturating_duration_since(Instant::now()))
    }

    fn slots(extra: &[(RawFd, Telemetry)]) -> io::Result<Vec<(OwnedFd, Telemetry)>> {
        let null = File::options().read(true).open("/dev/null")?;
        let mut slots = vec![
            (above_launch_slots(null.as_raw_fd())?, Telemetry::Stdin),
            (above_launch_slots(libc::STDERR_FILENO)?, Telemetry::Stdout),
            (above_launch_slots(libc::STDERR_FILENO)?, Telemetry::Stderr),
        ];
        for &(fd, slot) in extra {
            slots.push((above_launch_slots(fd)?, slot));
        }
        Ok(slots)
    }

    /// Build the image, unless an earlier start built it from the same settings.
    fn build(&mut self, poll: &Readiness) -> io::Result<()> {
        let directory = self.image.parent().expect("under the state directory");
        std::fs::create_dir_all(directory)?;
        let part = self.image.with_extension("part");
        let mut command =
            crate::child_env::command(&self.compiler, crate::child_env::Kind::Compiler);
        command.args(&self.plan.build).arg("-o").arg(&part);
        let slots = Self::slots(&[])?;
        let process = spawn::start(&command, &self.cwd, slots, None, false)?;
        match poll.watch_exit(&process) {
            Ok(exit) => {
                self.building = Some(Building {
                    process,
                    exit,
                    part,
                });
                Ok(())
            }
            Err(error) => {
                let _ = process.signal(libc::SIGKILL);
                let _ = wait_pid(process.pid());
                Err(error)
            }
        }
    }

    fn start(&mut self, poll: &Readiness) -> io::Result<()> {
        let (mut start, rights) = IngressStart::pair()?;
        let (ours, theirs) = UnixStream::pair()?;
        let mut command = command(&self.image);
        command.args(&self.plan.args);
        let mut slots = Self::slots(&[
            (rights.as_raw_fd(), Telemetry::Rights),
            (theirs.as_raw_fd(), Telemetry::Control),
        ])?;
        let mut secret_delivery = self
            .plan
            .sealed
            .as_ref()
            .map(|entry| {
                let rights = super::sealed::rights(std::slice::from_ref(entry), &self.cwd)?;
                super::secret_rights::SecretDelivery::prepare(
                    poll,
                    &mut command,
                    &mut slots,
                    Telemetry::Secrets,
                    &rights,
                )
            })
            .transpose()?;
        let process = spawn::start(&command, &self.cwd, slots, None, false)?;
        let challenge = start.challenge(process.pid() as u32);
        drop((rights, theirs));
        let prepared = (|| {
            challenge?;
            if let Some(delivery) = &mut secret_delivery {
                delivery.watch.set(super::ready::WRITE)?;
            }
            let exit = poll.watch_exit(&process)?;
            let rights = poll.watch(start.as_raw_fd(), READ)?;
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
                    unfunded: 0,
                });
                Ok(())
            }
            Err(error) => {
                let _ = process.signal(libc::SIGKILL);
                let _ = wait_pid(process.pid());
                Err(error)
            }
        }
    }

    fn retry(&mut self) {
        self.delay = (self.delay * 2).clamp(Duration::from_millis(250), RESTART_MAX);
        self.due = Some(Instant::now() + self.delay);
    }

    /// One launcher turn: finish a build, read the Unit's answers, transfer every live
    /// region it does not hold, detach every ended one, and start what is due.
    pub(super) fn turn(
        &mut self,
        poll: &Readiness,
        events: &[ReadyEvent],
    ) -> io::Result<Option<Event>> {
        if let Some(building) = self.building.as_ref()
            && building.exit.fired(events)
        {
            let Building {
                process,
                exit,
                part,
            } = self.building.take().expect("checked above");
            drop(exit);
            let status = wait_pid(process.pid())?;
            if status.success() && part.is_file() {
                hirsel_host_tools::durable_publish(&part, &self.image)?;
                self.due = Some(Instant::now());
            } else {
                eprintln!(
                    "hirsel launcher: the Telemetry Unit did not build ({status}); \
                     the host serves without it"
                );
                self.stopped = Some(StopReason::BuildFailed);
            }
        }
        let mut lost = false;
        if let Some(running) = &mut self.running {
            if let Some(delivery) = running.secret_delivery.as_mut()
                && delivery.watch.fired(events)
            {
                match delivery.send() {
                    Ok(false) => {}
                    Ok(true) => running.secret_delivery = None,
                    Err(_) => {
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
                    }
                    Err(error) if error.kind() == io::ErrorKind::WouldBlock => {}
                    Err(_) => lost = true,
                }
            }
            running.control.flush();
            running.control.fill();
            let mut regions = self.sinks.0.borrow_mut();
            while let Some(frame) = running.control.frame() {
                let transfer = frame
                    .get(1..9)
                    .filter(|_| frame.len() == 9)
                    .map(|word| u64::from_le_bytes(word.try_into().unwrap()));
                let held = |regions: &Regions, transfer| {
                    regions
                        .regions
                        .iter()
                        .find(|(_, r)| r.transfer == Some(transfer))
                        .map(|(&id, _)| id)
                };
                match (frame.first(), transfer.and_then(|t| held(&regions, t))) {
                    (Some(1), Some(_)) => {}
                    (Some(2), Some(id)) => {
                        let region = regions.regions.get_mut(&id).expect("held");
                        region.transfer = None;
                        region.refused = true;
                        if !region.live {
                            regions.release(id);
                        }
                    }
                    (Some(3), Some(id)) => regions.release(id),
                    _ => lost = true,
                }
            }
            lost |= running.control.closed || running.exit.fired(events);
            if !lost && running.confirmed {
                // An `Attach` names the host's geometry, never what a header holds now.
                let words = self.plan.geometry.words();
                for region in regions.regions.values_mut() {
                    let order = match region.transfer {
                        None if region.live && !region.refused => {
                            let transfer = self.next_transfer;
                            if running
                                .start
                                .transfer(transfer, &[region.fd.as_fd()])
                                .is_err()
                            {
                                lost = true;
                                break;
                            }
                            self.next_transfer += 1;
                            region.transfer = Some(transfer);
                            let mut order = vec![ATTACH];
                            order.extend_from_slice(&transfer.to_le_bytes());
                            for word in words {
                                order.extend_from_slice(&word.to_le_bytes());
                            }
                            order.push(region.kind as u8);
                            order.extend_from_slice(region.name.as_bytes());
                            order
                        }
                        Some(transfer) if !region.live && !region.detaching => {
                            region.detaching = true;
                            let mut order = vec![DETACH];
                            order.extend_from_slice(&transfer.to_le_bytes());
                            order
                        }
                        _ => continue,
                    };
                    running
                        .control
                        .output
                        .extend_from_slice(&(order.len() as u32).to_le_bytes());
                    running.control.output.extend_from_slice(&order);
                }
                if !lost && running.unfunded != regions.unfunded {
                    running.unfunded = regions.unfunded;
                    let mut order = vec![UNFUNDED];
                    order.extend_from_slice(&regions.unfunded.to_le_bytes());
                    running
                        .control
                        .output
                        .extend_from_slice(&(order.len() as u32).to_le_bytes());
                    running.control.output.extend_from_slice(&order);
                }
                running.control.flush();
            }
            if !lost {
                running.control.watch()?;
            }
        }
        if lost {
            let Running {
                process,
                exit,
                rights,
                control,
                ..
            } = self.running.take().expect("checked above");
            drop((exit, rights, control));
            let _ = process.signal(libc::SIGKILL);
            let status = wait_pid(process.pid())?;
            // Every region is let go; the live ones go to the next Unit.
            {
                let mut regions = self.sinks.0.borrow_mut();
                let ended: Vec<u64> = regions
                    .regions
                    .iter_mut()
                    .filter_map(|(&id, region)| {
                        region.transfer = None;
                        region.refused = false;
                        region.detaching = false;
                        (!region.live).then_some(id)
                    })
                    .collect();
                for id in ended {
                    regions.release(id);
                }
            }
            if status.code() == Some(REFUSED_SETTINGS) {
                self.stopped = Some(StopReason::RefusedSettings);
                return Ok(Some(Event::TelemetryRefusedSettings));
            }
            if let Some(signal) = status.signal().filter(|&s| s != libc::SIGKILL) {
                eprintln!("hirsel launcher: the Telemetry Unit ended by signal {signal}");
            }
            self.retry();
        }
        if self.stopped.is_none()
            && self.running.is_none()
            && self.building.is_none()
            && self.due.is_some_and(|at| at <= Instant::now())
        {
            self.due = None;
            let started = if self.image.is_file() {
                self.start(poll)
            } else {
                self.build(poll)
            };
            if let Err(error) = started {
                eprintln!("hirsel launcher: cannot start the Telemetry Unit: {error}");
                self.retry();
            }
        }
        Ok(None)
    }
}

impl Drop for Unit {
    fn drop(&mut self) {
        for process in [
            self.running.take().map(|r| r.process),
            self.building.take().map(|b| b.process),
        ]
        .into_iter()
        .flatten()
        {
            let _ = process.signal(libc::SIGKILL);
            let _ = wait_pid(process.pid());
        }
    }
}
