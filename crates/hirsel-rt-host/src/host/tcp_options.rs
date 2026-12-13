//! Symmetric native TCP option application, refuse-never-clamp readback,
//! `host.tcp.kernel_bytes` / `host.net.busy_poll_us` allowances, and live updates.
#[cfg(feature = "unit-check")]
use crate::os_net::NODELAY_FAULTS;
use crate::{
    net::{NetworkRequest, TcpOptionRequest, other_code},
    os_net::{EXHAUSTED, error, register_socket, retry, signal},
    provider::*,
};
use hirsel_core_net::tcp_options::{
    OPTION_UNSUPPORTED, TcpEffectiveOptions, TcpEffectiveOptionsAbi, TcpKeepalive, TcpOptionUpdate,
    TcpOptions, TimestampDomain, validate_tcp_option_update, validate_tcp_options,
};
use hirsel_rt_kernel::provider::{Outcome, Request};
use hirsel_rt_reactor::{TcpKernelAllowance, TcpKernelCharge, TcpSocketState};
use std::{
    mem::size_of,
    os::fd::{FromRawFd, OwnedFd},
};

#[cfg(not(target_vendor = "apple"))]
const TCP_NOTSENT_LOWAT: i32 = libc::TCP_NOTSENT_LOWAT;
#[cfg(target_vendor = "apple")]
const TCP_NOTSENT_LOWAT: i32 = 0x201;

