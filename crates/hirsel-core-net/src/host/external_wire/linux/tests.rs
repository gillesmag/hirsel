use super::*;
use std::io::Write;
use std::os::fd::AsRawFd;

fn peer() -> Peer {
    // SAFETY: getter has no pointer arguments.
    Peer {
        pid: std::process::id() as i32,
        uid: unsafe { libc::geteuid() },
    }
}
fn end() -> Instant {
    Instant::now() + Duration::from_secs(3)
}
fn identity() -> Identity {
    Identity {
        binding: [7; 32],
        attempt: [5; 16],
        generation: 9,
        profile: Profile::TcpExport,
    }
}
fn plan() -> Plan {
    Plan {
        transfer: [1; 16],
        manifest_id: [2; 32],
        id: 5,
        count: 2,
        checkpoint_bytes: 4096,
    }
}
fn pair() -> (Wire, Wire) {
    let (a, b) = UnixStream::pair().unwrap();
    let wrap = |s| Wire::new(s, peer(), identity(), plan(), end()).unwrap();
    (wrap(a), wrap(b))
}

#[test]
fn export_receipt_and_close_on_exec() {
    let (a, b) = UnixStream::pair().unwrap();
    let (mut owner, source) = UnixStream::pair().unwrap();
    let service = std::thread::spawn(move || {
        let service = Service::accept(b, peer(), identity(), plan(), end(), || Ok(())).unwrap();
        let (fds, receipt) = service.export().unwrap();
        for fd in fds {
            // SAFETY: descriptor is borrowed for a flag query.
            assert_ne!(
                unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_GETFD) } & libc::FD_CLOEXEC,
                0
            );
            UnixStream::from(fd).write_all(b"x").unwrap();
        }
        receipt.held([8; 32]).unwrap();
    });
    let client = Client::begin(a, peer(), identity(), plan(), end()).unwrap();
    assert_eq!(
        client
            .export(vec![source.try_clone().unwrap().into(), source.into()])
            .unwrap(),
        [8; 32]
    );
    service.join().unwrap();
    let mut reply = Vec::new();
    owner.read_to_end(&mut reply).unwrap();
    assert_eq!(reply, b"xx");
}

#[test]
fn exact_header_and_peer() {
    let (a, mut b) = UnixStream::pair().unwrap();
    let wrong = Peer {
        pid: peer().pid + 1,
        ..peer()
    };
    assert_eq!(
        wrong.check(&a).unwrap_err().kind(),
        io::ErrorKind::PermissionDenied
    );
    let w = Wire::new(a, peer(), identity(), plan(), end()).unwrap();
    w.send(1, &plan().begin(41), None).unwrap();
    let mut bytes = [0; 138];
    b.read_exact(&mut bytes).unwrap();
    assert_eq!(&bytes[..12], b"\x86\0\0\0HBC1\x01\0\x02\x01");
    assert_eq!(bytes[12..44], [7; 32]);
    assert_eq!(bytes[44..60], [5; 16]);
    assert_eq!(bytes[60..68], 9u64.to_le_bytes());
    assert_eq!(bytes[68..78], [1, 0, 41, 0, 0, 0, 2, 0, 0, 0]);
    assert_eq!(bytes[78..86], 4096u64.to_le_bytes());
    assert_eq!(bytes[86..102], [1; 16]);
    assert_eq!(bytes[102..134], [2; 32]);
    assert_eq!(bytes[134..], [1, 0, 1, 0]);
    for offset in [4, 8, 10, 11, 12, 44, 60, 68, 74, 85, 86, 102, 134, 136] {
        let (mut a, b) = UnixStream::pair().unwrap();
        let mut bad = bytes;
        bad[offset] ^= 1;
        a.write_all(&bad).unwrap();
        drop(a);
        assert!(Service::accept(b, peer(), identity(), plan(), end(), || Ok(())).is_err());
    }
}

#[test]
fn malformed_bounds_deadline_and_trailing() {
    for size in [0u32, 63, 131073, u32::MAX] {
        let (mut a, b) = UnixStream::pair().unwrap();
        let mut w = Wire::new(b, peer(), identity(), plan(), end()).unwrap();
        a.write_all(&size.to_le_bytes()).unwrap();
        assert_eq!(w.read(1).unwrap_err().kind(), io::ErrorKind::InvalidData);
    }
    let (a, mut b) = pair();
    a.send(2, &[0], None).unwrap();
    assert!(b.expect(2, &[]).is_err());
    let (a, mut b) = pair();
    a.send(2, &[], None).unwrap();
    a.send(2, &[], None).unwrap();
    b.expect(2, &[]).unwrap();
    assert!(b.channel.expect_eof(end()).is_err());
    let (_a, mut b) = pair();
    b.end = Instant::now();
    assert_eq!(b.read(2).unwrap_err().kind(), io::ErrorKind::TimedOut);
}

