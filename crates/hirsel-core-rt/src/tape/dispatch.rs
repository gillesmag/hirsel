//! Tape-provider operations installed at first use.
use super::{
    Cell, Delivery, Inner, Live, Mode, Pending, REFUSED,
    arguments::{self, canonical},
    cell_of,
    close_replay::{is_close, ordered_close, replay_close},
    dir_calls, done, empty_buffer, generation_of, ordinal_of, pending,
    record_delivery::{record_delivery, record_out},
    refuse,
    replay_delivery::{ReadSpace, replay_out},
    request, schedule, secret, sink, source_handle, stream_wait, unix,
    verdict::IssueEvidence,
    waiting_io,
};
use hirsel_rt_host::{net::denial, provider::*};
use hirsel_rt_kernel::{
    provider::*,
    readiness,
    recording::{
        fault::{Fault, Mismatch},
        group::Group,
    },
    tasks,
};
use hirsel_tape_format::{self as format, Args, Frame, Status};
use std::ptr;

pub(super) trait Hooks: Sync {
    fn source(&self, cell: &Cell, handle: u64) -> Option<(Provider, u64)>;
    fn net_rules(&self, cell: &Cell, handle: u64) -> u64;
    fn exec_rules(
        &self,
        cell: &Cell,
        key: u64,
    ) -> Option<std::sync::Arc<hirsel_core_net::exec::ExecRules>>;
    fn narrow_exec(
        &self,
        cell: &'static Cell,
        parent: u64,
        inner: Option<u64>,
        rules: hirsel_core_net::exec::ExecRules,
    ) -> u64;
    fn narrow_net(&self, cell: &'static Cell, parent: u64, rules: u64) -> (u64, Group);
    unsafe fn issue(&self, cell: &Cell, request: *mut Request, token: u64) -> Step;
}

const ISSUE: unsafe extern "C" fn(*mut u8, *mut Request, u64) -> Step = issue;

#[unsafe(export_name = "hirsel_rt_recording_owns")]
pub(crate) fn owns(provider: &Provider) -> bool {
    ptr::fn_addr_eq(provider.issue, ISSUE)
}

/// The source of a substituted capability, present only during recording.
#[unsafe(export_name = "hirsel_rt_recording_source")]
pub(crate) fn source(provider: &Provider, handle: u64) -> Option<(Provider, u64)> {
    let cell = cell_of(provider.state);
    cell.hooks.source(cell, handle)
}

/// The source rules in Record or the inert snapshot (or its intersection)
/// in Replay. A CLI Net grant stays live through the run's cleanup.
#[unsafe(export_name = "hirsel_rt_recording_net_rules")]
pub(crate) fn net_rules(provider: &Provider, handle: u64) -> u64 {
    let cell = cell_of(provider.state);
    cell.hooks.net_rules(cell, handle)
}

#[unsafe(export_name = "hirsel_rt_recording_exec_rules")]
pub(crate) fn exec_rules(
    provider: &Provider,
    handle: u64,
) -> Option<std::sync::Arc<hirsel_core_net::exec::ExecRules>> {
    let cell = cell_of(provider.state);
    cell.hooks.exec_rules(cell, handle)
}

#[unsafe(export_name = "hirsel_rt_recording_narrow_exec")]
pub(crate) fn narrow_exec(
    provider: &Provider,
    parent: u64,
    inner: Option<u64>,
    rules: hirsel_core_net::exec::ExecRules,
) -> u64 {
    let cell = cell_of(provider.state);
    cell.hooks.narrow_exec(cell, parent, inner, rules)
}

/// Successful local narrowing assigns the child ordinal in commit order.
#[unsafe(export_name = "hirsel_rt_recording_narrow_net")]
pub(crate) fn narrow_net(provider: &Provider, parent: u64, rules: u64) -> (u64, Group) {
    let cell = cell_of(provider.state);
    cell.hooks.narrow_net(cell, parent, rules)
}

/// Also identifies tape providers without retaining their issue implementation.
#[inline(never)]
pub(super) unsafe extern "C" fn issue(state: *mut u8, request: *mut Request, token: u64) -> Step {
    let cell = cell_of(state);
    // SAFETY: the provider driver pins the request for the duration of the call.
    unsafe { cell.hooks.issue(cell, request, token) }
}

#[expect(
    clippy::unreachable,
    clippy::unwrap_used,
    reason = "a recording run holds its recorder"
)]
pub(super) unsafe fn issue_in(cell: &Cell, r: &mut Request, token: u64) -> Step {
    if r.operation == CLOSE_CALL {
        let Some(group) =
            tasks::provider_group().filter(|group| schedule::member(cell, group.generation))
        else {
            return done(Outcome::default());
        };
        let mut state = cell.lock();
        if state.generation == generation_of(r.handle)
            && let Some(live) = state.live.as_mut()
        {
            return dir_calls::close(live, r.handle, group);
        }
        return done(Outcome::default());
    }
    let h = r.handle;
    let close = is_close(r.operation)
        && !ordered_close(r)
        && !(r.operation == CLOSE && r.mode == hirsel_rt_host::udp_net::record::CLOSE_MODE);
    if !close && schedule::member(cell, generation_of(h)) {
        tasks::before_commit();
    }
    let key = r as *mut Request as usize;
    let mut s = cell.lock();
    if s.generation != generation_of(h) || s.live.is_none() {
        let orphan = matches!(r.operation, CLOSE | CLOSE_ENTRIES | RELEASE)
            .then(|| s.orphans.remove(&h))
            .flatten();
        drop(s);
        if let Some(inner) = orphan {
            // SAFETY: the inner file is still the run's; nothing records it.
            let _ = unsafe { sink(inner, request(r.operation, 0, 0, &[], empty_buffer())) };
        }
        refuse(Fault::Ended);
        return done(REFUSED);
    }
    let generation = s.generation;
    let live = s.live.as_mut().unwrap();
    if let Some(f) = live.fault {
        refuse(f);
        return done(REFUSED);
    }
    live.waiting.remove(&key);
    let ordinal = ordinal_of(h);
    let task = if close { 0 } else { schedule::task(cell) };
    // SAFETY: forwarded.
    let args = unsafe { canonical(r) };
    // Dropping a handle does not contribute a scheduling event.
    if !close {
        let position = live.schedule.events;
        live.commit(task, tasks::group_index);
        live.schedule.last = position;
    }
    if live.side.mode() == Mode::Replay {
        // SAFETY: output is written only into the request's spare carrier.
        let step = if close {
            replay_close(live, generation, ordinal as u64, r, &args)
        } else {
            unsafe { replay(live, generation, ordinal, r, &args, token) }
        };
        return match step {
            Ok(step) => step,
            Err(f) => {
                live.fault = Some(refuse(f));
                live.abort_replay(f, r.site);
                done(REFUSED)
            }
        };
    }
    let inner = secret::inline_sink(r.operation)
        .map(|provider| Inner {
            provider,
            handle: 0,
        })
        .unwrap_or_else(|| live.objects[ordinal - 1].inner.unwrap());
    let before = r.buffer.len;
    drop(s);
    // SAFETY: address operations pin their permission result through delivery.
    let denied = unsafe { denial(r) };
    let (step, call_payload) = if let Some(tag) = denied {
        (done(hirsel_rt_host::os_net::signal(tag)), None)
    } else if r.operation == PORT_NEXT {
        let (step, payload) = crate::provide::record_dir_next(&inner.provider, inner.handle, token);
        (step, Some(payload))
    } else {
        r.handle = unsafe { source_handle(r, inner) };
        // SAFETY: source callback, in the task, with its own handle.
        let step = unsafe { hirsel_rt_host::provider::issue(&inner.provider, r, token) };
        r.handle = h;
        (step, None)
    };
    let mut s = cell.lock();
    let live = s.live.as_mut().unwrap();
    let own = Frame::Issue {
        task,
        op: r.operation,
        object: ordinal as u64,
        args,
    };
    if step.kind == STEP_PENDING {
        if let Some(rec) = live.side.record() {
            let _ = rec.frame(&own);
        }
        if matches!(r.operation, SYNC | SYNC_DIR) {
            s.accepted.insert(key, inner);
        }
        let live = s.live.as_mut().unwrap();
        live.pending.insert(
            key,
            Pending {
                inner,
                task,
                before,
                port_next: (r.operation == PORT_NEXT).then_some(token),
            },
        );
        return step;
    }
    let mut outcome = step.outcome;
    if unsafe { secret::designation_delivery(r) }
        && outcome.error == IoError::OK
        && outcome.status == 0
    {
        // The new designation follows this delivery's tape position, even if
        // another unit installs its handle in the Secret table first.
        outcome.value = live.schedule.events + 1;
    }
    // SAFETY: the source completed this pinned request.
    let (mut out, answer, delivery) =
        unsafe { record_out(live, generation, r, before, inner, outcome) };
    if let Some(payload) = call_payload {
        out.payload = payload;
        let object = ordinal as u64;
        dir_calls::record_taken(live, object, inner, &out);
        let frame = Frame::Issue {
            task,
            op: PORT_NEXT,
            object,
            args: Args::Literal(vec![1]),
        };
        if let Some(rec) = live.side.record() {
            let _ = rec.frame(&frame);
        }
        live.write_input(Frame::Done { gap: 0, task, out });
        live.delivery(task);
        record_delivery(cell, &mut s, key, delivery);
        return done(answer);
    }
    let Frame::Issue {
        task,
        op,
        object,
        args,
    } = own
    else {
        unreachable!()
    };
    let frame = Frame::Op {
        task,
        op,
        object,
        args,
        out,
    };
    if let Some(rec) = live.side.record() {
        let _ = rec.frame(&frame);
    }
    if !close {
        live.schedule.events += 1;
    }
    if denied.is_none() {
        record_delivery(cell, &mut s, key, delivery);
    }
    done(answer)
}

