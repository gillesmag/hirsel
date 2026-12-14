use super::*;

/// Flat 6-word (`48`-byte) `#[repr(C)]` ABI block and fixed-size wire codec for `TcpEffectiveOptions`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct TcpEffectiveOptionsAbi {
    pub words: [u64; TCP_EFFECTIVE_OPTIONS_ABI_WORDS],
}

impl TcpEffectiveOptionsAbi {
    pub const fn encode(opts: &TcpEffectiveOptions) -> Self {
        let mut flags = 0u64;
        if opts.nodelay {
            flags |= FLAG_NODELAY;
        }
        if opts.quick_ack_supported {
            flags |= FLAG_QUICK_ACK;
        }
        let (idle, interval, count) = match opts.keepalive {
            Some(k) => {
                flags |= FLAG_HAS_KEEPALIVE;
                (k.idle_s, k.interval_s, k.count)
            }
            None => (0, 0, 0),
        };
        if let Some(st) = opts.stamps {
            flags |= FLAG_HAS_STAMPS;
            if matches!(st.domain, TimestampDomain::Hardware) {
                flags |= FLAG_STAMP_HARDWARE;
            }
            flags |= (st.mask.to_bits() as u64) << FLAG_MASK_SHIFT;
        }
        Self {
            words: [
                flags,
                (opts.recv_bytes_requested as u64) | ((opts.recv_bytes_actual as u64) << 32),
                (opts.send_bytes_requested as u64) | ((opts.send_bytes_actual as u64) << 32),
                (opts.user_timeout_ms as u64) | ((opts.notsent_lowat as u64) << 32),
                (opts.busy_poll_us as u64) | ((idle as u64) << 32),
                (interval as u64) | ((count as u64) << 32),
            ],
        }
    }

    pub const fn decode(&self) -> Option<TcpEffectiveOptions> {
        let flags = self.words[0];
        if flags & !FLAG_ALL_KNOWN != 0 {
            return None;
        }
        let nodelay = flags & FLAG_NODELAY != 0;
        let quick_ack_supported = flags & FLAG_QUICK_ACK != 0;
        let recv_bytes_requested = self.words[1] as u32;
        let recv_bytes_actual = (self.words[1] >> 32) as u32;
        let send_bytes_requested = self.words[2] as u32;
        let send_bytes_actual = (self.words[2] >> 32) as u32;
        let user_timeout_ms = self.words[3] as u32;
        let notsent_lowat = (self.words[3] >> 32) as u32;
        let busy_poll_us = self.words[4] as u32;
        let idle_s = (self.words[4] >> 32) as u32;
        let interval_s = self.words[5] as u32;
        let count = (self.words[5] >> 32) as u32;
        let keepalive = if flags & FLAG_HAS_KEEPALIVE != 0 {
            let k = TcpKeepalive {
                idle_s,
                interval_s,
                count,
            };
            if !validate_keepalive(k) {
                return None;
            }
            Some(k)
        } else {
            if idle_s != 0 || interval_s != 0 || count != 0 {
                return None;
            }
            None
        };
        let stamps = if flags & FLAG_HAS_STAMPS != 0 {
            let domain = if flags & FLAG_STAMP_HARDWARE != 0 {
                TimestampDomain::Hardware
            } else {
                TimestampDomain::Software
            };
            let Some(mask) = TimestampMask::from_bits(((flags >> FLAG_MASK_SHIFT) & 0x1f) as u8)
            else {
                return None;
            };
            let cfg = TimestampConfig { domain, mask };
            if !validate_timestamp_config(cfg, false) {
                return None;
            }
            Some(cfg)
        } else {
            if flags & (FLAG_STAMP_HARDWARE | FLAG_MASK_BITS) != 0 {
                return None;
            }
            None
        };
        Some(TcpEffectiveOptions {
            nodelay,
            quick_ack_supported,
            keepalive,
            user_timeout_ms,
            notsent_lowat,
            recv_bytes_requested,
            recv_bytes_actual,
            send_bytes_requested,
            send_bytes_actual,
            busy_poll_us,
            stamps,
        })
    }

