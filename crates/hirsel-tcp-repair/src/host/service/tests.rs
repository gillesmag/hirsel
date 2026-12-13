use super::*;
use std::net::{TcpListener, TcpStream};

fn assignment() -> Assignment {
    Assignment {
        identity: wire::Identity {
            binding: [1; 32],
            attempt: [2; 16],
            generation: 1,
            profile: Profile::TcpExport,
        },
        plan: wire::Plan {
            transfer: [3; 16],
            manifest_id: [4; 32],
            id: 5,
            count: 1,
            checkpoint_bytes: 64 * 1024,
        },
        sessions: vec![Some(vec![7; 32])],
        held: None,
    }
}
fn key() -> Zeroizing<Digest> {
    Zeroizing::new([8; 32])
}

#[test]
fn encrypted_consumption_burns_lost_reply() {
    let root = tempfile::tempdir().unwrap();
    let root = root.path();
    let mut job = assignment();
    let vault = Vault::lock(root, key(), &job).unwrap();
    assert!(Vault::lock(root, key(), &job).is_err());
    let mut clear = vault.prefix().unwrap();
    clear.extend(*b"synthetic residual");
    let digest = vault.publish(clear).unwrap();
    drop(vault);
    assert!(Vault::lock(root, key(), &job).is_err());
    job.identity.profile = Profile::TcpRestore;
    let saved = std::fs::read(root.join("held")).unwrap();
    assert!(!saved.windows(9).any(|s| s == b"synthetic"));
    job.held = Some(digest);
    for change in 0..5 {
        let mut wrong = job.clone();
        let mut k = key();
        match change {
            0 => wrong.plan.transfer[0] ^= 1,
            1 => wrong.plan.manifest_id[0] ^= 1,
            2 => wrong.sessions[0] = None,
            3 => wrong.held = Some([0; 32]),
            _ => k[1] ^= 1,
        }
        let vault = Vault::lock(root, k, &wrong).unwrap();
        assert_eq!(
            vault.consume().unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
        assert!(root.join("held").is_file() && !root.join("spent").exists());
    }
    let vault = Vault::lock(root, key(), &job).unwrap();
    assert_eq!(vault.consume().unwrap().as_slice(), b"synthetic residual");
    drop(vault);
    assert!(root.join("spent").is_file() && !root.join("held").exists());
    assert!(Vault::lock(root, key(), &job).is_err());
    job.identity.profile = Profile::TcpExport;
    job.held = None;
    assert!(Vault::lock(root, key(), &job).is_err());
}

#[test]
fn real_linux_repair_loopback() {
    if let Err(e) = repair::probe() {
        if e.kind() == io::ErrorKind::PermissionDenied {
            eprintln!("SKIP TCP_REPAIR needs CAP_NET_ADMIN in the test network namespace");
            return;
        }
        panic!("{e}");
    }
    for addr in ["127.0.0.1:0", "[::1]:0"] {
        for accepted in [false, true] {
            let listener = TcpListener::bind(addr).unwrap();
            let client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
            let server = listener.accept().unwrap().0;
            drop(listener);
            let (socket, mut peer) = if accepted {
                (server, client)
            } else {
                (client, server)
            };
            let end = Instant::now() + Duration::from_secs(3);
            peer.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
            socket.set_nodelay(true).unwrap();
            peer.write_all(b"before").unwrap();
            assert_eq!(socket.peek(&mut [0; 6]).unwrap(), 6);
            let mut job = assignment();
            let root = tempfile::tempdir().unwrap();
            let vault = Vault::lock(root.path(), key(), &job).unwrap();
            let mut bytes = vault.prefix().unwrap();
            repair::checkpoint(socket.into(), &mut bytes, 65536).unwrap();
            let receipt = vault.publish(bytes).unwrap();
            drop(vault);
            job.identity.profile = Profile::TcpRestore;
            job.held = Some(receipt);
            let vault = Vault::lock(root.path(), key(), &job).unwrap();
            let bytes = vault.consume().unwrap();
            let mut restored = TcpStream::from(batch(&job, &bytes, end).unwrap().pop().unwrap());
            restored
                .set_read_timeout(Some(Duration::from_secs(2)))
                .unwrap();
            peer.write_all(b"after").unwrap();
            let mut result = [0; 11];
            restored.read_exact(&mut result).unwrap();
            assert_eq!(&result, b"beforeafter");
            restored.write_all(b"continued").unwrap();
            peer.read_exact(&mut result[..9]).unwrap();
            assert_eq!(&result[..9], b"continued");
        }
    }
}