/// Answer one issue from the next frame (section 4.2's issue check first).
unsafe fn replay(
    live: &mut Live,
    generation: u32,
    ordinal: usize,
    r: &mut Request,
    args: &Args,
    token: u64,
) -> Result<Step, Fault> {
    let task = schedule::task_from_live();
    let rep = live.side.replay().ok_or(Fault::Corrupt)?;
    let observed = IssueEvidence {
        task,
        op: r.operation,
        object: ordinal as u64,
        args,
    };
    let frame = rep.next().map_err(|fault| {
        if let Fault::Diverged(_) = fault {
            rep.note_next(format_args!("{observed}"));
        }
        fault
    })?;
    let immediate_next = matches!(&frame,
        Frame::Issue { op: PORT_NEXT, args: Args::Literal(mark), .. } if mark == &[1]
    );
    let mismatch = match &frame {
        Frame::Op {
            task: t,
            op,
            object,
            args: stored,
            ..
        }
        | Frame::Issue {
            task: t,
            op,
            object,
            args: stored,
        } => {
            if *t != task {
                Some(Mismatch::Schedule)
            } else if *op != r.operation {
                Some(Mismatch::Op)
            } else if *object != ordinal as u64 {
                Some(Mismatch::Object)
            } else if !immediate_next && !arguments::match_issue(*op, stored, args) {
                Some(Mismatch::Arg)
            } else {
                None
            }
        }
        Frame::Observe {
            task: expected,
            point: format::TakePoint::Operation,
            ..
        } if *expected == task => Some(Mismatch::Op),
        Frame::End { .. } | Frame::HelperEnd { .. } => Some(Mismatch::Extra),
        _ => Some(Mismatch::Schedule),
    };
    if let Some(kind) = mismatch {
        return Err(rep.compared(kind, &frame, format_args!("{observed}")));
    }
    let op = r.operation;
    let object = ordinal as u64;
    let recorded = match &frame {
        Frame::Op { args, .. } | Frame::Issue { args, .. } => args.recorded_spare(),
        _ => None,
    };
    if !matches!(op, CRED_FETCH | UDP_RECV | UDP_TRY_RECV) && recorded.is_some_and(|s| s[1] != 0) {
        return Err(Fault::Corrupt);
    }
    let space = ReadSpace::for_issue(recorded, args.recorded_spare(), rep.taken)?;
    if immediate_next {
        let frame = rep.next()?;
        let Frame::Done {
            gap,
            task: delivered,
            out,
        } = frame
        else {
            return Err(Fault::Corrupt);
        };
        if delivered != task || !live.schedule.at(gap) || out.status == Status::Aborted {
            return Err(Fault::Corrupt);
        }
        live.schedule.last = live.schedule.events;
        live.delivery(task);
        // SAFETY: forwarded; the carrier is owned by replay.
        return unsafe { replay_out(live, generation, op, object, r, out, space).map(done) };
    }
    let Frame::Op { out, .. } = frame else {
        if let Some(space) = space {
            rep.pending_reads.insert(r as *mut Request as usize, space);
        }
        if secret::inline_sink(op).is_some()
            || matches!(op, EXEC_SPAWN | EXEC_SIGNAL | EXEC_RESIZE)
            || (unix_operation(op) && !unix::can_park(op))
            || (udp_operation(op) && !matches!(op, UDP_RECV | UDP_TRY_RECV | UDP_SEND))
            || (op == CLOSE
                && matches!(
                    r.mode,
                    hirsel_rt_host::exec_runtime::PROC_CLOSE | 0x40
                        ..=0x42 | hirsel_rt_host::udp_net::record::CLOSE_MODE
                ))
        {
            return Err(Fault::Corrupt);
        }
        // Without a scheduler nothing else readies a replayed helper, and
        // nothing else runs before its completion. Ready it only when its
        // recorded Done comes next, as `complete` will accept; any other
        // frame is the divergence `complete` would report.
        let parks = matches!(
            op,
            SYNC | SYNC_DIR | RESOLVE | CRED_FETCH | UDP_RECV | UDP_TRY_RECV | UDP_SEND
        );
        if (parks || stream_wait(op) || unix::can_park(op)) && !tasks::has_provider_task() {
            if !matches!(rep.peek()?, Frame::Done { gap, task: t, .. }
                if *t == task && live.schedule.last.checked_add(*gap) == Some(live.schedule.events))
            {
                rep.note_next(format_args!(
                    "DONE task={task} event={}",
                    live.schedule.events
                ));
                return Err(rep.diverged(Mismatch::Schedule));
            }
            readiness::hirsel_core_ready(token);
        }
        return Ok(pending());
    };
    live.schedule.events += 1;
    // SAFETY: replay's checked payload fits the caller's pinned carrier.
    unsafe { replay_out(live, generation, op, object, r, out, space).map(done) }
}

