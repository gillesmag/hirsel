//! A virtual clock and empty served ports share one quiescence decision.
use super::super::*;
use crate::provide::{
    hirsel_core_clock_advance_to, hirsel_core_clock_idle, hirsel_core_port_next,
    hirsel_core_provide_clock, hirsel_core_provide_dir, hirsel_core_provide_net,
};

unsafe extern "C" fn wait_port(context: *mut Context, _: *mut u8, input: *mut u8) -> u8 {
    // SAFETY: the parent keeps the port alive until join.
    let next = unsafe { hirsel_core_port_next(context, input.cast::<u64>().read(), 0) };
    assert_eq!((next.status, next.written, next.value), (0, 0, 0));
    0
}

unsafe extern "C" fn sleep(context: *mut Context, _: *mut u8, input: *mut u8) -> u8 {
    // SAFETY: the parent keeps the clock alive through the join.
    let outcome = unsafe {
        hirsel_rt_host::host_ops::hirsel_core_host_sleep_until(
            context,
            input.cast::<u64>().read(),
            19,
            0,
        )
    };
    assert_eq!(outcome.status, 0);
    0
}

#[test]
fn idle_clock_and_empty_ports_replay_the_same_readiness_batch() {
    for chooser in [format::Chooser::Fifo, format::Chooser::Commit] {
        let mut store = Store::default();
        let mut capture = header(REVISION);
        capture.kind = TapeKind::Run(Grants::default());
        capture.chooser = chooser;
        for mode in [Mode::Record, Mode::Replay] {
            tests::in_task(mode == Mode::Record, &mut |context| {
                // SAFETY: the root owns the tape and grants through both joins.
                unsafe {
                    let (tape, _) =
                        Tape::open(REVISION, store.dir(), b"t", mode, &capture, &expect()).unwrap();
                    let clock = hirsel_core_provide_clock(context, 0, 0, 0);
                    let dir = hirsel_core_provide_dir(context, 4096, 0);
                    let net = hirsel_core_provide_net(context, 4096, 0);
                    let mut clock_grant = clock.value;
                    let sleeper = hirsel_core_spawn(
                        context,
                        0,
                        4096,
                        (&raw mut clock_grant).cast(),
                        sleep,
                        layout::<u64>(),
                        0,
                    )
                    .task;
                    assert!(!sleeper.is_null());
                    let tasks = [dir.written, net.written].map(|mut port| {
                        hirsel_core_spawn(
                            context,
                            0,
                            4096,
                            (&raw mut port).cast(),
                            wait_port,
                            layout::<u64>(),
                            0,
                        )
                        .task
                    });
                    let advancing = hirsel_core_clock_idle(context, clock.written, 0);
                    assert_eq!(
                        (advancing.status, advancing.written, advancing.value),
                        (0, 1, 19)
                    );
                    assert_eq!(
                        hirsel_core_clock_advance_to(context, clock.written, 19, 0).status,
                        0
                    );
                    let join = hirsel_core_join(context, sleeper, ptr::null_mut(), 0);
                    assert_eq!((join.status, join.kind), (0, 0));
                    let idle = hirsel_core_clock_idle(context, clock.written, 0);
                    assert_eq!((idle.status, idle.written, idle.value), (0, 0, 0));
                    for task in tasks {
                        assert!(!task.is_null());
                        let join = hirsel_core_join(context, task, ptr::null_mut(), 0);
                        assert_eq!((join.status, join.kind), (0, 0));
                    }
                    tape.end(&ending()).unwrap();
                }
            });
        }
        let (_, recorded) = frames(store.file());
        assert!(recorded.windows(3).any(|window| matches!(
            window,
            [Frame::Wake { task: 0, reason: format::WakeReason::Ready, .. },
             Frame::Wake { task: a, gap: 0, reason: format::WakeReason::Ready },
             Frame::Wake { task: b, gap: 0, reason: format::WakeReason::Ready }]
            if (*a == 2 && *b == 3) || (*a == 3 && *b == 2)
        )));
    }
}

#[test]
fn idle_clock_replays_last_port_entry() {
    for chooser in [format::Chooser::Fifo, format::Chooser::Commit] {
        let mut store = Store::default();
        let mut capture = header(REVISION);
        capture.kind = TapeKind::Run(Grants::default());
        capture.chooser = chooser;
        for mode in [Mode::Record, Mode::Replay] {
            tests::in_task(mode == Mode::Record, &mut |context| {
                // SAFETY: the root owns the tape and grants through both joins.
                unsafe {
                    let (tape, _) =
                        Tape::open(REVISION, store.dir(), b"t", mode, &capture, &expect()).unwrap();
                    let clock = hirsel_core_provide_clock(context, 0, 0, 0);
                    let dir = hirsel_core_provide_dir(context, 4096, 0);
                    let net = hirsel_core_provide_net(context, 4096, 0);
                    let tasks = [dir.written, net.written].map(|mut port| {
                        hirsel_core_spawn(
                            context,
                            0,
                            4096,
                            (&raw mut port).cast(),
                            wait_port,
                            layout::<u64>(),
                            0,
                        )
                        .task
                    });
                    let mut clock_grant = clock.value;
                    let sleeper = hirsel_core_spawn(
                        context,
                        0,
                        4096,
                        (&raw mut clock_grant).cast(),
                        sleep,
                        layout::<u64>(),
                        0,
                    )
                    .task;
                    assert!(!sleeper.is_null());
                    let advancing = hirsel_core_clock_idle(context, clock.written, 0);
                    assert_eq!(
                        (advancing.status, advancing.written, advancing.value),
                        (0, 1, 19)
                    );
                    assert_eq!(
                        hirsel_core_clock_advance_to(context, clock.written, 19, 0).status,
                        0
                    );
                    let join = hirsel_core_join(context, sleeper, ptr::null_mut(), 0);
                    assert_eq!((join.status, join.kind), (0, 0));
                    let idle = hirsel_core_clock_idle(context, clock.written, 0);
                    if idle.status != 0 {
                        eprintln!("chooser {chooser:?} {mode:?} {:?}", tape.group().check());
                        eprintln!("recorded {:?}", frames(store.file()).1);
                    }
                    assert_eq!((idle.status, idle.written, idle.value), (0, 0, 0));
                    for task in tasks {
                        assert!(!task.is_null());
                        let join = hirsel_core_join(context, task, ptr::null_mut(), 0);
                        assert_eq!((join.status, join.kind), (0, 0));
                    }
                    tape.end(&ending()).unwrap();
                }
            });
        }
        let (_, recorded) = frames(store.file());
        assert!(recorded.windows(3).any(|window| matches!(
            window,
            [Frame::Wake { task: 0, reason: format::WakeReason::Ready, .. },
             Frame::Wake { task: a, gap: 0, reason: format::WakeReason::Ready },
             Frame::Wake { task: b, gap: 0, reason: format::WakeReason::Ready }]
            if (*a == 1 && *b == 2) || (*a == 2 && *b == 1)
        )));
    }
}