#[cfg(target_os = "linux")]
const TCP_KEEPIDLE_OPT: i32 = libc::TCP_KEEPIDLE;
#[cfg(target_vendor = "apple")]
const TCP_KEEPIDLE_OPT: i32 = libc::TCP_KEEPALIVE;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum TcpRole {
    Connect,
    Listen,
    Accept,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum TcpOptionError {
    Exhausted,
    Unsupported,
    Invalid,
    Errno(i32),
}

impl TcpOptionError {
    pub(crate) fn into_outcome(self) -> Outcome {
        match self {
            Self::Exhausted => signal(EXHAUSTED),
            Self::Unsupported => other_code(OPTION_UNSUPPORTED),
            Self::Invalid => other_code(libc::EINVAL as u32),
            Self::Errno(code) => error(code),
        }
    }
}

fn set_int(fd: i32, level: i32, name: i32, value: i32) -> Result<(), i32> {
    // SAFETY: borrowed descriptor and initialized scalar socket option.
    retry(|| unsafe {
        libc::setsockopt(
            fd,
            level,
            name,
            (&raw const value).cast(),
            size_of::<i32>() as libc::socklen_t,
        ) as isize
    })
    .map(drop)
}

pub(super) fn get_int(fd: i32, level: i32, name: i32) -> Result<i32, i32> {
    let mut value = 0i32;
    let mut len = size_of::<i32>() as libc::socklen_t;
    // SAFETY: borrowed descriptor and writable int output sized by `len`.
    retry(|| unsafe {
        libc::getsockopt(fd, level, name, (&raw mut value).cast(), &mut len) as isize
    })?;
    Ok(value)
}

fn map_option_errno(code: i32) -> TcpOptionError {
    match code {
        libc::ENOPROTOOPT | libc::EOPNOTSUPP => TcpOptionError::Unsupported,
        other => TcpOptionError::Errno(other),
    }
}

/// Mandatory host/security invariants only (no hidden user-visible TCP defaults):
/// `IPV6_V6ONLY = 1` for IPv6 sockets and `SO_REUSEADDR = 1` for listeners.
/// (`SO_NOSIGPIPE = 1` on Darwin is applied at descriptor creation in `sys::socket`/`accept`.)
pub(crate) fn apply_socket_invariants(fd: i32, family: u8, listener: bool) -> Result<(), i32> {
    if family == 1 {
        set_int(fd, libc::IPPROTO_IPV6, libc::IPV6_V6ONLY, 1)?;
    }
    if listener {
        set_int(fd, libc::SOL_SOCKET, libc::SO_REUSEADDR, 1)?;
    }
    Ok(())
}

pub(crate) fn reserve_tcp_charge(opts: &TcpOptions) -> Result<TcpKernelCharge, TcpOptionError> {
    let allowance = TcpKernelAllowance::configured().map_err(|e| match e.raw_os_error() {
        Some(libc::ENOBUFS) => TcpOptionError::Exhausted,
        Some(code) => TcpOptionError::Errno(code),
        None => TcpOptionError::Exhausted,
    })?;
    allowance
        .reserve(opts.recv_bytes, opts.send_bytes)
        .ok_or(TcpOptionError::Exhausted)
}

pub(crate) fn check_open_allowances(opts: &TcpOptions) -> Result<TcpKernelCharge, TcpOptionError> {
    if !validate_tcp_options(opts) {
        return Err(TcpOptionError::Invalid);
    }
    let charge = reserve_tcp_charge(opts)?;
    if opts.busy_poll_us > 0 {
        let max_busy_poll = hirsel_rt_reactor::busy_poll_us()
            .map_err(|e| TcpOptionError::Errno(e.raw_os_error().unwrap_or(libc::EINVAL)))?;
        if opts.busy_poll_us > max_busy_poll {
            return Err(TcpOptionError::Exhausted);
        }
    }
    if let Some(stamps) = opts.stamps {
        if matches!(stamps.domain, TimestampDomain::Hardware) {
            let hw_allowed = hirsel_rt_reactor::timestamp_settings()
                .map_err(|e| TcpOptionError::Errno(e.raw_os_error().unwrap_or(libc::EINVAL)))?
                .hw_timestamps;
            if !hw_allowed {
                return Err(TcpOptionError::Exhausted);
            }
        }
        #[cfg(not(target_os = "linux"))]
        {
            return Err(TcpOptionError::Unsupported);
        }
    }
    Ok(charge)
}

/// Refuse-never-clamp buffer readback verification:
/// Linux requires `actual >= 2 * requested` (`socket(7)` doubling); Darwin requires `actual >= requested`.
pub(crate) fn check_buffer_readback(
    fd: i32,
    name: i32,
    requested: u32,
) -> Result<(), TcpOptionError> {
    if requested == 0 {
        return Ok(());
    }
    let actual = get_int(fd, libc::SOL_SOCKET, name).map_err(|_| TcpOptionError::Exhausted)?;
    #[cfg(target_os = "linux")]
    let required = u64::from(requested) * 2;
    #[cfg(not(target_os = "linux"))]
    let required = u64::from(requested);
    if actual < 0 || (actual as u64) < required {
        return Err(TcpOptionError::Exhausted);
    }
    Ok(())
}

fn apply_buffer(fd: i32, name: i32, requested: u32) -> Result<(), TcpOptionError> {
    if requested == 0 {
        return Ok(());
    }
    let value = i32::try_from(requested).map_err(|_| TcpOptionError::Invalid)?;
    set_int(fd, libc::SOL_SOCKET, name, value).map_err(|_| TcpOptionError::Exhausted)?;
    check_buffer_readback(fd, name, requested)
}

fn apply_keepalive(fd: i32, keepalive: Option<TcpKeepalive>) -> Result<(), TcpOptionError> {
    match keepalive {
        None => set_int(fd, libc::SOL_SOCKET, libc::SO_KEEPALIVE, 0).map_err(TcpOptionError::Errno),
        Some(k) => {
            set_int(fd, libc::IPPROTO_TCP, TCP_KEEPIDLE_OPT, k.idle_s as i32)
                .map_err(TcpOptionError::Errno)?;
            set_int(
                fd,
                libc::IPPROTO_TCP,
                libc::TCP_KEEPINTVL,
                k.interval_s as i32,
            )
            .map_err(TcpOptionError::Errno)?;
            set_int(fd, libc::IPPROTO_TCP, libc::TCP_KEEPCNT, k.count as i32)
                .map_err(TcpOptionError::Errno)?;
            set_int(fd, libc::SOL_SOCKET, libc::SO_KEEPALIVE, 1).map_err(TcpOptionError::Errno)
        }
    }
}

/// Shared option application for `CONNECT`, `LISTEN`, and `ACCEPT`.
/// Must run before `connect()` or `bind()`+`listen()` for RFC 7323 window scaling.
pub(crate) fn apply_tcp_options(
    fd: i32,
    opts: &TcpOptions,
    role: TcpRole,
) -> Result<(), TcpOptionError> {
    apply_buffer(fd, libc::SO_RCVBUF, opts.recv_bytes)?;
    apply_buffer(fd, libc::SO_SNDBUF, opts.send_bytes)?;

    #[cfg(feature = "unit-check")]
    if matches!(role, TcpRole::Accept)
        && let Some(code) = NODELAY_FAULTS.with_borrow_mut(|queue| queue.pop_front())
    {
        return Err(TcpOptionError::Errno(code));
    }
    set_int(
        fd,
        libc::IPPROTO_TCP,
        libc::TCP_NODELAY,
        i32::from(opts.nodelay),
    )
    .map_err(TcpOptionError::Errno)?;

    if opts.keepalive.is_some() || matches!(role, TcpRole::Accept) {
        apply_keepalive(fd, opts.keepalive)?;
    }

    #[cfg(target_os = "linux")]
    if opts.user_timeout_ms > 0 {
        set_int(
            fd,
            libc::IPPROTO_TCP,
            libc::TCP_USER_TIMEOUT,
            opts.user_timeout_ms as i32,
        )
        .map_err(map_option_errno)?;
    }
    #[cfg(not(target_os = "linux"))]
    if opts.user_timeout_ms > 0 {
        return Err(TcpOptionError::Unsupported);
    }

    if opts.notsent_lowat > 0 || matches!(role, TcpRole::Accept) {
        set_int(
            fd,
            libc::IPPROTO_TCP,
            TCP_NOTSENT_LOWAT,
            opts.notsent_lowat as i32,
        )
        .map_err(map_option_errno)?;
    }

    #[cfg(target_os = "linux")]
    if opts.quick_ack {
        set_int(fd, libc::IPPROTO_TCP, libc::TCP_QUICKACK, 1).map_err(map_option_errno)?;
    }
    #[cfg(not(target_os = "linux"))]
    if opts.quick_ack {
        return Err(TcpOptionError::Unsupported);
    }

    if opts.busy_poll_us > 0 {
        #[cfg(target_os = "linux")]
        {
            match set_int(
                fd,
                libc::SOL_SOCKET,
                libc::SO_BUSY_POLL,
                opts.busy_poll_us as i32,
            ) {
                Ok(()) => {}
                Err(libc::EPERM) => return Err(TcpOptionError::Exhausted),
                Err(code) => return Err(map_option_errno(code)),
            }
            let actual = get_int(fd, libc::SOL_SOCKET, libc::SO_BUSY_POLL)
                .map_err(|_| TcpOptionError::Exhausted)?;
            if actual < 0 || (actual as u32) < opts.busy_poll_us {
                return Err(TcpOptionError::Exhausted);
            }
        }
        #[cfg(not(target_os = "linux"))]
        {
            return Err(TcpOptionError::Unsupported);
        }
    }

    if let Some(stamps) = opts.stamps {
        crate::host::tcp_stamps::apply_socket_timestamps(fd, stamps, role)?;
    }
    Ok(())
}

/// Verify an inherited `LISTEN_FDS` listener against allowances, OS support, and existing
/// `SO_RCVBUF`/`SO_SNDBUF` readback, returning its `TcpKernelCharge`.
pub(crate) fn verify_inherited_listener(
    fd: i32,
    opts: &TcpOptions,
) -> Result<TcpKernelCharge, TcpOptionError> {
    let charge = check_open_allowances(opts)?;
    #[cfg(not(target_os = "linux"))]
    if opts.quick_ack || opts.user_timeout_ms > 0 || opts.busy_poll_us > 0 {
        return Err(TcpOptionError::Unsupported);
    }
    check_buffer_readback(fd, libc::SO_RCVBUF, opts.recv_bytes)?;
    check_buffer_readback(fd, libc::SO_SNDBUF, opts.send_bytes)?;
    Ok(charge)
}

/// Create a nonblocking `CLOEXEC` TCP socket, apply invariants and `TcpOptions`, register it
/// in `n.sockets`, and attach its `TcpSocketState` (`options` + `TcpKernelCharge`).
/// On any failure, closes the descriptor and refunds `TcpKernelCharge` atomically.
pub(crate) unsafe fn open_tcp_socket(
    n: &mut NetworkRequest,
    opts: TcpOptions,
    listener: bool,
) -> Result<u64, TcpOptionError> {
    let charge = check_open_allowances(&opts)?;
    let domain = if n.address.family == 0 {
        libc::AF_INET
    } else {
        libc::AF_INET6
    };
    let fd = retry(|| hirsel_rt_kernel::host::sys::socket(domain, libc::SOCK_STREAM))
        .map_err(TcpOptionError::Errno)? as i32;
    // SAFETY: `sys::socket` returned a fresh uniquely owned descriptor.
    let owned = unsafe { OwnedFd::from_raw_fd(fd) };
    apply_socket_invariants(fd, n.address.family, listener).map_err(TcpOptionError::Errno)?;
    let role = if listener {
        TcpRole::Listen
    } else {
        TcpRole::Connect
    };
    apply_tcp_options(fd, &opts, role)?;
    // SAFETY: request pins `n.sockets` through issue.
    let key = unsafe { register_socket(n, owned) }.map_err(TcpOptionError::Errno)?;
    // SAFETY: `key` was just inserted into `n.sockets`.
    unsafe {
        (*n.sockets).set_tcp_state(key, TcpSocketState::new(opts, Some(charge)));
    }
    Ok(key)
}

/// # Safety
/// For `CONNECT_WITH` / `LISTEN_WITH`, `request.path` points to a pinned `TcpOptionRequest`.
pub(crate) unsafe fn request_tcp_options(request: &Request) -> Result<TcpOptions, TcpOptionError> {
    if matches!(request.operation, CONNECT_WITH | LISTEN_WITH) {
        // SAFETY: `CONNECT_WITH`/`LISTEN_WITH` adapters pin `TcpOptionRequest`.
        let req = unsafe { &*request.path.cast::<TcpOptionRequest>() };
        req.options
            .decode()
            .map(|(opts, _)| opts)
            .ok_or(TcpOptionError::Invalid)
    } else {
        Ok(TcpOptions::defaults())
    }
}

fn apply_tcp_option_update(
    fd: i32,
    update: TcpOptionUpdate,
    stored: &mut TcpOptions,
) -> Result<(), TcpOptionError> {
    if !validate_tcp_option_update(update) {
        return Err(TcpOptionError::Invalid);
    }
    match update {
        TcpOptionUpdate::Nodelay(v) => {
            set_int(fd, libc::IPPROTO_TCP, libc::TCP_NODELAY, i32::from(v))
                .map_err(TcpOptionError::Errno)?;
            stored.nodelay = v;
        }
        TcpOptionUpdate::QuickAck => {
            apply_quick_ack(fd)?;
            stored.quick_ack = true;
        }
        TcpOptionUpdate::Keepalive(k) => {
            apply_keepalive(fd, k)?;
            stored.keepalive = k;
        }
        TcpOptionUpdate::UserTimeoutMs(ms) => {
            #[cfg(target_os = "linux")]
            {
                set_int(fd, libc::IPPROTO_TCP, libc::TCP_USER_TIMEOUT, ms as i32)
                    .map_err(map_option_errno)?;
                stored.user_timeout_ms = ms;
            }
            #[cfg(not(target_os = "linux"))]
            {
                if ms > 0 {
                    return Err(TcpOptionError::Unsupported);
                }
                stored.user_timeout_ms = 0;
            }
        }
        TcpOptionUpdate::NotsentLowat(bytes) => {
            set_int(fd, libc::IPPROTO_TCP, TCP_NOTSENT_LOWAT, bytes as i32)
                .map_err(map_option_errno)?;
            stored.notsent_lowat = bytes;
        }
    }
    Ok(())
}

fn apply_quick_ack(fd: i32) -> Result<(), TcpOptionError> {
    #[cfg(target_os = "linux")]
    {
        set_int(fd, libc::IPPROTO_TCP, libc::TCP_QUICKACK, 1).map_err(map_option_errno)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = fd;
        Err(TcpOptionError::Unsupported)
    }
}

fn read_tcp_effective_options(
    fd: i32,
    stored: TcpOptions,
) -> Result<TcpEffectiveOptions, TcpOptionError> {
    let nodelay =
        get_int(fd, libc::IPPROTO_TCP, libc::TCP_NODELAY).map_err(TcpOptionError::Errno)? != 0;
    let keepalive =
        if get_int(fd, libc::SOL_SOCKET, libc::SO_KEEPALIVE).map_err(TcpOptionError::Errno)? != 0 {
            let idle_s = get_int(fd, libc::IPPROTO_TCP, TCP_KEEPIDLE_OPT)
                .map_err(TcpOptionError::Errno)?
                .max(0) as u32;
            let interval_s = get_int(fd, libc::IPPROTO_TCP, libc::TCP_KEEPINTVL)
                .map_err(TcpOptionError::Errno)?
                .max(0) as u32;
            let count = get_int(fd, libc::IPPROTO_TCP, libc::TCP_KEEPCNT)
                .map_err(TcpOptionError::Errno)?
                .max(0) as u32;
            Some(TcpKeepalive {
                idle_s,
                interval_s,
                count,
            })
        } else {
            None
        };
    #[cfg(target_os = "linux")]
    let user_timeout_ms = get_int(fd, libc::IPPROTO_TCP, libc::TCP_USER_TIMEOUT)
        .map_err(map_option_errno)?
        .max(0) as u32;
    #[cfg(not(target_os = "linux"))]
    let user_timeout_ms = 0;

    let raw_lowat =
        get_int(fd, libc::IPPROTO_TCP, TCP_NOTSENT_LOWAT).map_err(map_option_errno)? as u32;
    let notsent_lowat = if raw_lowat == u32::MAX { 0 } else { raw_lowat };

    let recv_bytes_actual = get_int(fd, libc::SOL_SOCKET, libc::SO_RCVBUF)
        .map_err(TcpOptionError::Errno)?
        .max(0) as u32;
    let send_bytes_actual = get_int(fd, libc::SOL_SOCKET, libc::SO_SNDBUF)
        .map_err(TcpOptionError::Errno)?
        .max(0) as u32;

    #[cfg(target_os = "linux")]
    let busy_poll_us = get_int(fd, libc::SOL_SOCKET, libc::SO_BUSY_POLL)
        .unwrap_or(0)
        .max(0) as u32;
    #[cfg(not(target_os = "linux"))]
    let busy_poll_us = 0;

    Ok(TcpEffectiveOptions {
        nodelay,
        quick_ack_supported: cfg!(target_os = "linux"),
        keepalive,
        user_timeout_ms,
        notsent_lowat,
        recv_bytes_requested: stored.recv_bytes,
        recv_bytes_actual,
        send_bytes_requested: stored.send_bytes,
        send_bytes_actual,
        busy_poll_us,
        stamps: stored.stamps,
    })
}

/// # Safety
/// `request.path` points to a pinned `TcpOptionRequest` and `request.handle` is a live socket key.
pub(crate) unsafe fn step_tcp_option_op(
    request: &mut Request,
    sockets: &mut hirsel_rt_reactor::Sockets,
) -> Outcome {
    let key = request.handle;
    let fd = sockets.fd(key);
    let result = match request.operation {
        TCP_SET_OPTION => {
            // SAFETY: `TCP_SET_OPTION` pins `TcpOptionRequest`.
            let req = unsafe { &*request.path.cast::<TcpOptionRequest>() };
            let Some(update) = TcpOptionUpdate::decode_abi(
                req.update_kind,
                req.update_a0,
                req.update_a1,
                req.update_a2,
            ) else {
                return TcpOptionError::Invalid.into_outcome();
            };
            let Some(stored) = sockets.tcp_options_mut(key) else {
                return TcpOptionError::Unsupported.into_outcome();
            };
            apply_tcp_option_update(fd, update, stored)
        }
        TCP_QUICK_ACK => {
            if sockets.tcp_options(key).is_none() {
                return TcpOptionError::Unsupported.into_outcome();
            }
            apply_quick_ack(fd)
        }
        TCP_OPTIONS => {
            let Some(stored) = sockets.tcp_options(key) else {
                return TcpOptionError::Unsupported.into_outcome();
            };
            match read_tcp_effective_options(fd, stored) {
                Ok(eff) => {
                    // SAFETY: `TCP_OPTIONS` pins `TcpOptionRequest` with writable `effective_out`.
                    let req = unsafe { &*request.path.cast::<TcpOptionRequest>() };
                    if !req.effective_out.is_null() {
                        unsafe {
                            req.effective_out
                                .write(TcpEffectiveOptionsAbi::encode(&eff))
                        };
                    }
                    Ok(())
                }
                Err(err) => Err(err),
            }
        }
        _ => Err(TcpOptionError::Unsupported),
    };
    match result {
        Ok(()) => Outcome::default(),
        Err(err) => err.into_outcome(),
    }
}
