//! Pure OS-independent TCP/UDP socket options, `SocketCeiling` attenuation, and fixed-size wire codecs.

/// Portable `NetError::Other` code when the host OS, kernel, NIC, socket kind, or provider
/// does not support the requested socket option, timestamp domain, or `TcpInfo` query.
pub const OPTION_UNSUPPORTED: u32 = 0x4000_0002;

/// Portable `NetError::Other` code for fail-closed refusal under tape recording/replay.
pub const RECORDING_UNSUPPORTED: u32 = 0x4000_0003;

/// Upper bound on `host.net.busy_poll_us` operator setting (50 ms).
pub const MAX_BUSY_POLL_US: u32 = 50_000;

/// Number of `u64` words in `TcpOptionsAbi` (`[u64; 6]`, 48 bytes).
pub const TCP_OPTIONS_ABI_WORDS: usize = 6;

/// Number of `u64` words in `UdpOptionsAbi` (`[u64; 4]`, 32 bytes).
pub const UDP_OPTIONS_ABI_WORDS: usize = 4;

/// Number of `u64` words in `TcpEffectiveOptionsAbi` (`[u64; 6]`, 48 bytes).
pub const TCP_EFFECTIVE_OPTIONS_ABI_WORDS: usize = 6;
/// Fixed wire size (in bytes) of a staged `TcpEffectiveOptions` payload for `provide.fill`.
pub const TCP_EFFECTIVE_OPTIONS_WIRE_BYTES: usize = TCP_EFFECTIVE_OPTIONS_ABI_WORDS * 8;

/// Number of `u64` words in `TcpInfoAbi` (`[u64; 13]`, 104 bytes).
pub const TCP_INFO_ABI_WORDS: usize = 13;
/// Fixed wire size (in bytes) of a staged `TcpInfo` payload for `provide.fill`.
pub const TCP_INFO_WIRE_BYTES: usize = TCP_INFO_ABI_WORDS * 8;

/// Number of `u64` words in `RxStampAbi` (`[u64; 2]`, 16 bytes).
pub const RX_STAMP_ABI_WORDS: usize = 2;

/// Number of `u64` words in `TxStampAbi` (`[u64; 3]`, 24 bytes).
pub const TX_STAMP_ABI_WORDS: usize = 3;

const FLAG_NODELAY: u64 = 1 << 0;
const FLAG_QUICK_ACK: u64 = 1 << 1;
const FLAG_HAS_KEEPALIVE: u64 = 1 << 2;
const FLAG_HAS_STAMPS: u64 = 1 << 3;
const FLAG_STAMP_HARDWARE: u64 = 1 << 4;
const FLAG_MASK_SHIFT: u32 = 5;
const FLAG_MASK_BITS: u64 = 0x1f << FLAG_MASK_SHIFT;
const FLAG_ALL_KNOWN: u64 = FLAG_NODELAY
    | FLAG_QUICK_ACK
    | FLAG_HAS_KEEPALIVE
    | FLAG_HAS_STAMPS
    | FLAG_STAMP_HARDWARE
    | FLAG_MASK_BITS;

/// A served socket's stamp state from its `ConnectWith`/`ListenWith` flags word:
/// `8` stamped, `1` RX, `2` TX, `4` hardware domain; `0` when unstamped.
pub const fn served_stamp_flags(flags: u64) -> u8 {
    if flags & FLAG_HAS_STAMPS == 0 {
        return 0;
    }
    let mut out = 8;
    if flags & (1 << FLAG_MASK_SHIFT) != 0 {
        out |= 1;
    }
    if flags & (0xf << (FLAG_MASK_SHIFT + 1)) != 0 {
        out |= 2;
    }
    if flags & FLAG_STAMP_HARDWARE != 0 {
        out |= 4;
    }
    out
}

