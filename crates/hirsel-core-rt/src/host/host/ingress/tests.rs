use super::*;
use hirsel_core_net::ingress::send_attachment;
use hirsel_core_net::ingress::{attach_record, rights};
use std::io::Read;
use std::os::fd::AsFd;
use std::{
    io,
    net::TcpListener,
    os::fd::{AsRawFd, OwnedFd},
    os::unix::net::{UnixDatagram, UnixStream},
};

fn closed(mut peer: UnixStream) {
    peer.set_nonblocking(true).unwrap();
    assert_eq!(peer.read(&mut [0]).unwrap(), 0);
}

#[test]
fn refused_attachment_releases_both_rights_and_preserves_the_backlog() {
    let (tx, rx) = UnixDatagram::pair().unwrap();
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let address = listener.local_addr().unwrap();
    let _queued = std::net::TcpStream::connect(address).unwrap();
    for record in [
        attach_record([7; 16], 1).to_vec(),
        attach_record([8; 16], 2).to_vec(),
        attach_record([7; 16], 2)[..8].to_vec(),
    ] {
        let (stream, peer) = UnixStream::pair().unwrap();
        rights::send(&tx, &record, &[listener.as_fd(), stream.as_fd()]).unwrap();
        drop(stream);
        assert!(receive_attachment(&rx, [7; 16], 2).is_err());
        closed(peer);
    }
    // The two rights in the wrong order are refused and closed as well.
    let (stream, peer) = UnixStream::pair().unwrap();
    rights::send(
        &tx,
        &attach_record([7; 16], 2),
        &[stream.as_fd(), listener.as_fd()],
    )
    .unwrap();
    drop(stream);
    assert!(receive_attachment(&rx, [7; 16], 2).is_err());
    closed(peer);
    let (stream, _) = UnixStream::pair().unwrap();
    send_attachment(&tx, [7; 16], 2, Some(&listener), &stream).unwrap();
    let (received, _) = receive_attachment(&rx, [7; 16], 2).unwrap();
    let received = received.unwrap();
    received.set_nonblocking(true).unwrap();
    assert!(received.accept().is_ok());
    drop(received);
    drop(listener);
    // An unclosed listener duplicate would still occupy the port. Connect
    // tests the kernel listener state independently of active TCP endpoints.
    assert_eq!(
        std::net::TcpStream::connect(address).unwrap_err().kind(),
        io::ErrorKind::ConnectionRefused
    );
}

#[test]
fn each_right_is_taken_once_and_a_retired_transfer_is_refused() {
    let (tx, rx) = UnixDatagram::pair().unwrap();
    rx.set_nonblocking(true).unwrap();
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let mut receiver = bootstrap::Receiver::connected(rx, [1; 16]);
    let offer = |transfer| {
        let (stream, peer) = UnixStream::pair().unwrap();
        send_attachment(&tx, [1; 16], transfer, Some(&listener), &stream).unwrap();
        peer
    };
    // No datagram has arrived: the Place stream cannot precede its listener.
    assert!(receiver.take(7, 2).is_none() && receiver.take(7, 1).is_none());
    let first = offer(7);
    assert!(receiver.take(7, 1).is_some());
    assert!(receiver.take(8, 2).is_none());
    assert!(receiver.take(7, 2).is_none());
    closed(first);
    let second = offer(8);
    assert!(receiver.take(8, 1).is_some() && receiver.take(8, 2).is_some());
    assert!(receiver.take(8, 2).is_none());
    // A replayed or older transfer never consumes the next datagram.
    let third = offer(9);
    assert!(receiver.take(8, 1).is_none() && receiver.take(7, 1).is_none());
    assert!(receiver.take(9, 1).is_some());
    drop(receiver);
    closed(third);
    drop(second);
}

#[test]
fn shared_udp_accepts_bound_unconnected_udp_and_refuses_others() {
    use std::net::UdpSocket;
    let bound = UdpSocket::bind(("127.0.0.1", 0)).unwrap();
    let accepted = bootstrap::shared_udp(OwnedFd::from(bound)).unwrap();
    drop(accepted);

    // TCP listener is refused by shared_udp.
    let tcp = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    assert!(bootstrap::shared_udp(OwnedFd::from(tcp)).is_err());

    // Connected UDP socket is refused.
    let connected = UdpSocket::bind(("127.0.0.1", 0)).unwrap();
    let target = UdpSocket::bind(("127.0.0.1", 0)).unwrap();
    connected.connect(target.local_addr().unwrap()).unwrap();
    assert!(bootstrap::shared_udp(OwnedFd::from(connected)).is_err());

    // Unix datagram socket is refused.
    let (u1, _u2) = UnixDatagram::pair().unwrap();
    assert!(bootstrap::shared_udp(OwnedFd::from(u1)).is_err());
}
