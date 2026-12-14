//! Owned-queue laws (CLIENT-SPEC section 6) against a scripted Runner. Expected frames follow the
//! TS scripted server in core/programs/runner/tests/client.mjs and the charges in RUNNER-SPEC.
use hirsel_client::bindings::{EntryRole, EntryValidation, PlaceConfiguration};
use hirsel_client::codec::{Wire, Writer, decode, encode};
use hirsel_client::frame::Driver;
use hirsel_client::kernel::ClientState;
use hirsel_client::live::{Read, Transport};
use hirsel_client::protocol::{
    Budget, CallCredit, CallStart, Caller, Completion, DriverRequest, EndReason, Entry, Fate,
    FateOutcome, Frame, HostCommand, IntentPhase, Open, Outcome, Page, Publication, PullResult,
    QueueCallItem, QueueLimits, QueuePlacementStatus, QueueReply, QueueResult, Recovery, Refusal,
    ResumeQueue, Server, SettledCursor, StepInput, StepOutput, StoreId, StreamId, Want, WindowWant,
};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

hirsel_guard::install!();

const NONCE: u64 = 0x5000;
const RUNNER_TIME: u64 = 1_000_000;
const STORE: StoreId = StoreId { hi: 7, lo: 9 };
const BRANCH: u32 = 3;
const ARG: [u8; 16] = [0xab; 16];

fn anything(_: &[u8]) -> Result<(), hirsel_client::codec::CodecError> {
    Ok(())
}

fn want(identity: u8, recovery: Recovery) -> Want {
    Want {
        identity: vec![identity; 4],
        args_fp: 0x1111 * u64::from(identity),
        result_fp: 0x2222 * u64::from(identity),
        recovery: Some(recovery),
    }
}

fn recovered() -> Want {
    want(1, Recovery::Recovered)
}

fn once() -> Want {
    want(2, Recovery::Unrecovered)
}

/// The Runner's entry key, written out by hand: identity, both fingerprints in little-endian
/// order, then the recovery byte (1 recovered, 2 unrecovered).
fn key(want: &Want) -> Vec<u8> {
    let mut key = want.identity.clone();
    key.extend_from_slice(&want.args_fp.to_le_bytes());
    key.extend_from_slice(&want.result_fp.to_le_bytes());
    key.push(match want.recovery {
        Some(Recovery::Recovered) => 1,
        Some(Recovery::Unrecovered) => 2,
        _ => unreachable!(),
    });
    key
}

/// RUNNER-SPEC: a numbered or send-once start charges 52 bytes plus its key and argument.
fn charge(want: &Want) -> u64 {
    52 + key(want).len() as u64 + ARG.len() as u64
}

fn queue_place() -> PlaceConfiguration {
    PlaceConfiguration {
        digest: Vec::new(),
        target: "queue".into(),
        allowance: 0,
        entries: [recovered(), once()]
            .into_iter()
            .map(|want| EntryValidation {
                want,
                arguments: anything,
                result: anything,
                slots: Vec::new(),
                role: EntryRole::Call,
            })
            .collect(),
    }
}

fn welcome(calls: u64) -> Frame {
    Frame::Welcome(
        Caller {
            issuer: 1,
            subject: b"tester".to_vec(),
        },
        1,
        CallCredit {
            calls,
            byte_count: 1 << 20,
            share_calls: 0,
            share_bytes: 0,
        },
        262_144,
        65_536,
        Vec::new(),
        String::new(),
        0,
        RUNNER_TIME,
        u64::MAX,
        STORE,
        BRANCH,
        QueueLimits {
            item_bytes: 65_536,
            positions: 64,
            retained_bytes: 1 << 20,
        },
    )
}

struct Runner {
    state: ClientState,
    attempt: u64,
    waits: Vec<(u64, u64)>,
    sent: Vec<Frame>,
    version: u64,
    ended: bool,
}

impl Runner {
    fn open(calls: u64) -> Self {
        let place = queue_place();
        let mut runner = Self {
            state: ClientState::new(place, NONCE),
            attempt: 0,
            waits: Vec::new(),
            sent: Vec::new(),
            version: 0,
            ended: false,
        };
        runner.step(StepInput::Host(HostCommand::Open(Open {
            required: Vec::new(),
            hard: Budget {
                bytes: 1 << 20,
                work: 1024,
            },
            reserve: Budget {
                bytes: 1 << 12,
                work: 64,
            },
        })));
        runner.connect(calls);
        runner
    }

