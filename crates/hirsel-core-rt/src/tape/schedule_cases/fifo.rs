use super::*;
use hirsel_rt_host::provider::CLOSE;
use hirsel_rt_kernel::context;
use hirsel_rt_kernel::tasks::frame::hirsel_core_frame_record;

struct Case {
    early: bool,
    competing: bool,
    move_close: bool,
    source: Provider,
    tape: *const Tape,
    completion: u64,
    completions: [u64; 2],
    received: Vec<u8>,
    full: Vec<u8>,
}

unsafe extern "C" fn wait(_: *mut u8, _: *mut Request, _: u64) -> Wait {
    Wait::default()
}

unsafe extern "C" fn issue(state: *mut u8, request: *mut Request, token: u64) -> Step {
    // SAFETY: issue owns the request through this transition.
    if unsafe { (*request).operation } == CLOSE {
        return done(Outcome::default());
    }
    // SAFETY: the root pins this case until both tasks join.
    let case = unsafe { &mut *state.cast::<Case>() };
    if case.competing {
        // SAFETY: the request's mode identifies the pinned sender.
        let sender = unsafe { (*request).mode } as usize;
        case.completions[sender] = token;
        return pending();
    }
    case.completion = token;
    if case.early {
        hirsel_core_ready(token);
    }
    pending()
}

unsafe extern "C" fn resume(_: *mut u8, _: *mut Request, _: u64) -> Step {
    done(Outcome::default())
}

unsafe extern "C" fn abort(_: *mut u8, _: *mut Request, _: u64, _: u8) -> Outcome {
    unreachable!("neither sender is cancelled")
}

#[derive(Clone, Copy)]
struct Sender {
    channel: *mut Channel,
    case: *mut Case,
    clock: (Provider, u64),
    independent: (Provider, u64),
    label: u8,
}

unsafe extern "C" fn send(context: *mut Context, _: *mut u8, input: *mut u8) -> u8 {
    // SAFETY: the root transfers one sender and pins the clock and case until join.
    unsafe {
        let Sender {
            channel,
            case,
            clock,
            independent,
            mut label,
        } = input.cast::<Sender>().read();
        if (*case).competing {
            let mut sleep = request(
                SLEEP_UNTIL,
                u8::from(label == b'B'),
                clock.1,
                &[],
                empty_buffer(),
            );
            hirsel_rt_host::provider::drive(context, &clock.0, &mut sleep, None);
            let result = hirsel_core_try_send(channel, &raw mut label);
            assert!(result <= 1, "expected success or Full, got {result}");
            if result == 1 {
                (*case).full.push(label);
            }
            hirsel_core_sender_drop(channel);
            return 0;
        }
        if label == b'B' {
            let mut sleep = request(SLEEP_UNTIL, 0, clock.1, &[], empty_buffer());
            hirsel_rt_host::provider::drive(context, &clock.0, &mut sleep, None);
        } else {
            let close = || {
                let mut close = request(CLOSE, 0, independent.1, &[], empty_buffer());
                hirsel_rt_host::provider::drive(context, &independent.0, &mut close, None);
            };
            if !(*case).move_close {
                close();
            }
            checkpoint();
            if (*case).move_close {
                close();
            }
            if !(*case).early && (*case).completion != 0 {
                hirsel_core_ready((*case).completion);
            }
        }
        hirsel_core_send(context, channel, &raw mut label, 0);
        hirsel_core_sender_drop(channel);
        0
    }
}

