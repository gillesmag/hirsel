use super::Reactor;
use super::{Here, Poller, SlotPollers, configured_plan, reactor_with, share};
use hirsel_config_schema::{Config, Limits, Report, host_v1};
use std::{
    fmt, io,
    sync::{Arc, OnceLock},
};

const UDP_BATCH: u32 = 64;
const UDP_BYTES: u32 = 256 * 1024;
const MAX_PAYLOAD_ROOM: u32 = crate::udp::FULL_SLOT_BYTES - crate::udp::HEADER_BYTES as u32;
const COMPLETIONS: u32 = 128;
const IMDS_TTL_S: u32 = 21_600;
const UDP_KERNEL_BYTES: u64 = 64 * 1024 * 1024;
const TCP_KERNEL_BYTES: u64 = 2 * 1024 * 1024 * 1024;
const TX_STAMP_QUEUE: u32 = 256;
const MIN_TX_STAMP_QUEUE: u32 = 16;
const MAX_TX_STAMP_QUEUE: u32 = 4096;
const TX_STAMP_BATCH: u32 = 64;
const MIN_TX_STAMP_BATCH: u32 = 1;
const MAX_TX_STAMP_BATCH: u32 = 256;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum UdpBackend {
    Auto,
    Epoll,
    IoUring,
    Kqueue,
}

