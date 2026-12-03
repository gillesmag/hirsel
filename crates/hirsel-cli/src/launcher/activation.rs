//! PID 1 passes named sockets starting at descriptor 3 in unspecified order.
use super::above_launch_slots;
use super::ingress::Edge;
use hirsel_core_net::ingress::rights::option;
use hirsel_rt_kernel::host::sys;
use std::io;
use std::net::{TcpListener, UdpSocket};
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

pub(super) fn take(
    expected_ports: Option<super::up::Ports>,
    require_edge: bool,
) -> io::Result<Activated> {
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
