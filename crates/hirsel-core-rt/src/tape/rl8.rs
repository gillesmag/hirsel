//! RL8, take positions (docs/recording.md, "Laws" under "Unit recordings"),
//! recording half: the ledger's hold hook scripts when each arrival reaches
//! the root unit between its events, and the recorded `TAKE`s hold the
//! hand-counted gap, point kind and count. RL9 over the same recordings: each
//! sent item equals the item taken, in connection order.
//!
//! The hand counts, from recording.md ("Takes" and "Unit operations"):
//! - gap: "the gap of events since the previous frame, as a `WAKE` does";
//!   a `TAKE` is a frame, so a second take with no event between has gap 0.
//! - count: "the number of in-operation take-point positions the unit's code
//!   reached since its last event"; each `conn.try_receive` pump is
//!   one, as is a release that takes. Takes at one position share its count.
//! - point kind: 1 at a scheduler pump, which "adds nothing to the count; a
//!   take there carries the count the unit has reached".
//! - `CONN_TRY_SEND` is format 13's `OP` ("Their frames are format 13's
//!   `ISSUE` and `OP`"), whose issue commit and delivery are two events, as
//!   for every host `OP`; a `CLOSE` is task 0 and no event; `try_receive` is
//!   "not [a] frame" and records no event.
//! - ordinals: `conn.new` gives the connection (and its inbox) one, then its
//!   client the next (2553's logged reading).
use super::*;
use format::TakePoint::{self, Operation};
use hirsel_rt_kernel::Joined;
use hirsel_rt_kernel::unit::cross::Cross;
use hirsel_rt_kernel::units_lang::{
    hirsel_core_client_drop, hirsel_core_conn_new, hirsel_core_conn_receive, hirsel_core_conn_send,
    hirsel_core_inbox_drop, hold,
};

const PLAIN: Cross = Cross {
    bytes: 8,
    owners: ptr::null(),
    count: 0,
    at: 0,
    len: 8,
};

/// Arrival tags of a `TAKE` body (recording.md, "TAKE").
const ITEM: u8 = 0;
const LAST_RELEASE: u8 = 6;

/// One script step of the receiving root.
#[derive(Clone, Copy, Debug)]
enum Act {
    /// Hold every arrival published from now on (the hold hook), or let all
    /// held arrivals reach the unit and stop holding.
    Hook(bool),
    /// `try_send(v)` on connection `c`: a `CONN_TRY_SEND` `OP`.
    TrySend(usize, u64),
    /// The oldest held arrival reaches the unit.
    Reach,
    /// The scheduler's pump of the unit between events.
    Pump,
    /// `try_receive` on connection `c`; the value or `None` for `Empty`.
    TryReceive(usize),
    /// One language event.
    Event,
    /// Drop connection `c`'s inbox or client.
    DropInbox(usize),
    DropClient(usize),
}

/// Run `script` as the root of a recording; returns each `try_receive`'s
/// result and the tape's frames. Handles the script leaves are dropped after
/// it, unhooked.
fn record(conns: usize, script: &[Act]) -> (Vec<Option<u64>>, Vec<Frame>) {
    let mut store = Store::default();
    let mut h = header(REVISION);
    h.kind = TapeKind::Run(Grants::default());
    let mut got = Vec::new();
    in_task(true, &mut |context| {
        // SAFETY: the root task pins the store and every handle it makes; each
        // handle is dropped once.
        unsafe {
            let (tape, _) =
                Tape::open(REVISION, store.dir(), b"t", Mode::Record, &h, &expect()).unwrap();
            let made: Vec<_> = (0..conns)
                .map(|_| hirsel_core_conn_new(context, 4, 0, &PLAIN, 8, 0))
                .collect();
            let mut inboxes: Vec<_> = made.iter().map(|m| Some(m.inbox)).collect();
            let mut clients: Vec<_> = made.iter().map(|m| Some(m.client)).collect();
            for step in script {
                match *step {
                    Act::Hook(true) => hold::hook(),
                    Act::Hook(false) => hold::unhook(),
                    Act::TrySend(c, mut v) => {
                        let o = hirsel_core_conn_send(
                            context,
                            clients[c].unwrap(),
                            (&raw mut v).cast(),
                            0,
                            false,
                        );
                        assert_eq!((o.status, o.outcome), (0, 0), "{step:?}");
                    }
                    Act::Reach => assert!(hold::reach_oldest(), "{step:?}: nothing held"),
                    Act::Pump => hold::pump(),
                    Act::TryReceive(c) => {
                        let mut v = 0u64;
                        let o = hirsel_core_conn_receive(
                            context,
                            inboxes[c].unwrap(),
                            (&raw mut v).cast(),
                            0,
                            false,
                        );
                        got.push(match o.code_and_requested {
                            0 => Some(v),
                            3 => None,
                            n => panic!("{step:?}: outcome {n}"),
                        });
                    }
                    Act::Event => {
                        hirsel_rt_kernel::tasks::event(hirsel_rt_kernel::tasks::CHECK_CANCEL, 0, 0)
                    }
                    Act::DropInbox(c) => {
                        let s = hirsel_core_inbox_drop(context, inboxes[c].take().unwrap());
                        assert_eq!(s, 0, "{step:?}");
                    }
                    Act::DropClient(c) => {
                        hirsel_core_client_drop(context, clients[c].take().unwrap())
                    }
                }
            }
            hold::unhook();
            for (client, inbox) in clients.into_iter().zip(inboxes) {
                if let Some(client) = client {
                    hirsel_core_client_drop(context, client);
                }
                if let Some(inbox) = inbox {
                    assert_eq!(hirsel_core_inbox_drop(context, inbox), 0);
                }
            }
            tape.end(&Ending::returned(&0u32.to_le_bytes())).unwrap();
        }
    });
    (got, tape_frames(store.file()))
}