unsafe extern "C" fn root(context: *mut Context, _: *mut u8, input: *mut u8) -> u8 {
    // SAFETY: the fixture pins the case, tape, and source until the root exits.
    unsafe {
        let case = input.cast::<*mut Case>().read();
        let clock = (&*(*case).tape)
            .on_tape(format::BareGrant::Clock, ((*case).source, 0))
            .unwrap();
        let independent = (&*(*case).tape)
            .on_tape(
                format::GrantBody::Dir { read_only: false },
                ((*case).source, 0),
            )
            .unwrap();
        let capacity = if (*case).competing { 1 } else { 2 };
        let queue = hirsel_core_channel_new(context, capacity, value::<u8>(1), 0);
        let mut tasks = Vec::new();
        for label in [b'B', b'A'] {
            let mut argument = Sender {
                channel: hirsel_core_channel_sender(queue.sender),
                case,
                clock,
                independent,
                label,
            };
            tasks.push(
                hirsel_core_spawn(
                    context,
                    0,
                    2048,
                    (&raw mut argument).cast(),
                    send,
                    layout::<Sender>(),
                    0,
                )
                .task,
            );
        }
        hirsel_core_sender_drop(queue.sender);
        if (*case).competing {
            checkpoint();
            if (*case).completions[0] != 0 {
                for sender in if (*case).early { [0, 1] } else { [1, 0] } {
                    hirsel_core_ready((*case).completions[sender]);
                }
            }
            for task in tasks.drain(..) {
                hirsel_core_join(context, task, ptr::null_mut(), 0);
            }
        }
        for _ in 0..capacity {
            let mut label = 0;
            if hirsel_core_receive(context, queue.receiver, &raw mut label, 0).transferred {
                (*case).received.push(label);
            }
        }
        for task in tasks {
            hirsel_core_join(context, task, ptr::null_mut(), 0);
        }
        hirsel_core_receiver_drop(context, queue.receiver);
        0
    }
}

pub(super) fn run(early: bool, bytes: Option<&[u8]>) -> (Store, Result<(), Fault>, Vec<u8>) {
    let (store, verdict, received, _) = run_senders(early, false, bytes);
    (store, verdict, received)
}

fn run_senders(
    early: bool,
    competing: bool,
    bytes: Option<&[u8]>,
) -> (Store, Result<(), Fault>, Vec<u8>, Vec<u8>) {
    let mut store = Store::default();
    if let Some(bytes) = bytes {
        store.files.insert(b"t".to_vec(), bytes.to_vec());
    }
    let mode = if bytes.is_some() {
        Mode::Replay
    } else {
        Mode::Record
    };
    let mut header = header(REVISION);
    header.kind = TapeKind::Run(Grants::default());
    header.chooser = format::Chooser::Fifo;
    // SAFETY: the directory provider pins the store for the capture.
    let (tape, _) =
        unsafe { Tape::open(REVISION, store.dir(), b"t", mode, &header, &expect()) }.unwrap();

    let mut case = Case {
        early,
        competing,
        move_close: bytes.is_some(),
        tape: &raw const tape,
        source: Provider {
            state: ptr::null_mut(),
            wait,
            issue,
            resume,
            abort,
            deliver: hirsel_rt_host::provider::deliver,
        },
        completion: 0,
        completions: [0; 2],
        received: Vec::new(),
        full: Vec::new(),
    };
    let mut input = &raw mut case;
    case.source.state = input.cast();
    let mut context = context::new(1 << 20);
    causes::task_start(&mut context).unwrap();
    // SAFETY: all state stays pinned and tasks have no result storage.
    unsafe {
        run_root_with_unit_contained(
            &mut context,
            root,
            (&raw mut input).cast(),
            ptr::null_mut(),
            size_of::<*mut Case>(),
            0,
            SchedulerProvider::default(),
            None,
            Some(tape.group()),
            None,
        )
        .unwrap();
    }
    let result = tape.end(&ending());
    (store, result, case.received, case.full)
}

#[test]
fn competing_completions_pick_the_winner_of_one_free_slot() {
    for (early, winner, loser) in [(true, b'A', b'B'), (false, b'B', b'A')] {
        let (store, verdict, received, full) = run_senders(early, true, None);
        assert_eq!(verdict, Ok(()));
        assert_eq!(
            (received.as_slice(), full.as_slice()),
            (&[winner][..], &[loser][..])
        );
        let (_, verdict, received, full) = run_senders(early, true, Some(store.file()));
        assert_eq!(verdict, Ok(()));
        assert_eq!(
            (received.as_slice(), full.as_slice()),
            (&[winner][..], &[loser][..])
        );
    }
}