    fn step(&mut self, input: StepInput) -> Option<EndReason> {
        self.drive(input).refusal
    }

    fn drive(&mut self, input: StepInput) -> StepOutput {
        let mut output = self.state.step(input);
        for effect in std::mem::take(&mut output.effects) {
            match effect.request {
                DriverRequest::Send(frame) => self.sent.push(frame),
                DriverRequest::Credential => {
                    self.step(StepInput::Completed(
                        effect.operation,
                        Completion::Credential(None),
                    ));
                }
                DriverRequest::Connect => self.attempt = effect.operation,
                DriverRequest::Clock => {
                    self.step(StepInput::Completed(
                        effect.operation,
                        Completion::Time(5_000),
                    ));
                }
                DriverRequest::WaitUntil(until) => self.waits.push((effect.operation, until)),
                DriverRequest::Hangup => {}
                other => panic!("unexpected request {other:?}"),
            }
        }
        if self.state.is_ended() {
            self.ended = true;
        }
        output
    }

    fn connect(&mut self, calls: u64) {
        self.step(StepInput::Completed(self.attempt, Completion::Done));
        assert!(matches!(self.sent.pop(), Some(Frame::Hello(..))));
        self.receive(welcome(calls));
        self.receive(Frame::Placed(Entry::Ready(10)));
        self.receive(Frame::Placed(Entry::Ready(11)));
    }

    fn receive(&mut self, frame: Frame) {
        self.step(StepInput::Received(self.attempt, frame));
    }

    fn call(&mut self, id: &[u8], want: Want, queue: &[u8]) -> Option<EndReason> {
        self.step(StepInput::Host(HostCommand::Call(
            id.to_vec(),
            want,
            ARG.to_vec(),
            Some(30_000),
            queue.to_vec(),
        )))
    }

    fn take(&mut self) -> Vec<Frame> {
        std::mem::take(&mut self.sent)
    }

    fn reply(&mut self, rows: Vec<QueueReply>) {
        self.version += 1;
        let frame = Frame::Batch(
            self.version,
            Server::Holder,
            0,
            Vec::new(),
            Vec::new(),
            Vec::new(),
            rows,
            None,
            None,
        );
        self.receive(frame);
    }

    /// Every Fate the host can pull now, in publication order.
    fn fates(&mut self) -> Vec<Fate> {
        let mut out = Vec::new();
        loop {
            let output = self.drive(StepInput::Host(HostCommand::Pull(Budget {
                bytes: u64::MAX,
                work: u64::MAX,
            })));
            let Some(PullResult::Page(Page { id, unit })) = output.pull else {
                return out;
            };
            match unit {
                Publication::Batch(batch) => out.extend(batch.fates),
                Publication::Gap(gap) => out.extend(gap.fates),
                Publication::Ended(end) => out.extend(end.fates),
                _ => {}
            }
            self.step(StepInput::Host(HostCommand::Release(id)));
        }
    }

    fn lose(&mut self, calls: u64) {
        self.step(StepInput::Lost(self.attempt, 1006));
        self.step(StepInput::Host(HostCommand::Reconnect));
        self.connect(calls);
    }
}