/// Each `TAKE` before the first frame of the cleanup: (gap, point, count,
/// arrival tag).
fn takes(frames: &[Frame], upto: usize) -> Vec<(u64, TakePoint, u64, u8)> {
    frames[..upto]
        .iter()
        .filter_map(|f| match f {
            Frame::Take {
                gap,
                point,
                count,
                body,
            } => Some((*gap, *point, *count, body.bytes()[0])),
            _ => None,
        })
        .collect()
}

/// The index of the `n`th frame that `f` matches, counting from 1.
fn nth(frames: &[Frame], n: usize, f: impl Fn(&Frame) -> bool) -> usize {
    frames
        .iter()
        .enumerate()
        .filter(|(_, x)| f(x))
        .nth(n - 1)
        .unwrap()
        .0
}

fn is_close(f: &Frame) -> bool {
    matches!(f, Frame::Op { op, .. } if *op == hirsel_tape_format::op::CLOSE)
}

/// RL9 over an RL8 recording: every accepted `CONN_TRY_SEND`'s item, in
/// order, against `sent`, and every item `TAKE` of connection ordinal `conn`
/// against the same list, in connection order.
fn rl9(frames: &[Frame], conn: u8, sent: &[u64]) {
    // recording.md, "Values": `plain` as `bytes` (length 8, then the
    // inline bytes), then a part count of 0.
    let canonical = |v: &u64| {
        let mut b = vec![8u8];
        b.extend_from_slice(&v.to_le_bytes());
        b.push(0);
        b
    };
    let want: Vec<_> = sent.iter().map(canonical).collect();
    let sends: Vec<_> = frames
        .iter()
        .filter_map(|f| match f {
            Frame::Op { op, args, out, .. }
                if *op == hirsel_tape_format::op::CONN_TRY_SEND && out.value == 0 =>
            {
                match args.operands() {
                    Args::Literal(b) => Some(b.clone()),
                    a => panic!("an 8-byte item's args are literal: {a:?}"),
                }
            }
            _ => None,
        })
        .collect();
    let taken: Vec<_> = frames
        .iter()
        .filter_map(|f| match f {
            Frame::Take { body, .. } if body.bytes()[..2] == [ITEM, conn] => {
                Some(body.bytes()[2..].to_vec())
            }
            _ => None,
        })
        .collect();
    assert_eq!(sends, want, "sent items");
    assert_eq!(taken, want, "taken items");
}

/// Two `try_receive`s with no event between, the second of which takes: the
/// count is 2, the gap counts the second send's two events. Then two events
/// and a reach between takes: gap 2, count 1 (only the last `try_receive`).
#[test]
fn rl8_two_receives_and_no_event_between() {
    use Act::*;
    let (got, frames) = record(
        1,
        &[
            Hook(true),
            TrySend(0, 10),
            TrySend(0, 11),
            TryReceive(0),
            Reach,
            TryReceive(0),
            Event,
            Reach,
            Event,
            TryReceive(0),
        ],
    );
    assert_eq!(got, [None, Some(10), Some(11)]);
    let cleanup = nth(&frames, 1, is_close);
    assert_eq!(
        takes(&frames, cleanup),
        [(2, Operation, 2, ITEM), (2, Operation, 1, ITEM)]
    );
    // The connection's ordinal is the stream's first.
    rl9(&frames, 1, &[10, 11]);
}