#[test]
fn fifo_completion_keeps_its_side_of_the_silent_checkpoint() {
    for (early, want) in [(true, b"BA"), (false, b"AB")] {
        let (store, result, received) = run(early, None);
        assert_eq!(result, Ok(()));
        assert_eq!(received, want);
        let (_, result, received) = run(early, Some(store.file()));
        assert_eq!(result, Ok(()));
        assert_eq!(received, want);

        let (header, mut frames) = super::frames(store.file());
        assert_eq!(
            frames[0],
            Frame::Turn {
                task: 0,
                gap: 0,
                slice: false
            }
        );
        if early {
            let done = frames
                .iter()
                .position(|frame| matches!(frame, Frame::Done { task: 1, .. }))
                .unwrap();
            // B's recorded completion made it ready, but A was already first.
            let Frame::Turn { task, .. } = &mut frames[done + 1] else {
                panic!("a dispatch follows the completion");
            };
            assert_eq!(*task, 2);
            *task = 1;
            replay_schedule_fault(
                &encode(&header, &frames),
                format::Chooser::Fifo,
                "fifo-checkpoint",
                Some(done as u64 + 2),
            );
        }
    }
}

struct Shared {
    live: bool,
    taken: Vec<(u64, Vec<u8>)>,
    retained: usize,
    /// Each answer of the lent half, in order: whether it succeeded and its
    /// committed count or woken name.
    sent: Vec<(bool, u64)>,
    /// What the lent half's peer read, in a live run.
    peer: Vec<u8>,
}

/// The byte a lent half's stream carries at `at`.
fn lent_byte(at: usize) -> u8 {
    (at % 65536 % 251) as u8
}

/// Lend a write half as `3`, send until it blocks, take its one wake once the
/// peer has read, then send again and remove it.
unsafe fn lend_and_send(
    context: *mut Context,
    case: &mut Shared,
    set: u64,
    receiver: *mut Channel,
) {
    use hirsel_rt_host::net::*;
    use hirsel_rt_kernel::provider::IoError;
    use std::{io::Read, os::fd::OwnedFd, os::unix::net::UnixStream};
    // SAFETY: as for the root.
    unsafe {
        // A replay has no sockets: the half is only a name.
        let mut half = (3u64 << 2) | 2;
        let mut peer = None;
        if case.live {
            let (ours, theirs) = UnixStream::pair().unwrap();
            peer = Some(theirs);
            let key = (*(*context).host_files.open())
                .insert(OwnedFd::from(ours))
                .unwrap();
            let split = hirsel_core_net_split(context, key, 0);
            hirsel_core_socket_drop(context, split.value);
            half = split.written;
        }
        assert_eq!(
            hirsel_core_host_shared_add_writer(context, set, half, 3, 0).error,
            IoError::OK
        );
        let chunk: Vec<u8> = (0..65536).map(lent_byte).collect();
        let part = |from: usize, to: usize| Buffer {
            data: chunk[from..].as_ptr().cast_mut(),
            len: to - from,
            capacity: to - from,
        };
        let mut total = 0usize;
        loop {
            let got = hirsel_core_host_shared_send(
                context,
                set,
                3,
                &part(total % 65536, 65536),
                &part(0, 65536),
                0,
            );
            case.sent.push((got.error == IoError::OK, got.value));
            if got.error != IoError::OK {
                break;
            }
            total += got.value as usize;
        }
        // Nothing is owed while the peer has read nothing.
        assert!(hirsel_core_host_shared_writable(context, set, 0).error != IoError::OK);
        if let Some(peer) = &mut peer {
            case.peer.resize(total, 0);
            peer.read_exact(&mut case.peer).unwrap();
        }
        let mut note = 0u64;
        assert!(hirsel_core_receive(context, receiver, (&raw mut note).cast(), 0).transferred);
        assert_eq!(note, 7);
        for _ in 0..2 {
            let woke = hirsel_core_host_shared_writable(context, set, 0);
            case.sent.push((woke.error == IoError::OK, woke.value));
        }
        let got = hirsel_core_host_shared_send(
            context,
            set,
            3,
            &part(total % 65536, total % 65536 + 1),
            &part(0, 0),
            0,
        );
        case.sent.push((got.error == IoError::OK, got.value));
        assert_eq!(
            hirsel_core_host_shared_remove_writer(context, set, 3, 0).error,
            IoError::OK
        );
        if let Some(mut peer) = peer {
            peer.read_to_end(&mut case.peer).unwrap();
        }
    }
}

