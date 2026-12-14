//! Portable TCP transport metrics extraction (`net.info` / `read_info` / `write_info` / `shared_info`).
//!
//! - Linux: `getsockopt(fd, IPPROTO_TCP, TCP_INFO)` against `<linux/tcp.h>` uapi layout,
//!   refusing replies shorter than the 104-byte mandatory prefix, guarding every later field
//!   on `optlen`, and normalizing `snd_cwnd` and `snd_ssthresh` from segments to bytes.
//! - Darwin: `getsockopt(fd, IPPROTO_TCP, 0x106)` (`TCP_CONNECTION_INFO`) against XNU
//!   `bsd/netinet/tcp.h` 112-byte layout (`SizeofTCPConnectionInfo = 0x70`), with ms-to-us
//!   normalization for `rtt_us` and `rttvar_us`, preserving byte-native congestion window
//!   fields, refusing short replies, and leaving Linux-only and unproved `Option` fields `None`.
use hirsel_core_net::tcp_options::{TcpInfo, TcpState};
use std::{
    mem::{offset_of, size_of},
    os::fd::RawFd,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TcpInfoError {
    /// The descriptor is not a TCP socket (e.g. Unix stream, pipe, datagram) or the OS lacks support.
    Unsupported,
    Os(i32),
}

/// Prefix of Linux `<linux/tcp.h>` `struct tcp_info` through `tcpi_snd_wnd` (232 bytes).
///
/// Defined explicitly instead of using `libc::tcp_info`, because glibc's `<netinet/tcp.h>`
/// stops at `tcpi_total_retrans` (104 bytes) and omits byte counters, `tcpi_min_rtt`,
/// `tcpi_pacing_rate`, `tcpi_delivery_rate`, and byte 7 (`tcpi_delivery_rate_app_limited`).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct LinuxTcpInfo {
    pub tcpi_state: u8,
    pub tcpi_ca_state: u8,
    pub tcpi_retransmits: u8,
    pub tcpi_probes: u8,
    pub tcpi_backoff: u8,
    pub tcpi_options: u8,
    pub tcpi_wscale: u8,
    /// Bit 0 (little-endian) / bit 7 (big-endian) is `tcpi_delivery_rate_app_limited` (Linux 4.9+).
    pub tcpi_flags_bitfield: u8,

    pub tcpi_rto: u32,
    pub tcpi_ato: u32,
    pub tcpi_snd_mss: u32,
    pub tcpi_rcv_mss: u32,

    pub tcpi_unacked: u32,
    pub tcpi_sacked: u32,
    pub tcpi_lost: u32,
    pub tcpi_retrans: u32,
    pub tcpi_fackets: u32,

    pub tcpi_last_data_sent: u32,
    pub tcpi_last_ack_sent: u32,
    pub tcpi_last_data_recv: u32,
    pub tcpi_last_ack_recv: u32,

    pub tcpi_pmtu: u32,
    pub tcpi_rcv_ssthresh: u32,
    pub tcpi_rtt: u32,
    pub tcpi_rttvar: u32,
    pub tcpi_snd_ssthresh: u32,
    pub tcpi_snd_cwnd: u32,
    pub tcpi_advmss: u32,
    pub tcpi_reordering: u32,

    pub tcpi_rcv_rtt: u32,
    pub tcpi_rcv_space: u32,

    pub tcpi_total_retrans: u32,

    pub tcpi_pacing_rate: u64,
    pub tcpi_max_pacing_rate: u64,
    pub tcpi_bytes_acked: u64,
    pub tcpi_bytes_received: u64,
    pub tcpi_segs_out: u32,
    pub tcpi_segs_in: u32,

    pub tcpi_notsent_bytes: u32,
    pub tcpi_min_rtt: u32,
    pub tcpi_data_segs_in: u32,
    pub tcpi_data_segs_out: u32,

    pub tcpi_delivery_rate: u64,

    pub tcpi_busy_time: u64,
    pub tcpi_rwnd_limited: u64,
    pub tcpi_sndbuf_limited: u64,

    pub tcpi_delivered: u32,
    pub tcpi_delivered_ce: u32,

    pub tcpi_bytes_sent: u64,
    pub tcpi_bytes_retrans: u64,
    pub tcpi_dsack_dups: u32,
    pub tcpi_reord_seen: u32,
    pub tcpi_rcv_ooopack: u32,
    pub tcpi_snd_wnd: u32,
}

