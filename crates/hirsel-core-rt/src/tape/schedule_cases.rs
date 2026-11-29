//! S1's bypass law runs both the S2 scheduling cases and the no-host laws.
use super::{tests::*, *};
mod callback;
pub(crate) mod channel_deadline;
mod fifo;
mod ports;
mod precedence;
mod timeline_laws;
use crate::{Context, causes, channel::*, schedule_script::ScheduleScript, tasks::*};
use channel_deadline::{layout, value};
use hirsel_rt_kernel::tasks::{Event, SchedulerProvider};
use std::{collections::BTreeSet, ptr::NonNull, sync::Arc};
use timeline_laws::{
    arc_switch, clean_arc, closed_sites, latest_pair, live_index_ignores_parks, positioned_wait,
};

struct Script {
    waited: BTreeSet<u64>,
    resumed: BTreeSet<u64>,
    calls: usize,
    pending: bool,
    fault_at: Option<u8>,
    manual: bool,
    armed: Option<u64>,
}
impl Script {
    fn provider(&mut self) -> Provider {
        unsafe extern "C" fn wait(s: *mut u8, _: *mut Request, token: u64) -> Wait {
            // SAFETY: the case pins Script until its run ends.
            let s = unsafe { &mut *s.cast::<Script>() };
            s.calls += 1;
            if s.fault_at.is_some() {
                return Wait::default();
            }
            if s.manual {
                return if s.armed.replace(token) == Some(token) {
                    Wait::default()
                } else {
                    Wait {
                        kind: WAIT_PARK,
                        deadline_ns: 0,
                    }
                };
            }
            if s.waited.insert(token) {
                Wait {
                    kind: WAIT_UNTIL,
                    deadline_ns: crate::os::monotonic_ns() + 1_000_000,
                }
            } else {
                Wait::default()
            }
        }
        unsafe extern "C" fn issue(s: *mut u8, request: *mut Request, token: u64) -> Step {
            // SAFETY: synchronous run-local script.
            let s = unsafe { &mut *s.cast::<Script>() };
            s.calls += 1;
            // SAFETY: the provider owns this request through issue.
            if s.fault_at == Some(unsafe { (*request).mode }) {
                return done(Outcome {
                    error: IoError { tag: 1, code: 0 },
                    ..Outcome::default()
                });
            }
            if s.pending {
                hirsel_core_ready(token);
                hirsel_core_ready(token);
                pending()
            } else {
                done(Outcome {
                    value: 17,
                    ..Outcome::default()
                })
            }
        }
        unsafe extern "C" fn resume(s: *mut u8, _: *mut Request, token: u64) -> Step {
            // SAFETY: synchronous run-local script.
            let s = unsafe { &mut *s.cast::<Script>() };
            s.calls += 1;
            if s.pending && s.resumed.insert(token) {
                hirsel_core_ready(token);
                return pending();
            }
            done(Outcome {
                value: 17,
                ..Outcome::default()
            })
        }
        unsafe extern "C" fn abort(s: *mut u8, _: *mut Request, _: u64, _: u8) -> Outcome {
            // SAFETY: synchronous run-local script.
            unsafe {
                (*s.cast::<Script>()).calls += 1;
            }
            Outcome {
                value: 19,
                ..Outcome::default()
            }
        }
        Provider {
            state: (self as *mut Self).cast(),
            wait,
            issue,
            resume,
            abort,
            deliver: crate::provider::deliver,
        }
    }
}