unsafe extern "C" fn shared_root(context: *mut Context, _: *mut u8, input: *mut u8) -> u8 {
    use hirsel_rt_host::net::*;
    use hirsel_rt_kernel::provider::IoError;
    use std::{io::Write, os::fd::OwnedFd, os::unix::net::UnixStream};
    // SAFETY: the fixture pins the case and the files until the root exits.
    unsafe {
        let case = &mut *input.cast::<*mut Shared>().read();
        let queue = hirsel_core_channel_new(context, 1, value::<u64>(8), 0);
        let set = hirsel_core_host_shared_receive(context, queue.sender, 7, 0);
        assert_eq!(set.error, IoError::OK);
        let set = set.value;
        let mut peers = Vec::new();
        for name in [1u64, 2] {
            // A replay has no sockets: the half is only a name.
            let mut half = (name << 2) | 1;
            if case.live {
                let (ours, theirs) = UnixStream::pair().unwrap();
                peers.push(theirs);
                let key = (*(*context).host_files.open())
                    .insert(OwnedFd::from(ours))
                    .unwrap();
                let split = hirsel_core_net_split(context, key, 0);
                hirsel_core_socket_drop(context, split.written);
                half = split.value;
            }
            assert_eq!(
                hirsel_core_host_shared_add(context, set, half, name, 0).error,
                IoError::OK
            );
        }
        lend_and_send(context, case, set, queue.receiver);
        let mut ended = 0;
        for stage in 0.. {
            if ended == 2 {
                break;
            }
            if case.live && stage == 0 {
                peers[1].write_all(b"a").unwrap();
                peers[0].write_all(b"b").unwrap();
            }
            if case.live && stage == 1 {
                peers[1].write_all(b"c").unwrap();
                peers.clear();
            }
            let mut note = 0u64;
            assert!(
                hirsel_core_receive(context, queue.receiver, (&raw mut note).cast(), 0).transferred
            );
            assert_eq!(note, 7);
            loop {
                let mut bytes = [0u8; 16];
                let mut buffer = Buffer {
                    data: bytes.as_mut_ptr(),
                    len: 0,
                    capacity: bytes.len(),
                };
                let took = hirsel_core_host_shared_take(context, set, &mut buffer, 0);
                if took.error != IoError::OK {
                    break;
                }
                ended += usize::from(took.written == 0);
                case.taken.push((took.value, bytes[..buffer.len].to_vec()));
            }
        }
        hirsel_core_socket_drop(context, set);
        hirsel_core_sender_drop(queue.sender);
        hirsel_core_receiver_drop(context, queue.receiver);
        0
    }
}

fn run_shared(
    root: tasks::layout::Body,
    bytes: Option<&[u8]>,
) -> (Store, Result<(), Fault>, Shared) {
    let mut store = Store::default();
    if let Some(bytes) = bytes {
        store.files.insert(b"t".to_vec(), bytes.to_vec());
    }
    let mode = if bytes.is_some() {
        Mode::Replay
    } else {
        Mode::Record
    };
    let mut header = header(REVISION);
    header.kind = TapeKind::Run(Grants::default());
    header.chooser = format::Chooser::Fifo;
    // SAFETY: the directory provider pins the store for the capture.
    let (tape, _) =
        unsafe { Tape::open(REVISION, store.dir(), b"t", mode, &header, &expect()) }.unwrap();
    let mut case = Shared {
        live: bytes.is_none(),
        taken: Vec::new(),
        retained: 0,
        sent: Vec::new(),
        peer: Vec::new(),
    };
    let mut input = &raw mut case;
    let mut files = host_file::Files::default();
    let mut context = context::new(1 << 20);
    context.host_files = files.handle().into();
    causes::task_start(&mut context).unwrap();
    // SAFETY: all state stays pinned and the root has no result storage.
    unsafe {
        run_root_with_unit_contained(
            &mut context,
            root,
            (&raw mut input).cast(),
            ptr::null_mut(),
            size_of::<*mut Shared>(),
            0,
            SchedulerProvider::default(),
            None,
            Some(tape.group()),
            None,
        )
        .unwrap();
    }
    let result = tape.end(&ending());
    (store, result, case)
}