impl From<host_v1::UdpBackend> for UdpBackend {
    fn from(choice: host_v1::UdpBackend) -> Self {
        match choice {
            host_v1::UdpBackend::Auto => Self::Auto,
            host_v1::UdpBackend::Epoll => Self::Epoll,
            host_v1::UdpBackend::IoUring => Self::IoUring,
            host_v1::UdpBackend::Kqueue => Self::Kqueue,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct UdpSettings {
    pub kernel_bytes: u64,
    pub ingress_measure: bool,
}

impl UdpSettings {
    const DEFAULT: Self = Self {
        kernel_bytes: UDP_KERNEL_BYTES,
        ingress_measure: false,
    };
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TcpSettings {
    pub kernel_bytes: u64,
}

impl TcpSettings {
    const DEFAULT: Self = Self {
        kernel_bytes: TCP_KERNEL_BYTES,
    };
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TimestampSettings {
    pub hw_timestamps: bool,
    pub tx_stamp_queue: u32,
    pub tx_stamp_batch: u32,
}

impl TimestampSettings {
    pub const DEFAULT: Self = Self {
        hw_timestamps: false,
        tx_stamp_queue: TX_STAMP_QUEUE,
        tx_stamp_batch: TX_STAMP_BATCH,
    };
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct TurnPlan {
    pub(super) udp_batch: u32,
    pub(super) udp_bytes: u32,
    pub(super) groups_first: bool,
    pub(super) group_measure: bool,
}

impl TurnPlan {
    const DEFAULT: Self = Self {
        udp_batch: UDP_BATCH,
        udp_bytes: UDP_BYTES,
        groups_first: false,
        group_measure: false,
    };
}

#[derive(Clone, Debug)]
pub(super) struct NetworkSettings {
    turn: TurnPlan,
    completions: Option<u32>,
    imds_ttl_s: u32,
    pub(super) tls: Option<host_v1::TlsSettings>,
    pub(super) udp: UdpSettings,
    pub(super) tcp: TcpSettings,
    pub(super) busy_poll_us: u32,
    pub(super) udp_dscp: u64,
    pub(super) timestamps: TimestampSettings,
    pub(super) backend: UdpBackend,
}

impl PartialEq for NetworkSettings {
    fn eq(&self, other: &Self) -> bool {
        fn tls(settings: Option<&host_v1::TlsSettings>) -> (Option<u32>, Option<u32>, Option<u32>) {
            settings.map_or((None, None, None), |settings| {
                (
                    settings.alpn_count,
                    settings.ticket_cache,
                    settings.committed_ciphertext,
                )
            })
        }
        self.turn == other.turn
            && self.completions == other.completions
            && self.imds_ttl_s == other.imds_ttl_s
            && tls(self.tls.as_ref()) == tls(other.tls.as_ref())
            && self.udp == other.udp
            && self.tcp == other.tcp
            && self.busy_poll_us == other.busy_poll_us
            && self.udp_dscp == other.udp_dscp
            && self.timestamps == other.timestamps
            && self.backend == other.backend
    }
}

impl Eq for NetworkSettings {}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) enum SettingsRefusal {
    Document(Report),
    Read(String),
    Range {
        field: &'static str,
        value: u32,
        min: u32,
        max: u32,
    },
    Budget {
        requested: u32,
        available: u32,
    },
}

impl fmt::Display for SettingsRefusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Document(error) => error.fmt(f),
            Self::Read(message) => f.write_str(message),
            Self::Range {
                field,
                value,
                min,
                max,
            } => {
                write!(f, "{field}: {value} is outside {min}..={max}")
            }
            Self::Budget {
                requested,
                available,
            } => {
                write!(
                    f,
                    "host.net.completions: {requested} exceeds the {available}-event reservation per ring"
                )
            }
        }
    }
}

impl std::error::Error for SettingsRefusal {}

impl NetworkSettings {
    const DEFAULT: Self = Self {
        turn: TurnPlan::DEFAULT,
        completions: None,
        imds_ttl_s: IMDS_TTL_S,
        tls: None,
        udp: UdpSettings::DEFAULT,
        tcp: TcpSettings::DEFAULT,
        busy_poll_us: 0,
        udp_dscp: hirsel_core_net::udp::DEFAULT_DSCP,
        timestamps: TimestampSettings::DEFAULT,
        backend: UdpBackend::Auto,
    };

    pub(super) fn read(bytes: &[u8]) -> Result<Self, SettingsRefusal> {
        let settings =
            host_v1::Network::read(bytes, Limits::default()).map_err(SettingsRefusal::Document)?;
        let check = |field, value: u32, min, max| {
            if (min..=max).contains(&value) {
                Ok(value)
            } else {
                Err(SettingsRefusal::Range {
                    field,
                    value,
                    min,
                    max,
                })
            }
        };
        let imds_ttl_s = check(
            "host.credentials.imds_ttl_s",
            settings
                .credentials
                .and_then(|credentials| credentials.imds_ttl_s)
                .unwrap_or(IMDS_TTL_S),
            1,
            IMDS_TTL_S,
        )?;
        let tls = settings.tls;
        let (udp, backend, group_measure) =
            settings
                .udp
                .map_or((UdpSettings::DEFAULT, UdpBackend::Auto, false), |udp| {
                    (
                        UdpSettings {
                            kernel_bytes: udp.kernel_bytes.unwrap_or(UDP_KERNEL_BYTES),
                            ingress_measure: udp.ingress_measure.unwrap_or(false),
                        },
                        udp.backend.map_or(UdpBackend::Auto, UdpBackend::from),
                        udp.group_measure.unwrap_or(false),
                    )
                });
        let tcp = settings
            .tcp
            .map_or(TcpSettings::DEFAULT, |tcp| TcpSettings {
                kernel_bytes: tcp.kernel_bytes.unwrap_or(TCP_KERNEL_BYTES),
            });
        let Some(net) = settings.net else {
            return Ok(Self {
                imds_ttl_s,
                tls,
                udp,
                tcp,
                busy_poll_us: 0,
                udp_dscp: hirsel_core_net::udp::DEFAULT_DSCP,
                timestamps: TimestampSettings::DEFAULT,
                backend,
                turn: TurnPlan {
                    group_measure,
                    ..TurnPlan::DEFAULT
                },
                ..Self::DEFAULT
            });
        };
        let busy_poll_us = check(
            "host.net.busy_poll_us",
            net.busy_poll_us.unwrap_or(0),
            0,
            hirsel_core_net::tcp_options::MAX_BUSY_POLL_US,
        )?;
        let udp_dscp = match &net.udp_dscp {
            None => hirsel_core_net::udp::DEFAULT_DSCP,
            Some(codes) => codes.iter().try_fold(0u64, |set, &code| {
                check("host.net.udp_dscp", u32::from(code), 0, 63).map(|code| set | 1 << code)
            })?,
        };
        let timestamps = TimestampSettings {
            hw_timestamps: net.hw_timestamps.unwrap_or(false),
            tx_stamp_queue: check(
                "host.net.tx_stamp_queue",
                net.tx_stamp_queue.unwrap_or(TX_STAMP_QUEUE),
                MIN_TX_STAMP_QUEUE,
                MAX_TX_STAMP_QUEUE,
            )?,
            tx_stamp_batch: check(
                "host.net.tx_stamp_batch",
                net.tx_stamp_batch.unwrap_or(TX_STAMP_BATCH),
                MIN_TX_STAMP_BATCH,
                MAX_TX_STAMP_BATCH,
            )?,
        };
        Ok(Self {
            imds_ttl_s,
            tls,
            udp,
            tcp,
            busy_poll_us,
            udp_dscp,
            timestamps,
            backend,
            turn: TurnPlan {
                group_measure,
                udp_batch: check(
                    "host.net.udp_batch",
                    net.udp_batch.unwrap_or(UDP_BATCH),
                    1,
                    crate::udp::MAX_UDP_BATCH,
                )?,
                udp_bytes: check(
                    "host.net.udp_bytes",
                    net.udp_bytes.unwrap_or(UDP_BYTES),
                    MAX_PAYLOAD_ROOM,
                    UDP_BYTES,
                )?,
                groups_first: matches!(
                    net.poll_order,
                    Some(host_v1::PollOrder::RotatingGroupsFirst)
                ),
            },
            completions: net
                .completions
                .map(|value| check("host.net.completions", value, 1, COMPLETIONS))
                .transpose()?,
        })
    }

    pub(super) fn imds_ttl_s(self) -> u32 {
        self.imds_ttl_s
    }

    pub(super) fn configured_typed() -> Result<Self, SettingsRefusal> {
        static SETTINGS: OnceLock<Result<NetworkSettings, SettingsRefusal>> = OnceLock::new();
        SETTINGS
            .get_or_init(|| {
                let Some(path) = std::env::var_os("HIRSEL_NETWORK_SETTINGS") else {
                    return Ok(Self::DEFAULT);
                };
                let bytes = std::fs::File::open(&path)
                    .and_then(hirsel_config_schema::read_bounded)
                    .map_err(|error| SettingsRefusal::Read(format!("{path:?}: {error}")))?;
                Self::read(&bytes)
            })
            .clone()
    }

    pub(super) fn configured() -> io::Result<Self> {
        Self::configured_typed().map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))
    }

