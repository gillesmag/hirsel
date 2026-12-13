//! `NET-1` recording/replay fail-closed tests: `net.info`, `net.read_info`, `net.write_info`,
//! and `host.shared_info` fail closed under active recording and replay before `getsockopt`.
use super::{
    Mode, Tape,
    tests::{REVISION, Store, expect, header},
};
use hirsel_core_net::tcp_options::{RECORDING_UNSUPPORTED, TcpInfoAbi};
use hirsel_rt_host::{host_file::Files, net::*};
use hirsel_rt_kernel::{
    Context, causes,
    channel::*,
    context,
    provider::*,
    tasks::{SchedulerProvider, layout::ValueLayout, run_root_with_unit_contained},
};
use hirsel_tape_format::{self as format, Ending, Grants, TapeKind};
use std::{
    net::{TcpListener, TcpStream},
    os::fd::OwnedFd,
    ptr,
};

fn scalar_u64_layout() -> ValueLayout {
    ValueLayout {
        bytes: 8,
        align: 8,
        logical: 8,
        clean: None,
    }
}

unsafe extern "C" fn recorded_info_fail_closed_root(
    context: *mut Context,
    _: *mut u8,
    input: *mut u8,
) -> u8 {
    // SAFETY: running inside a taped unit task with pinned `Files`.
    unsafe {
        let live = *input != 0;
        let files = &mut *hirsel_rt_host::host_file::files(context);

        // In record mode, hold a live loopback TCP socket; in replay mode, use synthetic key.
        let _peer = if live {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let addr = listener.local_addr().unwrap();
            let client = TcpStream::connect(addr).unwrap();
            client.set_nonblocking(true).unwrap();
            let (server, _) = listener.accept().unwrap();
            let sock = files.sockets.insert(OwnedFd::from(client)).unwrap();
            Some((listener, server, sock))
        } else {
            None
        };
        let sock = _peer.as_ref().map_or(1u64 << 2, |(_, _, k)| *k);

        let want = IoError {
            tag: 8,
            code: RECORDING_UNSUPPORTED,
        };
        let mut abi = TcpInfoAbi::default();
        assert_eq!(hirsel_core_net_info(context, sock, &mut abi, 1).error, want);

        let (r, w) = if live {
            let split = hirsel_core_net_split(context, sock, 2);
            assert_eq!(split.error, IoError::OK);
            (split.value, split.written)
        } else {
            (sock | 1, sock | 2)
        };

        assert_eq!(
            hirsel_core_net_read_info(context, r, &mut abi, 3).error,
            want
        );
        assert_eq!(
            hirsel_core_net_write_info(context, w, &mut abi, 4).error,
            want
        );

        let chan = hirsel_core_channel_new(context, 2, scalar_u64_layout(), 5);
        let sr = hirsel_core_host_shared_receive(context, chan.sender, 7, 6);
        assert_eq!(sr.error, IoError::OK);
        let sr = sr.value;
        assert_eq!(
            hirsel_core_host_shared_add(context, sr, r, 10, 7).error,
            IoError::OK
        );
        assert_eq!(
            hirsel_core_host_shared_add_writer(context, sr, w, 20, 8).error,
            IoError::OK
        );
        // All shared_info queries (read member, lent writer, missing key) fail closed while recording.
        assert_eq!(
            hirsel_core_host_shared_info(context, sr, 10, &mut abi, 9).error,
            want
        );
        assert_eq!(
            hirsel_core_host_shared_info(context, sr, 20, &mut abi, 10).error,
            want
        );
        assert_eq!(
            hirsel_core_host_shared_info(context, sr, 999, &mut abi, 11).error,
            want
        );
        // shared_detach_reader / shared_detach_writer fail closed while recording.
        let mut residual = Buffer {
            data: ptr::null_mut(),
            len: 0,
            capacity: 0,
        };
        assert_eq!(
            hirsel_core_host_shared_detach_reader(context, sr, 10, &mut residual, 12).error,
            want
        );
        assert_eq!(
            hirsel_core_host_shared_detach_reader(context, sr, 999, &mut residual, 13).error,
            want
        );
        assert_eq!(
            hirsel_core_host_shared_detach_writer(context, sr, 20, 14).error,
            want
        );
        assert_eq!(
            hirsel_core_host_shared_detach_writer(context, sr, 999, 15).error,
            want
        );
        assert_eq!(residual.len, 0);

        hirsel_core_socket_drop(context, sr);
        hirsel_core_sender_drop(chan.sender);
        hirsel_core_receiver_drop(context, chan.receiver);
        0
    }
}

fn run_taped(bytes: Option<&[u8]>) -> Store {
    let mut store = Store::default();
    if let Some(bytes) = bytes {
        store.files.insert(b"t".to_vec(), bytes.to_vec());
    }
    let mode = if bytes.is_some() {
        Mode::Replay
    } else {
        Mode::Record
    };
    let mut h = header(REVISION);
    h.kind = TapeKind::Run(Grants::default());
    h.chooser = format::Chooser::Fifo;
    // SAFETY: `store` stays pinned through `tape.end`.
    let (tape, _) =
        unsafe { Tape::open(REVISION, store.dir(), b"t", mode, &h, &expect()) }.unwrap();
    let mut live_flag: u8 = u8::from(bytes.is_none());
    let mut files = Files::default();
    let mut context = context::new(1 << 20);
    context.host_files = files.handle().into();
    causes::task_start(&mut context).unwrap();
    // SAFETY: all state stays pinned for the duration of the root run.
    unsafe {
        run_root_with_unit_contained(
            &mut context,
            recorded_info_fail_closed_root,
            &raw mut live_flag,
            ptr::null_mut(),
            1,
            0,
            SchedulerProvider::default(),
            None,
            Some(tape.group()),
            None,
        )
        .unwrap();
        files.close_all(&mut context);
    }
    assert_eq!(tape.end(&Ending::returned(&[])), Ok(()));
    store
}

#[test]
fn law6_g134_all_four_info_ops_fail_closed_under_record_and_replay() {
    let recorded = run_taped(None);
    let bytes = recorded.file().to_vec();
    let _replayed = run_taped(Some(&bytes));
}
