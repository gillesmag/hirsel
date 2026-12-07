use super::{super::*, resolve};
use crate::provide::payload::hirsel_core_call_payload_prefix;
use crate::{
    provide::{
        hirsel_core_call_word, hirsel_core_port_fill, hirsel_core_port_next,
        hirsel_core_port_reply, hirsel_core_provide_dir, parked_dir_nexts,
    },
    tape::tests::{REVISION, Store, expect, header, in_task, tape_frames},
};
use hirsel_rt_kernel::{
    Context,
    object_abi::hirsel_core_causes_drop,
    recording::units::ReplayedSend,
    tasks::{
        checkpoint, continuations::task_waits_for_provider, hirsel_core_cancel, hirsel_core_join,
        hirsel_core_spawn, promote_port_nexts,
    },
};

#[path = "../../task_test_layout.rs"]
mod task_test_layout;
use task_test_layout::layout;

struct Server {
    served: u64,
    outcome: Outcome,
}

unsafe extern "C" fn next(context: *mut Context, _: *mut u8, input: *mut u8) -> u8 {
    // SAFETY: the fixture pins each server's input and owns the live port
    // until both waits complete.
    unsafe {
        let server = &mut *input.cast::<*mut Server>().read();
        server.outcome = hirsel_core_port_next(context, server.served, 41);
        if server.outcome.written == 1 {
            let call = server.outcome.value;
            assert_eq!(hirsel_core_call_word(context, call, 0, 42).value, 25);
            let mut out = [0; 9];
            let mut buffer = Buffer {
                data: out.as_mut_ptr(),
                len: 0,
                capacity: out.len(),
            };
            let prefix = hirsel_core_call_payload_prefix(context, call, 1, 2, &mut buffer, 42);
            assert_eq!((prefix.written, prefix.value, buffer.len), (2, 1, 2));
            let tail = hirsel_core_call_payload_prefix(context, call, 2, u64::MAX, &mut buffer, 42);
            assert_eq!((tail.written, tail.value, buffer.len), (7, 0, 9));
            assert_eq!(&out[..buffer.len], b"olnew-dir");
            let fill = hirsel_core_port_fill(context, server.served, call, &buffer, 42);
            assert_eq!((fill.status, fill.error, fill.value), (0, IoError::OK, 0));
            let reply = hirsel_core_port_reply(
                context,
                server.served,
                server.outcome.value,
                hirsel_core_ids::dir_port::reply::DONE,
                0,
                0,
                0,
                0,
                0,
                0,
                42,
            );
            assert_eq!(
                (reply.status, reply.error, reply.value),
                (0, IoError::OK, 0)
            );
        }
        server.outcome.status
    }
}

unsafe extern "C" fn open_first(context: *mut Context, _: *mut u8, input: *mut u8) -> u8 {
    // SAFETY: the home pins the Served key until this task joins.
    unsafe {
        let served = input.cast::<u64>().read();
        let taken = hirsel_core_port_next(context, served, 43);
        assert_eq!((taken.status, taken.written), (0, 1));
        assert_eq!(hirsel_core_call_word(context, taken.value, 0, 43).value, 0);
        let reply = hirsel_core_port_reply(
            context,
            served,
            taken.value,
            hirsel_core_ids::dir_port::reply::FILE,
            17,
            0,
            0,
            0,
            0,
            0,
            43,
        );
        assert_eq!(
            (reply.status, reply.error, reply.value),
            (0, IoError::OK, 0)
        );
        reply.status
    }
}

