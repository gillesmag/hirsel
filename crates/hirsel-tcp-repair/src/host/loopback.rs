//! Exercise the isolated service as a process, with independent queue and peer
//! observations and a second fresh service attempting the same restore.
hirsel_guard::install!();

#[cfg(target_os = "linux")]
mod linux {
    use hirsel_core_net::external_wire::{
        Assignment, Client, Identity, Peer, Plan, Profile, nonce,
    };
    use std::io::{self, Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::os::fd::{AsRawFd, OwnedFd};
    use std::os::unix::net::UnixStream;
    use std::path::Path;
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    fn invoke(dir: &Path, job: &Assignment, run: impl FnOnce(io::Result<Client>)) -> bool {
        let (a, b) = UnixStream::pair().unwrap();
        let (mut control, child) = UnixStream::pair().unwrap();
        let program = std::fs::canonicalize(env!("CARGO_BIN_EXE_hirsel-tcp-repair")).unwrap();
        let mut service = Command::new(program)
            .env_clear()
            .current_dir(dir)
            .stdin(Stdio::from(OwnedFd::from(child)))
            .stdout(Stdio::from(OwnedFd::from(b)))
            .spawn()
            .unwrap();
        // SAFETY: getter has no pointer arguments.
        let peer = Peer {
            pid: std::process::id() as i32,
            uid: unsafe { libc::geteuid() },
        };
        let provision =
            serde_json::to_vec(&serde_json::json!({"job":job,"peer":peer,"budget_ms":3000}))
                .unwrap();
        control
            .write_all(&(provision.len() as u32).to_le_bytes())
            .unwrap();
        control.write_all(&provision).unwrap();
        control.write_all(&[5; 32]).unwrap();
        let monitor = std::thread::spawn(move || {
            let mut observed = Vec::new();
            let mut token = [0; 16];
            while control.read_exact(&mut token).is_ok() {
                observed.push(token);
                control.write_all(&token).unwrap();
            }
            observed
        });
        run(Client::begin(
            a,
            peer,
            job.identity,
            job.plan,
            Instant::now() + Duration::from_secs(3),
        ));
        let success = service.wait().unwrap().success();
        let observed = monitor.join().unwrap();
        if success {
            let mut expected = vec![job.plan.transfer];
            if job.held.is_some() {
                expected.push(job.identity.attempt);
            }
            assert_eq!(observed, expected);
        } else {
            assert!(observed.is_empty());
        }
        success
    }

    #[test]
    fn supervised_transfer_and_replay() {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let mut peer = TcpStream::connect(l.local_addr().unwrap()).unwrap();
        let (socket, _) = l.accept().unwrap();
        drop(l);
        let one = 1i32;
        // SAFETY: a private test socket with a single initialized scalar option.
        if unsafe {
            libc::setsockopt(
                socket.as_raw_fd(),
                libc::IPPROTO_TCP,
                libc::TCP_REPAIR,
                (&raw const one).cast(),
                4,
            )
        } != 0
        {
            assert_eq!(
                io::Error::last_os_error().kind(),
                io::ErrorKind::PermissionDenied
            );
            eprintln!("SKIP TCP_REPAIR needs CAP_NET_ADMIN in the test network namespace");
            return;
        }
        let zero = 0i32;
        // SAFETY: same test socket and option size.
        assert_eq!(
            unsafe {
                libc::setsockopt(
                    socket.as_raw_fd(),
                    libc::IPPROTO_TCP,
                    libc::TCP_REPAIR,
                    (&raw const zero).cast(),
                    4,
                )
            },
            0
        );
        let dir = tempfile::tempdir().unwrap();
        let mut job = Assignment {
            identity: Identity {
                binding: [7; 32],
                attempt: nonce().unwrap(),
                generation: 1,
                profile: Profile::TcpExport,
            },
            plan: Plan {
                transfer: nonce().unwrap(),
                manifest_id: [1; 32],
                id: 5,
                count: 1,
                checkpoint_bytes: 64 * 1024,
            },
            sessions: vec![None],
            held: None,
        };
        peer.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        peer.write_all(b"first").unwrap();
        assert_eq!(socket.peek(&mut [0; 5]).unwrap(), 5);
        let mut receipt = None;
        assert!(invoke(dir.path(), &job, |client| {
            receipt = Some(client.unwrap().export(vec![socket.into()]).unwrap());
        }));
        job.held = receipt;
        job.identity.profile = Profile::TcpRestore;
        job.identity.generation = 2;
        job.identity.attempt = nonce().unwrap();
        let mut restored = None;
        assert!(invoke(dir.path(), &job, |client| {
            let (mut fds, pending) = client.unwrap().restore().unwrap();
            pending.release().unwrap();
            restored = Some(TcpStream::from(fds.pop().unwrap()));
        }));
        job.identity.generation = 3;
        job.identity.attempt = nonce().unwrap();
        assert!(!invoke(dir.path(), &job, |client| assert!(client.is_err())));
        let mut restored = restored.unwrap();
        restored
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        peer.write_all(b"next").unwrap();
        let mut got = [0; 9];
        restored.read_exact(&mut got).unwrap();
        assert_eq!(&got, b"firstnext");
        restored.write_all(b"received!").unwrap();
        peer.read_exact(&mut got).unwrap();
        assert_eq!(&got, b"received!");
    }
}
