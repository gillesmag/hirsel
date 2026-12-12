#[test]
fn backpressured_pack_orders_deliver_rights_once_in_order() {
    use super::super::super::ready::Readiness;
    use super::{Order, Running};
    use crate::fd_message::read_message;
    use crate::launcher::session::{Child, Group, Role, Wire};
    use std::io::{Read, Write};
    use std::os::fd::AsRawFd;
    use std::os::unix::net::UnixStream;

    let (sender, mut receiver) = UnixStream::pair().unwrap();
    let poll = Readiness::new().unwrap();
    let mut orders = super::Conn::new(&poll, sender).unwrap();
    let mut pending = std::collections::VecDeque::new();
    // A frame larger than the socket send buffer must resume after a short write.
    let mut size = 0i32;
    let mut len = size_of_val(&size) as libc::socklen_t;
    // SAFETY: getsockopt writes SO_SNDBUF into one integer on this open socket.
    assert_eq!(
        unsafe {
            libc::getsockopt(
                orders.stream.as_raw_fd(),
                libc::SOL_SOCKET,
                libc::SO_SNDBUF,
                (&raw mut size).cast(),
                &raw mut len,
            )
        },
        0
    );
    let child = Child {
        group: Group {
            name: "test".into(),
            incarnation: 1,
        },
        role: Role::Serving(1),
    };
    let large = Order::Tail(
        1,
        child.clone(),
        vec![7; usize::try_from(size).unwrap() * 2],
        64,
    );
    let small = Order::Stop(child);
    let (mut link, right) = UnixStream::pair().unwrap();
    pending.push_back(super::OrderFrame::new(&large, vec![right.into()]));
    let (mut second, right) = UnixStream::pair().unwrap();
    pending.push_back(super::OrderFrame::new(&small, vec![right.into()]));
    Running::flush_orders(&mut orders, &mut pending).unwrap();
    assert!(!pending.is_empty());
    let observer = std::thread::spawn(move || {
        for (want, mark) in [(large.encode(), 1), (small.encode(), 2)] {
            let (got, mut rights) = read_message(&mut receiver).unwrap();
            assert_eq!(got, want);
            assert_eq!(rights.len(), 1);
            UnixStream::from(rights.pop().unwrap())
                .write_all(&[mark])
                .unwrap();
        }
    });
    let mut events = [super::ReadyEvent::EMPTY; 1];
    while !pending.is_empty() {
        assert_ne!(
            poll.wait(Some(std::time::Duration::from_secs(5)), &mut events)
                .unwrap(),
            0
        );
        Running::flush_orders(&mut orders, &mut pending).unwrap();
    }
    let mut marks = [0; 2];
    link.read_exact(&mut marks[..1]).unwrap();
    second.read_exact(&mut marks[1..]).unwrap();
    assert_eq!(marks, [1, 2]);
    observer.join().unwrap();
}
