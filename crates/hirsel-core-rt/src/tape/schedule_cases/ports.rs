mod quiescence;

use super::*;
use crate::{
    provide::{
        hirsel_core_call_word, hirsel_core_clock_advance_to, hirsel_core_clock_idle,
        hirsel_core_port_next, hirsel_core_port_reply, hirsel_core_provide_clock,
        hirsel_core_provide_exec, hirsel_core_provide_net, next_call_id,
    },
    tape::tests::in_task,
};
use hirsel_core_net::exec::served as exec;
use hirsel_rt_host::{exec_runtime, host_file, net};
use hirsel_tape_format::{Deadline, Observation, Phase};

#[derive(Clone, Copy)]
enum Timing {
    BeforePublication,
    AfterPublication,
    OnResume,
    LocalClock,
}

struct Clock {
    future_reads: usize,
    reads: usize,
    token: u64,
}

unsafe extern "C" fn read_deadline(state: *mut u8, _: *mut Request, token: u64) -> Wait {
    // SAFETY: the fixture pins the scripted clock through the call.
    let clock = unsafe { &mut *state.cast::<Clock>() };
    clock.token = token;
    clock.reads += 1;
    if clock.reads <= clock.future_reads {
        Wait {
            kind: WAIT_UNTIL,
            deadline_ns: u64::MAX,
        }
    } else {
        Wait::default()
    }
}

unsafe extern "C" fn unexpected_issue(_: *mut u8, _: *mut Request, _: u64) -> Step {
    unreachable!("the served port probes this clock's deadline without issuing a sleep")
}

struct Caller {
    exec: bool,
    port: u64,
    served: u64,
    clock: u64,
    issued: u64,
    outcome: Option<Outcome>,
}

unsafe extern "C" fn call(context: *mut Context, _: *mut u8, input: *mut u8) -> u8 {
    // SAFETY: the root pins the caller, port and clock until join. This task
    // owns the process returned by the scripted Exec server.
    unsafe {
        let caller = &mut *input.cast::<*mut Caller>().read();
        let outcome = if caller.exec {
            let program = Buffer {
                data: b"probe".as_ptr().cast_mut(),
                len: 5,
                capacity: 5,
            };
            let empty = empty_buffer();
            let work = Buffer {
                data: b"work".as_ptr().cast_mut(),
                len: 4,
                capacity: 4,
            };
            let spawned = exec_runtime::hirsel_core_exec_spawn(
                context,
                caller.port,
                &program,
                &empty,
                &empty,
                &work,
                &empty,
                0,
                0,
                0,
                0,
            );
            assert_eq!(spawned.outcome.error, IoError::OK);
            let process = spawned.outcome.value;
            let before = next_call_id(context, caller.served);
            let outcome =
                exec_runtime::hirsel_core_exec_wait(context, process, 1, caller.clock, 19, 0);
            caller.issued = next_call_id(context, caller.served) - before;
            exec_runtime::drop_proc(context, process);
            outcome
        } else {
            let before = next_call_id(context, caller.served);
            let outcome = net::hirsel_core_host_connect(
                context,
                caller.port,
                0,
                0,
                0x7f000001,
                80,
                1,
                caller.clock,
                19,
                0,
            );
            caller.issued = next_call_id(context, caller.served) - before;
            outcome
        };
        caller.outcome = Some(outcome);
    }
    0
}

