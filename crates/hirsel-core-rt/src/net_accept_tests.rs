use crate::net_tests::{accept_from_port, carrier, fds, isolated};
use hirsel_rt_host::{
    entry::hirsel_core_capability_provider,
    net::*,
    os_net::{ACCEPT_FAULTS, ACCEPT_RETRIES, NODELAY_FAULTS},
    unix_net::{hirsel_core_host_accept_unix, hirsel_core_host_listen_unix},
};
use hirsel_rt_kernel::Joined;
use hirsel_rt_kernel::{
    Context,
    provider::{Buffer, IoError},
};
use std::{
    fs::File,
    io::Write,
    net::TcpStream,
    os::{
        fd::{FromRawFd, OwnedFd},
        unix::net::UnixStream,
    },
    time::Duration,
};

#[test]
fn net_accept_survives_emfile_and_econnaborted() {
    isolated("accept_emfile_and_econnaborted");
}

fn name_buffer(name: &str) -> Buffer {
    Buffer {
        data: name.as_ptr().cast_mut(),
        len: name.len(),
        capacity: 0,
    }
}

/// Runs inside `net_tests`' isolated child process so `RLIMIT_NOFILE` exhaustion is
/// process-isolated from all other tests.
pub(crate) unsafe fn law(context: *mut Context, n: u64) {
    let exhaust_fds = || -> (libc::rlimit, Vec<OwnedFd>) {
        // SAFETY: isolated child process; caller restores RLIMIT_NOFILE immediately after.
        unsafe {
            let mut original: libc::rlimit = std::mem::zeroed();
            assert_eq!(libc::getrlimit(libc::RLIMIT_NOFILE, &mut original), 0);
            let cap = (fds() + 24) as libc::rlim_t;
            let limit = libc::rlimit {
                rlim_cur: cap.min(original.rlim_cur),
                rlim_max: original.rlim_max,
            };
            assert_eq!(libc::setrlimit(libc::RLIMIT_NOFILE, &limit), 0);
            let mut occupied = Vec::new();
            loop {
                let fd = libc::open(c"/dev/null".as_ptr(), libc::O_RDONLY | libc::O_CLOEXEC);
                if fd < 0 {
                    assert_eq!(
                        std::io::Error::last_os_error().raw_os_error(),
                        Some(libc::EMFILE)
                    );
                    break;
                }
                occupied.push(OwnedFd::from_raw_fd(fd));
            }
            (original, occupied)
        }
    };
    let exchange = |context: *mut Context, accepted_key: u64, peer: &mut dyn Write, msg: &[u8]| {
        // SAFETY: caller pins context and owns `accepted_key`.
        unsafe {
            let pair = hirsel_core_net_split(context, accepted_key, 4);
            assert_eq!(pair.error, IoError::OK);
            peer.write_all(msg).unwrap();
            let mut buf = vec![0u8; msg.len()];
            let mut input = carrier(&mut buf, 0);
            while input.len < msg.len() {
                let got = hirsel_core_host_recv_bounded(
                    context,
                    pair.value,
                    &mut input,
                    (msg.len() - input.len) as u64,
                    0,
                    0,
                    0,
                    5,
                );
                assert_eq!(got.error, IoError::OK);
                assert_ne!(got.value, 0);
            }
            assert_eq!(buf.as_slice(), msg);
            hirsel_core_socket_drop(context, pair.value);
            hirsel_core_socket_drop(context, pair.written);
        }
    };
    // Wire tag of `NetError::Exhausted` (`core/core/provide.hirsel`).
    let expected_exhausted = IoError { tag: 13, code: 0 };
    // SAFETY: isolated child owns `context`, its host files, and its OS provider.
    unsafe {
        // 1. TCP accept: real kernel EMFILE returns NetError::Exhausted and listener survives.
        let l = hirsel_core_host_listen(context, n, 0, 0, 0x7f000001, 0, 16, 1);
        assert_eq!(l.error, IoError::OK);
        let mut client1 = TcpStream::connect(("127.0.0.1", l.port)).unwrap();
        let (original, occupied) = exhaust_fds();
        let exhausted = hirsel_core_host_accept(context, l.value, 0, 0, 0, 2);
        drop(occupied);
        assert_eq!(libc::setrlimit(libc::RLIMIT_NOFILE, &original), 0);
        assert_eq!(
            exhausted.error, expected_exhausted,
            "TCP accept EMFILE must map to NetError::Exhausted"
        );
        let accepted1 = accept_from_port(context, l.value, client1.local_addr().unwrap().port(), 3);
        exchange(context, accepted1.value, &mut client1, b"tcp-emfile");

        // 2. TCP accept: ECONNABORTED / EPROTO / ECONNRESET are retried inside the accept loop,
        //    the listener survives, and the next queued connection is accepted.
        let mut client2 = TcpStream::connect(("127.0.0.1", l.port)).unwrap();
        ACCEPT_FAULTS.with_borrow_mut(|q| {
            q.extend([libc::ECONNABORTED, libc::EPROTO, libc::ECONNRESET]);
        });
        let accepted2 = accept_from_port(context, l.value, client2.local_addr().unwrap().port(), 6);
        assert!(ACCEPT_FAULTS.with_borrow(|q| q.is_empty()));
        exchange(context, accepted2.value, &mut client2, b"tcp-retry");

        // 2b. Errors accept(2) passes through from one queued connection (on Linux the new
        //     socket's pending network errors and a firewall EPERM) are retried, never the
        //     listener's error.
        for &code in hirsel_rt_kernel::host::sys::ACCEPT_PENDING_ERRORS {
            let mut client = TcpStream::connect(("127.0.0.1", l.port)).unwrap();
            ACCEPT_FAULTS.with_borrow_mut(|q| q.push_back(code));
            let accepted =
                accept_from_port(context, l.value, client.local_addr().unwrap().port(), 6);
            assert!(ACCEPT_FAULTS.with_borrow(|q| q.is_empty()), "errno {code}");
            exchange(context, accepted.value, &mut client, b"tcp-pending");
        }

        // 2c. A TCP_NODELAY failure on a freshly accepted socket drops that one connection;
        //     the call goes on to the next queued peer.
        let mut dropped = TcpStream::connect(("127.0.0.1", l.port)).unwrap();
        let mut kept = TcpStream::connect(("127.0.0.1", l.port)).unwrap();
        NODELAY_FAULTS.with_borrow_mut(|q| q.push_back(libc::EINVAL));
        let accepted = hirsel_core_host_accept(context, l.value, 0, 0, 0, 6);
        assert_eq!(accepted.error, IoError::OK);
        assert!(NODELAY_FAULTS.with_borrow(|q| q.is_empty()));
        assert_eq!(accepted.port, kept.local_addr().unwrap().port());
        exchange(context, accepted.value, &mut kept, b"tcp-nodelay");
        dropped
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        assert_eq!(std::io::Read::read(&mut dropped, &mut [0u8; 1]).unwrap(), 0);

        // 2d. Retries are bounded per call: past ACCEPT_RETRIES consecutive per-connection
        //     failures the call returns the last errno with its ordinary meaning instead of
        //     spinning, and the still-queued peer is accepted by the next call.
        let mut client = TcpStream::connect(("127.0.0.1", l.port)).unwrap();
        ACCEPT_FAULTS.with_borrow_mut(|q| {
            q.extend(std::iter::repeat_n(
                libc::ECONNABORTED,
                ACCEPT_RETRIES as usize + 1,
            ));
        });
        let bounded = hirsel_core_host_accept(context, l.value, 0, 0, 0, 6);
        assert!(ACCEPT_FAULTS.with_borrow(|q| q.is_empty()));
        assert_eq!(
            bounded.error,
            IoError {
                tag: 8,
                code: libc::ECONNABORTED as u32,
            }
        );
        let accepted = accept_from_port(context, l.value, client.local_addr().unwrap().port(), 6);
        exchange(context, accepted.value, &mut client, b"tcp-bounded");

        // 3. TCP accept: ECONNABORTED on an empty queue retries into EAGAIN, parks on the
        //    reactor, and accepts the subsequent connection when it arrives.
        let port = l.port;
        ACCEPT_FAULTS.with_borrow_mut(|q| q.push_back(libc::ECONNABORTED));
        let connector = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(10));
            let mut c = TcpStream::connect(("127.0.0.1", port)).unwrap();
            c.write_all(b"tcp-parked").unwrap();
            c
        });
        let accepted3 = hirsel_core_host_accept(context, l.value, 0, 0, 0, 7);
        let client3 = connector.joined();
        assert_eq!(accepted3.error, IoError::OK);
        assert!(ACCEPT_FAULTS.with_borrow(|q| q.is_empty()));
        let accepted3_key = if accepted3.port == client3.local_addr().unwrap().port() {
            accepted3.value
        } else {
            hirsel_core_socket_drop(context, accepted3.value);
            accept_from_port(context, l.value, client3.local_addr().unwrap().port(), 7).value
        };
        let pair3 = hirsel_core_net_split(context, accepted3_key, 8);
        let mut buf3 = [0u8; 10];
        let mut input3 = carrier(&mut buf3, 0);
        while input3.len < buf3.len() {
            let got = hirsel_core_host_recv_bounded(
                context,
                pair3.value,
                &mut input3,
                (buf3.len() - input3.len) as u64,
                0,
                0,
                0,
                9,
            );
            assert_eq!(got.error, IoError::OK);
        }
        assert_eq!(&buf3, b"tcp-parked");
        hirsel_core_socket_drop(context, pair3.value);
        hirsel_core_socket_drop(context, pair3.written);
        drop(client3);

        // 4. TCP accept: remaining exhaustion errnos map to Exhausted; non-exhaustion errnos
        //    keep Other(errno).
        for code in [libc::ENFILE, libc::ENOBUFS, libc::ENOMEM] {
            ACCEPT_FAULTS.with_borrow_mut(|q| q.push_back(code));
            let out = hirsel_core_host_accept(context, l.value, 0, 0, 0, 10);
            assert_eq!(out.error, expected_exhausted, "TCP accept errno {code}");
        }
        ACCEPT_FAULTS.with_borrow_mut(|q| q.push_back(libc::EINVAL));
        let fatal = hirsel_core_host_accept(context, l.value, 0, 0, 0, 11);
        assert_eq!(
            fatal.error,
            IoError {
                tag: 8,
                code: libc::EINVAL as u32,
            }
        );
        hirsel_core_socket_drop(context, l.value);

        // 5. Unix accept: real kernel EMFILE returns NetError::Exhausted and listener survives;
        //    ECONNABORTED / EPROTO / ECONNRESET are retried inside the accept loop.
        let dir = tempfile::TempDir::new().unwrap();
        let sock_path = dir.path().join("accept.sock");
        let provider = *hirsel_core_capability_provider(context, n);
        (*provider.state.cast::<hirsel_rt_host::os::OsProvider>())
            .unix_roots
            .insert("accept_test".into(), File::open(dir.path()).unwrap().into());
        let unix_rules = RulesStorage::new([hirsel_core_net::GrantRule::parse(
            "UnixListen accept_test accept.sock",
        )
        .unwrap()]);
        let unix_net = (*hirsel_rt_host::host_file::files(context))
            .registry
            .grant(provider, unix_rules.handle());
        let root_buf = name_buffer("accept_test");
        let path_buf = name_buffer("accept.sock");
        let ul = hirsel_core_host_listen_unix(context, unix_net, &root_buf, &path_buf, 16, 12);
        assert_eq!(ul.error, IoError::OK);

        let mut uclient1 = UnixStream::connect(&sock_path).unwrap();
        let (original, occupied) = exhaust_fds();
        let u_exhausted = hirsel_core_host_accept_unix(context, ul.value, 0, 0, 0, 13);
        drop(occupied);
        assert_eq!(libc::setrlimit(libc::RLIMIT_NOFILE, &original), 0);
        assert_eq!(
            u_exhausted.error, expected_exhausted,
            "Unix accept EMFILE must map to NetError::Exhausted"
        );
        let u_accepted1 = hirsel_core_host_accept_unix(context, ul.value, 0, 0, 0, 14);
        assert_eq!(u_accepted1.error, IoError::OK);
        exchange(context, u_accepted1.value, &mut uclient1, b"unix-emfile");

        let mut uclient2 = UnixStream::connect(&sock_path).unwrap();
        ACCEPT_FAULTS.with_borrow_mut(|q| {
            q.extend([libc::ECONNABORTED, libc::EPROTO, libc::ECONNRESET]);
        });
        let u_accepted2 = hirsel_core_host_accept_unix(context, ul.value, 0, 0, 0, 15);
        assert_eq!(u_accepted2.error, IoError::OK);
        assert!(ACCEPT_FAULTS.with_borrow(|q| q.is_empty()));
        exchange(context, u_accepted2.value, &mut uclient2, b"unix-retry");

        for code in [libc::ENFILE, libc::ENOBUFS, libc::ENOMEM] {
            ACCEPT_FAULTS.with_borrow_mut(|q| q.push_back(code));
            let out = hirsel_core_host_accept_unix(context, ul.value, 0, 0, 0, 16);
            assert_eq!(out.error, expected_exhausted, "Unix accept errno {code}");
        }
        ACCEPT_FAULTS.with_borrow_mut(|q| q.push_back(libc::EINVAL));
        let u_fatal = hirsel_core_host_accept_unix(context, ul.value, 0, 0, 0, 17);
        assert_eq!(
            u_fatal.error,
            IoError {
                tag: 8,
                code: libc::EINVAL as u32,
            }
        );
        let mut uclient3 = UnixStream::connect(&sock_path).unwrap();
        let u_accepted3 = hirsel_core_host_accept_unix(context, ul.value, 0, 0, 0, 18);
        assert_eq!(u_accepted3.error, IoError::OK);
        exchange(context, u_accepted3.value, &mut uclient3, b"unix-after");
        hirsel_core_socket_drop(context, ul.value);
    }
}