#[derive(Clone, Copy)]
struct Job {
    provider: Provider,
    handle: u64,
    sender: *mut Channel,
    number: u64,
    observations: *mut Vec<(u64, u64, u8, IoError)>,
}
unsafe extern "C" fn sleeper(context: *mut Context, _: *mut u8, input: *mut u8) -> u8 {
    // SAFETY: the task owns its input and sender; observations outlive the run.
    unsafe {
        let job = input.cast::<Job>().read();
        let mut r = request(
            SLEEP_UNTIL,
            job.number as u8,
            job.handle,
            &[],
            empty_buffer(),
        );
        crate::tasks::event(crate::tasks::CHECK_CANCEL, 0, 0);
        let outcome = hirsel_core_host(context, &job.provider, &mut r);
        (*job.observations).push((job.number, outcome.value, outcome.status, outcome.error));
        let mut n = job.number;
        if outcome.status == 0 && outcome.error == IoError::OK {
            hirsel_core_send(context, job.sender, (&mut n as *mut u64).cast(), 0);
        }
        hirsel_core_sender_drop(job.sender);
        crate::tasks::event(crate::tasks::CHECK_CANCEL, 0, 0);
        crate::tasks::event(crate::tasks::CHECK_CANCEL, 0, 0);
        outcome.status
    }
}
struct Run {
    store: Store,
    script: Script,
    mode: Mode,
    chooser: u8,
    fault_case: bool,
    result: Option<Result<(), Fault>>,
    observed: Vec<(u64, u64, u8, IoError)>,
    received: Vec<u64>,
}
unsafe extern "C" fn root(context: *mut Context, _: *mut u8, input: *mut u8) -> u8 {
    // SAFETY: run owns every input, task handle and channel until joined/closed.
    unsafe {
        let run = &mut **input.cast::<*mut Run>();
        let mut h = header(REVISION);
        h.kind = KIND_RUN;
        h.chooser = if run.fault_case {
            recorded_chooser()
        } else {
            run.chooser
        };
        let dir = run.store.dir();
        let (tape, _) = Tape::open(REVISION, dir, b"t", run.mode, &h, &expect()).unwrap();
        let sub = tape
            .on_tape(crate::entry::CLOCK, (run.script.provider(), 0))
            .unwrap();
        let channel = hirsel_core_channel_new(context, 2, value::<u64>(8), 0);
        assert!(!channel.sender.is_null());
        let mut handles = Vec::new();
        for n in 1..=2 {
            let mut job = Job {
                provider: sub.0,
                handle: sub.1,
                sender: hirsel_core_channel_sender(channel.sender),
                number: n,
                observations: &mut run.observed,
            };
            let task = hirsel_core_spawn(
                context,
                0,
                2048,
                (&mut job as *mut Job).cast(),
                sleeper,
                layout::<Job>(),
                0,
            )
            .task;
            assert!(!task.is_null(), "spawn failed: {:?}", last_fault());
            handles.push(task);
        }
        hirsel_core_sender_drop(channel.sender);
        for _ in 0..2 {
            let mut n = 0u64;
            let received =
                hirsel_core_receive(context, channel.receiver, (&mut n as *mut u64).cast(), 0);
            if received.transferred {
                run.received.push(n);
            }
        }
        for task in handles {
            hirsel_core_join(context, task, ptr::null_mut(), 0);
        }
        hirsel_core_receiver_drop(context, channel.receiver);
        let end = if run.fault_case {
            Ending::returned(&0u32.to_le_bytes())
        } else {
            ending()
        };
        run.result = Some(tape.end(&end));
    }
    0
}
fn run_case(bytes: Option<&[u8]>, chooser: u8, pending: bool, fault_case: bool) -> Run {
    let mut run = Run {
        store: Store::default(),
        script: Script {
            waited: BTreeSet::new(),
            resumed: BTreeSet::new(),
            calls: 0,
            pending,
            fault_at: (fault_case && bytes.is_none()).then_some(2),
            manual: false,
            armed: None,
        },
        mode: if bytes.is_some() {
            Mode::Replay
        } else {
            Mode::Record
        },
        chooser,
        fault_case,
        result: None,
        observed: vec![],
        received: vec![],
    };
    if let Some(bytes) = bytes {
        run.store.files.insert(b"t".to_vec(), bytes.to_vec());
    }
    let mut context = Context::new(1 << 20);
    let mut files = crate::host_file::Files::default();
    context.host_files = &mut files;
    causes::task_start(&mut context).unwrap();
    let mut input: *mut Run = &mut run;
    // SAFETY: all borrowed case state is pinned for the cooperative run.
    let mut execute = || unsafe {
        run_root(
            &mut context,
            root,
            (&mut input as *mut *mut Run).cast(),
            ptr::null_mut(),
            size_of::<*mut Run>(),
            0,
            SchedulerProvider::default(),
        )
    };
    let status = if bytes.is_some() {
        execute()
    } else {
        let script = if fault_case {
            ScheduleScript::new(0).with_schedule_prefix(0, vec![2])
        } else {
            ScheduleScript::last()
        };
        Arc::new(script).install(execute)
    };
    assert_eq!(status, 0);
    run
}
fn frames(mut bytes: &[u8]) -> (Header, Vec<Frame>) {
    use std::io::Read;

    let (mut blocks, header) = Blocks::open(|buf| bytes.read(buf)).unwrap();
    let mut decoder = Decoder::default();
    let mut frames = Vec::new();
    while let Some((flags, payload)) = blocks.next(|buf| bytes.read(buf)).unwrap() {
        frames.extend(decoder.block(payload, flags & format::END != 0).unwrap());
    }
    (header, frames)
}

fn encode(header: &Header, frames: &[Frame]) -> Vec<u8> {
    let mut out = block(
        &header.tape_id,
        0,
        0,
        &header.encode(header.revision).unwrap(),
    );
    let mut encoder = Encoder::default();
    let mut payload = Vec::new();
    for frame in frames {
        let (head, rest) = encoder.frame(frame);
        payload.extend(head);
        assert!(rest.is_empty());
    }
    out.extend(block(&header.tape_id, format::END, 1, &payload));
    out
}
pub(super) fn run() {
    grant_gap_vector();
    positioned_wait();
    latest_pair();
    live_index_ignores_parks();
    arc_switch();
    aliased_pipe();
    closed_sites(false);
    closed_sites(true);
    for chooser in [format::CHOOSER_FIFO, format::CHOOSER_COMMIT] {
        for pending in [false, true] {
            let recorded = run_case(None, chooser, pending, false);
            assert_eq!(recorded.result, Some(Ok(())));
            assert_eq!(recorded.received.len(), 2);
            let bytes = recorded.store.file();
            let replayed = run_case(Some(bytes), chooser, pending, false);
            assert_eq!(
                replayed.script.calls, 0,
                "replay reached the inner provider"
            );
            assert_eq!(replayed.result, Some(Ok(())), "replay {chooser}/{pending}");
            assert_eq!(replayed.received, recorded.received);
            assert_eq!(replayed.observed, recorded.observed);
            let (header, all) = frames(bytes);
            // Each of the two W→I operations has one wake. Each Pending
            // re-arm disappears, leaving one DONE per issued task.
            let wakes: Vec<_> = all
                .iter()
                .filter_map(|frame| match frame {
                    Frame::Wake { task, .. } => Some(*task),
                    _ => None,
                })
                .collect();
            let dones: BTreeSet<_> = all
                .iter()
                .filter_map(|frame| match frame {
                    Frame::Done { task, .. } => Some(*task),
                    _ => None,
                })
                .collect();
            assert_eq!(wakes.len(), 2);
            assert_eq!(
                wakes.into_iter().collect::<BTreeSet<_>>(),
                BTreeSet::from([1, 2])
            );
            assert_eq!(
                all.iter()
                    .filter(|frame| matches!(frame, Frame::Done { .. }))
                    .count(),
                usize::from(pending) * 2
            );
            if pending {
                assert_eq!(dones, BTreeSet::from([1, 2]));
            }
            if chooser == 0 {
                assert!(!all.iter().any(|f| matches!(f, Frame::Choose { .. })));
            }
            for drop_wait in [false, true] {
                let mut changed = all.clone();
                let at = changed
                    .iter()
                    .position(|f| {
                        if drop_wait {
                            matches!(f, Frame::Wait { .. })
                        } else {
                            matches!(f, Frame::Wake { .. })
                        }
                    })
                    .unwrap();
                omit(&mut changed, at);
                replay_schedule_fault(
                    &encode(&header, &changed),
                    chooser,
                    if pending { "bypass-pending" } else { "bypass" },
                    None,
                );
            }
        }
    }
}