fn promoted_waits(modes: &[Mode], rename: bool) -> Vec<Frame> {
    let mut store = Store::default();
    let mut capture = header(REVISION);
    capture.kind = format::TapeKind::Run(format::Grants::default());
    for &mode in modes {
        in_task(mode == Mode::Record, &mut |context| {
            // SAFETY: the root owns all handles and pins both server inputs
            // until their joins. Neither child runs during the crossing.
            unsafe {
                let (tape, _) =
                    Tape::open(REVISION, store.dir(), b"t", mode, &capture, &expect()).unwrap();
                let port = hirsel_core_provide_dir(context, 64, 0);
                let registry = &(*hirsel_rt_host::host_file::files(context)).registry;
                let (source, root) = registry.resolve(port.written);
                let grant = resolve(port.value | DIR_READ_ONLY, &source, root).unwrap();
                let other = hirsel_core_provide_dir(context, 64, 0);
                let (other_source, other_root) = registry.resolve(other.written);
                assert!(parked_dir_nexts(&other_source, other_root, grant.dir.mount).is_none());
                assert!(parked_dir_nexts(&source, other_root, grant.dir.mount).is_none());
                let lock = if rename {
                    let mut served = port.written;
                    let task = hirsel_core_spawn(
                        context,
                        0,
                        4096,
                        (&raw mut served).cast(),
                        open_first,
                        layout::<u64, ()>(0),
                        0,
                    )
                    .task;
                    assert!(!task.is_null());
                    let mut request = request(OPEN, 3, root, b"lock", empty_buffer());
                    let outcome = hirsel_rt_host::host_file::hirsel_core_host_file_open(
                        context,
                        &source,
                        &mut request,
                    );
                    assert_eq!((outcome.status, outcome.error), (0, IoError::OK));
                    let joined = hirsel_core_join(context, task, ptr::null_mut(), 0);
                    assert_eq!((joined.kind, joined.status), (0, 0));
                    Some(outcome.value)
                } else {
                    None
                };
                let mut servers = std::array::from_fn::<_, 2, _>(|_| Server {
                    served: port.written,
                    outcome: Outcome {
                        value: u64::MAX,
                        ..Outcome::default()
                    },
                });
                let handles = servers.each_mut().map(|server| {
                    let mut input = server as *mut Server;
                    let task = hirsel_core_spawn(
                        context,
                        0,
                        4096,
                        (&raw mut input).cast(),
                        next,
                        layout::<*mut Server, ()>(0),
                        0,
                    )
                    .task;
                    assert!(!task.is_null());
                    if !task_waits_for_provider(task) {
                        checkpoint();
                    }
                    assert!(task_waits_for_provider(task));
                    task
                });
                let tokens = parked_dir_nexts(&source, root, grant.dir.mount).unwrap();
                assert_eq!(tokens.len(), 2);

                let home = tape.group();
                assert!(!promote_port_nexts(
                    source,
                    other_root,
                    &tokens,
                    home.cell().provider,
                    |_| { unreachable!("a different root cannot supply these waits") }
                ));
                let client = home.with(|live| live.unit_object()).unwrap();
                let mut value = vec![0, 1, 1, format::SERVED_DIR_CAPABILITY, 0];
                grant.put(&mut value);
                let item = Ok((client, value));
                if mode == Mode::Record {
                    units::send(Some(home), CONN_TRY_SEND, item, Some(1), None);
                } else {
                    assert!(matches!(
                        units::replay::send(Some(home), CONN_TRY_SEND, item),
                        Some(ReplayedSend::Immediate(1)),
                    ));
                }
                hirsel_core_cancel(context, handles[0]);
                let cancelled = hirsel_core_join(context, handles[0], ptr::null_mut(), 0);
                assert_eq!((cancelled.kind, cancelled.status), (2, 0));
                hirsel_core_causes_drop(cancelled.causes);
                if rename {
                    let path = |bytes: &[u8]| Buffer {
                        data: bytes.as_ptr().cast_mut(),
                        len: bytes.len(),
                        capacity: bytes.len(),
                    };
                    let answer = hirsel_rt_host::host_ops::hirsel_core_host_rename_dir(
                        context,
                        port.value,
                        &mut path(b"old"),
                        &mut path(b"new-dir"),
                        43,
                    );
                    assert_eq!((answer.status, answer.error), (0, IoError::OK));
                }
                let joined = hirsel_core_join(context, handles[1], ptr::null_mut(), 0);
                assert_eq!((joined.kind, joined.status), (0, 0));
                assert_eq!(
                    (servers[0].outcome.status, servers[0].outcome.written),
                    (1, 0),
                );
                assert_eq!(
                    (servers[1].outcome.status, servers[1].outcome.written),
                    (0, u64::from(rename)),
                );
                assert!(
                    parked_dir_nexts(&source, root, grant.dir.mount)
                        .unwrap()
                        .is_empty()
                );
                if let Some(lock) = lock {
                    hirsel_rt_host::host_file::hirsel_core_hostfile_drop(context, lock);
                }
                tape.end(&Ending::returned(&[])).unwrap();
            }
        });
    }
    tape_frames(store.file())
}

#[test]
fn promoted_dir_next_records_both_rename_fields_after_a_cancelled_wait() {
    let frames = promoted_waits(&[Mode::Record, Mode::Replay], true);
    let deliveries: Vec<_> = frames
        .iter()
        .filter_map(|frame| match frame {
            Frame::Done { task, out, .. } if matches!(task, 2 | 3) => Some((*task, out)),
            _ => None,
        })
        .collect();
    let mut payload: Vec<u8> = [25u64, 0, 3, 7, 0, 0, 0, 0, 0]
        .into_iter()
        .flat_map(u64::to_le_bytes)
        .collect();
    payload.extend_from_slice(b"oldnew-dir");
    let cancelled = Out {
        status: Status::Aborted,
        written: Some(0),
        ..Out::default()
    };
    let taken = Out {
        value: 1,
        written: Some(1),
        payload,
        ..Out::default()
    };
    assert_eq!(deliveries, [(2, &cancelled), (3, &taken)]);
    assert!(frames.iter().any(|frame| matches!(
        frame,
        Frame::Op {
            task: 0,
            op: RELEASE,
            object: 3,
            ..
        }
    )));
}

#[test]
fn parked_dir_nexts_follow_a_refused_send_in_registration_order() {
    let frames = promoted_waits(&[Mode::Record, Mode::Replay], false);
    assert!(frames.windows(3).any(|window| matches!(
        window,
        [
            Frame::Op {
                op: CONN_TRY_SEND,
                out: Out { value: 1, .. },
                ..
            },
            Frame::Issue {
                task: 1,
                op: PORT_NEXT,
                object: 2,
                ..
            },
            Frame::Issue {
                task: 2,
                op: PORT_NEXT,
                object: 2,
                ..
            },
        ]
    )));
}