pub(super) unsafe extern "C" fn resume(state: *mut u8, r: *mut Request, token: u64) -> Step {
    // SAFETY: scheduler pins the operation and calls outside any task.
    unsafe { complete(state, r, token, None) }
}
pub(super) unsafe extern "C" fn abort(
    state: *mut u8,
    r: *mut Request,
    token: u64,
    why: u8,
) -> Outcome {
    // SAFETY: scheduler pins the operation and calls outside any task.
    unsafe { complete(state, r, token, Some(why)).outcome }
}
#[expect(
    clippy::unwrap_used,
    reason = "a replaying run holds its replayer and the peeked frame"
)]
unsafe fn complete(state: *mut u8, r: *mut Request, token: u64, why: Option<u8>) -> Step {
    let cell = cell_of(state);
    let key = r as usize;
    let mut s = cell.lock();
    // SAFETY: the scheduler pins the request throughout the callback.
    let current = s.generation == generation_of(unsafe { (*r).handle });
    if let Some(&inner) = s.accepted.get(&key)
        && !(current && s.live.as_ref().is_some_and(|live| live.fault.is_none()))
    {
        // A sync the inner provider accepted before the fault or the end:
        // wait for its result, deliver it to the inner provider, and refuse.
        let fault = s
            .live
            .as_ref()
            .filter(|_| current)
            .and_then(|live| live.fault)
            .unwrap_or(Fault::Ended);
        drop(s);
        debug_assert!(why.is_none(), "an issued sync is never aborted");
        // SAFETY: forward with the pinned inner provider's own handle.
        let step = unsafe {
            let h = (*r).handle;
            (*r).handle = source_handle(&*r, inner);
            let step = (inner.provider.resume)(inner.provider.state, r, token);
            (*r).handle = h;
            step
        };
        if step.kind == STEP_PENDING {
            return step;
        }
        let mut s = cell.lock();
        s.accepted.remove(&key);
        if let Some(live) = s.live.as_mut().filter(|_| current) {
            live.pending.remove(&key);
        }
        record_delivery(
            cell,
            &mut s,
            key,
            Delivery {
                inner,
                outcome: step.outcome,
                created: None,
                refused: true,
            },
        );
        refuse(fault);
        return done(REFUSED);
    }
    if !current {
        refuse(Fault::Ended);
        return done(REFUSED);
    }
    let generation = s.generation;
    let Some(live) = s.live.as_mut() else {
        return done(REFUSED);
    };
    if let Some(f) = live.fault {
        let pending = live.pending.remove(&key);
        drop(s);
        if let Some(Pending {
            inner,
            port_next: Some(token),
            ..
        }) = pending
        {
            crate::provide::retire_dir_next(inner.provider, inner.handle, token);
        }
        refuse(f);
        return done(REFUSED);
    }
    if live.side.mode() == Mode::Replay {
        let Some(rep) = live.side.replay() else {
            return done(REFUSED);
        };
        let frame = rep.next();
        let result = match frame {
            Ok(Frame::Done { gap, task, out })
                if task == schedule::task(cell)
                    && (unsafe { (*r).operation } != PORT_NEXT
                        || (out.status == Status::Aborted) == (why == Some(ABORT_CANCEL)))
                    && live.schedule.last.checked_add(gap) == Some(live.schedule.events) =>
            {
                let space = rep.pending_reads.remove(&key);
                live.schedule.last = live.schedule.events;
                live.delivery(task);
                // SAFETY: external payload is checked before copying.
                unsafe {
                    replay_out(
                        live,
                        generation,
                        (*r).operation,
                        ordinal_of((*r).handle) as u64,
                        &mut *r,
                        out,
                        space,
                    )
                }
            }
            Ok(frame) => Err(rep.compared(
                Mismatch::Schedule,
                &frame,
                format_args!(
                    "DONE task={} event={}",
                    schedule::task(cell),
                    live.schedule.events
                ),
            )),
            Err(_) => Err(rep.diverged(Mismatch::Schedule)),
        };
        return match result {
            Ok(o) => done(o),
            Err(f) => {
                live.fault = Some(refuse(f));
                live.abort_replay(f, unsafe { (*r).site });
                done(REFUSED)
            }
        };
    }
    let p = live.pending.get(&key).unwrap().inner;
    drop(s);
    // SAFETY: forward with the pinned inner provider's own handle.
    let (step, call_payload) = unsafe {
        let h = (*r).handle;
        (*r).handle = source_handle(&*r, p);
        let source = match why {
            Some(why) => (
                done((p.provider.abort)(p.provider.state, r, token, why)),
                None,
            ),
            None if (*r).operation == PORT_NEXT => {
                let (step, payload) =
                    crate::provide::record_dir_next(&p.provider, (*r).handle, token);
                (step, Some(payload))
            }
            None => ((p.provider.resume)(p.provider.state, r, token), None),
        };
        (*r).handle = h;
        source
    };
    if step.kind == STEP_PENDING {
        return step;
    }
    let mut s = cell.lock();
    s.accepted.remove(&key);
    let live = s.live.as_mut().unwrap();
    let pending = live.pending.remove(&key).unwrap();
    // SAFETY: completed request is still pinned by the scheduler.
    let (mut out, answer, delivery) = unsafe {
        record_out(
            live,
            generation,
            &*r,
            pending.before,
            pending.inner,
            step.outcome,
        )
    };
    if let Some(payload) = call_payload {
        out.payload = payload;
        dir_calls::record_taken(
            live,
            ordinal_of(unsafe { (*r).handle }) as u64,
            pending.inner,
            &out,
        );
    }
    let ordinal = ordinal_of(unsafe { (*r).handle });
    if live.takes.dir_objects.contains(&ordinal) {
        // A reply already committed wins an abort. A withdrawn local or
        // cross-Unit Dir caller instead observes cancellation on delivery.
        if step.outcome.status == Outcome::CANCELLED.status {
            out.status = Status::Aborted;
        }
    } else if let Some(why) = why
        && !waiting_io(unsafe { (*r).operation })
    {
        out.status = if why == ABORT_CANCEL {
            Status::Aborted
        } else {
            Status::TimedOut
        };
    }
    live.write_input(Frame::Done {
        gap: 0,
        task: pending.task,
        out,
    });
    live.delivery(pending.task);
    record_delivery(cell, &mut s, key, delivery);
    done(answer)
}
