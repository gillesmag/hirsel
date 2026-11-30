//! The ingress Execution's half of the launcher's descriptor transfer
//! (docs/spec/launch.md "Ingress rights"). The launcher keeps every group listener and
//! sends a duplicate, with the Front end of one serving child's stream, in one datagram.
mod bootstrap;
pub(crate) use bootstrap::{bootstrap, take_right};
use hirsel_core_net::ingress::{attach_record, rights};
use hirsel_rt_kernel::host::sys;
use std::{
    io,
    net::TcpListener,
    os::fd::{AsRawFd, OwnedFd},
    os::unix::net::{UnixDatagram, UnixStream},
};

/// Consume the next datagram. Every delivered descriptor is closed unless the record
/// names this receiver and transfer and carries a listening TCP socket followed by a
/// connected Unix stream.
fn receive_attachment(
    socket: &UnixDatagram,
    receiver: [u8; 16],
    transfer: u64,
) -> io::Result<(TcpListener, UnixStream)> {
    let invalid = || {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "Front listener and Place stream required",
        )
    };
    let [first, second]: [OwnedFd; 2] = rights::expect(socket, &attach_record(receiver, transfer))?
        .try_into()
        .map_err(|_| invalid())?;
    if rights::option(&first, libc::SOL_SOCKET, libc::SO_TYPE)? != libc::SOCK_STREAM
        || rights::option(&second, libc::SOL_SOCKET, libc::SO_TYPE)? != libc::SOCK_STREAM
        || sys::socket_domain(second.as_raw_fd())? != libc::AF_UNIX
        || !matches!(
            sys::socket_domain(first.as_raw_fd())?,
            libc::AF_INET | libc::AF_INET6
        )
        || !sys::listening(first.as_raw_fd())?
        || sys::listening(second.as_raw_fd())?
    {
        return Err(invalid());
    }
    if let Some(protocol) = sys::PROTOCOL
        && rights::option(&first, libc::SOL_SOCKET, protocol)? != libc::IPPROTO_TCP
    {
        return Err(invalid());
    }
    let listener = TcpListener::from(first);
    let stream = UnixStream::from(second);
    listener.local_addr()?;
    stream.peer_addr()?;
    Ok((listener, stream))
}

#[cfg(test)]
mod tests;
