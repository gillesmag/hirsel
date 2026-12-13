use super::*;

fn handle(kind: Kind, state: State) -> Handle {
    Handle {
        kind,
        state,
        write: None,
        stamp_flags: 0,
    }
}

/// A Dir port queues a call only on one of its own live objects of the
/// operation's kind (core.md, Provide: a forged or foreign handle is refused).
/// Anything else answers Denied (`IoError` tag 2) at issue and queues nothing,
/// so the server never sees an id it did not hand out.
#[test]
fn a_dir_port_refuses_every_handle_it_does_not_hold_live_for_the_op() {
    let mut port = Port {
        vocab: Vocab::Dir,
        ..Port::default()
    };
    port.handles.insert(0, handle(Kind::Dir, State::Live));
    port.handles.insert(5, handle(Kind::File, State::Live));
    port.handles.insert(6, handle(Kind::Entries, State::Live));
    port.handles.insert(7, handle(Kind::File, State::Closing));
    port.handles
        .insert(8, handle(Kind::File, State::Released(3)));
    port.keys.extend([(5, 5), (6, 6), (7, 7), (8, 8)]);
    port.next_id = 9;
    let mut cell = cells::test_slot(Cell::Port(Box::new(Mutex::new(port))));
    let state = (&raw mut *cell).cast::<u8>();
    let refused = [
        (OPEN, 99, "a forged id"),
        (READ, 99, "a forged id"),
        (READ, 0, "a File op on the root Dir"),
        (OPEN, 5, "a Dir op on a File"),
        (NEXT_ENTRIES, 5, "an Entries op on a File"),
        (READ, 6, "a File op on an Entries"),
        (WRITE, 7, "a closing File"),
        (READ, 8, "a released File"),
        (CLOSE, 8, "a released File"),
    ];
    for (token, &(operation, id, what)) in refused.iter().enumerate() {
        let mut request = empty_request(operation, id, 0);
        // SAFETY: `state` is the live cell; the request outlives the call.
        let step = unsafe { issue(state, &mut request, token as u64 + 1) };
        assert_eq!(step.kind, STEP_DONE, "{what}: op {operation} on {id}");
        assert_eq!(step.outcome.error.tag, 2, "{what}: op {operation} on {id}");
    }
    let Cell::Port(port) = &cell.cell else {
        unreachable!()
    };
    assert!(
        lock(port).calls.keys().next().is_none(),
        "a refused handle queued a call"
    );
    // The same ops on held objects of their kind are queued for the server.
    for (token, (operation, id)) in [(OPEN, 0), (READ, 5), (NEXT_ENTRIES, 6)]
        .into_iter()
        .enumerate()
    {
        let mut request = empty_request(operation, id, 0);
        // SAFETY: as above; the queued call is cleared before the request ends.
        let step = unsafe { issue(state, &mut request, 100 + token as u64) };
        assert_eq!(step.kind, STEP_PENDING, "op {operation} on {id}");
        let Cell::Port(port) = &cell.cell else {
            unreachable!()
        };
        lock(port).calls = Calls::default();
    }
}

