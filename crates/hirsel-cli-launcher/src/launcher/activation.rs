//! Take the public listeners from systemd or bind them for a standalone host.
use super::above_launch_slots;
use super::ingress::Edge;
use super::up::Ports;
use hirsel_core_net::ingress::rights::option;
use hirsel_rt_kernel::host::sys;
use std::io;
use std::net::{TcpListener, UdpSocket};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::net::UnixListener;

pub(super) struct Activated {
    pub edge: Option<Edge>,
    pub operator: Option<UnixListener>,
}

fn invalid(why: &str) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidInput,
        format!("systemd socket activation: {why}"),
    )
}

pub(super) fn open(expected_ports: Option<Ports>, service: bool) -> io::Result<Activated> {
    let has_activation = std::env::var_os("LISTEN_FDS").is_some()
        || service
            && ["LISTEN_PID", "LISTEN_PIDFDID", "LISTEN_FDNAMES"]
                .iter()
                .any(|name| std::env::var_os(name).is_some());
    if has_activation {
        return take(expected_ports, service);
    }

    let edge = if service {
        let ports = expected_ports.expect("host run has public ports");
        Some(Edge {
            http: bind("http", ports.http, libc::SOCK_STREAM)?.into(),
            https: ports
                .https
                .map(|port| bind("https", port, libc::SOCK_STREAM).map(TcpListener::from))
                .transpose()?,
            quic: ports
                .quic
                .map(|port| bind("quic", port, libc::SOCK_DGRAM).map(UdpSocket::from))
                .transpose()?,
        })
    } else {
        None
    };
    Ok(Activated {
        edge,
        operator: None,
    })
}

fn bind(name: &str, port: u16, kind: libc::c_int) -> io::Result<OwnedFd> {
    bind_public_socket(port, kind)
        .map_err(|error| io::Error::new(error.kind(), format!("bind {name} port {port}: {error}")))
}