const INFO_HAS_MIN_RTT: u64 = 1 << 8;
const INFO_HAS_REORDERING: u64 = 1 << 9;
const INFO_HAS_LOST_PACKETS: u64 = 1 << 10;
const INFO_HAS_UNACKED_PACKETS: u64 = 1 << 11;
const INFO_HAS_BYTES_ACKED: u64 = 1 << 12;
const INFO_HAS_BYTES_SENT: u64 = 1 << 13;
const INFO_HAS_BYTES_RECEIVED: u64 = 1 << 14;
const INFO_HAS_PACING_RATE: u64 = 1 << 15;
const INFO_HAS_DELIVERY_RATE: u64 = 1 << 16;
const INFO_HAS_APP_LIMITED: u64 = 1 << 17;
const INFO_APP_LIMITED_VAL: u64 = 1 << 18;
const INFO_HAS_UNSENT_BYTES: u64 = 1 << 19;
const INFO_HAS_PEER_WINDOW_BYTES: u64 = 1 << 20;
const INFO_HEADER_KNOWN: u64 = 0xff
    | INFO_HAS_MIN_RTT
    | INFO_HAS_REORDERING
    | INFO_HAS_LOST_PACKETS
    | INFO_HAS_UNACKED_PACKETS
    | INFO_HAS_BYTES_ACKED
    | INFO_HAS_BYTES_SENT
    | INFO_HAS_BYTES_RECEIVED
    | INFO_HAS_PACING_RATE
    | INFO_HAS_DELIVERY_RATE
    | INFO_HAS_APP_LIMITED
    | INFO_APP_LIMITED_VAL
    | INFO_HAS_UNSENT_BYTES
    | INFO_HAS_PEER_WINDOW_BYTES;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct TcpKeepalive {
    pub idle_s: u32,
    pub interval_s: u32,
    pub count: u32,
}

#[repr(u8)]
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum TimestampDomain {
    Software = 0,
    Hardware = 1,
}

impl TimestampDomain {
    pub const fn from_tag(tag: u8) -> Option<Self> {
        match tag {
            0 => Some(Self::Software),
            1 => Some(Self::Hardware),
            _ => None,
        }
    }
}

#[repr(u8)]
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum StampQuality {
    Exact = 0,
    Coalesced = 1,
    Unavailable = 2,
}

impl StampQuality {
    pub const fn from_tag(tag: u8) -> Option<Self> {
        match tag {
            0 => Some(Self::Exact),
            1 => Some(Self::Coalesced),
            2 => Some(Self::Unavailable),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash)]
pub struct TimestampMask {
    pub rx: bool,
    pub tx_sched: bool,
    pub tx_sw: bool,
    pub tx_hw: bool,
    pub tx_ack: bool,
}

impl TimestampMask {
    pub const fn any(self) -> bool {
        self.rx || self.tx_sched || self.tx_sw || self.tx_hw || self.tx_ack
    }

    pub const fn any_tx(self) -> bool {
        self.tx_sched || self.tx_sw || self.tx_hw || self.tx_ack
    }

    pub const fn to_bits(self) -> u8 {
        (self.rx as u8)
            | ((self.tx_sched as u8) << 1)
            | ((self.tx_sw as u8) << 2)
            | ((self.tx_hw as u8) << 3)
            | ((self.tx_ack as u8) << 4)
    }