fn resume(frames: &[Frame]) -> ResumeQueue {
    let resumes: Vec<_> = frames
        .iter()
        .filter_map(|frame| match frame {
            Frame::QueueResume(resume) => Some(resume.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(resumes.len(), 1, "{frames:?}");
    resumes[0].clone()
}

fn starts(frame: &Frame) -> (Vec<(bool, u32, QueueCallItem)>, Vec<SettledCursor>) {
    let Frame::Call(starts, cursors) = frame else {
        panic!("not a Call: {frame:?}");
    };
    let starts = starts
        .iter()
        .map(|start| match start {
            CallStart::NumberedStart(length, item) => (false, *length, item.clone()),
            CallStart::OnceStart(length, item) => (true, *length, item.clone()),
            other => panic!("not a queue start: {other:?}"),
        })
        .collect();
    (starts, cursors.clone())
}

fn calls(frames: &[Frame]) -> Vec<&Frame> {
    frames
        .iter()
        .filter(|frame| matches!(frame, Frame::Call(..)))
        .collect()
}

fn owned(runner: &mut Runner, resume: &ResumeQueue, handle: u64) {
    runner.receive(Frame::QueueReady(
        resume.stream.clone(),
        resume.epoch,
        QueuePlacementStatus::Owned(handle, resume.settled, resume.allocated),
    ));
}

fn row(send_id: u64, handle: u64, epoch: u64, position: u64, result: QueueResult) -> QueueReply {
    QueueReply {
        send_id,
        handle,
        epoch,
        position,
        result,
    }
}

/// A transact entry returns `Result[R, E]`; these are its value-codec bytes.
fn result(value: Result<u8, u8>) -> Outcome {
    Outcome::Returned(encode(&value).unwrap())
}

fn returned() -> QueueResult {
    QueueResult::Decided(result(Ok(1)))
}

fn runner_fate(fate: &Fate) -> Option<&Outcome> {
    match &fate.outcome {
        FateOutcome::Runner(outcome, _) => Some(outcome),
        _ => None,
    }
}

#[test]
fn recovered_queue_claims_then_packs_numbered_starts_into_one_call() {
    // Bug: a claim that resumes without the Welcome's history, mints the stream at a clock
    // other than the Runner's, or a dispatch that sends one frame per call or a wrong key.
    // Oracle: CLIENT-SPEC 6 and the TS scripted server (handle 1, Owned(handle, settled, q)).
    let mut runner = Runner::open(64);
    runner.call(b"a", recovered(), b"q");
    let resume = resume(&runner.take());
    assert_eq!((resume.history.clone(), resume.branch), (STORE, BRANCH));
    assert_eq!(
        resume.stream,
        StreamId {
            t: RUNNER_TIME,
            n: NONCE
        }
    );
    assert_eq!(
        (
            resume.epoch,
            resume.settled,
            resume.allocated,
            resume.genesis
        ),
        (1, None, None, true)
    );
    assert!(resume.pending.is_empty());
    runner.call(b"b", recovered(), b"q");
    runner.call(b"c", recovered(), b"q");
    assert!(
        runner.take().is_empty(),
        "nothing goes out before the queue is owned"
    );
    owned(&mut runner, &resume, 1);
    let frames = runner.take();
    let calls = calls(&frames);
    assert_eq!(calls.len(), 1, "{frames:?}");
    let (items, cursors) = starts(calls[0]);
    assert!(cursors.is_empty());
    let expected: Vec<_> = (0..3)
        .map(|position| {
            (
                false,
                ARG.len() as u32,
                QueueCallItem {
                    handle: 1,
                    epoch: 1,
                    key: key(&recovered()),
                    position,
                    slot: 10,
                    deadline_ms: 30_000,
                    arg: ARG.to_vec(),
                    trace: None,
                },
            )
        })
        .collect();
    assert_eq!(items, expected);
}

#[test]
fn replies_settle_in_order_and_the_cursor_is_reported() {
    // Bug: Fates published out of submission order, or a settled prefix never reported, so the
    // Runner holds the queue's retained replies forever.
    // Oracle: CLIENT-SPEC 6 (FIFO publication; Window carries SettledCursor through settled).
    let mut runner = Runner::open(64);
    runner.call(b"a", recovered(), b"q");
    let resume = resume(&runner.take());
    runner.call(b"b", recovered(), b"q");
    owned(&mut runner, &resume, 1);
    runner.take();
    runner.reply(vec![
        row(0, 1, 1, 0, returned()),
        row(1, 1, 1, 1, returned()),
    ]);
    let fates = runner.fates();
    let ids: Vec<_> = fates.iter().map(|fate| fate.intent.clone()).collect();
    assert_eq!(ids, [b"a".to_vec(), b"b".to_vec()]);
    assert!(fates.iter().all(|fate| runner_fate(fate).is_some()));
    let frames = runner.take();
    let cursors: Vec<_> = frames
        .iter()
        .filter_map(|frame| match frame {
            Frame::Window(_, _, _, _, cursors) => Some(cursors.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(
        cursors,
        [vec![SettledCursor {
            handle: 1,
            epoch: 1,
            through: 1
        }]]
    );
    assert!(!runner.ended);
}

#[test]
fn a_reply_past_the_settled_prefix_ends_the_session() {
    // Bug: accepting position 1 before position 0 would publish out of order.
    // Oracle: TS answers(): a numbered position other than settled + 1 fails the session.
    let mut runner = Runner::open(64);
    runner.call(b"a", recovered(), b"q");
    let resume = resume(&runner.take());
    runner.call(b"b", recovered(), b"q");
    owned(&mut runner, &resume, 1);
    runner.reply(vec![row(1, 1, 1, 1, returned())]);
    assert!(runner.ended);
}

#[test]
fn stale_epoch_or_handle_ends_the_session() {
    // Bug: a reply or placement for an owner this session never held settles a live intent.
    // Oracle: TS answers() and QueueReady handling: epoch and handle must be the claim's.
    for bad in [row(0, 1, 2, 0, returned()), row(0, 2, 1, 0, returned())] {
        let mut runner = Runner::open(64);
        runner.call(b"a", recovered(), b"q");
        let resume = resume(&runner.take());
        owned(&mut runner, &resume, 1);
        runner.reply(vec![bad]);
        assert!(runner.ended);
    }
    let mut runner = Runner::open(64);
    runner.call(b"a", recovered(), b"q");
    let resume = resume(&runner.take());
    runner.receive(Frame::QueueReady(
        resume.stream.clone(),
        resume.epoch + 1,
        QueuePlacementStatus::Owned(1, None, None),
    ));
    assert!(runner.ended);
}

#[test]
fn credit_backpressure_asks_for_the_queue_and_resumes_on_refill() {
    // Bug: a dispatch that overspends the grant, asks for one call at a time, or never sends
    // the rest once credit arrives.
    // Oracle: TS demandInto: in-flight sends plus eligible starts, head_bytes the first stopped
    // start; RUNNER-SPEC charges 52 + key + argument per start.
    let mut runner = Runner::open(1);
    for id in [b"a", b"b", b"c"] {
        runner.call(id, recovered(), b"q");
    }
    let resume = resume(&runner.take());
    owned(&mut runner, &resume, 1);
    let frames = runner.take();
    let calls_sent = calls(&frames);
    assert_eq!(calls_sent.len(), 1);
    assert_eq!(starts(calls_sent[0]).0.len(), 1);
    let cost = charge(&recovered());
    let demand = frames.iter().find_map(|frame| match frame {
        Frame::Window(1, want, spent_calls, spent_bytes, _) => {
            Some((want.clone(), *spent_calls, *spent_bytes))
        }
        _ => None,
    });
    assert_eq!(
        demand,
        Some((
            WindowWant {
                calls: 3,
                byte_count: 3 * cost,
                head_bytes: cost as u32
            },
            1,
            cost
        ))
    );
    runner.receive(Frame::Credit(
        1,
        CallCredit {
            calls: 3,
            byte_count: 1 << 20,
            share_calls: 0,
            share_bytes: 0,
        },
    ));
    let frames = runner.take();
    let calls_sent = calls(&frames);
    assert_eq!(calls_sent.len(), 1);
    let positions: Vec<_> = starts(calls_sent[0])
        .0
        .iter()
        .map(|(_, _, item)| item.position)
        .collect();
    assert_eq!(positions, [1, 2]);
}

#[test]
fn send_once_queues_run_independently_one_head_each() {
    // Bug: send-once intents sharing one slot, or a second intent sent while the head's fate
    // is open, so two non-replayable calls could race.
    // Oracle: CLIENT-SPEC 6 and TS eligible(): a send-once item goes only as the queue head;
    // its position is its send id. Each named queue claims for itself.
    let mut runner = Runner::open(64);
    runner.call(b"a1", once(), b"a");
    runner.call(b"a2", once(), b"a");
    runner.call(b"b1", once(), b"b");
    let first = resume(&runner.take());
    owned(&mut runner, &first, 1);
    let frames = runner.take();
    let second = resume(&frames);
    assert_ne!(first.stream, second.stream);
    assert_ne!(first.binding.token, second.binding.token);
    let (items, _) = starts(calls(&frames)[0]);
    assert_eq!(items.len(), 1);
    assert_eq!(
        (items[0].0, items[0].2.position, items[0].2.key.clone()),
        (true, 0, key(&once()))
    );
    owned(&mut runner, &second, 2);
    let frames = runner.take();
    let (items, _) = starts(calls(&frames)[0]);
    assert_eq!(items.len(), 1);
    assert_eq!((items[0].2.handle, items[0].2.position), (2, 1));
    runner.reply(vec![row(
        0,
        1,
        1,
        0,
        QueueResult::OnceDecided(Outcome::Returned(vec![1])),
    )]);
    assert!(
        calls(&runner.take()).is_empty(),
        "the head's Fate is still owed"
    );
    let fates = runner.fates();
    assert_eq!(fates.len(), 1);
    assert_eq!(fates[0].intent, b"a1");
    let frames = runner.take();
    let (items, _) = starts(calls(&frames)[0]);
    assert_eq!((items[0].2.handle, items[0].2.position), (1, 2));
}

#[test]
fn a_possibly_sent_once_head_is_never_resent() {
    // Bug: resending a send-once call after a lost connection or an ambiguous reply runs it
    // twice. Oracle: CLIENT-SPEC 6 and TS: mark before send; the reclaimed owner settles the
    // marked head LocallyUnknown and moves on.
    for lose in [true, false] {
        let mut runner = Runner::open(64);
        runner.call(b"x", once(), b"q");
        runner.call(b"y", once(), b"q");
        let first = resume(&runner.take());
        owned(&mut runner, &first, 1);
        runner.take();
        let phase = runner.state.pending()[0].phase.clone();
        assert_eq!(phase, IntentPhase::Sent(0));
        if lose {
            runner.lose(64);
        } else {
            runner.reply(vec![row(
                0,
                1,
                1,
                0,
                QueueResult::RetryOnce(Outcome::InDoubt),
            )]);
        }
        let frames = runner.take();
        let again = resume(&frames);
        assert_eq!(
            (again.stream.clone(), again.epoch),
            (first.stream.clone(), 2)
        );
        assert_eq!(again.binding.token, first.binding.token);
        assert!(calls(&frames).is_empty());
        owned(&mut runner, &again, 1);
        let fates = runner.fates();
        assert_eq!(
            fates,
            [Fate {
                intent: b"x".to_vec(),
                outcome: FateOutcome::LocallyUnknown
            }]
        );
        let frames = runner.take();
        let (items, _) = starts(calls(&frames)[0]);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].2.epoch, 2);
        let pending = runner.state.pending();
        assert!(matches!(
            pending[0].phase,
            IntentPhase::Retained(FateOutcome::LocallyUnknown)
        ));
        assert_eq!(pending[1].intent, b"y");
        assert!(!runner.ended);
    }
}

#[test]
fn a_recovered_start_is_resent_at_its_position_after_a_loss() {
    // Bug: a positioned numbered call that lost its connection is given a new position (a
    // duplicate) or dropped. Oracle: CLIENT-SPEC 6 and TS claim: pending lists the positioned
    // prefix, and the start is reissued at the same position under the new epoch.
    let mut runner = Runner::open(64);
    runner.call(b"a", recovered(), b"q");
    let first = resume(&runner.take());
    owned(&mut runner, &first, 1);
    runner.take();
    runner.lose(64);
    let again = resume(&runner.take());
    assert_eq!(
        (again.epoch, again.settled, again.allocated, again.genesis),
        (2, None, Some(0), false)
    );
    assert_eq!(again.pending.len(), 1);
    assert_eq!(
        (again.pending[0].slot, again.pending[0].argument_bytes),
        (10, ARG.len() as u32)
    );
    assert_eq!(again.pending[0].request_bytes, charge(&recovered()));
    owned(&mut runner, &again, 1);
    let frames = runner.take();
    let (items, _) = starts(calls(&frames)[0]);
    assert_eq!((items[0].2.position, items[0].2.epoch), (0, 2));
    assert!(runner.fates().is_empty());
}

#[test]
fn a_failed_intent_is_retained_until_acknowledged() {
    // Bug: a refused queued call vanishing from pending() before the host acknowledges it, or
    // an acknowledgement of nothing accepted. Oracle: CLIENT-SPEC 6: a failed Fate stays
    // Retained until Acknowledge.
    let mut runner = Runner::open(1);
    runner.call(b"a", recovered(), b"q");
    let resume = resume(&runner.take());
    owned(&mut runner, &resume, 1);
    runner.call(b"b", recovered(), b"q");
    runner.take();
    let refused = Outcome::Refused(Refusal::NoEntry);
    runner.reply(vec![row(0, 1, 1, 0, QueueResult::Decided(refused.clone()))]);
    runner.receive(Frame::Credit(
        1,
        CallCredit {
            calls: 2,
            byte_count: 1 << 20,
            share_calls: 0,
            share_bytes: 0,
        },
    ));
    let fates = runner.fates();
    assert_eq!(runner_fate(&fates[0]), Some(&refused));
    let frames = runner.take();
    let (items, _) = starts(calls(&frames)[0]);
    assert_eq!(
        items[0].2.position, 1,
        "a retained failure has left its queue"
    );
    let pending = runner.state.pending();
    assert_eq!(pending.len(), 2);
    assert!(
        matches!(&pending[0].phase, IntentPhase::Retained(FateOutcome::Runner(outcome, _)) if *outcome == refused)
    );
    assert_eq!(
        runner.step(StepInput::Host(HostCommand::Acknowledge(b"a".to_vec()))),
        None
    );
    assert_eq!(runner.state.pending().len(), 1);
    assert_eq!(
        runner.step(StepInput::Host(HostCommand::Acknowledge(b"a".to_vec()))),
        Some(EndReason::Malformed)
    );
}

#[test]
fn a_returned_error_is_retained_and_a_returned_ok_is_released() {
    // Bug: a transact that returns its declared Error treated as a success, so the failed intent
    // and its arguments leave pending() before the host acknowledges it.
    // Oracle: CLIENT-SPEC 6: only `Returned` carrying `Ok` succeeds; a returned `Error` is Retained.
    let mut runner = Runner::open(64);
    runner.call(b"a", recovered(), b"q");
    let resume = resume(&runner.take());
    runner.call(b"b", recovered(), b"q");
    owned(&mut runner, &resume, 1);
    runner.take();
    let error = result(Err(7));
    runner.reply(vec![
        row(0, 1, 1, 0, QueueResult::Decided(error.clone())),
        row(1, 1, 1, 1, returned()),
    ]);
    assert_eq!(runner.fates().len(), 2);
    let pending = runner.state.pending();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].intent, b"a".to_vec());
    assert!(
        matches!(&pending[0].phase, IntentPhase::Retained(FateOutcome::Runner(outcome, _)) if *outcome == error)
    );
    assert_eq!(
        runner.step(StepInput::Host(HostCommand::Acknowledge(b"a".to_vec()))),
        None
    );
    assert!(runner.state.pending().is_empty());
    assert_eq!(
        runner.step(StepInput::Host(HostCommand::Acknowledge(b"b".to_vec()))),
        Some(EndReason::Malformed)
    );
}

#[test]
fn a_request_mismatch_publishes_then_fences() {
    // Bug: a mismatched request at a stored position retried forever, or the session going on
    // as if the queue were intact. Oracle: TS answers(): RetryNumbered(Refused(RequestMismatch))
    // publishes the mismatch and fences the session.
    let mut runner = Runner::open(64);
    runner.call(b"a", recovered(), b"q");
    let resume = resume(&runner.take());
    owned(&mut runner, &resume, 1);
    let mismatch = Outcome::Refused(Refusal::RequestMismatch);
    runner.reply(vec![row(
        0,
        1,
        1,
        0,
        QueueResult::RetryNumbered(mismatch.clone()),
    )]);
    assert!(runner.ended);
    let fates = runner.fates();
    assert_eq!(runner_fate(&fates[0]), Some(&mismatch));
}

#[test]
fn a_missing_history_refuses_the_genesis_head() {
    // Bug: a queue whose Store never held its stream waiting forever, or reporting a call it
    // never sent as unknown. Oracle: TS HistoryMissing: the first unpositioned item is refused
    // HistoryUnavailable when genesis was refused, and the queue starts a new stream.
    let mut runner = Runner::open(64);
    runner.call(b"a", recovered(), b"q");
    let first = resume(&runner.take());
    runner.receive(Frame::QueueReady(
        first.stream.clone(),
        1,
        QueuePlacementStatus::HistoryMissing,
    ));
    let fates = runner.fates();
    assert_eq!(
        fates,
        [Fate {
            intent: b"a".to_vec(),
            outcome: FateOutcome::LocalRefusal("HistoryUnavailable".into())
        }]
    );
    assert!(!runner.ended);
}

#[test]
fn a_full_queue_waits_before_it_claims_again() {
    // Bug: a QueueFull answer claimed again at once (a busy loop against the Runner) or never.
    // Oracle: TS QueueReady: QueueFull retries after 25 ms with a new epoch.
    let mut runner = Runner::open(64);
    runner.call(b"a", recovered(), b"q");
    let first = resume(&runner.take());
    runner.receive(Frame::QueueReady(
        first.stream.clone(),
        1,
        QueuePlacementStatus::QueueFull,
    ));
    assert!(runner.take().is_empty());
    let (wait, until) = runner.waits.pop().unwrap();
    assert_eq!(until, 5_025);
    runner.step(StepInput::Completed(wait, Completion::Done));
    let again = resume(&runner.take());
    assert_eq!((again.stream, again.epoch), (first.stream, 2));
}

#[derive(Default)]
struct Wire15 {
    inbox: VecDeque<Vec<u8>>,
    resumes: Vec<ResumeQueue>,
}

struct Scripted(Arc<Mutex<Wire15>>, Vec<u8>);

impl Scripted {
    fn answer(wire: &mut Wire15, frame: Frame) {
        let mut writer = Writer::new(false);
        frame.write(&mut writer).unwrap();
        wire.inbox.push_back(writer.finish());
    }
}

impl Transport for Scripted {
    fn read(&mut self, _: usize) -> Read {
        match self.0.lock().unwrap().inbox.pop_front() {
            Some(message) => {
                self.1 = message;
                Read::Message
            }
            None => Read::Idle,
        }
    }

    fn message(&self) -> &[u8] {
        &self.1
    }

    fn send(&mut self, payload: &[u8]) {
        let mut wire = self.0.lock().unwrap();
        match decode::<Frame>(payload).unwrap() {
            Frame::Hello(..) => {
                Self::answer(&mut wire, welcome(64));
                Self::answer(&mut wire, Frame::Placed(Entry::Ready(10)));
                Self::answer(&mut wire, Frame::Placed(Entry::Ready(11)));
            }
            Frame::QueueResume(resume) => {
                if wire.resumes.is_empty() {
                    let full = QueuePlacementStatus::QueueFull;
                    let frame = Frame::QueueReady(resume.stream.clone(), resume.epoch, full);
                    Self::answer(&mut wire, frame);
                }
                wire.resumes.push(resume);
            }
            _ => {}
        }
    }

    fn wait(&mut self, limit: Duration) {
        std::thread::sleep(limit.min(Duration::from_millis(1)));
    }

    fn close(&mut self) {}
}

#[test]
fn the_driver_waits_out_a_full_queue_and_claims_again() {
    // Bug: the shipped driver refused WaitUntil, so a QueueFull answer ended the session
    // Malformed instead of claiming again. Oracle: CLIENT-SPEC clock driver (WaitUntil completes
    // Done once the clock reaches it) and TS QueueReady (QueueFull retries with a new epoch).
    let wire = Arc::new(Mutex::new(Wire15::default()));
    let shared = wire.clone();
    let dial = Arc::new(move |_: Option<&[u8]>| {
        Ok(Box::new(Scripted(shared.clone(), Vec::new())) as Box<dyn Transport>)
    });
    let mut driver = Driver::new(queue_place(), NONCE, dial);
    driver
        .submit(HostCommand::Open(Open {
            required: Vec::new(),
            hard: Budget {
                bytes: 1 << 20,
                work: 1024,
            },
            reserve: Budget {
                bytes: 1 << 12,
                work: 64,
            },
        }))
        .unwrap();
    let call = HostCommand::Call(
        b"a".to_vec(),
        recovered(),
        ARG.to_vec(),
        Some(30_000),
        b"q".to_vec(),
    );
    driver.submit(call).unwrap();
    let budget = Budget {
        bytes: u64::MAX,
        work: u64::MAX,
    };
    let deadline = Instant::now() + Duration::from_secs(5);
    while wire.lock().unwrap().resumes.len() < 2 && Instant::now() < deadline {
        driver.next(&budget, Instant::now() + Duration::from_millis(50));
        assert!(!driver.state().is_ended(), "the session ended");
    }
    let wire = wire.lock().unwrap();
    let epochs: Vec<_> = wire.resumes.iter().map(|resume| resume.epoch).collect();
    assert_eq!(epochs, [1, 2]);
    assert_eq!(wire.resumes[0].stream, wire.resumes[1].stream);
}