/// MEM-24: a port withdrawn when its limit ends settles every call, readies
/// its callers and parked servers, and frees its room. A `Call` the server
/// holds stays until the server drops it. Afterwards every operation fails
/// with Bounds (`WITHDRAWN`, which admission records as the cause) but a
/// close, which succeeds, and `next` fails the same way.
#[test]
fn a_withdrawn_port_settles_its_calls_and_answers_bounds_but_to_a_close() {
    let mut port = Port {
        vocab: Vocab::Dir,
        room: 1 << 20,
        ..Port::default()
    };
    port.handles.insert(0, handle(Kind::Dir, State::Live));
    port.handles.insert(5, handle(Kind::File, State::Live));
    port.used = 2 * HANDLE_ROOM;
    port.keys.insert(5, 5);
    port.next_id = 6;
    port.servers.push((9, false));
    let mut cell = cells::test_slot(Cell::Port(Box::new(Mutex::new(port))));
    let state = (&raw mut *cell).cast::<u8>();
    let Cell::Port(port) = &cell.cell else {
        unreachable!()
    };
    let mut queued = empty_request(READ, 5, 0);
    let mut taken = empty_request(OPEN, 0, 0);
    // SAFETY: `state` is the live cell; the requests outlive their calls.
    unsafe {
        assert_eq!(issue(state, &mut queued, 1).kind, STEP_PENDING);
        assert_eq!(issue(state, &mut taken, 2).kind, STEP_PENDING);
    }
    let held = {
        let mut p = lock(port);
        let id = p.by_token(2).unwrap();
        p.calls.take(&id).unwrap();
        id
    };
    let (mut tokens, retired) = lock(port).withdraw();
    tokens.sort_unstable();
    assert_eq!(
        tokens,
        [1, 2, 9],
        "both callers and the parked server are readied"
    );
    assert!(retired.is_empty());
    {
        let p = lock(port);
        assert!(p.withdrawn.is_some() && p.sealed);
        assert_eq!(p.used, 0, "the room is free");
        assert!(p.handles.is_empty() && p.keys.is_empty() && p.servers.is_empty());
        let tag = WITHDRAWN.error.tag;
        assert!(
            p.calls
                .iter()
                .all(|(_, c)| c.answer().is_some_and(|a| a.error.tag == tag))
        );
        assert!(p.calls.get(&held).is_some(), "the server's Call stays");
    }
    for (operation, id, tag) in [
        (READ, 5, WITHDRAWN.error.tag),
        (OPEN, 0, WITHDRAWN.error.tag),
        (CLOSE, 5, 0),
    ] {
        let mut request = empty_request(operation, id, 0);
        // SAFETY: as above.
        let step = unsafe { issue(state, &mut request, 20) };
        assert_eq!(step.kind, STEP_DONE, "op {operation} on {id}");
        assert_eq!(step.outcome.error.tag, tag, "op {operation} on {id}");
    }
    let mut next = empty_request(PORT_NEXT, 0, 0);
    // SAFETY: as above.
    let step = unsafe { issue(state, &mut next, 21) };
    assert_eq!(
        (step.kind, step.outcome.error.tag),
        (STEP_DONE, WITHDRAWN.error.tag)
    );
    lock(port).calls = Calls::default();
}

/// A caller holding both halves of a split served socket when its port is
/// withdrawn still holds one after dropping the other. Reporting the first
/// half gone drops the socket's route, so the second half's drop reaches the
/// reactor's socket table with a port key and panics there (e.g. when a
/// server withdraws under a client's open connection).
#[test]
fn a_withdrawn_ports_split_socket_is_gone_only_with_its_last_half() {
    let split = PORT_KEYS | (3 << 2);
    let whole = PORT_KEYS | (4 << 2);
    let mut port = Port {
        vocab: Vocab::Net,
        ..Port::default()
    };
    port.handles.insert(
        3,
        Handle {
            write: Some(State::Live),
            ..handle(Kind::Socket, State::Live)
        },
    );
    port.handles.insert(4, handle(Kind::Socket, State::Live));
    port.keys.extend([(split, 3), (whole, 4)]);
    let _ = port.withdraw();
    assert_eq!(
        port.release_socket(split | 2),
        (false, false),
        "the read half is still held"
    );
    assert_eq!(port.release_socket(split | 1), (true, false));
    assert_eq!(port.release_socket(whole), (true, false));
}