#[test]
fn scripted_fault_replays_from_a_complete_tape_without_the_script() {
    let recorded = run_case(None, format::CHOOSER_COMMIT, false, true);
    let bytes = recorded.store.file();
    let (header, frames) = frames(bytes);
    assert_eq!(header.chooser, format::CHOOSER_COMMIT);
    assert!(
        frames
            .iter()
            .any(|frame| matches!(frame, Frame::Choose { index: 2, .. }))
    );
    assert!(matches!(
        frames.last(),
        Some(Frame::End { ending, .. }) if *ending == Ending::returned(&0u32.to_le_bytes())
    ));

    let replayed = run_case(Some(bytes), format::CHOOSER_COMMIT, false, true);
    assert_eq!(replayed.script.calls, 0);
    for run in [recorded, replayed] {
        assert_eq!(
            run.observed,
            [
                (2, 0, 0, IoError { tag: 1, code: 0 }),
                (1, 17, 0, IoError::OK)
            ]
        );
        assert_eq!(run.received, [1]);
        assert_eq!(run.result, Some(Ok(())));
    }
}

fn grant_gap_vector() {
    let mut store = Store::default();
    let mut script = Script {
        waited: BTreeSet::new(),
        resumed: BTreeSet::new(),
        calls: 0,
        pending: false,
        fault_at: None,
        manual: false,
        armed: None,
    };
    // SAFETY: both in-memory providers are pinned for the tape's lifetime.
    let (tape, _) = unsafe {
        Tape::open(
            REVISION,
            store.dir(),
            b"t",
            Mode::Record,
            &header(REVISION),
            &expect(),
        )
    }
    .unwrap();
    let group = tape.group();
    group.event(|| 0, false);
    let (p, h) = tape
        .on_tape(crate::entry::CLOCK, (script.provider(), 0))
        .unwrap();
    group.event(|| 0, false);
    let mut deadline = 9000u64.to_le_bytes();
    let mut r = request(
        SLEEP_UNTIL,
        0,
        h,
        &[],
        Buffer {
            data: deadline.as_mut_ptr(),
            len: 8,
            capacity: 0,
        },
    );
    // SAFETY: emulate the ABI's first wait, timer wake, issue and delivery.
    unsafe {
        assert_eq!((p.wait)(p.state, &mut r, 1).kind, WAIT_UNTIL);
        assert_eq!((p.wait)(p.state, &mut r, 1).kind, WAIT_READY);
        group.wake(&mut r, format::WakeReason::Ready);
        let step = (p.issue)(p.state, &mut r, 1);
        assert_eq!((p.deliver)(p.state, &mut r, step.outcome).value, 17);
    }
    assert_eq!(tape.end(&ending()), Ok(()));
    assert_eq!(store.file(), include_bytes!("testdata/grant-gap-tape.bin"));
    let expected = store.file().to_vec();
    let (tape, _) = unsafe {
        Tape::open(
            REVISION,
            store.dir(),
            b"t",
            Mode::Replay,
            &header(REVISION),
            &expect(),
        )
    }
    .unwrap();
    let group = tape.group();
    group.event(|| 0, false);
    let (p, h) = tape
        .on_tape(crate::entry::CLOCK, (script.provider(), 0))
        .unwrap();
    group.event(|| 0, false);
    r.handle = h;
    unsafe {
        assert_eq!((p.wait)(p.state, &mut r, 2).kind, WAIT_PARK);
    }
    assert!(matches!(group.turn(), schedule::Turn::Wake(0, _)));
    group.consume_input();
    unsafe {
        let step = (p.issue)(p.state, &mut r, 2);
        assert_eq!((p.deliver)(p.state, &mut r, step.outcome).value, 17);
    }
    assert_eq!(tape.end(&ending()), Ok(()));
    assert_eq!(store.file(), expected);
}

fn gap(frame: &mut Frame) -> Option<&mut u64> {
    match frame {
        Frame::Wait { gap, .. }
        | Frame::Wake { gap, .. }
        | Frame::Choose { gap, .. }
        | Frame::Cancel { gap, .. }
        | Frame::Done { gap, .. }
        | Frame::Grant { gap, .. }
        | Frame::End { gap, .. } => Some(gap),
        _ => None,
    }
}

