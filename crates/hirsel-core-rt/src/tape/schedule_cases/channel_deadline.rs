use super::*;
use hirsel_rt_host::host_file;
use hirsel_rt_kernel::context;
use hirsel_rt_kernel::tasks::layout::{TaskLayout, ValueLayout};

pub(super) fn value<T>(logical: u64) -> ValueLayout {
    ValueLayout {
        bytes: size_of::<T>(),
        align: align_of::<T>(),
        logical,
        clean: None,
    }
}
pub(super) fn layout<T>() -> TaskLayout {
    TaskLayout {
        input: value::<T>(0),
        result: value::<()>(0),
    }
}

#[derive(Default)]
struct Clock {
    reached: bool,
    calls: u32,
}

unsafe extern "C" fn wait(state: *mut u8, request: *mut Request, _: u64) -> Wait {
    // SAFETY: this serial fixture pins the provider and request.
    unsafe {
        let clock = &mut *state.cast::<Clock>();
        clock.calls += 1;
        if (*request).operation == SLEEP_UNTIL {
            clock.reached = true;
            Wait {
                kind: WAIT_UNTIL,
                deadline_ns: hirsel_rt_kernel::tasks::clock::monotonic_ns(),
            }
        } else {
            Wait::default()
        }
    }
}

unsafe extern "C" fn read_clock(state: *mut u8, request: *mut Request, _: u64) -> Step {
    // SAFETY: this serial fixture pins the provider and request.
    unsafe {
        assert_eq!((*request).operation, MONO_NS);
        let clock = &mut *state.cast::<Clock>();
        clock.calls += 1;
        done(Outcome {
            value: u64::from(clock.reached),
            ..Outcome::default()
        })
    }
}

struct Case {
    store: Store,
    mode: Mode,
    chooser: format::Chooser,
    clock: Clock,
    result: Option<Result<(), Fault>>,
}

unsafe extern "C" fn publish(_: *mut Context, _: *mut u8, input: *mut u8) -> u8 {
    // SAFETY: the parent pins the channel sender until this child joins.
    unsafe {
        let sender = input.cast::<*mut Channel>().read();
        let mut value = 26u64;
        assert_eq!(hirsel_core_try_send(sender, (&raw mut value).cast()), 0);
    }
    0
}

struct TimedSend {
    sender: *mut Channel,
    hand: u64,
    send_first: bool,
    after_timeout: *mut Channel,
}

unsafe extern "C" fn send_near_deadline(context: *mut Context, _: *mut u8, input: *mut u8) -> u8 {
    // SAFETY: the receiver keeps the pair of channel ends and the clock live
    // until this child joins. Only the child advances the clock.
    unsafe {
        let job = input.cast::<TimedSend>().read();
        let send = || {
            let mut item = 26u64;
            assert_eq!(hirsel_core_try_send(job.sender, (&raw mut item).cast()), 0);
        };
        if job.send_first {
            send();
        }
        crate::provide::hirsel_core_clock_advance_to(context, job.hand, 1, 0);
        if !job.send_first {
            // A checkpoint can select this sender again before the receiver polls.
            // The acknowledgement places publication after the observed timeout.
            let mut acknowledged = 0u64;
            let result = hirsel_core_receive(
                context,
                job.after_timeout,
                (&raw mut acknowledged).cast(),
                0,
            );
            assert!(result.transferred && result.status == 0);
            assert_eq!(acknowledged, 1);
            send();
        }
    }
    0
}

unsafe fn competing_deadline(context: *mut Context, send_first: bool) {
    // SAFETY: this task owns the channel ends and supplies a live ClockHand
    // until the sender joins.
    unsafe {
        let clock = crate::provide::hirsel_core_provide_clock(context, 0, 0, 0);
        let queue = hirsel_core_channel_new(context, 1, value::<u64>(8), 0);
        let acknowledgement =
            (!send_first).then(|| hirsel_core_channel_new(context, 1, value::<u64>(8), 0));
        let mut job = TimedSend {
            sender: queue.sender,
            hand: clock.written,
            send_first,
            after_timeout: acknowledgement
                .as_ref()
                .map_or(ptr::null_mut(), |queue| queue.receiver),
        };
        let task = hirsel_core_spawn(
            context,
            0,
            2048,
            (&raw mut job).cast(),
            send_near_deadline,
            layout::<TimedSend>(),
            0,
        )
        .task;
        assert!(!task.is_null());
        let mut item = 0u64;
        let outcome = hirsel_core_receive_until(
            context,
            queue.receiver,
            (&raw mut item).cast(),
            1,
            clock.value,
            1,
            0,
        );
        assert_eq!(
            (outcome.status, outcome.kind, item),
            if send_first { (0, 0, 26) } else { (0, 1, 0) },
        );
        if let Some(ack) = &acknowledgement {
            let mut value = 1u64;
            assert_eq!(hirsel_core_try_send(ack.sender, (&raw mut value).cast()), 0);
        }
        let joined = hirsel_core_join(context, task, ptr::null_mut(), 0);
        assert_eq!((joined.status, joined.kind), (0, 0));
        if !send_first {
            let after = hirsel_core_receive(context, queue.receiver, (&raw mut item).cast(), 0);
            assert_eq!((after.status, after.transferred, item), (0, true, 26));
        }
        if let Some(ack) = acknowledgement {
            hirsel_core_sender_drop(ack.sender);
            hirsel_core_receiver_drop(context, ack.receiver);
        }
        hirsel_core_sender_drop(queue.sender);
        hirsel_core_receiver_drop(context, queue.receiver);
    }
}

