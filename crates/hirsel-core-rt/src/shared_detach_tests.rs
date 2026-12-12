//! Host tests for detaching and rejoining shared TCP halves.
//!
//! With another stream active, the rejoined socket retains its TCP options.
//! Bytes read before detachment, returned in `residual`, and read after rejoining
//! must reproduce the sent stream in order. The sibling stream stays intact.
//!
//! Detaching a reader after EOF returns `NetError::Reset`. Missing keys return
//! `Other(ENOENT)`. Unix stream halves remain registered when detachment returns
//! `Other(OPTION_UNSUPPORTED)`.
use hirsel_core_net::{
    Rule, RuleView,
    tcp_options::{OPTION_UNSUPPORTED, TcpOptions, TcpOptionsAbi},
};
use hirsel_rt_host::{entry::*, host_file::Files, net::*};
use hirsel_rt_kernel::{
    Context, block, causes,
    channel::*,
    context,
    process::View,
    provider::*,
    tasks::{
        SchedulerProvider,
        layout::{Body, ValueLayout},
        run_root_with_unit_contained,
    },
};
use std::{
    io::{Read, Write},
    net::{Shutdown, TcpListener, TcpStream},
    os::{fd::OwnedFd, unix::net::UnixStream},
    ptr,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
};

fn scalar_u64_layout() -> ValueLayout {
    ValueLayout {
        bytes: 8,
        align: 8,
        logical: 8,
        clean: None,
    }
}

fn view(bytes: &[u8]) -> View {
    View {
        data: bytes.as_ptr(),
        len: bytes.len(),
    }
}

fn pattern(len: usize, seed: u8) -> Vec<u8> {
    (0..len)
        .map(|i| (i as u8).wrapping_mul(29) ^ seed)
        .collect()
}

fn free_guest_buffer(context: &Context, buf: &mut Buffer) {
    if buf.capacity != 0 && !buf.data.is_null() {
        let charge = hirsel_core_layout::charge::seq(buf.capacity as u64, 1).unwrap();
        // SAFETY: `buf` owns a task-heap `PLAIN` byte buffer allocated by `append_residual`.
        unsafe {
            block::free_in(context, std::ptr::NonNull::new_unchecked(buf.data), charge);
        }
        buf.data = ptr::null_mut();
        buf.len = 0;
        buf.capacity = 0;
    }
}

fn run_in_task(root: Body, input: *mut u8) {
    let rules = [RuleView::address(
        Rule::parse("Connect 127.0.0.0/8 1-65535").unwrap(),
    )];
    let config = OsConfig {
        root_limit: 4 << 20,
        grant_mask: GrantKind::Net.bit() | GrantKind::Clock.bit(),
        stdout_fd: 1,
        stderr_fd: 2,
        net_rules: rules.as_ptr(),
        net_rules_len: rules.len(),
        target: view(b"shared-detach-task"),
        ..OsConfig::default()
    };
    let mut files = Files::default();
    let mut context = context::new(4 << 20);
    context.host_files = files.handle().into();
    causes::task_start(&mut context).unwrap();
    // SAFETY: `owner`, `context`, and `files` remain pinned for the entire root run.
    unsafe {
        let owner = hirsel_core_os_process_new(&config);
        assert!(!owner.process.is_null());
        context.run = hirsel_core_os_process_config(owner.process);
        let outcome = run_root_with_unit_contained(
            &mut context,
            root,
            ptr::null_mut(),
            input,
            0,
            0,
            SchedulerProvider::default(),
            None,
            None,
            None,
        )
        .unwrap();
        assert_eq!(outcome, 0, "root task failed unexpectedly");
        files.close_all(&mut context);
        context.run = ptr::null();
        hirsel_core_os_process_free(owner.process);
    }
}