/// Drop one frame while preserving the absolute positions of the others.
fn omit(frames: &mut Vec<Frame>, at: usize) {
    let mut removed = frames.remove(at);
    if let Some(removed) = gap(&mut removed)
        && let Some(next) = frames.get_mut(at).and_then(gap)
    {
        *next += *removed;
    }
}

#[derive(Clone, Copy)]
enum Scenario {
    Closed { site: u64, grant: bool },
    Wait { between: bool },
    Latest,
    CancelWait,
    Index,
    Arc,
    Pipe { reverse: bool },
}

struct Timeline {
    store: Store,
    script: Script,
    scenario: Scenario,
    mode: Mode,
    chooser: u8,
    tape: *const Tape,
    result: Option<Result<(), Fault>>,
    events: Vec<Event>,
    arc_last: Option<bool>,
    arc_unique: Option<bool>,
    arc_refund: u64,
    refused: Option<(u64, u64)>,
    writers: [libc::c_int; 2],
    pipe: Vec<u8>,
    before_join: Option<u8>,
}

#[derive(Clone, Copy)]
struct Actor {
    timeline: *mut Timeline,
    channel: *mut Channel,
    provider: (Provider, u64),
    node: *mut u8,
    number: u64,
}

unsafe extern "C" fn actor(context: *mut Context, _: *mut u8, input: *mut u8) -> u8 {
    // SAFETY: the fixture pins its timeline and transfers one receiver to this task.
    unsafe {
        let actor = input.cast::<Actor>().read();
        match (*actor.timeline).scenario {
            Scenario::Closed { site, grant } => {
                if grant {
                    hirsel_core_check_cancel(context, 3);
                    if site == 11 {
                        checkpoint();
                    }
                }
                let first =
                    hirsel_core_receive(context, actor.channel, NonNull::dangling().as_ptr(), 11);
                let status = if first.status == 0 {
                    checkpoint();
                    hirsel_core_receive(context, actor.channel, NonNull::dangling().as_ptr(), 22)
                        .status
                } else {
                    first.status
                };
                hirsel_core_receiver_drop(context, actor.channel);
                status
            }
            Scenario::Wait { .. } | Scenario::Latest | Scenario::CancelWait => {
                let (provider, handle) = actor.provider;
                let mut r = request(SLEEP_UNTIL, 0, handle, &[], empty_buffer());
                let available = (*context).current.available();
                let status = hirsel_core_host(context, &provider, &mut r).status;
                if matches!((*actor.timeline).scenario, Scenario::CancelWait) {
                    let refused = match (*context).current.unit_charge(available + 1) {
                        Ok(payer) => {
                            payer.unit_refund(available + 1);
                            u64::MAX
                        }
                        Err(available) => available,
                    };
                    (*actor.timeline).refused = Some((available, refused));
                }
                status
            }
            Scenario::Index => {
                if actor.number == 1 {
                    let status = hirsel_core_receive(
                        context,
                        actor.channel,
                        NonNull::dangling().as_ptr(),
                        11,
                    )
                    .status;
                    hirsel_core_receiver_drop(context, actor.channel);
                    status
                } else {
                    hirsel_core_check_cancel(context, 22)
                }
            }
            Scenario::Pipe { .. } => {
                let (provider, handle) = actor.provider;
                let mut byte = actor.number as u8;
                let mut request = request(
                    if byte == b'A' { STDOUT } else { STDERR },
                    0,
                    handle,
                    &[],
                    Buffer {
                        data: &raw mut byte,
                        len: 1,
                        capacity: 0,
                    },
                );
                hirsel_core_host(context, &provider, &mut request).status
            }
            Scenario::Arc => {
                let node = NonNull::new_unchecked(actor.node);
                (*actor.timeline).arc_last = Some(crate::counted::decrement(node, true));
                0
            }
        }
    }
}