/// NET-20: a replay holds no socket, and takes each socket's bytes and end in
/// the recorded order. A lent half's committed counts and its one wake replay
/// as recorded, and its live peer read exactly the bytes those counts cover.
#[test]
fn shared_receive_replays_each_socket_in_order() {
    let (store, result, live) = run_shared(shared_root, None);
    assert_eq!(result, Ok(()));
    let (wake, sends) = (live.sent.len() - 3, live.sent.len() - 1);
    assert_eq!(live.sent[wake..], [(true, 3), (false, 0), (true, 1)]);
    assert!(!live.sent[wake - 1].0, "the half blocked before its wake");
    let committed: u64 = live.sent[..wake - 1].iter().map(|(_, n)| n).sum();
    assert!(live.sent[..wake - 1].iter().all(|(ok, n)| *ok && *n > 0));
    assert_eq!(live.peer.len() as u64, committed + live.sent[sends].1);
    assert!(
        live.peer
            .iter()
            .enumerate()
            .all(|(at, b)| *b == lent_byte(at))
    );
    let recorded = live.taken;
    for (name, sent) in [(1, &b"b"[..]), (2, b"ac")] {
        let pieces: Vec<_> = recorded.iter().filter(|(key, _)| *key == name).collect();
        let (end, bytes) = pieces.split_last().unwrap();
        assert!(end.1.is_empty(), "socket {name} ends last");
        assert!(bytes.iter().all(|(_, piece)| !piece.is_empty()));
        assert_eq!(
            bytes
                .iter()
                .flat_map(|(_, piece)| piece.clone())
                .collect::<Vec<_>>(),
            sent
        );
    }
    let (_, result, replayed) = run_shared(shared_root, Some(store.file()));
    assert_eq!(result, Ok(()));
    assert_eq!(replayed.taken, recorded);
    assert_eq!(replayed.sent, live.sent);
}

unsafe extern "C" fn churn_sets(context: *mut Context, _: *mut u8, input: *mut u8) -> u8 {
    use hirsel_rt_host::net::*;
    use hirsel_rt_kernel::provider::IoError;
    use std::{io::Read, os::fd::OwnedFd, os::unix::net::UnixStream};
    // SAFETY: each set owns the registered half until it is dropped.
    unsafe {
        let case = &mut *input.cast::<*mut Shared>().read();
        let queue = hirsel_core_channel_new(context, 1, value::<u64>(8), 0);
        let mut previous = None;
        for _ in 0..257 {
            let set = hirsel_core_host_shared_receive(context, queue.sender, 7, 0).value;
            if let Some(stale) = previous {
                hirsel_core_socket_drop(context, stale);
            }
            let (ours, mut peer) = UnixStream::pair().unwrap();
            let socket = (*(*context).host_files.open())
                .insert(OwnedFd::from(ours))
                .unwrap();
            let split = hirsel_core_net_split(context, socket, 0);
            hirsel_core_socket_drop(context, split.written);
            assert_eq!(
                hirsel_core_host_shared_add(context, set, split.value, 1, 0).error,
                IoError::OK
            );
            hirsel_core_socket_drop(context, set);
            assert_eq!(peer.read(&mut [0]).unwrap(), 0);
            previous = Some(set);
        }
        case.retained = shared_retained_entries();
        hirsel_core_sender_drop(queue.sender);
        hirsel_core_receiver_drop(context, queue.receiver);
    }
    0
}

#[test]
fn shared_receive_churn_releases_ordinal_entries() {
    let (_, result, live) = run_shared(churn_sets, None);
    assert_eq!(result, Ok(()));
    assert_eq!(live.retained, 0, "ordinal entries after the last drop");
}