/// `Empty`, then a pump with no event between that takes the item (point
/// kind 1; the `try_receive` before it is its count), then `Ok` with no take.
#[test]
fn rl8_pump_takes_between_receives() {
    use Act::*;
    let (got, frames) = record(
        1,
        &[
            Hook(true),
            TrySend(0, 7),
            TryReceive(0),
            Reach,
            Pump,
            TryReceive(0),
        ],
    );
    assert_eq!(got, [None, Some(7)]);
    let cleanup = nth(&frames, 1, is_close);
    assert_eq!(takes(&frames, cleanup), [(2, TakePoint::Pump, 1, ITEM)]);
    rl9(&frames, 1, &[7]);
}

/// The owner's own release takes, in port order, the older item of
/// connection 2 that had reached it, then connection 1's retirement notice
/// (`release_take`). Connection 1's inbox is cleaned first, so dropping its
/// client is the last release: its `CLOSE` is a frame (count from 0), the
/// release reaches one position, and the two takes share it. The item's gap
/// is the send's two events; the notice follows with no event.
#[test]
fn rl8_release_takes_an_older_item_before_its_notice() {
    use Act::*;
    let (got, frames) = record(
        2,
        &[
            DropInbox(0),
            Hook(true),
            TrySend(1, 20),
            Reach,
            DropClient(0),
            Hook(false),
            TryReceive(1),
        ],
    );
    assert_eq!(got, [Some(20)]);
    // From the client's `CLOSE` (the second; the inbox's is the first) up
    // to the cleanup's first `CLOSE`.
    let release = nth(&frames, 2, is_close);
    let cleanup = nth(&frames, 3, is_close);
    assert_eq!(
        takes(&frames[release..], cleanup - release),
        [(2, Operation, 1, ITEM), (0, Operation, 1, LAST_RELEASE)]
    );
    // Ordinals at `conn.new`: connection 1 is 1, its client 2; connection 2
    // is 3.
    rl9(&frames, 3, &[20]);
}

/// Hook off: the item is all the port holds while its receiver runs, so
/// `try_receive` takes it through `take_single_item`. Gap: the send's two
/// events; count: the `try_receive`'s position.
#[test]
fn rl8_take_single_item() {
    use Act::*;
    let (got, frames) = record(1, &[TrySend(0, 5), TryReceive(0)]);
    assert_eq!(got, [Some(5)]);
    let cleanup = nth(&frames, 1, is_close);
    assert_eq!(takes(&frames, cleanup), [(2, Operation, 1, ITEM)]);
    rl9(&frames, 1, &[5]);
}

/// One receiver recorded twice: the item reaches it before its
/// `try_receive` (taken there, kind 0), or after the `try_receive` found
/// nothing and before the scheduler's pump (taken there, kind 1). Both takes
/// are at the same gap (the send's two events) and count (the one
/// `try_receive` position), and differ only in point kind.
#[test]
fn rl8_one_receiver_at_kinds_0_and_1() {
    use Act::*;
    let (early, at_op) = record(1, &[Hook(true), TrySend(0, 9), Reach, TryReceive(0)]);
    let (late, at_pump) = record(
        1,
        &[
            Hook(true),
            TrySend(0, 9),
            TryReceive(0),
            Reach,
            Pump,
            TryReceive(0),
        ],
    );
    assert_eq!(early, [Some(9)]);
    assert_eq!(late, [None, Some(9)]);
    let upto = |f: &[Frame]| nth(f, 1, is_close);
    assert_eq!(takes(&at_op, upto(&at_op)), [(2, Operation, 1, ITEM)]);
    assert_eq!(
        takes(&at_pump, upto(&at_pump)),
        [(2, TakePoint::Pump, 1, ITEM)]
    );
    rl9(&at_op, 1, &[9]);
    rl9(&at_pump, 1, &[9]);
}

/// A block whose charge the root's limit paid, moved to another unit's thread.
struct Foreign(hirsel_rt_kernel::block::Block);
// SAFETY: sole custody moves to the other unit, whose only operation is the
// drop, which posts the refund to the paying unit's mailbox.
unsafe impl Send for Foreign {}