unsafe extern "C" fn timeline_root(context: *mut Context, _: *mut u8, input: *mut u8) -> u8 {
    // SAFETY: the fixture pins both provider states and owns each spawned handle.
    unsafe {
        let timeline = *input.cast::<*mut Timeline>();
        let record = (*timeline).mode == Mode::Record;
        let mut header = header(REVISION);
        header.chooser = (*timeline).chooser;
        let opened = if (*timeline).tape.is_null() {
            Some(
                Tape::open(
                    REVISION,
                    (*timeline).store.dir(),
                    b"t",
                    (*timeline).mode,
                    &header,
                    &expect(),
                )
                .unwrap()
                .0,
            )
        } else {
            None
        };
        let tape = opened.as_ref().unwrap_or_else(|| &*(*timeline).tape);
        let mut node = std::sync::atomic::AtomicU64::new(1);
        let node = (&raw mut node).cast();
        let mut latest = ptr::null_mut();
        let mut arc_block = None;
        let mut second = ptr::null_mut();
        let mut sender = ptr::null_mut();
        let mut input = match (*timeline).scenario {
            Scenario::Closed { .. } | Scenario::Index => {
                let queue = hirsel_core_channel_new(context, 1, value::<()>(0), 0);
                if matches!((*timeline).scenario, Scenario::Index) {
                    sender = queue.sender;
                } else {
                    hirsel_core_sender_drop(queue.sender);
                }
                Actor {
                    timeline,
                    channel: queue.receiver,
                    provider: ((*timeline).script.provider(), 0),
                    node,
                    number: 1,
                }
            }
            Scenario::Wait { .. } | Scenario::Latest | Scenario::CancelWait => {
                if matches!((*timeline).scenario, Scenario::Latest) {
                    latest = crate::latest::hirsel_core_latest_new(context, node, clean_arc).latest;
                }
                let source = (*timeline).script.provider();
                let provider = tape.on_tape(crate::entry::CLOCK, (source, 0)).unwrap();
                Actor {
                    timeline,
                    channel: ptr::null_mut(),
                    provider,
                    node,
                    number: 1,
                }
            }
            Scenario::Arc => {
                let block = crate::block::Block::new(&*context, Some(8), 8, 8).unwrap();
                let node = block.into_raw();
                crate::counted::initialize(node, true);
                crate::counted::share(node, true);
                arc_block = Some(node);
                Actor {
                    timeline,
                    channel: ptr::null_mut(),
                    provider: ((*timeline).script.provider(), 0),
                    node: node.as_ptr(),
                    number: 1,
                }
            }
            Scenario::Pipe { .. } => {
                let mut actor = Actor {
                    timeline,
                    channel: ptr::null_mut(),
                    node,
                    number: u64::from(b'A'),
                    provider: tape
                        .on_tape(
                            crate::entry::STDOUT,
                            (pipe_provider(&raw mut (*timeline).writers[0]), 0),
                        )
                        .unwrap(),
                };
                second = hirsel_core_spawn(
                    context,
                    0,
                    2048,
                    (&raw mut actor).cast(),
                    self::actor,
                    layout::<Actor>(),
                    0,
                )
                .task;
                actor.number = u64::from(b'B');
                actor.provider = tape
                    .on_tape(
                        crate::entry::STDERR,
                        (pipe_provider(&raw mut (*timeline).writers[1]), 0),
                    )
                    .unwrap();
                actor
            }
        };
        let parent_block = matches!((*timeline).scenario, Scenario::CancelWait)
            .then(|| crate::block::Block::new(&*context, Some(16), 16, 8).unwrap());
        let task = hirsel_core_spawn(
            context,
            0,
            2048,
            (&raw mut input).cast(),
            actor,
            layout::<Actor>(),
            0,
        )
        .task;
        let mut held = ptr::null_mut();
        match (*timeline).scenario {
            Scenario::Closed { site, grant } => {
                if grant || site == 22 {
                    checkpoint();
                }
                if grant {
                    let source = (*timeline).script.provider();
                    let _ = tape.on_tape(crate::entry::CLOCK, (source, 0));
                }
                hirsel_core_cancel(context, task);
            }
            Scenario::Wait { between } => {
                hirsel_core_check_cancel(context, 1);
                if between {
                    checkpoint();
                }
                hirsel_core_check_cancel(context, 2);
                if !between {
                    checkpoint();
                }
                hirsel_core_check_cancel(context, 3);
                if record {
                    hirsel_core_ready((*timeline).script.armed.unwrap());
                }
            }
            Scenario::Latest => {
                checkpoint();
                held = crate::latest::hirsel_core_latest_read(latest);
                if record {
                    hirsel_core_ready((*timeline).script.armed.unwrap());
                }
            }
            Scenario::CancelWait => {
                checkpoint();
                let available = (*context).current.available();
                drop(parent_block);
                assert_eq!((*context).current.available(), available + 16);
                hirsel_core_cancel(context, task);
            }
            Scenario::Index => {
                input.number = 2;
                let other = hirsel_core_spawn(
                    context,
                    0,
                    2048,
                    (&raw mut input).cast(),
                    actor,
                    layout::<Actor>(),
                    0,
                )
                .task;
                checkpoint();
                hirsel_core_join(context, other, ptr::null_mut(), 0);
                hirsel_core_send(context, sender, NonNull::dangling().as_ptr(), 0);
                hirsel_core_sender_drop(sender);
            }
            Scenario::Arc => {
                checkpoint();
                (*timeline).arc_unique = Some(crate::counted::try_unwrap(arc_block.unwrap(), true));
            }
            Scenario::Pipe { .. } => {
                hirsel_core_join(context, second, ptr::null_mut(), 0);
            }
        }
        let joined = hirsel_core_join(context, task, ptr::null_mut(), 0);
        if !joined.causes.is_null() {
            drop(crate::causes::Causes::from_raw(joined.causes));
        }
        if let Some(node) = arc_block {
            let before = (*context).current.available();
            drop(crate::block::Block::from_raw(node, 8));
            (*timeline).arc_refund = (*context).current.available() - before;
        }
        if !latest.is_null() {
            crate::counted::decrement(NonNull::new_unchecked(held), true);
            crate::latest::hirsel_core_latest_drop(context, latest);
        }
        if let Some(tape) = opened {
            (*timeline).result = Some(tape.end(&ending()));
        }
        0
    }
}