unsafe extern "C" fn credit_root(context: *mut Context, _: *mut u8, input: *mut u8) -> u8 {
    use hirsel_rt_host::net::*;
    use hirsel_rt_kernel::provider::IoError;
    use std::{
        io::Write,
        os::fd::{AsRawFd, OwnedFd},
        os::unix::net::UnixStream,
    };
    // SAFETY: the fixture pins the case, peers and files until the root exits.
    unsafe {
        let case = &mut *input.cast::<*mut Shared>().read();
        let queue = hirsel_core_channel_new(context, 1, value::<u64>(8), 0);
        let set = hirsel_core_host_shared_receive(context, queue.sender, 7, 0).value;
        let mut peers = Vec::new();
        let mut probe = None;
        for name in [1, 2] {
            let mut half = (name << 2) | 1;
            if case.live {
                let (ours, theirs) = UnixStream::pair().unwrap();
                if name == 1 {
                    probe = Some(ours.try_clone().unwrap());
                }
                peers.push(theirs);
                let key = (*(*context).host_files.open())
                    .insert(OwnedFd::from(ours))
                    .unwrap();
                let split = hirsel_core_net_split(context, key, 0);
                hirsel_core_socket_drop(context, split.written);
                half = split.value;
            }
            let added = if name == 1 {
                hirsel_core_host_shared_add_credit(context, set, half, name, 2, 0)
            } else {
                hirsel_core_host_shared_add(context, set, half, name, 0)
            };
            assert_eq!(added.error, IoError::OK);
        }
        for stage in 0..3 {
            if case.live {
                match stage {
                    0 => peers[0].write_all(b"abcde").unwrap(),
                    1 => {
                        peers[0].write_all(b"fg").unwrap();
                        peers[1].write_all(b"B").unwrap();
                    }
                    _ => {}
                }
            }
            let mut bytes = [0; 16];
            loop {
                let mut out = Buffer {
                    data: bytes.as_mut_ptr(),
                    len: 0,
                    capacity: bytes.len(),
                };
                let took = hirsel_core_host_shared_take(context, set, &mut out, 0);
                if took.error == IoError::OK {
                    case.taken.push((took.value, bytes[..out.len].to_vec()));
                    break;
                }
                let mut note = 0u64;
                assert!(
                    hirsel_core_receive(context, queue.receiver, (&raw mut note).cast(), 0)
                        .transferred
                );
                assert_eq!(note, 7);
            }
            if stage == 1 {
                let mut out = Buffer {
                    data: bytes.as_mut_ptr(),
                    len: 0,
                    capacity: bytes.len(),
                };
                assert_ne!(
                    hirsel_core_host_shared_take(context, set, &mut out, 0).error,
                    IoError::OK
                );
                if let Some(probe) = &probe {
                    let n = libc::recv(
                        probe.as_raw_fd(),
                        bytes.as_mut_ptr().cast(),
                        bytes.len(),
                        libc::MSG_PEEK | libc::MSG_DONTWAIT,
                    );
                    assert!(n >= 0);
                    case.peer.extend_from_slice(&bytes[..n as usize]);
                }
                assert_eq!(
                    hirsel_core_host_shared_credit(context, set, 1, 5, 0).error,
                    IoError::OK
                );
            }
        }
        hirsel_core_socket_drop(context, set);
        hirsel_core_sender_drop(queue.sender);
        hirsel_core_receiver_drop(context, queue.receiver);
    }
    0
}

#[test]
fn shared_receive_credit_leaves_excess_with_the_transport() {
    let (store, result, live) = run_shared(credit_root, None);
    assert_eq!(result, Ok(()));
    assert_eq!(
        live.taken,
        [
            (1, b"ab".to_vec()),
            (2, b"B".to_vec()),
            (1, b"cdefg".to_vec())
        ]
    );
    assert_eq!(live.peer, b"cdefg");
    let (_, result, replay) = run_shared(credit_root, Some(store.file()));
    assert_eq!(result, Ok(()));
    assert_eq!(replay.taken, live.taken);
}