    pub(super) fn bind(self, mut plan: ReactorPlan) -> Result<ReactorPlan, SettingsRefusal> {
        plan.turn = self.turn;
        plan.backend = self.backend;
        let requested = self.completions.unwrap_or(plan.poll_batch);
        if requested > plan.poll_batch {
            return Err(SettingsRefusal::Budget {
                requested,
                available: plan.poll_batch,
            });
        }
        plan.completions = requested;
        Ok(plan)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ReactorPlan {
    pub poll_batch: u32,
    pub sq_entries: u32,
    pub readiness_cq: u32,
    pub completion_cq: u32,
    pub iowq_bounded: u32,
    pub iowq_unbounded: u32,
    /// Readiness pollers (epoll, kqueue) instead of io_uring rings, and why.
    pub readiness: Option<Fallback>,
    /// Receive buffers in each ring's provided-buffer ring (a power of two),
    /// and the bytes of each.
    pub recv_buffers: u16,
    pub recv_buffer_bytes: u32,
    pub(super) turn: TurnPlan,
    pub(super) backend: UdpBackend,
    pub(super) completions: u32,
}

impl ReactorPlan {
    pub const DEFAULT: Self = Self::for_batch(COMPLETIONS);

    pub const fn readiness(why: Fallback) -> Self {
        Self {
            readiness: Some(why),
            ..Self::DEFAULT
        }
    }

    pub const fn for_batch(poll_batch: u32) -> Self {
        let sq_entries = poll_batch / 2;
        Self {
            poll_batch,
            sq_entries,
            readiness_cq: 2 * poll_batch,
            completion_cq: 2 * sq_entries,
            iowq_bounded: 2,
            iowq_unbounded: 1,
            readiness: None,
            recv_buffers: (2 * poll_batch).next_power_of_two() as u16,
            recv_buffer_bytes: 4096,
            turn: TurnPlan::DEFAULT,
            backend: UdpBackend::Auto,
            completions: poll_batch,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Fallback {
    /// The plan asked for readiness pollers: `host.udp.backend: Epoll`, a
    /// platform without io_uring, or a caller that models readiness calls.
    Planned,
    /// RLIMIT_MEMLOCK cannot fund a ring for each worker.
    Memlock,
    /// The kernel release is older than 6.13 (`release_allows_uring`).
    Kernel,
    /// The kernel's ring lacks an operation or feature the reactor needs.
    Unsupported,
    /// Setting up the ring failed with this errno.
    Setup(i32),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Choice {
    #[cfg(target_os = "linux")]
    IoUring,
    Readiness(Fallback),
}

impl Choice {
    pub fn reactor(self) -> Reactor {
        match self {
            #[cfg(target_os = "linux")]
            Choice::IoUring => Reactor::IoUring,
            #[cfg(target_os = "linux")]
            Choice::Readiness(_) => Reactor::Epoll,
            #[cfg(target_vendor = "apple")]
            Choice::Readiness(_) => Reactor::Kqueue,
        }
    }

    pub fn fallback(self) -> Option<Fallback> {
        match self {
            #[cfg(target_os = "linux")]
            Choice::IoUring => None,
            Choice::Readiness(why) => Some(why),
        }
    }

    pub(super) fn failed(error: &std::io::Error) -> Fallback {
        error
            .raw_os_error()
            .map_or(Fallback::Unsupported, Fallback::Setup)
    }
}

impl std::fmt::Display for Choice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let name = self.reactor().name();
        match self {
            #[cfg(target_os = "linux")]
            Choice::IoUring => f.write_str(name),
            Choice::Readiness(Fallback::Setup(errno)) => write!(f, "{name}:setup-errno-{errno}"),
            Choice::Readiness(why) => {
                let why = match why {
                    Fallback::Planned => "planned",
                    Fallback::Memlock => "memlock",
                    Fallback::Kernel => "kernel",
                    Fallback::Unsupported | Fallback::Setup(_) => "unsupported",
                };
                write!(f, "{name}:{why}")
            }
        }
    }
}

impl Poller {
    pub fn has_completion_ring(&self) -> bool {
        match &self.backend {
            #[cfg(target_os = "linux")]
            super::Backend::Uring(ring) => ring.completion().is_some(),
            _ => false,
        }
    }
}

impl SlotPollers {
    pub fn choice(&self) -> Choice {
        self.choice
    }

    pub fn len(&self) -> usize {
        self.pollers.len()
    }

    pub fn is_empty(&self) -> bool {
        self.pollers.is_empty()
    }

    pub fn get(&self, ix: usize) -> Option<&Arc<Poller>> {
        self.pollers.get(ix)?.get()
    }

    pub(super) fn slot_ref(&self, ix: usize) -> &Arc<Poller> {
        self.pollers[ix]
            .get()
            .expect("slot poller initialized before use")
    }

    pub fn get_or_init(&self, ix: usize) -> io::Result<Arc<Poller>> {
        if let Some(poller) = self.pollers[ix].get() {
            return Ok(poller.clone());
        }
        let poller = open_slot_poller(self.choice, self.plan)?;
        let _ = self.pollers[ix].set(poller);
        Ok(self.slot_ref(ix).clone())
    }

    pub fn init_all(&self) -> io::Result<Vec<Arc<Poller>>> {
        (0..self.pollers.len())
            .map(|ix| self.get_or_init(ix))
            .collect()
    }

    pub fn opened_count(&self) -> usize {
        self.pollers
            .iter()
            .filter(|slot| slot.get().is_some())
            .count()
    }

    pub fn any_completion_ring_open(&self) -> bool {
        self.pollers
            .iter()
            .filter_map(OnceLock::get)
            .any(|poller| poller.has_completion_ring())
    }
}

fn open_slot_poller(choice: Choice, plan: ReactorPlan) -> io::Result<Arc<Poller>> {
    match choice {
        #[cfg(target_os = "linux")]
        Choice::IoUring => Poller::new_uring_with(plan),
        Choice::Readiness(_) => Poller::new_readiness_with(plan),
    }
}

pub fn tcp_settings() -> io::Result<TcpSettings> {
    NetworkSettings::configured().map(|settings| settings.tcp)
}

pub fn busy_poll_us() -> io::Result<u32> {
    NetworkSettings::configured().map(|settings| settings.busy_poll_us)
}

/// The exact UDP DSCP code set this host permits: bit `c` permits code point `c`.
pub fn udp_dscp() -> io::Result<u64> {
    NetworkSettings::configured().map(|settings| settings.udp_dscp)
}

pub fn timestamp_settings() -> io::Result<TimestampSettings> {
    NetworkSettings::configured().map(|settings| settings.timestamps)
}

/// Make the process's slot pollers, one slot per worker; only slot `0` opens
/// immediately (taking the probe's ring), and slots `1..workers` open lazily
/// via [`SlotPollers::get_or_init`] when additional workers spawn. `here`
/// names the calling unit and slot, or None outside one (such a registry keeps
/// a private poller).
pub fn slot_pollers(
    workers: usize,
    plan: ReactorPlan,
    here: fn() -> Option<Here>,
) -> io::Result<Arc<super::SlotPollers>> {
    let plan = configured_plan(plan)?;
    let choice = plan
        .readiness
        .map_or(reactor_with(plan)?, Choice::Readiness);
    let first = (workers > 0)
        .then(|| open_slot_poller(choice, plan))
        .transpose()?;
    share(workers, first, plan, choice, here)
}
/// The interleaving checker models readiness calls, so its pool's slots use
/// readiness pollers (epoll, kqueue) whichever reactor the process chose.
pub fn slot_readiness_pollers(
    workers: usize,
    here: fn() -> Option<Here>,
) -> io::Result<Arc<super::SlotPollers>> {
    let plan = ReactorPlan::readiness(Fallback::Planned);
    let choice = Choice::Readiness(Fallback::Planned);
    let first = (workers > 0)
        .then(|| Poller::new_readiness_with(plan))
        .transpose()?;
    share(workers, first, plan, choice, here)
}