    pub fn to_wire(&self) -> [u8; TCP_EFFECTIVE_OPTIONS_WIRE_BYTES] {
        let mut out = [0u8; TCP_EFFECTIVE_OPTIONS_WIRE_BYTES];
        for (i, word) in self.words.iter().enumerate() {
            out[i * 8..(i + 1) * 8].copy_from_slice(&word.to_le_bytes());
        }
        out
    }

    pub fn from_wire(bytes: &[u8]) -> Option<Self> {
        if bytes.len() != TCP_EFFECTIVE_OPTIONS_WIRE_BYTES {
            return None;
        }
        let mut words = [0u64; TCP_EFFECTIVE_OPTIONS_ABI_WORDS];
        for (i, word) in words.iter_mut().enumerate() {
            let chunk: [u8; 8] = bytes[i * 8..(i + 1) * 8].try_into().ok()?;
            *word = u64::from_le_bytes(chunk);
        }
        let abi = Self { words };
        abi.decode()?;
        Some(abi)
    }
}

/// Encodes `TcpEffectiveOptions` into its fixed 48-byte little-endian wire form for `provide.fill`.
pub fn encode_tcp_effective_options(
    opts: &TcpEffectiveOptions,
) -> [u8; TCP_EFFECTIVE_OPTIONS_WIRE_BYTES] {
    TcpEffectiveOptionsAbi::encode(opts).to_wire()
}

/// Decodes and validates a 48-byte `TcpEffectiveOptions` wire payload.
pub fn decode_tcp_effective_options(bytes: &[u8]) -> Option<TcpEffectiveOptions> {
    TcpEffectiveOptionsAbi::from_wire(bytes)?.decode()
}

/// Flat 13-word (`104`-byte) `#[repr(C)]` ABI block and fixed-size wire codec for `TcpInfo`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct TcpInfoAbi {
    pub words: [u64; TCP_INFO_ABI_WORDS],
}

impl TcpInfoAbi {
    pub const fn encode(info: &TcpInfo) -> Self {
        let mut header = info.state as u64;
        let min_rtt = match info.min_rtt_us {
            Some(v) => {
                header |= INFO_HAS_MIN_RTT;
                v
            }
            None => 0,
        };
        let reordering = match info.reordering {
            Some(v) => {
                header |= INFO_HAS_REORDERING;
                v
            }
            None => 0,
        };
        let lost = match info.lost_packets {
            Some(v) => {
                header |= INFO_HAS_LOST_PACKETS;
                v
            }
            None => 0,
        };
        let unacked = match info.unacked_packets {
            Some(v) => {
                header |= INFO_HAS_UNACKED_PACKETS;
                v
            }
            None => 0,
        };
        let bytes_acked = match info.bytes_acked {
            Some(v) => {
                header |= INFO_HAS_BYTES_ACKED;
                v
            }
            None => 0,
        };
        let bytes_sent = match info.bytes_sent {
            Some(v) => {
                header |= INFO_HAS_BYTES_SENT;
                v
            }
            None => 0,
        };
        let bytes_received = match info.bytes_received {
            Some(v) => {
                header |= INFO_HAS_BYTES_RECEIVED;
                v
            }
            None => 0,
        };
        let pacing_rate = match info.pacing_rate_bps {
            Some(v) => {
                header |= INFO_HAS_PACING_RATE;
                v
            }
            None => 0,
        };
        let delivery_rate = match info.delivery_rate_bps {
            Some(v) => {
                header |= INFO_HAS_DELIVERY_RATE;
                v
            }
            None => 0,
        };
        let unsent = match info.unsent_bytes {
            Some(v) => {
                header |= INFO_HAS_UNSENT_BYTES;
                v
            }
            None => 0,
        };
        let peer_window = match info.peer_window_bytes {
            Some(v) => {
                header |= INFO_HAS_PEER_WINDOW_BYTES;
                v
            }
            None => 0,
        };
        if let Some(app_limited) = info.delivery_rate_app_limited {
            header |= INFO_HAS_APP_LIMITED;
            if app_limited {
                header |= INFO_APP_LIMITED_VAL;
            }
        }
        Self {
            words: [
                header,
                (info.rtt_us as u64) | ((info.rttvar_us as u64) << 32),
                (min_rtt as u64) | ((info.snd_mss as u64) << 32),
                (info.snd_cwnd_bytes as u64) | ((info.snd_ssthresh_bytes as u64) << 32),
                info.retransmits,
                (reordering as u64) | ((lost as u64) << 32),
                unacked as u64,
                bytes_acked,
                bytes_sent,
                bytes_received,
                pacing_rate,
                delivery_rate,
                (unsent as u64) | ((peer_window as u64) << 32),
            ],
        }
    }

