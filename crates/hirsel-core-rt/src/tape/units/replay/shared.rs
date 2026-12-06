//! NET-20: a shared receive's two inputs. Its wake is a `TAKE` at a scheduler
//! pump and each take that got something is a `TAKE` in the operation, so a
//! replay reads no socket: the wakes and the pieces come from the stream, in
//! its order.
use super::super::super::*;
use super::super::{Group, point, recording};
use super::{replaying, take_at};
use format::{Arrival, Sent, TakeBody, Taken};
use hirsel_rt_host::recording::Piece;

/// The scheduler published the wake of the shared receive `set`.
#[unsafe(export_name = "hirsel_rt_recording_shared_ready")]
pub(crate) fn ready(group: Option<Group>, set: u64) {
    recording(group, |live| {
        live.take(point(true), TakeBody::encode(&Arrival::SharedReady(set)));
    });
}

/// A take from the shared receive `set` got `taken` from the socket `key`.
#[unsafe(export_name = "hirsel_rt_recording_shared_taken")]
pub(crate) fn taken(group: Option<Group>, set: u64, key: u64, taken: Taken<'_>) {
    recording(group, |live| {
        live.take(
            point(false),
            TakeBody::encode(&Arrival::SharedTaken(set, key, taken)),
        );
    });
}

/// The next `TAKE`, when it is due at this point and `wanted`.
#[expect(
    clippy::unreachable,
    clippy::unwrap_used,
    reason = "a replaying run holds its replayer and the peeked frame"
)]
fn due(live: &mut Live, pump: bool, wanted: impl Fn(&Arrival<'_>) -> bool) -> Option<Frame> {
    if !take_at(live, pump) {
        return None;
    }
    let events = live.schedule.events;
    {
        let rep = live.replayer.as_mut().unwrap();
        match rep.peek() {
            Ok(Frame::Take { body, .. }) if wanted(&body.arrival()) => {}
            _ => return None,
        }
    }
    // A drop's `CLOSE` recorded before the take comes first.
    if live.replayer.as_ref().unwrap().closes.has_unmatched() {
        let own = super::super::stream(live);
        let mut objects: Vec<u64> = super::super::conns(|c| {
            c.values()
                .filter(|e| e.stream == own && !e.stand_in)
                .map(|e| e.ordinal)
                .collect()
        });
        objects.extend(live.takes.clients.values().copied());
        let created = live.objects.len() as u64;
        let rep = live.replayer.as_ref().unwrap();
        if rep
            .closes
            .unmatched_before(rep.taken + 1, created, &objects)
        {
            return None;
        }
    }
    let rep = live.replayer.as_mut().unwrap();
    let Ok(frame) = rep.next() else {
        unreachable!("the peeked TAKE")
    };
    live.schedule.last = events;
    Some(frame)
}

/// The wake due at this scheduler pump, if the stream's next frame is one:
/// the shared receive it wakes.
#[unsafe(export_name = "hirsel_rt_recording_shared_ready_due")]
#[expect(clippy::unreachable, reason = "due matched a shared-ready take")]
pub(crate) fn ready_due(group: Group) -> Option<(u64, Frame)> {
    if !group.due_before_turn() {
        return None;
    }
    replaying(Some(group), |live| {
        let frame = due(live, true, |a| matches!(a, Arrival::SharedReady(_)))?;
        let Frame::Take { body, .. } = &frame else {
            unreachable!()
        };
        let Arrival::SharedReady(set) = body.arrival() else {
            unreachable!()
        };
        Some((set, frame))
    })
    .flatten()
}

/// The take due at this in-operation take point, if the stream's next frame
/// is one of `set`: the socket's name and what it got. None is a take that
/// found nothing, which the recording did not write.
#[unsafe(export_name = "hirsel_rt_recording_shared_taken_due")]
#[expect(clippy::unreachable, reason = "due matched a shared-taken take")]
pub(crate) fn taken_due(group: Group, set: u64) -> Option<(u64, Piece, Frame)> {
    if !group.due_before_turn() {
        return None;
    }
    replaying(Some(group), |live| {
        let frame = due(
            live,
            false,
            |a| matches!(a, Arrival::SharedTaken(of, ..) if *of == set),
        )?;
        let Frame::Take { body, .. } = &frame else {
            unreachable!()
        };
        let Arrival::SharedTaken(_, key, taken) = body.arrival() else {
            unreachable!()
        };
        let piece = match taken {
            Taken::Bytes(bytes) => Piece::Bytes(bytes.to_vec()),
            Taken::Ended => Piece::Ended,
            Taken::Failed(errno) => Piece::Failed(errno),
        };
        Some((key, piece, frame))
    })
    .flatten()
}

/// A lent write half `key` of the shared receive `set` answered `sent`.
#[unsafe(export_name = "hirsel_rt_recording_shared_sent")]
pub(crate) fn sent(group: Option<Group>, set: u64, key: u64, sent: Sent) {
    recording(group, |live| {
        live.take(
            point(false),
            TakeBody::encode(&Arrival::SharedSent(set, key, sent)),
        );
    });
}

/// The answer due at this in-operation take point, if the stream's next
/// frame is one `wanted` of `set`: the half's name and what it got. None is a
/// send that would block or a wake that was not there, which the recording
/// did not write.
#[unsafe(export_name = "hirsel_rt_recording_shared_sent_due")]
#[expect(clippy::unreachable, reason = "due matched a shared-sent take")]
pub(crate) fn sent_due(
    group: Group,
    set: u64,
    wanted: fn(u64, Sent) -> bool,
) -> Option<(u64, Sent, Frame)> {
    if !group.due_before_turn() {
        return None;
    }
    replaying(Some(group), |live| {
        let frame = due(
            live,
            false,
            |a| matches!(a, Arrival::SharedSent(of, key, sent) if *of == set && wanted(*key, *sent)),
        )?;
        let Frame::Take { body, .. } = &frame else {
            unreachable!()
        };
        let Arrival::SharedSent(_, key, sent) = body.arrival() else {
            unreachable!()
        };
        Some((key, sent, frame))
    })
    .flatten()
}

/// End the replay `Diverged(Take)` for a shared receive's `TAKE` that could
/// not apply.
#[unsafe(export_name = "hirsel_rt_recording_shared_mismatch")]
pub(crate) fn mismatch(group: Group, frame: &Frame, why: &'static str) {
    super::refund_mismatch(group, frame, why);
}
