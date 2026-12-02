//! PID 1 passes named sockets starting at descriptor 3 in unspecified order.
use super::above_launch_slots;
use super::ingress::Edge;
use hirsel_core_net::ingress::rights::option;
use hirsel_rt_kernel::host::sys;
use std::io;
use std::net::{TcpListener, UdpSocket};

fn invalid(why: &str) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidInput,
        format!("systemd socket activation: {why}"),
    )
}

pub(super) fn take(public_ports: bool) -> io::Result<Edge> {
    let get = |key| std::env::var(key).map_err(|_| invalid(key));
    if get("LISTEN_PID")? != std::process::id().to_string() {
        return Err(invalid("expected activation for this process"));
    }
    let names = get("LISTEN_FDNAMES")?;
    let mut http = None;
    let mut https = None;
    let mut quic = None;
    let count = get("LISTEN_FDS")?;
    if !(count == "1" && names == "http" || count == "3" && names.split(':').count() == 3) {
        return Err(invalid("expected http alone or http, https and quic"));
    }
    for (raw, name) in (3..6).zip(names.split(':')) {
        // CLI startup marked inherited descriptors close-on-exec. Borrow their
        // numbers only to duplicate them above all child ABI slots.
        let fd = above_launch_slots(raw)?;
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
        if address.port() == 0
            || public_ports && address.port() != if name == "http" { 80 } else { 443 }
        {
            return Err(invalid("public socket is bound to the wrong port"));
        }
    }
    let http = http.ok_or_else(|| invalid("missing http"))?;
    if let (Some(https), Some(quic)) = (&https, &quic)
        && (https.local_addr()? != quic.local_addr()?
            || http.local_addr()?.ip() != https.local_addr()?.ip())
    {
        return Err(invalid("edge addresses disagree"));
    }
    Ok(Edge { http, https, quic })
}