    pub const fn decode(&self) -> Option<TcpInfo> {
        let header = self.words[0];
        if header & !INFO_HEADER_KNOWN != 0 {
            return None;
        }
        let Some(state) = TcpState::from_tag((header & 0xff) as u8) else {
            return None;
        };
        let rtt_us = self.words[1] as u32;
        let rttvar_us = (self.words[1] >> 32) as u32;
        let min_rtt_raw = self.words[2] as u32;
        let snd_mss = (self.words[2] >> 32) as u32;
        let snd_cwnd_bytes = self.words[3] as u32;
        let snd_ssthresh_bytes = (self.words[3] >> 32) as u32;
        let retransmits = self.words[4];
        let reordering_raw = self.words[5] as u32;
        let lost_raw = (self.words[5] >> 32) as u32;
        if self.words[6] > u32::MAX as u64 {
            return None;
        }
        let unacked_raw = self.words[6] as u32;
        let min_rtt_us = if header & INFO_HAS_MIN_RTT != 0 {
            Some(min_rtt_raw)
        } else {
            if min_rtt_raw != 0 {
                return None;
            }
            None
        };
        let reordering = if header & INFO_HAS_REORDERING != 0 {
            Some(reordering_raw)
        } else {
            if reordering_raw != 0 {
                return None;
            }
            None
        };
        let lost_packets = if header & INFO_HAS_LOST_PACKETS != 0 {
            Some(lost_raw)
        } else {
            if lost_raw != 0 {
                return None;
            }
            None
        };
        let unacked_packets = if header & INFO_HAS_UNACKED_PACKETS != 0 {
            Some(unacked_raw)
        } else {
            if unacked_raw != 0 {
                return None;
            }
            None
        };
        let bytes_acked = if header & INFO_HAS_BYTES_ACKED != 0 {
            Some(self.words[7])
        } else {
            if self.words[7] != 0 {
                return None;
            }
            None
        };
        let bytes_sent = if header & INFO_HAS_BYTES_SENT != 0 {
            Some(self.words[8])
        } else {
            if self.words[8] != 0 {
                return None;
            }
            None
        };
        let bytes_received = if header & INFO_HAS_BYTES_RECEIVED != 0 {
            Some(self.words[9])
        } else {
            if self.words[9] != 0 {
                return None;
            }
            None
        };
        let pacing_rate_bps = if header & INFO_HAS_PACING_RATE != 0 {
            Some(self.words[10])
        } else {
            if self.words[10] != 0 {
                return None;
            }
            None
        };
        let delivery_rate_bps = if header & INFO_HAS_DELIVERY_RATE != 0 {
            Some(self.words[11])
        } else {
            if self.words[11] != 0 {
                return None;
            }
            None
        };
        let delivery_rate_app_limited = if header & INFO_HAS_APP_LIMITED != 0 {
            Some(header & INFO_APP_LIMITED_VAL != 0)
        } else {
            if header & INFO_APP_LIMITED_VAL != 0 {
                return None;
            }
            None
        };
        let unsent_raw = self.words[12] as u32;
        let peer_window_raw = (self.words[12] >> 32) as u32;
        let unsent_bytes = if header & INFO_HAS_UNSENT_BYTES != 0 {
            Some(unsent_raw)
        } else {
            if unsent_raw != 0 {
                return None;
            }
            None
        };
        let peer_window_bytes = if header & INFO_HAS_PEER_WINDOW_BYTES != 0 {
            Some(peer_window_raw)
        } else {
            if peer_window_raw != 0 {
                return None;
            }
            None
        };
        Some(TcpInfo {
            state,
            rtt_us,
            rttvar_us,
            min_rtt_us,
            snd_mss,
            snd_cwnd_bytes,
            snd_ssthresh_bytes,
            retransmits,
            reordering,
            lost_packets,
            unacked_packets,
            bytes_acked,
            bytes_sent,
            bytes_received,
            pacing_rate_bps,
            delivery_rate_bps,
            delivery_rate_app_limited,
            unsent_bytes,
            peer_window_bytes,
        })
    }