fn timeline(scenario: Scenario, chooser: u8, bytes: Option<&[u8]>) -> Timeline {
    let mut t = Timeline {
        store: Store::default(),
        script: Script {
            waited: BTreeSet::new(),
            resumed: BTreeSet::new(),
            calls: 0,
            pending: false,
            fault_at: None,
            manual: true,
            armed: None,
        },
        scenario,
        mode: if bytes.is_some() {
            Mode::Replay
        } else {
            Mode::Record
        },
        chooser,
        tape: ptr::null(),
        result: None,
        events: vec![],
        arc_last: None,
        arc_unique: None,
        arc_refund: 0,
        refused: None,
        writers: [-1; 2],
        pipe: vec![],
        before_join: None,
    };
    if let Some(bytes) = bytes {
        t.store.files.insert(b"t".to_vec(), bytes.to_vec());
    }
    use std::os::fd::AsRawFd;
    let pipe = if matches!(scenario, Scenario::Pipe { .. }) {
        let (reader, writer) = std::io::pipe().unwrap();
        let other = writer.try_clone().unwrap();
        t.writers = [writer.as_raw_fd(), other.as_raw_fd()];
        Some((reader, writer, other))
    } else {
        None
    };
    unsafe extern "C" fn trace(state: *mut u8, event: Event) {
        // SAFETY: run_root pins the fixture state and calls one committer at a time.
        unsafe { (*state.cast::<Timeline>()).events.push(event) };
    }
    let mut context = Context::new(1 << 20);
    let mut files = crate::host_file::Files::default();
    context.host_files = &mut files;
    causes::task_start(&mut context).unwrap();
    let tape = if matches!(scenario, Scenario::CancelWait) {
        let mut h = header(REVISION);
        h.chooser = chooser;
        // SAFETY: the fixture pins the store until the tape seals.
        let (tape, _) =
            unsafe { Tape::open(REVISION, t.store.dir(), b"t", t.mode, &h, &expect()) }.unwrap();
        Some(tape)
    } else {
        None
    };
    if let Some(tape) = &tape {
        t.tape = tape;
    }
    let mut input = &raw mut t;
    // SAFETY: the fixture pins each borrowed object through run_root.
    let mut execute = || unsafe {
        run_root_with_unit_contained(
            &mut context,
            timeline_root,
            (&raw mut input).cast(),
            ptr::null_mut(),
            size_of::<*mut Timeline>(),
            0,
            SchedulerProvider {
                state: (&raw mut t).cast(),
                event: Some(trace),
                ..SchedulerProvider::default()
            },
            None,
            tape.as_ref().map(Tape::group),
            None,
        )
        .unwrap()
    };
    let status = if bytes.is_none() && matches!(scenario, Scenario::Pipe { reverse: true }) {
        Arc::new(ScheduleScript::new(0).with_schedule_prefix(0, vec![2])).install(execute)
    } else {
        execute()
    };
    assert_eq!(status, 0);
    if let Some(tape) = tape {
        t.result = Some(tape.end(&ending()));
    }
    if let Some((mut reader, writer, other)) = pipe {
        use std::io::Read;
        drop(writer);
        drop(other);
        reader.read_to_end(&mut t.pipe).unwrap();
    }
    t
}

#[test]
fn cancelling_a_provider_wait_does_not_wake_it_or_credit_its_reservation() {
    let scenario = Scenario::CancelWait;
    let chooser = format::CHOOSER_FIFO;
    let recorded = timeline(scenario, chooser, None);
    let bytes = recorded.store.file();
    let (_, frames) = frames(bytes);
    assert_eq!(frames.first(), Some(&Frame::Turn { gap: 0, task: 0 }));
    assert!(
        frames
            .iter()
            .any(|f| matches!(f, Frame::Wait { task: 1, .. }))
    );
    assert!(!frames.iter().any(|f| matches!(f, Frame::Wake { .. })));
    let replayed = timeline(scenario, chooser, Some(bytes));
    // The wait callback runs at entry and at cancellation, with no issue.
    assert_eq!(recorded.script.calls, 2);
    assert_eq!(replayed.script.calls, 0);
    assert_eq!(replayed.refused, recorded.refused);
    for run in [recorded, replayed] {
        assert_eq!(run.result, Some(Ok(())));
        let (before, refused) = run.refused.unwrap();
        assert_eq!(refused, before);
        assert_eq!(
            run.events
                .iter()
                .filter(|e| e.kind == crate::tasks::CANCELLED)
                .count(),
            1
        );
    }
}

fn pipe_provider(fd: *mut libc::c_int) -> Provider {
    unsafe extern "C" fn write_pipe(state: *mut u8, request: *mut Request, _: u64) -> Step {
        // SAFETY: this fixture pins a file descriptor and a one-byte Request.
        let (fd, buffer) = unsafe { (*state.cast::<libc::c_int>(), (*request).buffer) };
        let written = unsafe { libc::write(fd, buffer.data.cast(), buffer.len) };
        done(Outcome {
            written: written as u64,
            ..Outcome::default()
        })
    }
    Provider {
        state: fd.cast(),
        issue: write_pipe,
        wait: crate::provider::immediate::wait,
        resume: crate::provider::immediate::resume,
        abort: crate::provider::immediate::abort,
        deliver: crate::provider::deliver,
    }
}

fn aliased_pipe() {
    let chooser = format::CHOOSER_COMMIT;
    let mut tapes = Vec::new();
    for (reverse, expected) in [(false, *b"AB"), (true, *b"BA")] {
        let scenario = Scenario::Pipe { reverse };
        let record = timeline(scenario, chooser, None);
        assert_eq!(record.result, Some(Ok(())));
        assert_eq!(record.pipe, expected);
        let bytes = record.store.file();
        let order: Vec<_> = frames(bytes)
            .1
            .iter()
            .filter_map(|f| match f {
                Frame::Op { op: STDOUT, .. } => Some(b'A'),
                Frame::Op { op: STDERR, .. } => Some(b'B'),
                _ => None,
            })
            .collect();
        assert_eq!(order, expected);
        let replay = timeline(scenario, chooser, Some(bytes));
        assert_eq!(replay.result, Some(Ok(())));
        assert!(replay.pipe.is_empty());
        tapes.push(bytes.to_vec());
    }
    assert_ne!(tapes[0], tapes[1]);
}