unsafe extern "C" fn detach_load_rejoin_root(context: *mut Context, _: *mut u8, _: *mut u8) -> u8 {
    // SAFETY: running inside a scheduled task with pinned `Files` and `OsProcess`.
    unsafe {
        let n = hirsel_core_entry_grant((*context).run, GrantKind::Net as u8, 0);
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();

        let target_total = 96 * 1024;
        let phase1_len = 48 * 1024;
        let sibling_total = 32 * 1024;
        let target_payload = pattern(target_total, 0x11);
        let sibling_payload = pattern(sibling_total, 0x22);
        let allow_phase2 = Arc::new(AtomicBool::new(false));
        let allow_phase2_server = allow_phase2.clone();
        let target_send = target_payload.clone();
        let sibling_send = sibling_payload.clone();

        let server = thread::spawn(move || {
            let (mut target_peer, _) = listener.accept().unwrap();
            let (mut sibling_peer, _) = listener.accept().unwrap();
            let t1 = thread::spawn(move || {
                for chunk in target_send[..phase1_len].chunks(701) {
                    target_peer.write_all(chunk).unwrap();
                }
                while !allow_phase2_server.load(Ordering::Acquire) {
                    thread::sleep(std::time::Duration::from_millis(1));
                }
                for chunk in target_send[phase1_len..].chunks(1009) {
                    target_peer.write_all(chunk).unwrap();
                }
                target_peer.shutdown(Shutdown::Write).unwrap();
                let mut ack = [0u8; 3];
                target_peer.read_exact(&mut ack).unwrap();
                assert_eq!(&ack, b"ACK");
            });
            let t2 = thread::spawn(move || {
                for chunk in sibling_send.chunks(503) {
                    sibling_peer.write_all(chunk).unwrap();
                }
                sibling_peer.shutdown(Shutdown::Write).unwrap();
            });
            t1.join().unwrap();
            t2.join().unwrap();
        });

        // Open target with explicit TcpOptions to verify options survive detach + rejoin.
        let mut opts = TcpOptions::defaults();
        opts.nodelay = false;
        opts.recv_bytes = 64 * 1024;
        let opts_abi = TcpOptionsAbi::encode(&opts, 0);
        let target_conn = hirsel_core_host_connect_with(
            context, n, 0, 0, 0x7f000001, port, &opts_abi, 0, 0, 0, 1,
        );
        assert_eq!(target_conn.error, IoError::OK);
        let target_sock = target_conn.value;

        let sibling_conn = hirsel_core_host_connect(context, n, 0, 0, 0x7f000001, port, 0, 0, 0, 2);
        assert_eq!(sibling_conn.error, IoError::OK);
        let sibling_sock = sibling_conn.value;

        let target_split = hirsel_core_net_split(context, target_sock, 3);
        assert_eq!(target_split.error, IoError::OK);
        let (target_r, target_w) = (target_split.value, target_split.written);

        let sibling_split = hirsel_core_net_split(context, sibling_sock, 4);
        assert_eq!(sibling_split.error, IoError::OK);
        let (sibling_r, sibling_w) = (sibling_split.value, sibling_split.written);
        hirsel_core_socket_drop(context, sibling_w);

        let chan = hirsel_core_channel_new(context, 4, scalar_u64_layout(), 5);
        let sr = hirsel_core_host_shared_receive(context, chan.sender, 99, 6);
        assert_eq!(sr.error, IoError::OK);
        let sr = sr.value;

        assert_eq!(
            hirsel_core_host_shared_add(context, sr, target_r, 10, 7).error,
            IoError::OK
        );
        assert_eq!(
            hirsel_core_host_shared_add_writer(context, sr, target_w, 10, 8).error,
            IoError::OK
        );
        assert_eq!(
            hirsel_core_host_shared_add(context, sr, sibling_r, 20, 9).error,
            IoError::OK
        );

        let mut target_taken = Vec::new();
        let mut sibling_taken = Vec::new();
        let mut sibling_ended = false;
        let mut piece = [0u8; 100];
        while target_taken.len() < 12 * 1024 || sibling_taken.len() < 4 * 1024 {
            let mut buf = Buffer {
                data: piece.as_mut_ptr(),
                len: 0,
                capacity: piece.len(),
            };
            let got = hirsel_core_host_shared_take(context, sr, &mut buf, 10);
            if got.error == IoError::OK {
                if got.written == 0 {
                    assert_eq!(got.value, 20, "target must not end before phase 2");
                    sibling_ended = true;
                } else if got.value == 10 {
                    target_taken.extend_from_slice(&piece[..got.written as usize]);
                } else if got.value == 20 {
                    sibling_taken.extend_from_slice(&piece[..got.written as usize]);
                }
            } else {
                assert_eq!(got.error.tag, 6, "unexpected take error: {:?}", got.error);
                let mut note = 0u64;
                let rx = hirsel_core_receive(context, chan.receiver, (&raw mut note).cast(), 11);
                assert_eq!(rx.status, 0);
            }
        }

        // Start with an empty 0-capacity residual Bytes to also test task-heap growth!
        let mut residual = Buffer {
            data: ptr::null_mut(),
            len: 0,
            capacity: 0,
        };
        let det_r = hirsel_core_host_shared_detach_reader(context, sr, 10, &mut residual, 12);
        assert_eq!(det_r.status, 0);
        assert_eq!(det_r.error, IoError::OK);
        let detached_r = det_r.value;

        let det_w = hirsel_core_host_shared_detach_writer(context, sr, 10, 13);
        assert_eq!(det_w.error, IoError::OK);
        let detached_w = det_w.value;

        // Rejoin into whole Socket and verify TcpOptions metadata survived intact.
        let joined = hirsel_core_net_join(context, detached_r, detached_w, 14);
        assert_eq!(joined.error, IoError::OK);
        let rejoined = joined.value;
        let files = &*hirsel_rt_host::host_file::files(context);
        let effective = files.sockets.tcp_options(rejoined).unwrap();
        assert!(!effective.nodelay, "TcpOptions.nodelay lost across detach");
        assert_eq!(
            effective.recv_bytes,
            64 * 1024,
            "TcpOptions.recv_bytes lost across detach"
        );

        // Allow phase 2 and read the remainder through normal `host.recv_bounded`.
        allow_phase2.store(true, Ordering::Release);
        let mut post_rejoin = Vec::new();
        let mut recv_chunk = [0u8; 4096];
        loop {
            let mut buf = Buffer {
                data: recv_chunk.as_mut_ptr(),
                len: 0,
                capacity: recv_chunk.len(),
            };
            let got = hirsel_core_host_recv_bounded(
                context,
                rejoined,
                &mut buf,
                recv_chunk.len() as u64,
                0,
                0,
                0,
                15,
            );
            assert_eq!(got.status, 0);
            assert_eq!(got.error, IoError::OK);
            if got.value == 0 {
                break;
            }
            post_rejoin.extend_from_slice(&recv_chunk[..got.value as usize]);
        }

        // Send ACK on the rejoined socket.
        let ack = b"ACK";
        let ack_buf = Buffer {
            data: ack.as_ptr().cast_mut(),
            len: ack.len(),
            capacity: 0,
        };
        let empty = empty_buffer();
        let sent = hirsel_core_host_send_pair(context, rejoined, &ack_buf, &empty, 0, 0, 0, 16);
        assert_eq!(sent.error, IoError::OK);
        assert_eq!(sent.value, 3);
        hirsel_core_socket_drop(context, rejoined);

        let residual_slice = if residual.len == 0 {
            &[]
        } else {
            std::slice::from_raw_parts(residual.data, residual.len)
        };
        let mut combined = Vec::with_capacity(target_total);
        combined.extend_from_slice(&target_taken);
        combined.extend_from_slice(residual_slice);
        combined.extend_from_slice(&post_rejoin);
        assert_eq!(combined.len(), target_payload.len());
        assert!(combined == target_payload);
        free_guest_buffer(&*context, &mut residual);

        // Drain sibling to EOF.
        while !sibling_ended {
            let mut buf = Buffer {
                data: piece.as_mut_ptr(),
                len: 0,
                capacity: piece.len(),
            };
            let got = hirsel_core_host_shared_take(context, sr, &mut buf, 17);
            if got.error == IoError::OK {
                assert_eq!(got.value, 20);
                if got.written == 0 {
                    sibling_ended = true;
                } else {
                    sibling_taken.extend_from_slice(&piece[..got.written as usize]);
                }
            } else {
                assert_eq!(got.error.tag, 6);
                let mut note = 0u64;
                let _ = hirsel_core_receive(context, chan.receiver, (&raw mut note).cast(), 18);
            }
        }
        assert!(sibling_taken == sibling_payload);
        assert_eq!(
            hirsel_core_host_shared_remove(context, sr, 20, 19).error,
            IoError::OK
        );

        hirsel_core_socket_drop(context, sr);
        hirsel_core_sender_drop(chan.sender);
        hirsel_core_receiver_drop(context, chan.receiver);
        server.join().unwrap();
        0
    }
}