const _: () = {
    assert!(offset_of!(LinuxTcpInfo, tcpi_state) == 0);
    assert!(offset_of!(LinuxTcpInfo, tcpi_flags_bitfield) == 7);
    assert!(offset_of!(LinuxTcpInfo, tcpi_rto) == 8);
    assert!(offset_of!(LinuxTcpInfo, tcpi_snd_mss) == 16);
    assert!(offset_of!(LinuxTcpInfo, tcpi_unacked) == 24);
    assert!(offset_of!(LinuxTcpInfo, tcpi_lost) == 32);
    assert!(offset_of!(LinuxTcpInfo, tcpi_rtt) == 68);
    assert!(offset_of!(LinuxTcpInfo, tcpi_rttvar) == 72);
    assert!(offset_of!(LinuxTcpInfo, tcpi_snd_ssthresh) == 76);
    assert!(offset_of!(LinuxTcpInfo, tcpi_snd_cwnd) == 80);
    assert!(offset_of!(LinuxTcpInfo, tcpi_reordering) == 88);
    assert!(offset_of!(LinuxTcpInfo, tcpi_total_retrans) == 100);
    assert!(offset_of!(LinuxTcpInfo, tcpi_pacing_rate) == 104);
    assert!(offset_of!(LinuxTcpInfo, tcpi_bytes_acked) == 120);
    assert!(offset_of!(LinuxTcpInfo, tcpi_bytes_received) == 128);
    assert!(offset_of!(LinuxTcpInfo, tcpi_notsent_bytes) == 144);
    assert!(offset_of!(LinuxTcpInfo, tcpi_min_rtt) == 148);
    assert!(offset_of!(LinuxTcpInfo, tcpi_delivery_rate) == 160);
    assert!(offset_of!(LinuxTcpInfo, tcpi_bytes_sent) == 200);
    assert!(offset_of!(LinuxTcpInfo, tcpi_snd_wnd) == 228);
    assert!(size_of::<LinuxTcpInfo>() == 232);
};

/// Portable XNU `struct tcp_connection_info` (`TCP_CONNECTION_INFO = 0x106`, 112 bytes).
///
/// Defined explicitly instead of using `libc::tcp_connection_info`, because XNU packs the
/// 15 1-bit `tcpi_tfo_*` flags into one `u32` at offset 52 so `tcpi_txpackets` begins at
/// offset 56 and `sizeof(struct tcp_connection_info) == 112` (`0x70`).
#[repr(C, align(8))]
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct DarwinTcpConnectionInfo {
    pub tcpi_state: u8,
    pub tcpi_snd_wscale: u8,
    pub tcpi_rcv_wscale: u8,
    pub _pad1: u8,
    pub tcpi_options: u32,
    pub tcpi_flags: u32,
    pub tcpi_rto: u32,
    pub tcpi_maxseg: u32,
    pub tcpi_snd_ssthresh: u32,
    pub tcpi_snd_cwnd: u32,
    pub tcpi_snd_wnd: u32,
    pub tcpi_snd_sbbytes: u32,
    pub tcpi_rcv_wnd: u32,
    pub tcpi_rttcur: u32,
    pub tcpi_srtt: u32,
    pub tcpi_rttvar: u32,
    /// Packed 15-bit TFO bitfield word (`tcpi_tfo_cookie_req:1 .. tcpi_tfo_onebyte_proxy:1`).
    pub tcpi_tfo_bits: u32,
    pub tcpi_txpackets: u64,
    pub tcpi_txbytes: u64,
    pub tcpi_txretransmitbytes: u64,
    pub tcpi_rxpackets: u64,
    pub tcpi_rxbytes: u64,
    pub tcpi_rxoutoforderbytes: u64,
    pub tcpi_txretransmitpackets: u64,
}

const _: () = {
    assert!(offset_of!(DarwinTcpConnectionInfo, tcpi_state) == 0);
    assert!(offset_of!(DarwinTcpConnectionInfo, tcpi_maxseg) == 16);
    assert!(offset_of!(DarwinTcpConnectionInfo, tcpi_snd_ssthresh) == 20);
    assert!(offset_of!(DarwinTcpConnectionInfo, tcpi_snd_cwnd) == 24);
    assert!(offset_of!(DarwinTcpConnectionInfo, tcpi_snd_wnd) == 28);
    assert!(offset_of!(DarwinTcpConnectionInfo, tcpi_snd_sbbytes) == 32);
    assert!(offset_of!(DarwinTcpConnectionInfo, tcpi_srtt) == 44);
    assert!(offset_of!(DarwinTcpConnectionInfo, tcpi_rttvar) == 48);
    assert!(offset_of!(DarwinTcpConnectionInfo, tcpi_tfo_bits) == 52);
    assert!(offset_of!(DarwinTcpConnectionInfo, tcpi_txpackets) == 56);
    assert!(offset_of!(DarwinTcpConnectionInfo, tcpi_txbytes) == 64);
    assert!(offset_of!(DarwinTcpConnectionInfo, tcpi_rxbytes) == 88);
    assert!(offset_of!(DarwinTcpConnectionInfo, tcpi_txretransmitpackets) == 104);
    assert!(size_of::<DarwinTcpConnectionInfo>() == 112);
};