struct Quiescence {
    dir: (Provider, u64),
    mode: Mode,
}

fn quiescence_header(id: u8) -> Header {
    let mut h = header(REVISION);
    h.kind = KIND_RUN;
    h.chooser = format::CHOOSER_COMMIT;
    h.tape_id = [id; 16];
    h
}

unsafe extern "C" fn wait_channel(context: *mut Context, _: *mut u8, input: *mut u8) -> u8 {
    // SAFETY: the child owns this receiver and will stay parked on it.
    unsafe {
        let receiver = input.cast::<*mut Channel>().read();
        hirsel_core_receive(context, receiver, NonNull::dangling().as_ptr(), 9).status
    }
}

unsafe extern "C" fn end_child(_: *mut Context, _: *mut u8, _: *mut u8) -> u8 {
    0
}

unsafe extern "C" fn park_at_quiescence(context: *mut Context, _: *mut u8, input: *mut u8) -> u8 {
    struct Cleanup;
    impl Drop for Cleanup {
        fn drop(&mut self) {
            eprintln!("user cleanup ran");
        }
    }
    let _cleanup = Cleanup;
    // SAFETY: the parent owns both ends of the closed world. Only the child
    // marked end_child can run after both receives would park.
    unsafe {
        let case = &**input.cast::<*const Quiescence>();
        let q = hirsel_core_channel_new(context, 1, value::<()>(0), 0);
        let (x, _) = Tape::open(
            REVISION,
            case.dir,
            b"x",
            case.mode,
            &quiescence_header(1),
            &expect(),
        )
        .unwrap();
        let r = hirsel_core_channel_new(context, 1, value::<()>(0), 0);
        let mut receiver = r.receiver;
        let waiter = hirsel_core_spawn(
            context,
            0,
            0,
            (&raw mut receiver).cast(),
            wait_channel,
            layout::<*mut Channel>(),
            0,
        );
        let child = hirsel_core_spawn(
            context,
            0,
            8,
            NonNull::dangling().as_ptr(),
            end_child,
            layout::<()>(),
            0,
        );
        assert!(!waiter.task.is_null() && !child.task.is_null());
        hirsel_core_receive(context, q.receiver, NonNull::dangling().as_ptr(), 11);
        drop(x);
        panic!("the receive has no sender that could run");
    }
}

#[test]
#[ignore = "spawned by the quiescence laws"]
fn quiescence_child() {
    let directory = std::env::var_os("TAPE_QUIESCENCE_DIR").unwrap();
    let case = std::env::var("TAPE_QUIESCENCE_MODE").unwrap();
    let directory = std::path::Path::new(&directory);
    let mut store = Store::default();
    let mode = if case.contains("record") {
        store.close_to = Some(directory.to_owned());
        Mode::Record
    } else {
        let bytes = std::fs::read(directory.join("x")).unwrap();
        store.files.insert(b"x".to_vec(), bytes);
        Mode::Replay
    };
    let args = Quiescence {
        dir: store.dir(),
        mode,
    };
    let mut input = &raw const args;
    let mut context = Context::new(1 << 20);
    causes::task_start(&mut context).unwrap();
    // SAFETY: the complete child execution has unit output and pins the input.
    unsafe {
        run_root(
            &mut context,
            park_at_quiescence,
            (&raw mut input).cast(),
            ptr::null_mut(),
            size_of::<*const Quiescence>(),
            0,
            SchedulerProvider::default(),
        );
    }
}

fn run_quiescence(dir: &std::path::Path, mode: &str, expected: &str) {
    let output = crate::test_process::command()
        .args([
            "--ignored",
            "--exact",
            "tape::schedule_cases::quiescence_child",
            "--test-threads=1",
        ])
        .env("TAPE_QUIESCENCE_DIR", dir)
        .env("TAPE_QUIESCENCE_MODE", mode)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(102), "{mode}: {output:?}");
    assert_eq!(
        String::from_utf8(output.stderr).unwrap(),
        format!("run stop: {expected}\n"),
        "{mode}"
    );
}

#[test]
fn deadlock_seals_after_the_last_runnable_task() {
    let last = tempfile::tempdir().unwrap();
    run_quiescence(last.path(), "last-record", "Deadlock");
    let bytes = std::fs::read(last.path().join("x")).unwrap();
    let recorded = frames(&bytes).1;
    // The opener makes a channel and spawns twice. C hands its allowance
    // back and ends. Neither of the two receives commits.
    assert_eq!(
        recorded.last(),
        Some(&Frame::End {
            gap: 2,
            ending: Ending::deadlock(5),
        })
    );
    run_quiescence(last.path(), "last-replay", "Deadlock");
}

#[test]
#[ignore = "spawned by the malformed schedule laws"]
fn schedule_fault_child() {
    let input = std::env::var_os("TAPE_FAULT_BYTES").unwrap();
    let bytes = std::fs::read(input).unwrap();
    let chooser = std::env::var("TAPE_FAULT_CHOOSER")
        .unwrap()
        .parse()
        .unwrap();
    let case = std::env::var("TAPE_FAULT_CASE").unwrap();
    let result = match case.as_str() {
        "bypass" | "bypass-pending" => {
            run_case(Some(&bytes), chooser, case == "bypass-pending", false).result
        }
        "wait-between" | "wait-after" => {
            timeline(
                Scenario::Wait {
                    between: case == "wait-between",
                },
                chooser,
                Some(&bytes),
            )
            .result
        }
        "latest" => timeline(Scenario::Latest, chooser, Some(&bytes)).result,
        "fifo-checkpoint" => Some(fifo::run(true, Some(&bytes)).1),
        _ => unreachable!("unknown case"),
    };
    let Some(Err(Fault::Diverged(Divergence {
        kind: Mismatch::Schedule,
        at,
    }))) = result
    else {
        panic!("expected the schedule divergence, got {result:?}");
    };
    eprintln!("Diverged(Schedule) at {at}");
}