fn bind_public_socket(port: u16, kind: libc::c_int) -> io::Result<OwnedFd> {
    let raw = sys::socket(libc::AF_INET6, kind);
    if raw < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: socket returned a new descriptor with ownership.
    let fd = unsafe { OwnedFd::from_raw_fd(raw as _) };
    let raw = fd.as_raw_fd();
    let set = |level, option, value: libc::c_int| {
        // SAFETY: the owned socket is live and the option reads one initialized int.
        let result = unsafe {
            libc::setsockopt(
                raw,
                level,
                option,
                (&raw const value).cast(),
                size_of_val(&value) as libc::socklen_t,
            )
        };
        if result < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    };
    set(libc::IPPROTO_IPV6, libc::IPV6_V6ONLY, 0)?;
    set(libc::SOL_SOCKET, libc::SO_REUSEADDR, 1)?;

    // SAFETY: the zeroed address represents the IPv6 wildcard once family and port are set.
    let mut address: libc::sockaddr_in6 = unsafe { std::mem::zeroed() };
    address.sin6_family = libc::AF_INET6 as libc::sa_family_t;
    address.sin6_port = port.to_be();
    let len = size_of_val(&address) as libc::socklen_t;
    // SAFETY: the address is initialized and lives through bind.
    if unsafe { libc::bind(raw, (&raw const address).cast(), len) } < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the bound stream socket is owned. As with systemd's default
    // backlog the kernel clamps this value to its configured maximum.
    if kind == libc::SOCK_STREAM && unsafe { libc::listen(raw, i32::MAX) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(fd)
}

// systemd passes named sockets starting at descriptor 3 in unspecified order.
fn take(expected_ports: Option<Ports>, require_edge: bool) -> io::Result<Activated> {
    let get = |key| std::env::var(key).map_err(|_| invalid(key));
    if get("LISTEN_PID")? != std::process::id().to_string() {
        return Err(invalid("expected activation for this process"));
    }
    let names = get("LISTEN_FDNAMES")?;
    let count: usize = get("LISTEN_FDS")?
        .parse()
        .map_err(|_| invalid("invalid LISTEN_FDS"))?;
    let fd_names: Vec<&str> = names.split(':').collect();
    if !(1..=4).contains(&count) || fd_names.len() != count {
        return Err(invalid(
            "expected operator, http, or http, https and quic descriptors",
        ));
    }
    let mut http = None;
    let mut https = None;
    let mut quic = None;
    let mut operator = None;
    for (raw, name) in (3..3 + count as i32).zip(fd_names) {
        // CLI startup marked inherited descriptors close-on-exec. Borrow their
        // numbers only to duplicate them above all child ABI slots.
        let fd = above_launch_slots(raw)?;
        if name == "operator" {
            if operator.is_some() {
                return Err(invalid("duplicate or unknown descriptor name"));
            }
            if sys::socket_domain(raw)? != libc::AF_UNIX
                || option(&fd, libc::SOL_SOCKET, libc::SO_TYPE)? != libc::SOCK_STREAM
                || !sys::listening(raw)?
            {
                return Err(invalid(
                    "unexpected socket family, type, protocol or listening state",
                ));
            }
            let listener = UnixListener::from(fd);
            listener.set_nonblocking(true)?;
            operator = Some(listener);
            continue;
        }
        let udp = name == "quic";
        let protocol = if udp {
            libc::IPPROTO_UDP
        } else {
            libc::IPPROTO_TCP
        };
        if !matches!(sys::socket_domain(raw)?, libc::AF_INET | libc::AF_INET6)
            || option(&fd, libc::SOL_SOCKET, libc::SO_TYPE)?
                != if udp {
                    libc::SOCK_DGRAM
                } else {
                    libc::SOCK_STREAM
                }
            || !udp && !sys::listening(raw)?
            || sys::PROTOCOL
                .is_some_and(|key| option(&fd, libc::SOL_SOCKET, key).ok() != Some(protocol))
        {
            return Err(invalid(
                "unexpected socket family, type, protocol or listening state",
            ));
        }
        let address = match name {
            "http" if http.is_none() => http.insert(TcpListener::from(fd)).local_addr()?,
            "https" if https.is_none() => https.insert(TcpListener::from(fd)).local_addr()?,
            "quic" if quic.is_none() => {
                let sock = quic.insert(UdpSocket::from(fd));
                if sock.peer_addr().is_ok() {
                    return Err(invalid("quic must be unconnected"));
                }
                sock.local_addr()?
            }
            _ => return Err(invalid("duplicate or unknown descriptor name")),
        };
        if address.port() == 0 {
            return Err(invalid("public socket is bound to the wrong port"));
        }
        if let Some(ports) = expected_ports {
            let expected = match name {
                "http" => Some(ports.http),
                "https" => ports.https,
                "quic" => ports.quic,
                _ => None,
            };
            if expected != Some(address.port()) {
                return Err(invalid("public socket is bound to the wrong port"));
            }
        }
    }
    let edge = match (http, https, quic) {
        (None, None, None) if !require_edge && operator.is_some() => None,
        (Some(http), None, None) => {
            if expected_ports.is_some_and(|ports| ports.https.is_some() || ports.quic.is_some()) {
                return Err(invalid("expected http, https and quic descriptors"));
            }
            Some(Edge {
                http,
                https: None,
                quic: None,
            })
        }
        (Some(http), Some(https), Some(quic)) => {
            let same_quic_port = expected_ports.is_none_or(|ports| ports.https == ports.quic);
            if https.local_addr()?.ip() != quic.local_addr()?.ip()
                || (same_quic_port && https.local_addr()?.port() != quic.local_addr()?.port())
                || http.local_addr()?.ip() != https.local_addr()?.ip()
            {
                return Err(invalid("edge addresses disagree"));
            }
            Some(Edge {
                http,
                https: Some(https),
                quic: Some(quic),
            })
        }
        _ => return Err(invalid("expected http alone or http, https and quic")),
    };
    Ok(Activated { edge, operator })
}