#[cfg(target_vendor = "apple")]
const DARWIN_TCP_CONNECTION_INFO: libc::c_int = 0x106;

/// Linux `struct tcp_info` through `tcpi_total_retrans`; every mandatory field lives here.
const LINUX_MANDATORY_PREFIX: usize = offset_of!(LinuxTcpInfo, tcpi_pacing_rate);
/// XNU `TCP_CONNECTION_INFO` is only accepted whole.
const DARWIN_MANDATORY_PREFIX: usize = size_of::<DarwinTcpConnectionInfo>();

#[inline]
const fn covers(optlen: usize, offset: usize, field_size: usize) -> bool {
    optlen >= offset + field_size
}

pub(crate) const fn linux_state(code: u8) -> TcpState {
    match code {
        1 => TcpState::Established,
        2 => TcpState::SynSent,
        3 => TcpState::SynRecv,
        4 => TcpState::FinWait1,
        5 => TcpState::FinWait2,
        6 => TcpState::TimeWait,
        7 => TcpState::Close,
        8 => TcpState::CloseWait,
        9 => TcpState::LastAck,
        10 => TcpState::Listen,
        11 => TcpState::Closing,
        _ => TcpState::Unknown,
    }
}

pub(crate) const fn darwin_state(code: u8) -> TcpState {
    match code {
        0 => TcpState::Close,
        1 => TcpState::Listen,
        2 => TcpState::SynSent,
        3 => TcpState::SynRecv,
        4 => TcpState::Established,
        5 => TcpState::CloseWait,
        6 => TcpState::FinWait1,
        7 => TcpState::Closing,
        8 => TcpState::LastAck,
        9 => TcpState::FinWait2,
        10 => TcpState::TimeWait,
        _ => TcpState::Unknown,
    }
}

#[inline]
const fn app_limited_bit(bitfield: u8) -> bool {
    #[cfg(target_endian = "little")]
    {
        (bitfield & 1) != 0
    }
    #[cfg(target_endian = "big")]
    {
        (bitfield & 0x80) != 0
    }
}