/// A refund another unit posts to this unit's mailbox is taken at the unit's
/// next drain (arrival tag 9), here the commit of its next event: gap 0 (no
/// event since the tape began), kind 0, count 1 (the event commit's drain is
/// the one position reached). The limit ordinals are hand-counted: the run's
/// root limit is 0 and the root task runs on it, so the first `reserve` makes
/// 1; dropping it vacates its slot, and the second `reserve` reuses that slot
/// but is the unit's third record, ordinal 2 ("none is reused"). The amount is
/// the block's 16-byte charge. The other unit records too, so the post is from
/// another unit and not recomputed.
#[test]
fn rl8_refund_from_another_unit() {
    let mut store = Store::default();
    let mut h = header(REVISION);
    h.kind = TapeKind::Run(Grants::default());
    in_task(true, &mut |context| {
        // SAFETY: the root task pins the store, its context and its limits.
        unsafe {
            let (tape, _) =
                Tape::open(REVISION, store.dir(), b"t", Mode::Record, &h, &expect()).unwrap();
            drop((*context).current.reserve(64).unwrap());
            let child = (*context).current.reserve(64).unwrap();
            let block = hirsel_rt_kernel::block::Block::paid(
                &*context,
                unsafe { child.payer() },
                Some(16),
                16,
                8,
                hirsel_rt_kernel::block::PLAIN,
            )
            .unwrap();
            let foreign = Foreign(block);
            std::thread::spawn(move || {
                let mut other = Store::default();
                let mut h = header(REVISION);
                h.kind = TapeKind::Run(Grants::default());
                let mut foreign = Some(foreign);
                in_task(true, &mut |_| {
                    let (tape, _) =
                        Tape::open(REVISION, other.dir(), b"t", Mode::Record, &h, &expect())
                            .unwrap();
                    drop(foreign.take());
                    tape.end(&Ending::returned(&0u32.to_le_bytes())).unwrap();
                });
            })
            .joined();
            hirsel_rt_kernel::tasks::event(hirsel_rt_kernel::tasks::CHECK_CANCEL, 0, 0);
            drop(child);
            tape.end(&Ending::returned(&0u32.to_le_bytes())).unwrap();
        }
    });
    let mut body = vec![9, 0, 2];
    body.extend_from_slice(&16u64.to_le_bytes());
    let taken: Vec<_> = tape_frames(store.file())
        .into_iter()
        .filter_map(|f| match f {
            Frame::Take {
                gap,
                point,
                count,
                body,
            } => Some((gap, point, count, body.bytes().to_vec())),
            _ => None,
        })
        .collect();
    assert_eq!(taken, [(0, Operation, 1, body)]);
}

/// If another unit drops the last external holder of an adopted key object
/// while `take_over` holds its temporary `Arc<ChargeCell>`, `take_over` must
/// not record a refund `TAKE` before `takes::end_take` writes the helper-end
/// `TAKE`. Dropping `TakenOver` afterwards posts the counted refund to the
/// owner's mailbox so the next drain records it strictly after `end_take`.
#[test]
fn rl8_take_over_drop_posts_counted_refund_after_end_take() {
    use hirsel_rt_kernel::funding::charge::{Charge, ChargeCell, HandedCharge, take_over};
    use hirsel_tape_format::{Arrival, Credit, SurvivorKind, SurvivorName};
    let mut store = Store::default();
    let mut h = header(REVISION);
    h.kind = TapeKind::Run(Grants::default());
    in_task(true, &mut |context| {
        // SAFETY: the root task pins the store, its context and its limits.
        unsafe {
            let (tape, _) =
                Tape::open(REVISION, store.dir(), b"t", Mode::Record, &h, &expect()).unwrap();
            let payer = (*context).current.payer();
            let other = hirsel_rt_kernel::context::new(1024);
            let helper_payer = other.current.payer();
            helper_payer.admit(Some(64)).unwrap();
            let name = SurvivorName {
                kind: SurvivorKind::KeyObject,
                stream: 1,
                ordinal: 1,
            };
            let cell = ChargeCell::named(Charge::new(helper_payer, 64), Some(name));
            let old = cell.take_charge(helper_payer).unwrap();
            let handed = vec![HandedCharge::new(&cell, old.bytes())];
            drop(old);
            payer.admit(Some(64)).unwrap();
            let taken = take_over(&handed, |_| payer);
            assert_eq!(taken.indices, [0]);
            // External holder drops while `TakenOver` pins `cell` across `end_take`.
            drop(cell);
            // No refund TAKE was recorded before `end_take`; record a marker event first.
            hirsel_rt_kernel::tasks::event(hirsel_rt_kernel::tasks::CHECK_CANCEL, 0, 0);
            // Now `end_take` finished and `TakenOver` drops, posting the counted refund.
            drop(taken);
            // Next drain records the counted refund TAKE after the marker event.
            hirsel_rt_kernel::tasks::event(hirsel_rt_kernel::tasks::CHECK_CANCEL, 0, 0);
            other.release();
            tape.end(&Ending::returned(&0u32.to_le_bytes())).unwrap();
        }
    });
    let takes: Vec<_> = tape_frames(store.file())
        .into_iter()
        .filter_map(|f| match f {
            Frame::Take {
                gap,
                point,
                count,
                body,
            } => match body.arrival() {
                Arrival::Refund(credit) => Some((gap, point, count, credit)),
                other => panic!("unexpected take: {other:?}"),
            },
            _ => None,
        })
        .collect();
    assert_eq!(
        takes,
        [(
            1,
            Operation,
            1,
            Credit {
                limit: 0,
                amount: 64,
                counted: true,
            }
        )]
    );
}

