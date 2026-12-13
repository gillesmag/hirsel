//! Native UDP timestamp carriers, `Option[RxStamp]` niche layout,
//! `busy_poll_us` / `hw_timestamps` allowances, and fail-closed recording gate.
//!
use super::transport;
use crate::{
    net::other_code,
    os_net::{EXHAUSTED, signal},
};
use hirsel_core_net::{
    tcp_options::{
        OPTION_UNSUPPORTED, RECORDING_UNSUPPORTED, RxStamp, StampQuality, TimestampDomain,
    },
    udp::{Options, TxPacket},
};
use hirsel_rt_kernel::provider::{Outcome, Provider};
use std::{
    io,
    mem::{align_of, offset_of, size_of},
    net::SocketAddr,
};

#[repr(C)]
#[derive(Clone, Copy)]
pub(super) struct CoreAddr {
    pub(super) ip: hirsel_core_net::Ip,
    pub(super) port: u16,
}

impl From<CoreAddr> for SocketAddr {
    fn from(address: CoreAddr) -> Self {
        SocketAddr::new(address.ip.into(), address.port)
    }
}

impl From<SocketAddr> for CoreAddr {
    fn from(address: SocketAddr) -> Self {
        Self {
            ip: address.ip().into(),
            port: address.port(),
        }
    }
}

// The packet types are single-case Core variants with aligned payloads.
#[repr(C)]
#[derive(Clone, Copy)]
pub(super) struct TxCarrier {
    pub(super) case: u8,
    pub(super) at: u64,
    pub(super) len: u64,
    pub(super) to: CoreAddr,
    pub(super) ecn: u8,
    pub(super) dscp: u8,
}

impl From<TxCarrier> for TxPacket {
    fn from(packet: TxCarrier) -> Self {
        Self {
            to: packet.to.into(),
            at: packet.at,
            len: packet.len,
            ecn: packet.ecn,
            dscp: packet.dscp,
        }
    }
}

#[repr(C)]
pub(super) struct PacketCarrier {
    pub(super) case: u8,
    pub(super) stamp: OptionRxStampCarrier,
    pub(super) at: u64,
    pub(super) len: u64,
    pub(super) peer: CoreAddr,
    pub(super) truncated: bool,
    pub(super) ecn: u8,
}

/// Matches Hirsel's niche-optimized `Option[RxStamp]` layout:
/// - Size: 16 bytes, Align: 8 bytes
/// - `ns: u64` at offset 0
/// - `domain_or_none: u8` at offset 8 (`0` = Software, `1` = Hardware, `2` = `None` niche)
/// - `quality: u8` at offset 9 (`0` = Exact, `1` = Coalesced, `2` = Unavailable)
/// - `_pad: [u8; 6]` at offset 10..16
#[repr(C)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct OptionRxStampCarrier {
    pub(super) ns: u64,
    pub(super) domain_or_none: u8,
    pub(super) quality: u8,
    pub(super) _pad: [u8; 6],
}

impl OptionRxStampCarrier {
    pub(super) const NONE: Self = Self {
        ns: 0,
        domain_or_none: 2,
        quality: 0,
        _pad: [0; 6],
    };

    pub(super) const fn from_option(stamp: Option<RxStamp>) -> Self {
        match stamp {
            None => Self::NONE,
            Some(s) => Self {
                ns: s.ns,
                domain_or_none: s.domain as u8,
                quality: s.quality as u8,
                _pad: [0; 6],
            },
        }
    }

    pub(super) const fn to_option(self) -> Option<RxStamp> {
        if self.domain_or_none == 2 {
            return None;
        }
        let Some(domain) = TimestampDomain::from_tag(self.domain_or_none) else {
            return None;
        };
        let Some(quality) = StampQuality::from_tag(self.quality) else {
            return None;
        };
        Some(RxStamp {
            domain,
            quality,
            ns: self.ns,
        })
    }
}

const _: () = {
    assert!(size_of::<OptionRxStampCarrier>() == 16);
    assert!(align_of::<OptionRxStampCarrier>() == 8);
    assert!(size_of::<PacketCarrier>() == 64);
    assert!(align_of::<PacketCarrier>() == 8);
    assert!(offset_of!(PacketCarrier, stamp) == 8);
    assert!(offset_of!(PacketCarrier, at) == 24);
    assert!(offset_of!(PacketCarrier, len) == 32);
    assert!(offset_of!(PacketCarrier, peer) == 40);
    assert!(offset_of!(PacketCarrier, truncated) == 60);
    assert!(offset_of!(PacketCarrier, ecn) == 61);
};

/// Fail-closed recording gate: any UDP open/bind/bind_group requesting
/// `busy_poll_us > 0` or `stamps: Some(_)` fails closed with `Other(RECORDING_UNSUPPORTED)`
/// under active recording/replay, while legacy default UDP continues unchanged.
pub(super) fn check_recording_gate(
    served: bool,
    provider: &Provider,
    options: Options,
) -> Result<(), Outcome> {
    if !served && options.has_p3_options() && crate::net::recording_active(Some(provider)) {
        return Err(other_code(RECORDING_UNSUPPORTED));
    }
    Ok(())
}

/// Enforce native `host.net.busy_poll_us` (default `0`) and `host.net.hw_timestamps`
/// (default `false`) allowances plus OS timestamp/busy-poll support before creating
/// any UDP descriptor or reserving `host.udp.kernel_bytes`.
pub(super) fn check_native_allowances(options: Options) -> Result<(), Outcome> {
    if options.busy_poll_us() > 0 {
        let max_busy_poll = hirsel_rt_reactor::busy_poll_us().map_err(transport)?;
        if options.busy_poll_us() > max_busy_poll {
            return Err(signal(EXHAUSTED));
        }
    }
    if let Some(stamps) = options.stamps()
        && matches!(stamps.domain, TimestampDomain::Hardware)
    {
        let hw_allowed = hirsel_rt_reactor::timestamp_settings()
            .map_err(transport)?
            .hw_timestamps;
        if !hw_allowed {
            return Err(signal(EXHAUSTED));
        }
    }
    Ok(())
}

pub(super) fn map_socket_error(problem: io::Error) -> Outcome {
    match problem.raw_os_error() {
        Some(libc::ENOPROTOOPT | libc::EOPNOTSUPP) => other_code(OPTION_UNSUPPORTED),
        _ => transport(problem),
    }
}