unsafe extern "C" fn run(context: *mut Context, _: *mut u8, input: *mut u8) -> u8 {
    // SAFETY: this run owns every borrowed provider, sender, task and result.
    unsafe {
        let case = &mut **input.cast::<*mut Case>();
        let mut h = header(REVISION);
        h.kind = TapeKind::Run(Grants::default());
        h.chooser = case.chooser;
        let (tape, _) =
            Tape::open(REVISION, case.store.dir(), b"t", case.mode, &h, &expect()).unwrap();
        let clock = Provider {
            state: (&raw mut case.clock).cast(),
            wait,
            issue: read_clock,
            resume: hirsel_rt_host::provider::immediate::resume,
            abort: hirsel_rt_host::provider::immediate::abort,
            deliver: hirsel_rt_host::provider::deliver,
        };
        let (p, handle) = tape.on_tape(format::BareGrant::Clock, (clock, 0)).unwrap();
        let clock = (*host_file::files(context)).registry.grant(p, handle);
        let mut q = hirsel_core_channel_new(context, 1, value::<u64>(8), 0);
        let mut result = u64::MAX;
        let empty = hirsel_core_receive_until(
            context,
            q.receiver,
            (&raw mut result).cast(),
            1,
            clock,
            1,
            0,
        );
        assert_eq!((empty.status, empty.kind, result), (0, 1, u64::MAX));

        case.clock.reached = false;
        let child = hirsel_core_spawn(
            context,
            0,
            0,
            (&raw mut q.sender).cast(),
            publish,
            layout::<*mut Channel>(),
            0,
        );
        assert!(!child.task.is_null());
        let item = hirsel_core_receive_until(
            context,
            q.receiver,
            (&raw mut result).cast(),
            1,
            clock,
            1,
            0,
        );
        assert_eq!((item.status, item.kind, result), (0, 0, 26));
        let joined = hirsel_core_join(context, child.task, ptr::null_mut(), 0);
        assert_eq!((joined.status, joined.kind), (0, 0));
        hirsel_core_sender_drop(q.sender);
        hirsel_core_receiver_drop(context, q.receiver);
        competing_deadline(context, true);
        competing_deadline(context, false);
        case.result = Some(tape.end(&ending()));
    }
    0
}

pub(crate) fn check() {
    for chooser in [format::Chooser::Fifo, format::Chooser::Commit] {
        let mut case = Case {
            store: Store::default(),
            mode: Mode::Record,
            chooser,
            clock: Clock::default(),
            result: None,
        };
        for mode in [Mode::Record, Mode::Replay] {
            case.mode = mode;
            case.clock = Clock::default();
            let mut context = context::new(1 << 20);
            let mut files = host_file::Files::default();
            context.host_files = files.handle().into();
            causes::task_start(&mut context).unwrap();
            let mut input = &raw mut case;
            // SAFETY: pinned cooperative fixture and copy of its address. The
            // run's teardown forgets its cells while their limits are live, as
            // `hirsel_core_run` does; `files` drops before `context`.
            let status = unsafe {
                let status = run_root(
                    &mut context,
                    run,
                    (&raw mut input).cast(),
                    ptr::null_mut(),
                    size_of::<*mut Case>(),
                    0,
                    SchedulerProvider::default(),
                );
                files.close_all(&mut context);
                status
            };
            assert_eq!(status, 0);
            assert_eq!(case.result.take(), Some(Ok(())));
            if mode == Mode::Replay {
                assert_eq!(case.clock.calls, 0);
            }
        }
    }
}