/// A call issued after an earlier one was forgotten reuses its storage but
/// keeps its own place and identity: `next` takes calls in issue order, and
/// settling the forgotten id readies nobody. Catches call storage whose
/// order follows reused slots, or whose forgotten id still reaches the
/// call now stored where it was.
#[test]
fn a_call_issued_into_freed_storage_keeps_issue_order_and_identity() {
    let mut port = Port {
        vocab: Vocab::Dir,
        room: 1 << 20,
        ..Port::default()
    };
    port.handles.insert(0, handle(Kind::Dir, State::Live));
    port.handles.insert(5, handle(Kind::File, State::Live));
    port.keys.insert(5, 5);
    port.next_id = 6;
    let mut cell = cells::test_slot(Cell::Port(Box::new(Mutex::new(port))));
    let state = (&raw mut *cell).cast::<u8>();
    let Cell::Port(port) = &cell.cell else {
        unreachable!()
    };
    let mut requests = [1, 2, 3, 4].map(|_| empty_request(READ, 5, 0));
    // SAFETY: `state` is the live cell; the requests outlive their calls.
    unsafe {
        for (request, token) in requests.iter_mut().zip(1..4) {
            assert_eq!(issue(state, request, token).kind, STEP_PENDING);
        }
        let forgotten = lock(port).by_token(1).unwrap();
        assert!(collect(port, &requests[0], 1, Some(TIMED_OUT)).is_some());
        assert_eq!(issue(state, &mut requests[3], 4).kind, STEP_PENDING);
        let taken: Vec<u64> = (0..3)
            .map(|_| {
                let id = next_step(state, port, 0, 9).outcome.value;
                lock(port).calls[&id].token()
            })
            .collect();
        assert_eq!(taken, [2, 3, 4], "next takes calls in issue order");
        assert_eq!(lock(port).settle(forgotten, TIMED_OUT), None);
        let newest = lock(port).by_token(4).unwrap();
        assert_eq!(lock(port).settle(newest, TIMED_OUT), Some(4));
    }
    lock(port).calls = Calls::default();
}

#[path = "task_test_layout.rs"]
mod task_test_layout;

/// FAIL-17 on a served port: a run stop releases the stack of a caller
/// parked in an issued call that its server has taken. The call's request
/// lives on that stack, so teardown settles the call first, and a server
/// that reads the call's payload afterwards finds it settled (no bytes),
/// never the released request (preventing `field_bytes` from reading an
/// unmapped Dir Request after a run stop). The root is the caller, since
/// teardown treats the root's stack apart from its children's.
#[test]
fn a_run_stop_settles_the_served_calls_of_the_stacks_it_releases() {
    use hirsel_rt_kernel::run_stop::{EndReason, Execution, ExecutionScope, Stop};
    struct Fixture {
        served: u64,
        call: u64,
    }
    unsafe extern "C" fn server(context: *mut Context, _: *mut u8, input: *mut u8) -> u8 {
        // SAFETY: the root pins the fixture through the run.
        unsafe {
            let fixture = &mut *input.cast::<*mut Fixture>().read();
            let next = hirsel_core_port_next(context, fixture.served, 0);
            assert_eq!((next.status, next.written), (0, 1), "the Open is queued");
            fixture.call = next.value;
        }
        run_stop::record(Stop::from_static(b"Probe"));
        0
    }
    unsafe extern "C" fn caller(context: *mut Context, _: *mut u8, input: *mut u8) -> u8 {
        // SAFETY: the test pins the fixture; the request lives on this stack.
        unsafe {
            let mut fixture = input.cast::<*mut Fixture>().read();
            let port = hirsel_core_provide_dir(context, 4096, 0);
            (*fixture).served = port.written;
            let task = tasks::hirsel_core_spawn(
                context,
                0,
                4096,
                (&raw mut fixture).cast(),
                server,
                task_test_layout::layout::<*mut Fixture, ()>(0),
                0,
            )
            .task;
            assert!(!task.is_null());
            let (provider, root) = files(context).registry.resolve(port.written);
            let path = b"probe";
            let mut request = Request {
                path: path.as_ptr(),
                path_len: path.len(),
                ..empty_request(OPEN, root, 0)
            };
            hirsel_rt_host::host_file::hirsel_core_host_file_open(context, &provider, &mut request);
        }
        1
    }
    let execution = Execution::contained();
    // SAFETY: the execution outlives the scope, which leaves on this thread.
    let _scope = unsafe { ExecutionScope::enter(&execution) };
    let mut context = hirsel_rt_kernel::context::new(1 << 20);
    let mut files = host_file::Files::default();
    context.host_files = files.handle().into();
    causes::task_start(&mut context).unwrap();
    let mut fixture = Fixture { served: 0, call: 0 };
    let mut input = &raw mut fixture;
    // SAFETY: the context and fixture outlive the run.
    let ended = unsafe {
        tasks::run_root_contained(
            &mut context,
            caller,
            (&raw mut input).cast(),
            ptr::null_mut(),
            size_of::<*mut Fixture>(),
            0,
            Default::default(),
        )
    };
    assert!(matches!(ended, Err(EndReason::RunStop(stop)) if stop.name() == "Probe"));
    let mut out = [0u8; 8];
    let mut buffer = Buffer {
        data: out.as_mut_ptr(),
        len: 0,
        capacity: out.len(),
    };
    // SAFETY: the server's Call key stays live in the context's registry.
    let read =
        unsafe { payload::hirsel_core_call_payload(&mut context, fixture.call, 1, &mut buffer, 0) };
    assert_eq!(
        (read.status, read.written, buffer.len),
        (0, 0, 0),
        "the torn-down caller's call is settled before its request goes"
    );
    // Run teardown forgets the port's cells while their root limit is live,
    // as hirsel_core_run does; `files` owns their table and drops first.
    // SAFETY: the run has ended; the registry's files are sole-owned.
    unsafe { files.close_all(&mut context) };
}