/// Replay of a refund `TAKE` (tag 9): during replay, a real foreign refund
/// post is held until the `TAKE` credits its limit ordinal, a replay with no
/// foreign post credits the same ordinal at the `TAKE`, and a `TAKE` whose
/// amount exceeds the limit's outstanding bytes diverges `Diverged(Take)`.
#[test]
fn rl8_refund_take_replays_and_holds_foreign_posts() {
    let mut store = Store::default();
    let mut h = header(REVISION);
    h.kind = TapeKind::Run(Grants::default());
    in_task(true, &mut |context| {
        // SAFETY: the root task pins the store, its context and its limits.
        unsafe {
            let (tape, _) =
                Tape::open(REVISION, store.dir(), b"t", Mode::Record, &h, &expect()).unwrap();
            drop((*context).current.reserve(64).unwrap());
            let child = (*context).current.reserve(64).unwrap();
            let block = hirsel_rt_kernel::block::Block::paid(
                &*context,
                unsafe { child.payer() },
                Some(16),
                16,
                8,
                hirsel_rt_kernel::block::PLAIN,
            )
            .unwrap();
            let foreign = Foreign(block);
            std::thread::spawn(move || {
                let mut other = Store::default();
                let mut h = header(REVISION);
                h.kind = TapeKind::Run(Grants::default());
                let mut foreign = Some(foreign);
                in_task(true, &mut |_| {
                    let (tape, _) =
                        Tape::open(REVISION, other.dir(), b"t", Mode::Record, &h, &expect())
                            .unwrap();
                    drop(foreign.take());
                    tape.end(&Ending::returned(&0u32.to_le_bytes())).unwrap();
                });
            })
            .joined();
            hirsel_rt_kernel::tasks::event(hirsel_rt_kernel::tasks::CHECK_CANCEL, 0, 0);
            drop(child);
            tape.end(&Ending::returned(&0u32.to_le_bytes())).unwrap();
        }
    });

    // Replay 1: real foreign post arrives before the event commit; drain must
    // hold it until the `TAKE` at the event commit credits limit 2.
    in_task(true, &mut |context| {
        // SAFETY: as above.
        unsafe {
            let (tape, _) =
                Tape::open(REVISION, store.dir(), b"t", Mode::Replay, &h, &expect()).unwrap();
            drop((*context).current.reserve(64).unwrap());
            let child = (*context).current.reserve(64).unwrap();
            let block = hirsel_rt_kernel::block::Block::paid(
                &*context,
                unsafe { child.payer() },
                Some(16),
                16,
                8,
                hirsel_rt_kernel::block::PLAIN,
            )
            .unwrap();
            let foreign = Foreign(block);
            std::thread::spawn(move || {
                let mut other = Store::default();
                let mut h = header(REVISION);
                h.kind = TapeKind::Run(Grants::default());
                let mut foreign = Some(foreign);
                in_task(true, &mut |_| {
                    let (tape, _) =
                        Tape::open(REVISION, other.dir(), b"t", Mode::Record, &h, &expect())
                            .unwrap();
                    drop(foreign.take());
                    tape.end(&Ending::returned(&0u32.to_le_bytes())).unwrap();
                });
            })
            .joined();
            // Fold the foreign post before the take point: it must be held,
            // leaving child at 48 available.
            (*context).current.drain();
            assert_eq!(child.available(), 48, "foreign post held until refund take");
            hirsel_rt_kernel::tasks::event(hirsel_rt_kernel::tasks::CHECK_CANCEL, 0, 0);
            assert_eq!(child.available(), 64, "refund take credited limit 2");
            drop(child);
            tape.end(&Ending::returned(&0u32.to_le_bytes())).unwrap();
        }
    });

    // Replay 2: no foreign post arrives (single-unit replay); the `TAKE`
    // credits limit 2 directly.
    in_task(true, &mut |context| {
        // SAFETY: as above; `block` is intentionally leaked so no foreign post
        // runs (simulating a block handed to another unit that does not run).
        unsafe {
            let (tape, _) =
                Tape::open(REVISION, store.dir(), b"t", Mode::Replay, &h, &expect()).unwrap();
            drop((*context).current.reserve(64).unwrap());
            let child = (*context).current.reserve(64).unwrap();
            let block = hirsel_rt_kernel::block::Block::paid(
                &*context,
                unsafe { child.payer() },
                Some(16),
                16,
                8,
                hirsel_rt_kernel::block::PLAIN,
            )
            .unwrap();
            std::mem::forget(block);
            assert_eq!(child.available(), 48);
            hirsel_rt_kernel::tasks::event(hirsel_rt_kernel::tasks::CHECK_CANCEL, 0, 0);
            assert_eq!(child.available(), 64, "refund take credited limit 2");
            drop(child);
            tape.end(&Ending::returned(&0u32.to_le_bytes())).unwrap();
        }
    });

    // Replay 3: wrong limit (limit 2 has 0 outstanding) -> Diverged(Take).
    in_task(true, &mut |context| {
        // SAFETY: as above.
        unsafe {
            let (tape, _) =
                Tape::open(REVISION, store.dir(), b"t", Mode::Replay, &h, &expect()).unwrap();
            drop((*context).current.reserve(64).unwrap());
            let child = (*context).current.reserve(64).unwrap();
            hirsel_rt_kernel::tasks::event(hirsel_rt_kernel::tasks::CHECK_CANCEL, 0, 0);
            drop(child);
            assert_eq!(
                tape.end(&Ending::returned(&0u32.to_le_bytes())),
                Err(Fault::Diverged(Divergence {
                    at: 1,
                    kind: Mismatch::Take,
                }))
            );
        }
    });
}