    pub fn to_wire(&self) -> [u8; TCP_INFO_WIRE_BYTES] {
        let mut out = [0u8; TCP_INFO_WIRE_BYTES];
        for (i, word) in self.words.iter().enumerate() {
            out[i * 8..(i + 1) * 8].copy_from_slice(&word.to_le_bytes());
        }
        out
    }

    pub fn from_wire(bytes: &[u8]) -> Option<Self> {
        if bytes.len() != TCP_INFO_WIRE_BYTES {
            return None;
        }
        let mut words = [0u64; TCP_INFO_ABI_WORDS];
        for (i, word) in words.iter_mut().enumerate() {
            let chunk: [u8; 8] = bytes[i * 8..(i + 1) * 8].try_into().ok()?;
            *word = u64::from_le_bytes(chunk);
        }
        let abi = Self { words };
        abi.decode()?;
        Some(abi)
    }
}

/// Encodes `TcpInfo` into its fixed 104-byte little-endian wire form for `provide.fill`.
pub fn encode_tcp_info(info: &TcpInfo) -> [u8; TCP_INFO_WIRE_BYTES] {
    TcpInfoAbi::encode(info).to_wire()
}

/// Decodes and validates a 104-byte `TcpInfo` wire payload.
pub fn decode_tcp_info(bytes: &[u8]) -> Option<TcpInfo> {
    TcpInfoAbi::from_wire(bytes)?.decode()
}

/// Flat 2-word (`16`-byte) `#[repr(C)]` ABI block for `Option<RxStamp>`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct RxStampAbi {
    pub words: [u64; RX_STAMP_ABI_WORDS],
}

impl RxStampAbi {
    pub const fn encode(stamp: Option<RxStamp>) -> Self {
        match stamp {
            None => Self { words: [0, 0] },
            Some(s) => Self {
                words: [
                    1 | ((s.domain as u64) << 8) | ((s.quality as u64) << 16),
                    s.ns,
                ],
            },
        }
    }

    pub const fn decode(&self) -> Option<Option<RxStamp>> {
        if self.words[0] == 0 {
            if self.words[1] != 0 {
                return None;
            }
            return Some(None);
        }
        if self.words[0] & !0x00ff_ff01 != 0 || self.words[0] & 1 == 0 {
            return None;
        }
        let Some(domain) = TimestampDomain::from_tag(((self.words[0] >> 8) & 0xff) as u8) else {
            return None;
        };
        let Some(quality) = StampQuality::from_tag(((self.words[0] >> 16) & 0xff) as u8) else {
            return None;
        };
        Some(Some(RxStamp {
            domain,
            quality,
            ns: self.words[1],
        }))
    }
}

/// Flat 3-word (`24`-byte) `#[repr(C)]` ABI block for `TxStamp`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct TxStampAbi {
    pub words: [u64; TX_STAMP_ABI_WORDS],
}

impl TxStampAbi {
    pub const fn encode(stamp: TxStamp) -> Self {
        Self {
            words: [
                stamp.key,
                (stamp.seq as u64) | ((stamp.stage as u64) << 32) | ((stamp.domain as u64) << 40),
                stamp.ns,
            ],
        }
    }

    pub const fn decode(&self) -> Option<TxStamp> {
        if self.words[1] >> 48 != 0 {
            return None;
        }
        let seq = self.words[1] as u32;
        let Some(stage) = TxStage::from_tag(((self.words[1] >> 32) & 0xff) as u8) else {
            return None;
        };
        let Some(domain) = TimestampDomain::from_tag(((self.words[1] >> 40) & 0xff) as u8) else {
            return None;
        };
        Some(TxStamp {
            key: self.words[0],
            seq,
            stage,
            domain,
            ns: self.words[2],
        })
    }
}