/// CA-verification V4 Tier 2: a `SimTelemetry` record is stamped by the test's
/// `SimClock`, never the host clock. A record taken before any SimClock is bound
/// reads 0; one taken after reads the clock's start (hand-chosen, far below any
/// host CLOCK_MONOTONIC reading). The binding is process-wide, so it runs alone.
#[test]
fn a_sim_telemetry_record_is_stamped_by_its_sim_clock_not_the_host() {
    const CHILD: &str = "HIRSEL_SIM_TELEMETRY_CHILD";
    if std::env::var_os(CHILD).is_none() {
        let mut child = hirsel_test_platform::process::command();
        child.env(CHILD, "1");
        hirsel_test_platform::process::run_exactly(
            child,
            "provide::tests::a_sim_telemetry_record_is_stamped_by_its_sim_clock_not_the_host",
        );
        return;
    }
    // Map a sink region the way a launcher hands one over.
    use hirsel_core_ids::launch::{TELEMETRY_SINK_ENV, TELEMETRY_SINK_FD};
    use std::os::fd::AsRawFd;
    let config = hirsel_rt_kernel::telemetry::Config {
        units: 4,
        tied: 4,
        ring_bytes: 4096,
        open_spans: 16,
        counters: 4,
        histograms: 4,
    };
    let fd = hirsel_rt_kernel::telemetry::Mapping::create(config).unwrap();
    // SAFETY: the child test is single-threaded here; the slot is free in it.
    unsafe {
        assert_eq!(
            libc::dup2(fd.as_raw_fd(), TELEMETRY_SINK_FD),
            TELEMETRY_SINK_FD
        );
        let at = format!("{}:{TELEMETRY_SINK_FD}", libc::getppid());
        std::env::set_var(TELEMETRY_SINK_ENV, at);
        hirsel_rt_kernel::telemetry::bootstrap().unwrap();
    }
    let mut context = hirsel_rt_kernel::context::new(1 << 20);
    let mut files = host_file::Files::default();
    context.host_files = files.handle().into();
    let emit = |name: u32, body: &[u8]| {
        // SAFETY: the body is live for its length.
        unsafe {
            hirsel_rt_kernel::telemetry::hirsel_core_telemetry_emit(
                name,
                body.as_ptr(),
                body.len() as u64,
            )
        }
    };
    // SAFETY: the context and its files outlive every entry cell.
    unsafe {
        assert_eq!(clock::hirsel_core_entry_sim_telemetry(&mut context, 7), 7);
        emit(1, b"before");
        clock::hirsel_core_entry_sim_clock(&mut context, 1_234_567, 1_700_000_000_000);
        emit(2, b"after");
    }
    let region = hirsel_rt_kernel::telemetry::process_region().expect("the sink is mapped");
    let mut events = Vec::new();
    for at in 0..region.sinks() {
        region.sink(at).unwrap().drain(|record| {
            if let hirsel_rt_kernel::telemetry::Record::Event { name, stamp, body } = record {
                events.push((name, stamp, body.to_vec()));
            }
        });
    }
    assert_eq!(
        events,
        [
            (1, 0, b"before".to_vec()),
            (2, 1_234_567, b"after".to_vec())
        ]
    );
    drop(files);
}