#[test]
fn rl8_credit_at_either_fold_preserves_capacity() {
    for early in [true, false] {
        let mut store = Store::default();
        let mut capture = header(REVISION);
        capture.kind = TapeKind::Run(Grants::default());

        for mode in [Mode::Record, Mode::Replay] {
            let mut admitted = None;
            super::in_task(mode == Mode::Record, &mut |context| {
                // SAFETY: the unit pins the context and its funding through the fold.
                unsafe {
                    let (tape, _) =
                        Tape::open(REVISION, store.dir(), b"t", mode, &capture, &expect()).unwrap();
                    let child = (*context).current.reserve(64).unwrap();
                    let block = hirsel_rt_kernel::block::Block::paid(
                        &*context,
                        unsafe { child.payer() },
                        Some(16),
                        16,
                        8,
                        hirsel_rt_kernel::block::PLAIN,
                    )
                    .unwrap();
                    let mut post = Some(Foreign(block));
                    for first in [true, false] {
                        if mode == Mode::Record && first == early {
                            let mut post = post.take();
                            std::thread::spawn(move || {
                                let mut other = Store::default();
                                let mut header = header(REVISION);
                                header.kind = TapeKind::Run(Grants::default());
                                in_task(true, &mut |_| {
                                    let (tape, _) = Tape::open(
                                        REVISION,
                                        other.dir(),
                                        b"t",
                                        Mode::Record,
                                        &header,
                                        &expect(),
                                    )
                                    .unwrap();
                                    drop(post.take());
                                    tape.end(&Ending::returned(&[])).unwrap();
                                });
                            })
                            .joined();
                        }
                        (*context).current.drain_in_operation();
                        if first {
                            admitted = Some(match child.unit_charge(56) {
                                Ok(payer) => {
                                    payer.unit_refund(56);
                                    Ok(())
                                }
                                Err(available) => Err(available),
                            });
                        }
                    }
                    if let Some(unposted) = post {
                        // The isolated replay has no foreign sender.
                        std::mem::forget(unposted);
                    }
                    assert_eq!(child.available(), 64);
                    tape.end(&Ending::returned(&[])).unwrap();
                }
            });
            assert_eq!(admitted.unwrap(), if early { Ok(()) } else { Err(48) });
        }
    }
}