unsafe extern "C" fn detach_errors_and_done_root(
    context: *mut Context,
    _: *mut u8,
    _: *mut u8,
) -> u8 {
    // SAFETY: running inside a scheduled task with pinned `Files` and `OsProcess`.
    unsafe {
        let n = hirsel_core_entry_grant((*context).run, GrantKind::Net as u8, 0);
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = thread::spawn(move || {
            let (mut peer, _) = listener.accept().unwrap();
            peer.write_all(b"goodbye").unwrap();
            peer.shutdown(Shutdown::Write).unwrap();
        });

        let conn = hirsel_core_host_connect(context, n, 0, 0, 0x7f000001, port, 0, 0, 0, 1);
        assert_eq!(conn.error, IoError::OK);
        let split = hirsel_core_net_split(context, conn.value, 2);
        let (r, w) = (split.value, split.written);
        hirsel_core_socket_drop(context, w);

        let chan = hirsel_core_channel_new(context, 4, scalar_u64_layout(), 3);
        let sr = hirsel_core_host_shared_receive(context, chan.sender, 1, 4).value;
        assert_eq!(
            hirsel_core_host_shared_add(context, sr, r, 10, 5).error,
            IoError::OK
        );

        // Drain through EOF so `Member.done == Some(0)`.
        let mut got_bytes = Vec::new();
        let mut piece = [0u8; 32];
        loop {
            let mut buf = Buffer {
                data: piece.as_mut_ptr(),
                len: 0,
                capacity: piece.len(),
            };
            let got = hirsel_core_host_shared_take(context, sr, &mut buf, 6);
            if got.error == IoError::OK {
                if got.written == 0 {
                    break;
                }
                got_bytes.extend_from_slice(&piece[..got.written as usize]);
            } else {
                let mut note = 0u64;
                let _ = hirsel_core_receive(context, chan.receiver, (&raw mut note).cast(), 7);
            }
        }
        assert_eq!(got_bytes, b"goodbye");

        // Detaching a `Member.done` EOF reader returns `NetError::Reset` (tag 5), not a ReadHalf.
        let mut residual = Buffer {
            data: ptr::null_mut(),
            len: 0,
            capacity: 0,
        };
        let done_res = hirsel_core_host_shared_detach_reader(context, sr, 10, &mut residual, 8);
        assert_eq!(done_res.status, 0);
        assert_eq!(done_res.error, IoError { tag: 5, code: 0 });
        assert_eq!(residual.len, 0);

        // Missing keys return `Other(ENOENT)`.
        assert_eq!(
            hirsel_core_host_shared_detach_reader(context, sr, 10, &mut residual, 9).error,
            IoError {
                tag: 8,
                code: libc::ENOENT as u32
            }
        );
        assert_eq!(
            hirsel_core_host_shared_detach_writer(context, sr, 10, 10).error,
            IoError {
                tag: 8,
                code: libc::ENOENT as u32
            }
        );

        // Non-plain-TCP (Unix stream) returns `Other(OPTION_UNSUPPORTED)` leaving member intact.
        let (unix_a, _unix_b) = UnixStream::pair().unwrap();
        unix_a.set_nonblocking(true).unwrap();
        let files = &mut *hirsel_rt_host::host_file::files(context);
        let unix_key = files.sockets.insert(OwnedFd::from(unix_a)).unwrap();
        let unix_split = hirsel_core_net_split(context, unix_key, 11);
        assert_eq!(
            hirsel_core_host_shared_add(context, sr, unix_split.value, 30, 12).error,
            IoError::OK
        );
        assert_eq!(
            hirsel_core_host_shared_add_writer(context, sr, unix_split.written, 30, 13).error,
            IoError::OK
        );
        let unsupported = IoError {
            tag: 8,
            code: OPTION_UNSUPPORTED,
        };
        assert_eq!(
            hirsel_core_host_shared_detach_reader(context, sr, 30, &mut residual, 14).error,
            unsupported
        );
        assert_eq!(
            hirsel_core_host_shared_detach_writer(context, sr, 30, 15).error,
            unsupported
        );
        // Member and writer are still intact in `sr`, so `shared_remove*` succeeds.
        assert_eq!(
            hirsel_core_host_shared_remove(context, sr, 30, 16).error,
            IoError::OK
        );
        assert_eq!(
            hirsel_core_host_shared_remove_writer(context, sr, 30, 17).error,
            IoError::OK
        );

        hirsel_core_socket_drop(context, sr);
        hirsel_core_sender_drop(chan.sender);
        hirsel_core_receiver_drop(context, chan.receiver);
        server.join().unwrap();
        0
    }
}

#[test]
fn shared_detach_load_rejoin_host_law() {
    run_in_task(detach_load_rejoin_root, ptr::null_mut());
}

#[test]
fn shared_detach_done_and_refusals_host_law() {
    run_in_task(detach_errors_and_done_root, ptr::null_mut());
}