/// Normalize a raw Linux `tcp_info` buffer of `optlen` kernel-written bytes into `TcpInfo`.
///
/// A reply shorter than the mandatory prefix is refused rather than read as zeros; fields past
/// the prefix are guarded on `optlen` and yield `None` when the kernel did not write them.
pub(crate) fn normalize_linux(raw: &LinuxTcpInfo, optlen: usize) -> Result<TcpInfo, TcpInfoError> {
    if optlen < LINUX_MANDATORY_PREFIX {
        return Err(TcpInfoError::Unsupported);
    }
    let has = |offset, size| covers(optlen, offset, size);
    let min_rtt_us = has(offset_of!(LinuxTcpInfo, tcpi_min_rtt), size_of::<u32>())
        .then_some(raw.tcpi_min_rtt)
        .filter(|&v| v != u32::MAX);
    let bytes_acked = has(offset_of!(LinuxTcpInfo, tcpi_bytes_acked), size_of::<u64>())
        .then_some(raw.tcpi_bytes_acked);
    let bytes_sent = has(offset_of!(LinuxTcpInfo, tcpi_bytes_sent), size_of::<u64>())
        .then_some(raw.tcpi_bytes_sent);
    let bytes_received = has(
        offset_of!(LinuxTcpInfo, tcpi_bytes_received),
        size_of::<u64>(),
    )
    .then_some(raw.tcpi_bytes_received);
    let pacing_rate_bps = has(offset_of!(LinuxTcpInfo, tcpi_pacing_rate), size_of::<u64>())
        .then_some(raw.tcpi_pacing_rate)
        .filter(|&r| r != u64::MAX);
    let has_delivery_rate = has(
        offset_of!(LinuxTcpInfo, tcpi_delivery_rate),
        size_of::<u64>(),
    );
    let delivery_rate_bps = has_delivery_rate.then_some(raw.tcpi_delivery_rate);
    // Linux 4.9 introduced `tcpi_delivery_rate_app_limited` in byte 7 alongside `tcpi_delivery_rate`.
    let delivery_rate_app_limited =
        has_delivery_rate.then_some(app_limited_bit(raw.tcpi_flags_bitfield));
    let unsent_bytes = has(
        offset_of!(LinuxTcpInfo, tcpi_notsent_bytes),
        size_of::<u32>(),
    )
    .then_some(raw.tcpi_notsent_bytes);
    let peer_window_bytes =
        has(offset_of!(LinuxTcpInfo, tcpi_snd_wnd), size_of::<u32>()).then_some(raw.tcpi_snd_wnd);

    Ok(TcpInfo {
        state: linux_state(raw.tcpi_state),
        rtt_us: raw.tcpi_rtt,
        rttvar_us: raw.tcpi_rttvar,
        min_rtt_us,
        snd_mss: raw.tcpi_snd_mss,
        snd_cwnd_bytes: raw.tcpi_snd_cwnd.saturating_mul(raw.tcpi_snd_mss),
        snd_ssthresh_bytes: raw.tcpi_snd_ssthresh.saturating_mul(raw.tcpi_snd_mss),
        retransmits: u64::from(raw.tcpi_total_retrans),
        reordering: Some(raw.tcpi_reordering),
        lost_packets: Some(raw.tcpi_lost),
        unacked_packets: Some(raw.tcpi_unacked),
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

/// Normalize a raw Darwin `tcp_connection_info` buffer of `optlen` bytes into `TcpInfo`.
///
/// Millisecond RTT fields are scaled to microseconds (`saturating_mul(1000)`) and byte-native
/// congestion window fields are preserved. `tcpi_snd_sbbytes` counts in-flight plus unsent bytes
/// and `tcpi_snd_wnd` scaling is unproved, so `unsent_bytes` and `peer_window_bytes` stay `None`.
pub(crate) fn normalize_darwin(
    raw: &DarwinTcpConnectionInfo,
    optlen: usize,
) -> Result<TcpInfo, TcpInfoError> {
    if optlen < DARWIN_MANDATORY_PREFIX {
        return Err(TcpInfoError::Unsupported);
    }
    Ok(TcpInfo {
        state: darwin_state(raw.tcpi_state),
        rtt_us: raw.tcpi_srtt.saturating_mul(1000),
        rttvar_us: raw.tcpi_rttvar.saturating_mul(1000),
        min_rtt_us: None,
        snd_mss: raw.tcpi_maxseg,
        snd_cwnd_bytes: raw.tcpi_snd_cwnd,
        snd_ssthresh_bytes: raw.tcpi_snd_ssthresh,
        retransmits: raw.tcpi_txretransmitpackets,
        reordering: None,
        lost_packets: None,
        unacked_packets: None,
        bytes_acked: None,
        bytes_sent: Some(raw.tcpi_txbytes),
        bytes_received: Some(raw.tcpi_rxbytes),
        pacing_rate_bps: None,
        delivery_rate_bps: None,
        delivery_rate_app_limited: None,
        unsent_bytes: None,
        peer_window_bytes: None,
    })
}

/// Query normalized `TcpInfo` from a live OS file descriptor.
///
/// Returns `Err(TcpInfoError::Unsupported)` for non-TCP sockets (Unix stream, UDP, pipes) and
/// for replies shorter than the host's mandatory prefix.
pub fn tcp_info_fd(fd: RawFd) -> Result<TcpInfo, TcpInfoError> {
    #[cfg(target_os = "linux")]
    {
        let mut raw = LinuxTcpInfo::default();
        let mut optlen = size_of::<LinuxTcpInfo>() as libc::socklen_t;
        loop {
            // SAFETY: `raw` is initialized and writable for `size_of::<LinuxTcpInfo>()` bytes.
            let rc = unsafe {
                libc::getsockopt(
                    fd,
                    libc::IPPROTO_TCP,
                    libc::TCP_INFO,
                    (&raw mut raw).cast(),
                    &mut optlen,
                )
            };
            if rc == 0 {
                let len = (optlen as usize).min(size_of::<LinuxTcpInfo>());
                return normalize_linux(&raw, len);
            }
            let errno = std::io::Error::last_os_error()
                .raw_os_error()
                .unwrap_or(libc::EIO);
            if errno == libc::EINTR {
                continue;
            }
            return Err(match errno {
                libc::EOPNOTSUPP | libc::ENOPROTOOPT | libc::ENOTSOCK | libc::EPROTONOSUPPORT => {
                    TcpInfoError::Unsupported
                }
                other => TcpInfoError::Os(other),
            });
        }
    }
    #[cfg(target_vendor = "apple")]
    {
        let mut raw = DarwinTcpConnectionInfo::default();
        let mut optlen = size_of::<DarwinTcpConnectionInfo>() as libc::socklen_t;
        loop {
            // SAFETY: `raw` is initialized and writable for `size_of::<DarwinTcpConnectionInfo>()` bytes.
            let rc = unsafe {
                libc::getsockopt(
                    fd,
                    libc::IPPROTO_TCP,
                    DARWIN_TCP_CONNECTION_INFO,
                    (&raw mut raw).cast(),
                    &mut optlen,
                )
            };
            if rc == 0 {
                let len = (optlen as usize).min(size_of::<DarwinTcpConnectionInfo>());
                return normalize_darwin(&raw, len);
            }
            let errno = std::io::Error::last_os_error()
                .raw_os_error()
                .unwrap_or(libc::EIO);
            if errno == libc::EINTR {
                continue;
            }
            return Err(match errno {
                libc::EOPNOTSUPP | libc::ENOPROTOOPT | libc::ENOTSOCK | libc::EPROTONOSUPPORT => {
                    TcpInfoError::Unsupported
                }
                libc::EINVAL if !is_inet_socket(fd) => TcpInfoError::Unsupported,
                other => TcpInfoError::Os(other),
            });
        }
    }
    #[cfg(not(any(target_os = "linux", target_vendor = "apple")))]
    {
        let _ = fd;
        Err(TcpInfoError::Unsupported)
    }
}

#[cfg(target_vendor = "apple")]
fn is_inet_socket(fd: RawFd) -> bool {
    // SAFETY: `sockaddr_storage` is POD and written up to `len` bytes by `getsockname`.
    unsafe {
        let mut storage: libc::sockaddr_storage = std::mem::zeroed();
        let mut len = size_of::<libc::sockaddr_storage>() as libc::socklen_t;
        if libc::getsockname(fd, (&raw mut storage).cast(), &mut len) != 0 {
            return false;
        }
        matches!(i32::from(storage.ss_family), libc::AF_INET | libc::AF_INET6)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io::{Read, Write},
        net::{TcpListener, TcpStream},
        os::fd::{AsRawFd, FromRawFd, OwnedFd},
        os::unix::net::UnixStream,
    };

    fn full_linux_sample() -> LinuxTcpInfo {
        LinuxTcpInfo {
            tcpi_state: 1,
            tcpi_flags_bitfield: if cfg!(target_endian = "little") {
                1
            } else {
                0x80
            },
            tcpi_snd_mss: 1448,
            tcpi_unacked: 4,
            tcpi_lost: 2,
            tcpi_rtt: 1234,
            tcpi_rttvar: 56,
            tcpi_snd_ssthresh: 100,
            tcpi_snd_cwnd: 10,
            tcpi_reordering: 3,
            tcpi_total_retrans: 7,
            tcpi_pacing_rate: 12_500_000,
            tcpi_bytes_acked: 4096,
            tcpi_bytes_received: 8192,
            tcpi_min_rtt: 420,
            tcpi_delivery_rate: 9_800_000,
            tcpi_bytes_sent: 16_384,
            tcpi_notsent_bytes: 0,
            tcpi_snd_wnd: 0,
            ..LinuxTcpInfo::default()
        }
    }

    #[test]
    fn linux_full_normalization_and_segment_to_byte_scaling() {
        let raw = full_linux_sample();
        let info = normalize_linux(&raw, size_of::<LinuxTcpInfo>()).unwrap();
        assert_eq!(info.state, TcpState::Established);
        assert_eq!(info.rtt_us, 1234);
        assert_eq!(info.rttvar_us, 56);
        assert_eq!(info.min_rtt_us, Some(420));
        assert_eq!(info.snd_mss, 1448);
        assert_eq!(info.snd_cwnd_bytes, 14_480);
        assert_eq!(info.snd_ssthresh_bytes, 144_800);
        assert_eq!(info.retransmits, 7);
        assert_eq!(info.reordering, Some(3));
        assert_eq!(info.lost_packets, Some(2));
        assert_eq!(info.unacked_packets, Some(4));
        assert_eq!(info.bytes_acked, Some(4096));
        assert_eq!(info.bytes_sent, Some(16_384));
        assert_eq!(info.bytes_received, Some(8192));
        assert_eq!(info.pacing_rate_bps, Some(12_500_000));
        assert_eq!(info.delivery_rate_bps, Some(9_800_000));
        assert_eq!(info.delivery_rate_app_limited, Some(true));
    }

    #[test]
    fn linux_optlen_truncation_guards_extended_fields() {
        let mut raw = full_linux_sample();
        raw.tcpi_notsent_bytes = 777;
        raw.tcpi_snd_wnd = 65_535;

        assert_eq!(normalize_linux(&raw, 103), Err(TcpInfoError::Unsupported));
        assert_eq!(normalize_linux(&raw, 0), Err(TcpInfoError::Unsupported));

        let legacy = normalize_linux(&raw, 104).unwrap();
        assert_eq!(legacy.state, TcpState::Established);
        assert_eq!(legacy.rtt_us, 1234);
        assert_eq!(legacy.snd_mss, 1448);
        assert_eq!(legacy.snd_cwnd_bytes, 14_480);
        assert_eq!(legacy.retransmits, 7);
        assert_eq!(legacy.reordering, Some(3));
        assert_eq!(legacy.lost_packets, Some(2));
        assert_eq!(legacy.unacked_packets, Some(4));
        assert_eq!(legacy.pacing_rate_bps, None);
        assert_eq!(legacy.bytes_acked, None);
        assert_eq!(legacy.bytes_received, None);
        assert_eq!(legacy.min_rtt_us, None);
        assert_eq!(legacy.delivery_rate_bps, None);
        assert_eq!(legacy.delivery_rate_app_limited, None);
        assert_eq!(legacy.bytes_sent, None);
        assert_eq!(legacy.unsent_bytes, None);
        assert_eq!(legacy.peer_window_bytes, None);

        let before_notsent = normalize_linux(&raw, 147).unwrap();
        assert_eq!(before_notsent.unsent_bytes, None);
        assert_eq!(before_notsent.peer_window_bytes, None);

        let with_notsent = normalize_linux(&raw, 148).unwrap();
        assert_eq!(with_notsent.unsent_bytes, Some(777));
        assert_eq!(with_notsent.peer_window_bytes, None);

        let short_min_rtt = normalize_linux(&raw, 151).unwrap();
        assert_eq!(short_min_rtt.bytes_acked, Some(4096));
        assert_eq!(short_min_rtt.bytes_received, Some(8192));
        assert_eq!(short_min_rtt.min_rtt_us, None);
        assert_eq!(short_min_rtt.delivery_rate_bps, None);
        assert_eq!(short_min_rtt.delivery_rate_app_limited, None);
        assert_eq!(short_min_rtt.bytes_sent, None);

        let with_min_rtt = normalize_linux(&raw, 152).unwrap();
        assert_eq!(with_min_rtt.min_rtt_us, Some(420));
        assert_eq!(with_min_rtt.delivery_rate_bps, None);
        assert_eq!(with_min_rtt.delivery_rate_app_limited, None);

        let with_delivery = normalize_linux(&raw, 168).unwrap();
        assert_eq!(with_delivery.delivery_rate_bps, Some(9_800_000));
        assert_eq!(with_delivery.delivery_rate_app_limited, Some(true));
        assert_eq!(with_delivery.bytes_sent, None);

        let before_wnd = normalize_linux(&raw, 231).unwrap();
        assert_eq!(before_wnd.bytes_sent, Some(16_384));
        assert_eq!(before_wnd.unsent_bytes, Some(777));
        assert_eq!(before_wnd.peer_window_bytes, None);

        let full = normalize_linux(&raw, 232).unwrap();
        assert_eq!(full.unsent_bytes, Some(777));
        assert_eq!(full.peer_window_bytes, Some(65_535));

        let zeros = normalize_linux(&full_linux_sample(), 232).unwrap();
        assert_eq!(zeros.unsent_bytes, Some(0));
        assert_eq!(zeros.peer_window_bytes, Some(0));
    }

    #[test]
    fn linux_sentinels_and_saturating_math() {
        let mut raw = full_linux_sample();
        raw.tcpi_min_rtt = u32::MAX;
        raw.tcpi_pacing_rate = u64::MAX;
        raw.tcpi_flags_bitfield = 0;
        raw.tcpi_snd_ssthresh = 0x7fff_ffff;
        raw.tcpi_snd_cwnd = u32::MAX;
        raw.tcpi_snd_mss = 1448;
        let info = normalize_linux(&raw, size_of::<LinuxTcpInfo>()).unwrap();
        assert_eq!(info.min_rtt_us, None);
        assert_eq!(info.pacing_rate_bps, None);
        assert_eq!(info.delivery_rate_app_limited, Some(false));
        assert_eq!(info.snd_cwnd_bytes, u32::MAX);
        assert_eq!(info.snd_ssthresh_bytes, u32::MAX);

        let expected = [
            (0, TcpState::Unknown),
            (1, TcpState::Established),
            (2, TcpState::SynSent),
            (3, TcpState::SynRecv),
            (4, TcpState::FinWait1),
            (5, TcpState::FinWait2),
            (6, TcpState::TimeWait),
            (7, TcpState::Close),
            (8, TcpState::CloseWait),
            (9, TcpState::LastAck),
            (10, TcpState::Listen),
            (11, TcpState::Closing),
            (12, TcpState::Unknown),
            (255, TcpState::Unknown),
        ];
        for (code, want) in expected {
            assert_eq!(linux_state(code), want, "linux state {code}");
        }
    }

    #[test]
    fn darwin_normalization_ms_to_us_bytes_preserved_and_linux_fields_none() {
        let raw = DarwinTcpConnectionInfo {
            tcpi_state: 4,
            tcpi_maxseg: 1448,
            tcpi_snd_ssthresh: 65_536,
            tcpi_snd_cwnd: 28_960,
            tcpi_srtt: 12,
            tcpi_rttvar: 3,
            tcpi_txbytes: 123_456,
            tcpi_rxbytes: 654_321,
            tcpi_txretransmitpackets: 5,
            tcpi_snd_wnd: 131_072,
            tcpi_snd_sbbytes: 4096,
            ..DarwinTcpConnectionInfo::default()
        };
        let info = normalize_darwin(&raw, size_of::<DarwinTcpConnectionInfo>()).unwrap();
        assert_eq!(info.state, TcpState::Established);
        assert_eq!(info.rtt_us, 12_000);
        assert_eq!(info.rttvar_us, 3_000);
        assert_eq!(info.snd_mss, 1448);
        assert_eq!(info.snd_cwnd_bytes, 28_960);
        assert_eq!(info.snd_ssthresh_bytes, 65_536);
        assert_eq!(info.retransmits, 5);
        assert_eq!(info.bytes_sent, Some(123_456));
        assert_eq!(info.bytes_received, Some(654_321));
        assert_eq!(info.min_rtt_us, None);
        assert_eq!(info.reordering, None);
        assert_eq!(info.lost_packets, None);
        assert_eq!(info.unacked_packets, None);
        assert_eq!(info.bytes_acked, None);
        assert_eq!(info.pacing_rate_bps, None);
        assert_eq!(info.delivery_rate_bps, None);
        assert_eq!(info.delivery_rate_app_limited, None);
        assert_eq!(info.unsent_bytes, None);
        assert_eq!(info.peer_window_bytes, None);

        let overflow = DarwinTcpConnectionInfo {
            tcpi_srtt: u32::MAX,
            tcpi_rttvar: 5_000_000,
            ..raw
        };
        let sat = normalize_darwin(&overflow, size_of::<DarwinTcpConnectionInfo>()).unwrap();
        assert_eq!(sat.rtt_us, u32::MAX);
        assert_eq!(sat.rttvar_us, u32::MAX);

        assert_eq!(normalize_darwin(&raw, 111), Err(TcpInfoError::Unsupported));
        assert_eq!(normalize_darwin(&raw, 64), Err(TcpInfoError::Unsupported));

        let expected = [
            (0, TcpState::Close),
            (1, TcpState::Listen),
            (2, TcpState::SynSent),
            (3, TcpState::SynRecv),
            (4, TcpState::Established),
            (5, TcpState::CloseWait),
            (6, TcpState::FinWait1),
            (7, TcpState::Closing),
            (8, TcpState::LastAck),
            (9, TcpState::FinWait2),
            (10, TcpState::TimeWait),
            (11, TcpState::Unknown),
            (255, TcpState::Unknown),
        ];
        for (code, want) in expected {
            assert_eq!(darwin_state(code), want, "darwin state {code}");
        }
    }

    #[test]
    fn live_loopback_tcp_info_and_non_tcp_refusal() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let mut client = TcpStream::connect(addr).unwrap();
        let (mut server, _) = listener.accept().unwrap();

        let before = tcp_info_fd(client.as_raw_fd()).unwrap();
        assert_eq!(before.state, TcpState::Established);
        assert!(before.snd_mss > 0, "snd_mss={}", before.snd_mss);
        assert!(
            before.snd_cwnd_bytes >= before.snd_mss,
            "cwnd={} mss={}",
            before.snd_cwnd_bytes,
            before.snd_mss
        );

        let payload = vec![0x5a_u8; 4096];
        client.write_all(&payload).unwrap();
        let mut buf = vec![0u8; 4096];
        server.read_exact(&mut buf).unwrap();
        server.write_all(&payload).unwrap();
        client.read_exact(&mut buf).unwrap();

        let after = tcp_info_fd(client.as_raw_fd()).unwrap();
        assert_eq!(after.state, TcpState::Established);
        assert!(after.bytes_sent.unwrap() >= before.bytes_sent.unwrap() + 4096);
        assert!(after.bytes_received.unwrap() >= before.bytes_received.unwrap() + 4096);
        #[cfg(target_os = "linux")]
        assert!(after.bytes_acked.unwrap() >= before.bytes_acked.unwrap() + 4096);

        let (u1, _u2) = UnixStream::pair().unwrap();
        assert_eq!(tcp_info_fd(u1.as_raw_fd()), Err(TcpInfoError::Unsupported));

        let mut fds = [0; 2];
        // SAFETY: `fds` is a valid 2-element i32 array.
        assert_eq!(unsafe { libc::pipe(fds.as_mut_ptr()) }, 0);
        // SAFETY: `pipe` transferred two fresh descriptors.
        let (r, w) = unsafe { (OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1])) };
        assert_eq!(tcp_info_fd(r.as_raw_fd()), Err(TcpInfoError::Unsupported));
        assert_eq!(tcp_info_fd(w.as_raw_fd()), Err(TcpInfoError::Unsupported));
    }

    #[cfg(target_os = "linux")]
    fn siocoutqnsd(fd: RawFd) -> u32 {
        const SIOCOUTQNSD: libc::c_ulong = 0x894B;
        let mut n: libc::c_int = 0;
        // SAFETY: `SIOCOUTQNSD` writes one `int` into `n`.
        assert_eq!(unsafe { libc::ioctl(fd, SIOCOUTQNSD, &mut n) }, 0);
        u32::try_from(n).unwrap()
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn live_loopback_unsent_and_peer_window_track_a_stalled_peer() {
        use std::io::ErrorKind;
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let mut client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (mut server, _) = listener.accept().unwrap();
        let small: libc::c_int = 4096;
        // SAFETY: `small` is a valid `int` option value for its full length.
        let rc = unsafe {
            libc::setsockopt(
                server.as_raw_fd(),
                libc::SOL_SOCKET,
                libc::SO_RCVBUF,
                (&raw const small).cast(),
                size_of::<libc::c_int>() as libc::socklen_t,
            )
        };
        assert_eq!(rc, 0);

        let idle = tcp_info_fd(client.as_raw_fd()).unwrap();
        assert_eq!(idle.unsent_bytes, Some(0));
        assert!(idle.peer_window_bytes.unwrap() > 0);

        client.set_nonblocking(true).unwrap();
        let chunk = [0xa5_u8; 4096];
        let mut written = 0usize;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let stalled = loop {
            loop {
                match client.write(&chunk) {
                    Ok(n) => written += n,
                    Err(e) if e.kind() == ErrorKind::WouldBlock => break,
                    Err(e) => panic!("{e}"),
                }
            }
            let info = tcp_info_fd(client.as_raw_fd()).unwrap();
            let stalled = info.peer_window_bytes == Some(0) && info.unsent_bytes > Some(0);
            if stalled || std::time::Instant::now() > deadline {
                break info;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        };
        assert_eq!(stalled.peer_window_bytes, Some(0));
        let unsent = stalled.unsent_bytes.unwrap();
        assert!(unsent > 0);
        assert_eq!(unsent, siocoutqnsd(client.as_raw_fd()));

        client.set_nonblocking(false).unwrap();
        let mut sink = vec![0u8; written];
        server.read_exact(&mut sink).unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let drained = loop {
            let info = tcp_info_fd(client.as_raw_fd()).unwrap();
            if (info.unsent_bytes == Some(0) && info.peer_window_bytes.unwrap() > 0)
                || std::time::Instant::now() > deadline
            {
                break info;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        };
        assert_eq!(drained.unsent_bytes, Some(0));
        assert!(drained.peer_window_bytes.unwrap() > 0);
    }
}
