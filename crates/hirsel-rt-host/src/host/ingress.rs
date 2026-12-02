//! The ingress Execution's half of the launcher's descriptor transfer
//! (docs/spec/launch.md "Ingress rights"). The launcher keeps every group listener and
//! sends a duplicate, with the Front end of one serving child's stream, in one datagram. A
//! group with no listener sends the stream alone.
pub mod bootstrap;
mod unit;
pub use bootstrap::{bootstrap, take_right};
use hirsel_core_net::ingress::{attach_record, rights};
use hirsel_rt_kernel::host::sys;
use std::{
    io,
    net::TcpListener,
    os::fd::AsRawFd,
    os::unix::net::{UnixDatagram, UnixStream},
};

/// Consume the next datagram. Every delivered descriptor is closed unless the record
/// names this receiver and transfer and carries a connected Unix stream, after a listening
/// TCP socket for a group that has a listener.
pub fn receive_attachment(
    socket: &UnixDatagram,
    receiver: [u8; 16],
    transfer: u64,
) -> io::Result<(Option<TcpListener>, UnixStream)> {
    let invalid = || {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "a Place stream, after any Front listener, required",
        )
    };
    let mut rights = rights::expect(socket, &attach_record(receiver, transfer))?;
    let second = rights.pop().ok_or_else(invalid)?;
    let first = rights.pop();
    if !rights.is_empty()
        || rights::option(&second, libc::SOL_SOCKET, libc::SO_TYPE)? != libc::SOCK_STREAM
        || sys::socket_domain(second.as_raw_fd())? != libc::AF_UNIX
        || sys::listening(second.as_raw_fd())?
    {
        return Err(invalid());
    }
    let listener = match first {
        None => None,
        Some(first) => {
            if rights::option(&first, libc::SOL_SOCKET, libc::SO_TYPE)? != libc::SOCK_STREAM
                || !matches!(
                    sys::socket_domain(first.as_raw_fd())?,
                    libc::AF_INET | libc::AF_INET6
                )
                || !sys::listening(first.as_raw_fd())?
            {
                return Err(invalid());
            }
            if let Some(protocol) = sys::PROTOCOL
                && rights::option(&first, libc::SOL_SOCKET, protocol)? != libc::IPPROTO_TCP
            {
                return Err(invalid());
            }
            let listener = TcpListener::from(first);
            listener.local_addr()?;
            Some(listener)
        }
    };
    let stream = UnixStream::from(second);
    stream.peer_addr()?;
    Ok((listener, stream))
}
