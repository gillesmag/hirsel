//! The launcher's private descriptor transfer to the supervised ingress Execution
//! (docs/spec/launch.md "Ingress rights"). The launcher keeps every group listener and
//! sends a duplicate, with the Front end of one serving child's stream, in one datagram.
mod bootstrap;
mod rights;
pub use bootstrap::{CONTROL_FD, INGRESS_ENV, IngressStart, RIGHTS_FD};
pub(crate) use bootstrap::{bootstrap, take_right};
use hirsel_rt_kernel::host::sys;
use std::{
    io,
    net::TcpListener,
    os::fd::{AsFd, AsRawFd, OwnedFd},
    os::unix::net::{UnixDatagram, UnixStream},
};

const VERSION: u8 = 1;
const ATTACH: u8 = 1;
const ATTACH_LEN: usize = 26;

/// The record of one transfer: the receiver incarnation it is addressed to and its
/// single-use number. The supervisor's control frame names the child under the same number.
fn attach_record(receiver: [u8; 16], transfer: u64) -> [u8; ATTACH_LEN] {
    let mut record = [0; ATTACH_LEN];
    record[..2].copy_from_slice(&[VERSION, ATTACH]);
    record[2..18].copy_from_slice(&receiver);
    record[18..].copy_from_slice(&transfer.to_le_bytes());
    record
}

/// Send the listener and the Front end of the Place stream. WouldBlock leaves both
/// with the launcher.
fn send_attachment(
    socket: &UnixDatagram,
    receiver: [u8; 16],
    transfer: u64,
    listener: &TcpListener,
    stream: &UnixStream,
) -> io::Result<()> {
    rights::send(
        socket,
        &attach_record(receiver, transfer),
        &[listener.as_fd(), stream.as_fd()],
    )
}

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