fn replay_schedule_fault(bytes: &[u8], chooser: u8, case: &str, at: Option<u64>) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("tape");
    std::fs::write(&path, bytes).unwrap();
    let output = crate::test_process::command()
        .args([
            "--ignored",
            "--exact",
            "tape::schedule_cases::schedule_fault_child",
            "--test-threads=1",
            "--nocapture",
        ])
        .env("TAPE_FAULT_BYTES", path)
        .env("TAPE_FAULT_CHOOSER", chooser.to_string())
        .env("TAPE_FAULT_CASE", case)
        .output()
        .unwrap();
    assert!(
        matches!(output.status.code(), Some(0 | 1 | 102)),
        "{case}: {output:?}"
    );
    let diagnostic = String::from_utf8(output.stderr).unwrap();
    let (source, position) = diagnostic
        .trim_end()
        .rsplit_once("Diverged(Schedule) at ")
        .unwrap_or_else(|| {
            panic!(
                "{case}: code={:?} stderr={diagnostic:?}",
                output.status.code()
            )
        });
    assert!(source.is_empty() || source.starts_with("replay: "));
    if let Some(at) = at {
        assert_eq!(
            position
                .split_whitespace()
                .next()
                .unwrap()
                .parse::<u64>()
                .unwrap(),
            at,
            "{case}"
        );
    }
}

struct PoolReplay {
    store: Store,
    barrier: Option<std::sync::Barrier>,
    observations: [(u64, u64); 16],
}

#[derive(Clone, Copy)]
struct PoolJob {
    barrier: *const std::sync::Barrier,
    index: u64,
}

unsafe extern "C" fn pool_replay_child(context: *mut Context, out: *mut u8, input: *mut u8) -> u8 {
    // SAFETY: each child owns its input, bound and result. In record mode the
    // supervisor retains the shared barrier until it has joined every child.
    unsafe {
        let job = input.cast::<PoolJob>().read();
        if let Some(barrier) = job.barrier.as_ref() {
            barrier.wait();
        }
        assert_eq!((*context).available(), 64);
        assert!(
            !crate::abi::hirsel_core_limit_enter(context, 32)
                .pointer
                .is_null()
        );
        let block = crate::block::Block::new(&*context, Some(24), 24, 8).unwrap();
        assert_eq!((*context).available(), 8);
        let failed = job.index % 2 == 1;
        if failed {
            let refusal = crate::abi::hirsel_core_limit_enter(context, 9);
            assert!(refusal.pointer.is_null());
            assert_eq!(
                (refusal.capacity.requested, refusal.capacity.available),
                (9, 8)
            );
        }
        drop(block);
        crate::abi::hirsel_core_limit_exit(context);
        assert_eq!((*context).available(), 64);
        if failed {
            causes::record(
                &mut *context,
                causes::Cause::new(causes::CAPACITY, 101 + job.index),
            );
            return 1;
        }
        out.cast::<u64>().write(2 * job.index + 3);
    }
    0
}

unsafe extern "C" fn pool_replay_root(context: *mut Context, _: *mut u8, input: *mut u8) -> u8 {
    // SAFETY: root owns the case's tape store and writes its observations
    // only after moving results and cause lists out of joined children.
    unsafe {
        let case = input.cast::<*mut PoolReplay>().read();
        let barrier = (*case).barrier.as_ref().map_or(std::ptr::null(), |b| b);
        let mode = if barrier.is_null() {
            Mode::Replay
        } else {
            Mode::Record
        };
        let mut header = header(REVISION);
        header.kind = KIND_RUN;
        header.chooser = format::CHOOSER_COMMIT;
        let (tape, _) = Tape::open(
            REVISION,
            (*case).store.dir(),
            b"t",
            mode,
            &header,
            &expect(),
        )
        .unwrap();
        let before = (*context).available();
        let mut handles = [std::ptr::null_mut(); 16];
        for (index, task) in handles.iter_mut().enumerate() {
            let mut job = PoolJob {
                barrier,
                index: index as u64,
            };
            *task = hirsel_core_spawn(
                context,
                0,
                64,
                (&raw mut job).cast(),
                pool_replay_child,
                crate::tasks_tests::layout::<PoolJob, u64>(8),
                11,
            )
            .task;
            assert!(!task.is_null());
        }
        for (index, task) in handles.into_iter().enumerate() {
            let mut result = 0u64;
            let joined = hirsel_core_join(context, task, (&raw mut result).cast(), 12);
            assert_eq!(joined.status, 0);
            let chain = causes::Causes::from_raw(joined.causes);
            let refusal = if let Some(cause) = chain.iter().next() {
                assert_eq!(joined.kind, 1);
                assert_eq!(cause.kind(), causes::CAPACITY);
                cause.site
            } else {
                assert_eq!(joined.kind, 0);
                0
            };
            (*case).observations[index] = (result, refusal);
        }
        assert_eq!((*context).available(), before);
        tape.end(&ending()).unwrap();
    }
    0
}