fn served_deadline(exec: bool, timing: Timing) {
    let mut store = Store::default();
    let mut capture = header(REVISION);
    capture.kind = TapeKind::Run(Grants::default());
    for mode in [Mode::Record, Mode::Replay] {
        in_task(mode == Mode::Record, &mut |context| {
            // SAFETY: the fixture pins the clock state, caller and tape. The
            // server consumes its own Call carriers through reply.
            unsafe {
                let (tape, _) =
                    Tape::open(REVISION, store.dir(), b"t", mode, &capture, &expect()).unwrap();
                let mut probe = Clock {
                    future_reads: match timing {
                        Timing::BeforePublication => 0,
                        Timing::AfterPublication => 1,
                        Timing::OnResume | Timing::LocalClock => 2,
                    },
                    reads: 0,
                    token: 0,
                };
                let (clock, hand) = if matches!(timing, Timing::LocalClock) {
                    let pair = hirsel_core_provide_clock(context, 0, 0, 0);
                    (pair.value, pair.written)
                } else {
                    let provider = Provider {
                        state: (&raw mut probe).cast(),
                        wait: read_deadline,
                        issue: unexpected_issue,
                        resume: hirsel_rt_host::provider::immediate::resume,
                        abort: hirsel_rt_host::provider::immediate::abort,
                        deliver: hirsel_rt_host::provider::deliver,
                    };
                    let (provider, handle) = tape
                        .on_tape(format::BareGrant::Clock, (provider, 0))
                        .unwrap();
                    let files = &*host_file::files(context);
                    (files.registry.grant(provider, handle), 0)
                };
                let port = if exec {
                    hirsel_core_provide_exec(context, 4096, 0)
                } else {
                    hirsel_core_provide_net(context, 4096, 0)
                };
                let mut caller = Caller {
                    exec,
                    port: port.value,
                    served: port.written,
                    clock,
                    issued: 0,
                    outcome: None,
                };
                let mut input = &raw mut caller;
                let task = hirsel_core_spawn(
                    context,
                    0,
                    4096,
                    (&raw mut input).cast(),
                    call,
                    layout::<*mut Caller>(),
                    0,
                )
                .task;
                assert!(!task.is_null());
                if exec {
                    let spawn = hirsel_core_port_next(context, port.written, 0);
                    assert_eq!((spawn.status, spawn.written), (0, 1));
                    assert_eq!(
                        hirsel_core_call_word(context, spawn.value, 0, 0).value,
                        exec::SPAWN
                    );
                    let reply = hirsel_core_port_reply(
                        context,
                        port.written,
                        spawn.value,
                        exec::STARTED,
                        1,
                        0,
                        0,
                        0,
                        0,
                        0,
                        0,
                    );
                    assert_eq!((reply.status, reply.value), (0, 0));
                }
                let next = hirsel_core_port_next(context, port.written, 0);
                assert_eq!(next.status, 0);
                let waiting = matches!(timing, Timing::OnResume | Timing::LocalClock);
                if waiting {
                    assert_eq!(next.written, 1);
                    if exec {
                        assert_eq!(
                            hirsel_core_call_word(context, next.value, 0, 0).value,
                            exec::AWAIT
                        );
                    }
                    if matches!(timing, Timing::LocalClock) {
                        let idle = hirsel_core_clock_idle(context, hand, 0);
                        assert_eq!((idle.status, idle.written, idle.value), (0, 1, 19));
                        hirsel_core_clock_advance_to(context, hand, 19, 0);
                    } else if mode == Mode::Record {
                        hirsel_core_ready(probe.token);
                    }
                } else if exec {
                    assert_eq!(next.written, 1);
                    assert_eq!(
                        hirsel_core_call_word(context, next.value, 0, 0).value,
                        exec::RELEASED
                    );
                } else {
                    assert_eq!(next.written, 0);
                }
                let joined = hirsel_core_join(context, task, ptr::null_mut(), 0);
                assert_eq!((joined.kind, joined.status), (0, 0));
                let outcome = caller.outcome.unwrap();
                assert_eq!(
                    caller.issued,
                    u64::from(!matches!(timing, Timing::BeforePublication))
                );
                assert_eq!(
                    (outcome.status, outcome.error.tag),
                    (0, if exec { 2 } else { 6 })
                );
                if next.written == 1 {
                    let reply = hirsel_core_port_reply(
                        context,
                        port.written,
                        next.value,
                        0,
                        0,
                        0,
                        0,
                        0,
                        0,
                        0,
                        0,
                    );
                    assert_eq!((reply.status, reply.value), (0, u64::from(waiting)));
                }
                if mode == Mode::Replay {
                    assert_eq!(probe.reads, 0);
                }
                tape.end(&ending()).unwrap();
            }
        });
    }
    let (_, recorded) = frames(store.file());
    let observations: Vec<_> = recorded
        .iter()
        .filter_map(|frame| match frame {
            Frame::Observe {
                phase,
                observation: Observation::Deadline { answer, .. },
                ..
            } => Some((*phase, *answer)),
            _ => None,
        })
        .collect();
    let expected: &[_] = match timing {
        Timing::BeforePublication => &[(Phase::Issue, Deadline::Passed)],
        Timing::AfterPublication => &[
            (Phase::Issue, Deadline::Timer),
            (Phase::Issue, Deadline::Passed),
        ],
        Timing::OnResume => &[
            (Phase::Issue, Deadline::Timer),
            (Phase::Issue, Deadline::Timer),
            (Phase::Resume, Deadline::Passed),
        ],
        Timing::LocalClock => &[],
    };
    assert_eq!(observations, expected);
}

#[test]
fn uncrossed_served_deadlines_replay_the_port_transitions() {
    for exec in [false, true] {
        for timing in [
            Timing::BeforePublication,
            Timing::AfterPublication,
            Timing::OnResume,
            Timing::LocalClock,
        ] {
            served_deadline(exec, timing);
        }
    }
}
