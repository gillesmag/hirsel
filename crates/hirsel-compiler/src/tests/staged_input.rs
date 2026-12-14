use super::*;
use crate::check_library::staged::{self, Extent, Manifest};
use std::io::{self, Read};
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;

#[test]
fn staged_manifest_refuses_before_permitting_bulk_input() {
    let bounds = GrantSettings::read(None, &[], 2 << 30).unwrap();
    let limit = bounds.check.max_raw_content_bytes;
    let grant = grant::Designation::new(PathBuf::from("/nonexistent"), bounds);
    let mut manifest = 64u64.to_le_bytes().to_vec();
    manifest.extend_from_slice(ContentHash([7; 32]).to_string().as_bytes());
    manifest.extend_from_slice(&limit.to_le_bytes());
    manifest.extend_from_slice(&[0; 16]);
    assert_eq!(
        grant.admit_library_input(&manifest),
        Ok((manifest.len() + staged::CHUNK_BYTES) as u64)
    );

    let mut too_large = manifest.clone();
    too_large[72..80].copy_from_slice(&(limit + 1).to_le_bytes());
    let mut bad_root = manifest.clone();
    bad_root[8] = b'Z';
    for (malformed, tag) in [
        (&too_large[..], 3),
        (&bad_root[..], 1),
        (&manifest[..95], 1),
    ] {
        let (mut peer, socket) = UnixStream::pair().unwrap();
        assert_eq!(grant.admit_library_input(malformed).unwrap_err().0, tag);
        assert_eq!(
            grant
                .run_library_input_admitted(malformed, socket, &AtomicBool::new(false))
                .0,
            tag
        );
        assert_eq!(peer.read(&mut [0]).unwrap(), 0);
    }
}

#[test]
fn early_refusal_and_abort_disconnect_an_idle_source() {
    let dir = tempfile::tempdir().unwrap();
    let (mut peer, socket) = UnixStream::pair().unwrap();
    let compiler = service(
        dir.path(),
        "IFS= read -r line; printf 'early refusal' >&2; exit 2",
        caps(),
        1,
        0,
    );
    let reply = worker::run_module(
        &compiler,
        0,
        &AtomicBool::new(false),
        "unused",
        caps(),
        caps().diagnostics_bytes,
        move |writer| {
            writer.write_all(b"head\n")?;
            writer.flush()?;
            writer.control().wait(socket.as_raw_fd(), libc::POLLIN)
        },
    )
    .expect("an open source must not delay an early worker refusal");
    assert_eq!(reply.status.code(), Some(2));
    assert_eq!(reply.diagnostics, b"early refusal");
    assert_eq!(peer.read(&mut [0]).unwrap(), 0);

    for cancel in [false, true] {
        let (mut peer, socket) = UnixStream::pair().unwrap();
        let caps = Caps {
            wall_ms: 500,
            ..caps()
        };
        let compiler = service(dir.path(), "IFS= read -r line", caps, 1, 0);
        let cancelled = AtomicBool::new(false);
        let (ready, waiting) = std::sync::mpsc::channel();
        let result = std::thread::scope(|scope| {
            let cancelled_ref = &cancelled;
            if cancel {
                scope.spawn(move || {
                    waiting.recv().unwrap();
                    cancelled_ref.store(true, Ordering::Release);
                });
            }
            worker::run_module(
                &compiler,
                0,
                &cancelled,
                "unused",
                caps,
                caps.diagnostics_bytes,
                move |writer| {
                    if cancel {
                        ready.send(()).unwrap();
                    }
                    writer.control().wait(socket.as_raw_fd(), libc::POLLIN)
                },
            )
        });
        let expected = if cancel {
            Refusal::Unavailable("cancelled".into())
        } else {
            Refusal::Limit(Limit::Wall)
        };
        assert_eq!(result.err(), Some(expected));
        assert_eq!(peer.read(&mut [0]).unwrap(), 0);
        assert_scratch_empty(&compiler.scratch);
    }
}

#[test]
fn staged_receiver_checks_real_worker_facts_and_terminal_framing() {
    if host::missing_confinement().is_some() {
        assert!(std::env::var_os("HIRSEL_TEST_DELEGATED_CGROUP").is_none());
        return;
    }
    let (root, content) = encode_c_v7(
        "github.com/acme/staged",
        (1, 0, 0),
        "",
        &[],
        &[("lib.hirsel", &["lib"], b"pub fn value() -> u64 { 4 }\n")],
    );
    let dir = tempfile::tempdir().unwrap();
    let scratch = dir.path().join("scratch");
    let service = Service::new(
        real_worker_path(),
        scratch.clone(),
        Caps::HOST,
        1,
        0,
        u64::MAX,
    )
    .with_engine_free(engine_free_worker_path());
    let expected = service
        .check_library(&CheckLibraryRequest {
            root,
            content: &content,
            closure: &[],
            history: &[],
        })
        .unwrap();
    for finish in [None, Some(false), Some(true)] {
        let (mut peer, socket) = UnixStream::pair().unwrap();
        peer.set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        let content = &content;
        let result = std::thread::scope(|scope| {
            let producer = scope.spawn(move || -> io::Result<()> {
                let credit = |peer: &mut UnixStream| -> io::Result<()> {
                    let mut byte = [0];
                    peer.read_exact(&mut byte)?;
                    assert_eq!(byte, [1]);
                    Ok(())
                };
                credit(&mut peer)?;
                for block in content.chunks(13) {
                    peer.write_all(&(block.len() as u32).to_le_bytes())?;
                    peer.write_all(block)?;
                    credit(&mut peer)?;
                }
                peer.write_all(&[0; 4])?;
                credit(&mut peer)?;
                if let Some(trailing) = finish {
                    peer.write_all(&u32::MAX.to_le_bytes())?;
                    if trailing {
                        peer.write_all(&[1])?;
                    }
                }
                Ok(())
            });
            let result = staged::run(
                &service,
                CheckLibraryCaps::REGISTRY,
                Manifest {
                    head: Extent {
                        root,
                        length: content.len() as u64,
                    },
                    closure: vec![],
                    history: vec![],
                },
                socket,
                &AtomicBool::new(false),
            );
            producer.join().unwrap().unwrap();
            result
        });
        if finish == Some(false) {
            assert_eq!(result.unwrap(), expected);
        } else {
            assert!(matches!(result, Err(Refusal::Rejected(_))), "{result:?}");
        }
        assert_scratch_empty(&scratch);
    }
}