    pub const fn from_bits(bits: u8) -> Option<Self> {
        if bits & !0x1f != 0 {
            return None;
        }
        Some(Self {
            rx: bits & (1 << 0) != 0,
            tx_sched: bits & (1 << 1) != 0,
            tx_sw: bits & (1 << 2) != 0,
            tx_hw: bits & (1 << 3) != 0,
            tx_ack: bits & (1 << 4) != 0,
        })
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct TimestampConfig {
    pub domain: TimestampDomain,
    pub mask: TimestampMask,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct TcpOptions {
    pub nodelay: bool,
    pub quick_ack: bool,
    pub keepalive: Option<TcpKeepalive>,
    pub user_timeout_ms: u32,
    pub notsent_lowat: u32,
    pub recv_bytes: u32,
    pub send_bytes: u32,
    pub busy_poll_us: u32,
    pub stamps: Option<TimestampConfig>,
}

impl Default for TcpOptions {
    fn default() -> Self {
        Self::defaults()
    }
}

impl TcpOptions {
    /// Canonical `net.tcp_defaults()`.
    pub const fn defaults() -> Self {
        Self {
            nodelay: true,
            quick_ack: false,
            keepalive: None,
            user_timeout_ms: 0,
            notsent_lowat: 0,
            recv_bytes: 0,
            send_bytes: 0,
            busy_poll_us: 0,
            stamps: None,
        }
    }

    pub const fn is_default(&self) -> bool {
        self.nodelay
            && !self.quick_ack
            && self.keepalive.is_none()
            && self.user_timeout_ms == 0
            && self.notsent_lowat == 0
            && self.recv_bytes == 0
            && self.send_bytes == 0
            && self.busy_poll_us == 0
            && self.stamps.is_none()
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum TcpOptionUpdate {
    Nodelay(bool),
    QuickAck,
    Keepalive(Option<TcpKeepalive>),
    UserTimeoutMs(u32),
    NotsentLowat(u32),
}

impl TcpOptionUpdate {
    pub const fn decode_abi(kind: u8, a0: u32, a1: u32, a2: u32) -> Option<Self> {
        match kind {
            0 => Some(Self::Nodelay(a0 != 0)),
            1 => Some(Self::QuickAck),
            2 => Some(Self::Keepalive(None)),
            3 => Some(Self::Keepalive(Some(TcpKeepalive {
                idle_s: a0,
                interval_s: a1,
                count: a2,
            }))),
            4 => Some(Self::UserTimeoutMs(a0)),
            5 => Some(Self::NotsentLowat(a0)),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct TcpEffectiveOptions {
    pub nodelay: bool,
    pub quick_ack_supported: bool,
    pub keepalive: Option<TcpKeepalive>,
    pub user_timeout_ms: u32,
    pub notsent_lowat: u32,
    pub recv_bytes_requested: u32,
    pub recv_bytes_actual: u32,
    pub send_bytes_requested: u32,
    pub send_bytes_actual: u32,
    pub busy_poll_us: u32,
    pub stamps: Option<TimestampConfig>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct RxStamp {
    pub domain: TimestampDomain,
    pub quality: StampQuality,
    pub ns: u64,
}

#[repr(u8)]
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum TxStage {
    Sched = 0,
    Software = 1,
    Hardware = 2,
    Ack = 3,
}

impl TxStage {
    pub const fn from_tag(tag: u8) -> Option<Self> {
        match tag {
            0 => Some(Self::Sched),
            1 => Some(Self::Software),
            2 => Some(Self::Hardware),
            3 => Some(Self::Ack),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct TxStamp {
    pub key: u64,
    pub seq: u32,
    pub stage: TxStage,
    pub domain: TimestampDomain,
    pub ns: u64,
}

#[repr(u8)]
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum TcpState {
    Established = 0,
    SynSent = 1,
    SynRecv = 2,
    FinWait1 = 3,
    FinWait2 = 4,
    TimeWait = 5,
    Close = 6,
    CloseWait = 7,
    LastAck = 8,
    Listen = 9,
    Closing = 10,
    Unknown = 11,
}

impl TcpState {
    pub const fn from_tag(tag: u8) -> Option<Self> {
        match tag {
            0 => Some(Self::Established),
            1 => Some(Self::SynSent),
            2 => Some(Self::SynRecv),
            3 => Some(Self::FinWait1),
            4 => Some(Self::FinWait2),
            5 => Some(Self::TimeWait),
            6 => Some(Self::Close),
            7 => Some(Self::CloseWait),
            8 => Some(Self::LastAck),
            9 => Some(Self::Listen),
            10 => Some(Self::Closing),
            11 => Some(Self::Unknown),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct TcpInfo {
    pub state: TcpState,
    pub rtt_us: u32,
    pub rttvar_us: u32,
    pub min_rtt_us: Option<u32>,
    pub snd_mss: u32,
    pub snd_cwnd_bytes: u32,
    pub snd_ssthresh_bytes: u32,
    pub retransmits: u64,
    pub reordering: Option<u32>,
    pub lost_packets: Option<u32>,
    pub unacked_packets: Option<u32>,
    pub bytes_acked: Option<u64>,
    pub bytes_sent: Option<u64>,
    pub bytes_received: Option<u64>,
    pub pacing_rate_bps: Option<u64>,
    pub delivery_rate_bps: Option<u64>,
    pub delivery_rate_app_limited: Option<bool>,
    pub unsent_bytes: Option<u32>,
    pub peer_window_bytes: Option<u32>,
}

/// CAP-7 monotone socket option attenuation ceiling attached to a `Net` grant.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, serde::Serialize)]
pub struct SocketCeiling {
    pub max_recv_bytes: u32,
    pub max_send_bytes: u32,
    pub max_busy_poll_us: u32,
    pub allow_tcp_tuning: bool,
    pub allow_sw_stamps: bool,
    pub allow_hw_stamps: bool,
    /// Bit `c` permits UDP DSCP code point `c`.
    pub allowed_dscp: u64,
}

impl SocketCeiling {
    pub const fn from_abi(
        max_recv_bytes: u32,
        max_send_bytes: u32,
        max_busy_poll_us: u32,
        flags: u8,
        allowed_dscp: u64,
    ) -> Option<Self> {
        if flags & !0x07 != 0
            || max_recv_bytes > i32::MAX as u32
            || max_send_bytes > i32::MAX as u32
            || max_busy_poll_us > i32::MAX as u32
        {
            return None;
        }
        Some(Self {
            max_recv_bytes,
            max_send_bytes,
            max_busy_poll_us,
            allow_tcp_tuning: flags & 1 != 0,
            allow_sw_stamps: flags & 2 != 0,
            allow_hw_stamps: flags & 4 != 0,
            allowed_dscp,
        })
    }

    /// Strict CAP-7 pointwise intersection: min on `u32` fields, logical AND on `bool` fields
    /// and on the DSCP code set.
    pub const fn intersect(self, other: Self) -> Self {
        Self {
            max_recv_bytes: if self.max_recv_bytes < other.max_recv_bytes {
                self.max_recv_bytes
            } else {
                other.max_recv_bytes
            },
            max_send_bytes: if self.max_send_bytes < other.max_send_bytes {
                self.max_send_bytes
            } else {
                other.max_send_bytes
            },
            max_busy_poll_us: if self.max_busy_poll_us < other.max_busy_poll_us {
                self.max_busy_poll_us
            } else {
                other.max_busy_poll_us
            },
            allow_tcp_tuning: self.allow_tcp_tuning && other.allow_tcp_tuning,
            allow_sw_stamps: self.allow_sw_stamps && other.allow_sw_stamps,
            allow_hw_stamps: self.allow_hw_stamps && other.allow_hw_stamps,
            allowed_dscp: self.allowed_dscp & other.allowed_dscp,
        }
    }

    /// Computes the narrowed `SocketCeiling` for `net.narrow(parent, rules)`:
    /// - Neither parent nor `listed` has a ceiling => `None` (bounded only by host allowances).
    /// - Parent has `None`, `listed` has >= 1 => pointwise intersection of `listed`.
    /// - Parent has `Some(c)`, `listed` is empty => retains `Some(c)` (never widens!).
    /// - Both have ceilings => pointwise intersection of `c` and all `listed`.
    pub fn narrow(parent: Option<Self>, listed: &[Self]) -> Option<Self> {
        let mut acc = parent;
        for &entry in listed {
            acc = Some(match acc {
                Some(prev) => prev.intersect(entry),
                None => entry,
            });
        }
        acc
    }

    pub const fn permits_stamps(&self, stamps: Option<TimestampConfig>) -> bool {
        match stamps {
            None => true,
            Some(cfg) => match cfg.domain {
                TimestampDomain::Software => self.allow_sw_stamps,
                TimestampDomain::Hardware => self.allow_hw_stamps,
            },
        }
    }

    pub const fn permits_tcp(&self, opts: &TcpOptions) -> bool {
        if opts.recv_bytes > self.max_recv_bytes
            || opts.send_bytes > self.max_send_bytes
            || opts.busy_poll_us > self.max_busy_poll_us
            || !self.permits_stamps(opts.stamps)
        {
            return false;
        }
        if !self.allow_tcp_tuning
            && (!opts.nodelay
                || opts.quick_ack
                || opts.keepalive.is_some()
                || opts.user_timeout_ms != 0
                || opts.notsent_lowat != 0)
        {
            return false;
        }
        true
    }

    pub const fn permits_tcp_update(&self, _update: TcpOptionUpdate) -> bool {
        self.allow_tcp_tuning
    }

    pub const fn permits_udp(
        &self,
        recv_bytes: u32,
        send_bytes: u32,
        busy_poll_us: u32,
        stamps: Option<TimestampConfig>,
    ) -> bool {
        recv_bytes <= self.max_recv_bytes
            && send_bytes <= self.max_send_bytes
            && busy_poll_us <= self.max_busy_poll_us
            && self.permits_stamps(stamps)
    }

    pub const fn logical_size(&self) -> u64 {
        24
    }
}

pub const fn validate_keepalive(k: TcpKeepalive) -> bool {
    let max = i32::MAX as u32;
    k.idle_s >= 1
        && k.idle_s <= max
        && k.interval_s >= 1
        && k.interval_s <= max
        && k.count >= 1
        && k.count <= max
}

pub const fn validate_timestamp_config(cfg: TimestampConfig, is_udp: bool) -> bool {
    if !cfg.mask.any() {
        return false;
    }
    if cfg.mask.tx_hw && !matches!(cfg.domain, TimestampDomain::Hardware) {
        return false;
    }
    if is_udp && cfg.mask.tx_ack {
        return false;
    }
    true
}

/// Pure pre-issue validator for `TcpOptions` (`NET-1a`: invalid => `Other(22)`).
pub const fn validate_tcp_options(opts: &TcpOptions) -> bool {
    let max = i32::MAX as u32;
    if opts.recv_bytes > max
        || opts.send_bytes > max
        || opts.notsent_lowat > max
        || opts.user_timeout_ms > max
        || opts.busy_poll_us > max
    {
        return false;
    }
    if let Some(k) = opts.keepalive
        && !validate_keepalive(k)
    {
        return false;
    }
    if let Some(st) = opts.stamps
        && !validate_timestamp_config(st, false)
    {
        return false;
    }
    true
}

/// Pure pre-issue validator for live `TcpOptionUpdate` (`Other(22)` on invalid).
pub const fn validate_tcp_option_update(update: TcpOptionUpdate) -> bool {
    let max = i32::MAX as u32;
    match update {
        TcpOptionUpdate::Nodelay(_) | TcpOptionUpdate::QuickAck => true,
        TcpOptionUpdate::Keepalive(None) => true,
        TcpOptionUpdate::Keepalive(Some(k)) => validate_keepalive(k),
        TcpOptionUpdate::UserTimeoutMs(ms) => ms <= max,
        TcpOptionUpdate::NotsentLowat(bytes) => bytes <= max,
    }
}

/// Pure pre-issue validator for symmetric `UdpOptions` (`NET-1a`: invalid => `Other(22)`).
pub const fn validate_udp_options(
    slots: u32,
    slot_bytes: u32,
    recv_bytes: u32,
    send_bytes: u32,
    busy_poll_us: u32,
    stamps: Option<TimestampConfig>,
) -> bool {
    let max = i32::MAX as u32;
    if !slots.is_power_of_two()
        || slots > 32_768
        || slot_bytes < 1_536
        || slot_bytes > crate::udp::FULL_SLOT_BYTES
        || slot_bytes % 8 != 0
        || recv_bytes > max
        || send_bytes > max
        || busy_poll_us > max
    {
        return false;
    }
    if let Some(st) = stamps
        && !validate_timestamp_config(st, true)
    {
        return false;
    }
    true
}

/// Encodes `Option<TimestampConfig>` into a compact `u32` for UDP ABI operands.
/// Bit 0 = present, bit 1 = hardware domain, bits 8..=12 = mask bits.
pub const fn encode_udp_stamps_flags(stamps: Option<TimestampConfig>) -> u32 {
    match stamps {
        None => 0,
        Some(cfg) => 1 | ((cfg.domain as u32) << 1) | ((cfg.mask.to_bits() as u32) << 8),
    }
}

/// Decodes the compact `u32` UDP stamps word; returns `None` if malformed bits are set.
pub const fn decode_udp_stamps_flags(flags: u32) -> Option<Option<TimestampConfig>> {
    if flags == 0 {
        return Some(None);
    }
    if flags & 1 == 0 || flags & !0x1f03 != 0 {
        return None;
    }
    let Some(domain) = TimestampDomain::from_tag(((flags >> 1) & 1) as u8) else {
        return None;
    };
    let Some(mask) = TimestampMask::from_bits(((flags >> 8) & 0x1f) as u8) else {
        return None;
    };
    Some(Some(TimestampConfig { domain, mask }))
}

/// Flat 4-word (`32`-byte) `#[repr(C)]` ABI block for `UdpOptions` (input to `UdpOpen`/`UdpBind`/`UdpBindGroup`).
///
/// Words `0..3` match `provide.net_op` `UdpBind` words `5..8` verbatim:
/// - `words[0] = slots | (slot_bytes << 32)`
/// - `words[1] = recv_bytes | (send_bytes << 32)`
/// - `words[2] = busy_poll_us | (encode_udp_stamps_flags(stamps) << 32)`
/// - `words[3] = stamp_clock` (the `Stamps.clock` capability word, or `0` when `stamps == None`)
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct UdpOptionsAbi {
    pub words: [u64; UDP_OPTIONS_ABI_WORDS],
}

impl UdpOptionsAbi {
    pub fn encode(opts: crate::udp::Options, clock: u64) -> Self {
        Self::encode_raw(
            opts.slots() as u32,
            opts.slot_bytes() as u32,
            opts.recv_bytes(),
            opts.send_bytes(),
            opts.busy_poll_us(),
            opts.stamps(),
            clock,
        )
    }

    pub const fn encode_raw(
        slots: u32,
        slot_bytes: u32,
        recv_bytes: u32,
        send_bytes: u32,
        busy_poll_us: u32,
        stamps: Option<TimestampConfig>,
        clock: u64,
    ) -> Self {
        let stamps_flags = encode_udp_stamps_flags(stamps);
        let clock_word = if stamps.is_some() { clock } else { 0 };
        Self {
            words: [
                (slots as u64) | ((slot_bytes as u64) << 32),
                (recv_bytes as u64) | ((send_bytes as u64) << 32),
                (busy_poll_us as u64) | ((stamps_flags as u64) << 32),
                clock_word,
            ],
        }
    }

    pub fn decode(&self) -> Option<(crate::udp::Options, u64)> {
        let slots = self.words[0] as u32;
        let slot_bytes = (self.words[0] >> 32) as u32;
        let recv_bytes = self.words[1] as u32;
        let send_bytes = (self.words[1] >> 32) as u32;
        let busy_poll_us = self.words[2] as u32;
        let stamps_flags = (self.words[2] >> 32) as u32;
        let stamps = decode_udp_stamps_flags(stamps_flags)?;
        let opts = crate::udp::Options::with_tuning(
            slots,
            slot_bytes,
            recv_bytes,
            send_bytes,
            busy_poll_us,
            stamps,
        )?;
        let clock = if stamps.is_some() { self.words[3] } else { 0 };
        Some((opts, clock))
    }

    pub const fn net_op_words(&self) -> [u64; 3] {
        [self.words[0], self.words[1], self.words[2]]
    }
}

/// Flat 6-word (`48`-byte) `#[repr(C)]` ABI block for `TcpOptions` (input to `ConnectWith`/`ListenWith`).
///
/// Words `0..5` match `provide.net_op` words `6..11` verbatim; `words[5]` carries the `Stamps.clock`
/// capability word (or `0` when `stamps == None`).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct TcpOptionsAbi {
    pub words: [u64; TCP_OPTIONS_ABI_WORDS],
}

impl TcpOptionsAbi {
    pub const fn encode(opts: &TcpOptions, clock: u64) -> Self {
        let mut flags = 0u64;
        if opts.nodelay {
            flags |= FLAG_NODELAY;
        }
        if opts.quick_ack {
            flags |= FLAG_QUICK_ACK;
        }
        let (idle, interval, count) = match opts.keepalive {
            Some(k) => {
                flags |= FLAG_HAS_KEEPALIVE;
                (k.idle_s, k.interval_s, k.count)
            }
            None => (0, 0, 0),
        };
        let clock_word = match opts.stamps {
            Some(st) => {
                flags |= FLAG_HAS_STAMPS;
                if matches!(st.domain, TimestampDomain::Hardware) {
                    flags |= FLAG_STAMP_HARDWARE;
                }
                flags |= (st.mask.to_bits() as u64) << FLAG_MASK_SHIFT;
                clock
            }
            None => 0,
        };
        Self {
            words: [
                flags,
                (opts.recv_bytes as u64) | ((opts.send_bytes as u64) << 32),
                (opts.user_timeout_ms as u64) | ((opts.notsent_lowat as u64) << 32),
                (opts.busy_poll_us as u64) | ((idle as u64) << 32),
                (interval as u64) | ((count as u64) << 32),
                clock_word,
            ],
        }
    }

    pub const fn decode(&self) -> Option<(TcpOptions, u64)> {
        let flags = self.words[0];
        if flags & !FLAG_ALL_KNOWN != 0 {
            return None;
        }
        let nodelay = flags & FLAG_NODELAY != 0;
        let quick_ack = flags & FLAG_QUICK_ACK != 0;
        let recv_bytes = self.words[1] as u32;
        let send_bytes = (self.words[1] >> 32) as u32;
        let user_timeout_ms = self.words[2] as u32;
        let notsent_lowat = (self.words[2] >> 32) as u32;
        let busy_poll_us = self.words[3] as u32;
        let idle_s = (self.words[3] >> 32) as u32;
        let interval_s = self.words[4] as u32;
        let count = (self.words[4] >> 32) as u32;
        let keepalive = if flags & FLAG_HAS_KEEPALIVE != 0 {
            Some(TcpKeepalive {
                idle_s,
                interval_s,
                count,
            })
        } else {
            None
        };
        let (stamps, clock) = if flags & FLAG_HAS_STAMPS != 0 {
            let domain = if flags & FLAG_STAMP_HARDWARE != 0 {
                TimestampDomain::Hardware
            } else {
                TimestampDomain::Software
            };
            let Some(mask) = TimestampMask::from_bits(((flags >> FLAG_MASK_SHIFT) & 0x1f) as u8)
            else {
                return None;
            };
            (Some(TimestampConfig { domain, mask }), self.words[5])
        } else {
            (None, 0)
        };
        Some((
            TcpOptions {
                nodelay,
                quick_ack,
                keepalive,
                user_timeout_ms,
                notsent_lowat,
                recv_bytes,
                send_bytes,
                busy_poll_us,
                stamps,
            },
            clock,
        ))
    }

    pub const fn net_op_words(&self) -> [u64; 5] {
        [
            self.words[0],
            self.words[1],
            self.words[2],
            self.words[3],
            self.words[4],
        ]
    }
}

mod wire;
pub use wire::{
    RxStampAbi, TcpEffectiveOptionsAbi, TcpInfoAbi, TxStampAbi, decode_tcp_effective_options,
    decode_tcp_info, encode_tcp_effective_options, encode_tcp_info,
};

#[cfg(test)]
mod tests;