/// The sender waits for each receive to enter before publishing. A recorded
/// task must return its stack at the same two empty polls during replay.
#[test]
fn returnable_receives_rearm_on_the_recorded_turn() {
    struct Run {
        receiver: *mut Channel,
        sender: *mut Channel,
        entered: usize,
        parks: usize,
        seen: Vec<u64>,
    }

    unsafe extern "C" fn transfer(context: *mut Context, _: *mut u8, input: *mut u8) -> u8 {
        // SAFETY: the represented entry owns its input and transfers it once.
        unsafe {
            hirsel_core_frame_record(context, 8);
            assert_eq!(
                hirsel_core_transfer(
                    context,
                    input,
                    size_of::<*mut Run>() as u64,
                    receive,
                    None,
                    0
                ),
                1
            );
        }
        0
    }

    unsafe extern "C" fn receive(context: *mut Context, _: *mut u8, input: *mut u8) -> u8 {
        // SAFETY: the root keeps Run and both endpoints through the join.
        unsafe {
            let run = input.cast::<*mut Run>().read();
            let word = hirsel_core_frame_record(context, 8).cast::<u64>();
            while (*run).seen.len() < 2 {
                (*run).entered = (*run).seen.len() + 1;
                let mut item = 0u64;
                let result = hirsel_core_receive_rec(
                    context,
                    word,
                    (*run).receiver,
                    (&raw mut item).cast(),
                    0,
                );
                if *word != 0 {
                    (*run).parks += 1;
                    return 0;
                }
                assert!(result.transferred && result.status == 0);
                (*run).seen.push(item);
            }
            0
        }
    }

    unsafe extern "C" fn root(context: *mut Context, _: *mut u8, input: *mut u8) -> u8 {
        // SAFETY: one serial dispatcher owns the run for these two tasks.
        unsafe {
            let run = input.cast::<*mut Run>().read();
            let queue = hirsel_core_channel_new(context, 1, value::<u64>(8), 0);
            (*run).sender = queue.sender;
            (*run).receiver = queue.receiver;
            let child = hirsel_core_spawn(context, 0, 0, input, transfer, layout::<*mut Run>(), 0);
            assert!(!child.task.is_null());
            for (index, mut value) in [31u64, 47].into_iter().enumerate() {
                while (&raw const (*run).entered).read() <= index {
                    checkpoint();
                }
                assert_eq!(
                    hirsel_core_try_send((*run).sender, (&raw mut value).cast()),
                    0
                );
            }
            let joined = hirsel_core_join(context, child.task, ptr::null_mut(), 0);
            assert_eq!((joined.status, joined.kind), (0, 0));
            hirsel_core_sender_drop(queue.sender);
            hirsel_core_receiver_drop(context, queue.receiver);
            0
        }
    }

    let mut store = Store::default();
    let mut h = header(REVISION);
    h.kind = TapeKind::Run(Grants::default());
    h.chooser = format::Chooser::Fifo;
    for mode in [Mode::Record, Mode::Replay] {
        let mut run = Run {
            receiver: ptr::null_mut(),
            sender: ptr::null_mut(),
            entered: 0,
            parks: 0,
            seen: Vec::new(),
        };
        let mut input = &raw mut run;
        let mut context = context::new(1 << 20);
        causes::task_start(&mut context).unwrap();
        // SAFETY: the store and two-task fixture stay pinned through tape end.
        unsafe {
            let (tape, _) = Tape::open(REVISION, store.dir(), b"t", mode, &h, &expect()).unwrap();
            let status = run_root_with_unit_contained(
                &mut context,
                root,
                (&raw mut input).cast(),
                ptr::null_mut(),
                size_of::<*mut Run>(),
                0,
                SchedulerProvider::default(),
                None,
                Some(tape.group()),
                None,
            )
            .unwrap();
            assert_eq!(status, 0);
            assert_eq!(tape.end(&ending()), Ok(()));
        }
        assert_eq!(run.seen, [31, 47]);
        assert_eq!(run.parks, 2);
    }
}