#[test]
fn duplicate_or_missing_item_drops_all_rights() {
    for duplicate in [true, false] {
        let (a, mut b) = pair();
        let (mut witness, fd) = UnixStream::pair().unwrap();
        witness
            .set_read_timeout(Some(Duration::from_secs(1)))
            .unwrap();
        a.send(16, &plan().batch().encode().unwrap()[7..], None)
            .unwrap();
        a.send(17, &plan().item(0).encode().unwrap()[7..], Some(fd.as_fd()))
            .unwrap();
        if duplicate {
            a.send(17, &plan().item(0).encode().unwrap()[7..], Some(fd.as_fd()))
                .unwrap();
        } else {
            a.send(18, &plan().end().encode().unwrap()[7..], None)
                .unwrap();
        }
        drop(fd);
        assert!(b.receive_batch().is_err());
        assert_eq!(witness.read(&mut [0]).unwrap(), 0);
    }
}

#[test]
fn reject_late_and_excess_rights() {
    for (offset, count) in [(1, 1), (0, 2), (0, 20)] {
        let (mut a, b) = UnixStream::pair().unwrap();
        let (mut witness, fd) = UnixStream::pair().unwrap();
        let mut w = Wire::new(b, peer(), identity(), plan(), end()).unwrap();
        let mut bytes = 64u32.to_le_bytes().to_vec();
        bytes.extend(Wire::header(identity(), 17));
        a.write_all(&bytes[..offset]).unwrap();
        let mut buf = [0u64; 32];
        let mut iov = libc::iovec {
            iov_base: bytes[offset..].as_mut_ptr().cast(),
            iov_len: bytes.len() - offset,
        };
        // SAFETY: storage is aligned and large enough for up to twenty live rights.
        unsafe {
            let mut msg: libc::msghdr = std::mem::zeroed();
            msg.msg_iov = &mut iov;
            msg.msg_iovlen = 1;
            msg.msg_control = buf.as_mut_ptr().cast();
            msg.msg_controllen = libc::CMSG_SPACE(count * 4) as _;
            let header = libc::CMSG_FIRSTHDR(&msg);
            (*header).cmsg_level = libc::SOL_SOCKET;
            (*header).cmsg_type = libc::SCM_RIGHTS;
            (*header).cmsg_len = libc::CMSG_LEN(count * 4) as _;
            for i in 0..count {
                libc::CMSG_DATA(header)
                    .cast::<i32>()
                    .add(i as usize)
                    .write_unaligned(fd.as_raw_fd())
            }
            assert_eq!(libc::sendmsg(a.as_raw_fd(), &msg, 0), iov.iov_len as isize);
        }
        drop(fd);
        assert!(w.read(17).is_err());
        drop(w);
        witness
            .set_read_timeout(Some(Duration::from_secs(1)))
            .unwrap();
        assert_eq!(witness.read(&mut [0]).unwrap(), 0);
    }
}

#[test]
fn stale_reply_and_unexpected_credentials() {
    for field in 0..4 {
        let (a, b) = UnixStream::pair().unwrap();
        let mut altered = identity();
        match field {
            0 => altered.attempt[0] ^= 1,
            1 => altered.binding[0] ^= 1,
            2 => altered.generation += 1,
            _ => altered.profile = Profile::TcpRestore,
        }
        let wrong = Wire::new(b, peer(), altered, plan(), end()).unwrap();
        wrong.send(2, &[], None).unwrap();
        assert_eq!(
            Client::begin(a, peer(), identity(), plan(), end())
                .err()
                .unwrap()
                .kind(),
            io::ErrorKind::InvalidData
        );
    }
    let (a, b) = UnixStream::pair().unwrap();
    let one = 1i32;
    // SAFETY: ask the kernel to attach credentials to the next receive.
    assert_eq!(
        unsafe {
            libc::setsockopt(
                b.as_raw_fd(),
                libc::SOL_SOCKET,
                libc::SO_PASSCRED,
                (&raw const one).cast(),
                4,
            )
        },
        0
    );
    let mut receiver = Wire::new(b, peer(), identity(), plan(), end()).unwrap();
    Wire::new(a, peer(), identity(), plan(), end())
        .unwrap()
        .send(2, &[], None)
        .unwrap();
    assert_eq!(
        receiver.read(2).unwrap_err().kind(),
        io::ErrorKind::InvalidData
    );
}
