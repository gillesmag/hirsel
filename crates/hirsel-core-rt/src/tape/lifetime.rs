//! Opening and ending tape runs.
use super::{
    Cell, Expect, FREE, Inner, Live, Mode, OpenError, Recorder, Refusal, ReplayInput, Replayer,
    Sink, Startup, Tape, TapeInput, cell, close_replay::Closes, file::ProviderFile, format, handle,
    helper, helper_replay, reader::FrameReader, replay_delivery, schedule, units, writer,
};
use hirsel_rt_kernel::{
    provider::{IoError, Provider},
    recording::fault::{Divergence, Fault, Mismatch},
    run_stop::stop_static,
    tasks,
};
use hirsel_tape_format::{BLOCK_CHECK, BLOCK_HEAD, Encoder, Ending, Frame, Header};
use std::collections::BTreeMap;

pub(super) enum Seal<'a> {
    Unsealed,
    Explicit(&'a Ending),
    Deadlock,
}

impl Tape {
    /// Open a recording file at `name` in the Dir `dir` (its provider and
    /// handle), as the code whose revision is `revision`: the launcher passes
    /// the entry object's `hirsel_code_revision`, the entry's code revision.
    /// Record creates the file (CreateNew) and writes block 0 from `header`;
    /// Replay reads it and refuses, in this order, a changed identity,
    /// revision (unless `expect.across`), argument (when `expect` passes
    /// one), or limit or charge policy. `header.revision` is not the
    /// caller's: open fills it from `revision`.
    /// Returns the tape and the stored argument.
    /// # Safety
    /// Called in a task of the run that owns `dir`'s provider.
    pub unsafe fn open(
        revision: [u8; 32],
        dir: (Provider, u64),
        name: &[u8],
        mode: Mode,
        header: &Header,
        expect: &Expect,
    ) -> Result<(Tape, Vec<u8>), OpenError> {
        // SAFETY: forwarded tape directory contract.
        let dir = Inner {
            provider: dir.0,
            handle: dir.1,
        };
        let input = match mode {
            Mode::Record => TapeInput::Record { dir, name, header },
            Mode::Replay => TapeInput::Replay(unsafe { ReplayInput::open(dir, name)? }),
        };
        let (tape, stored) = unsafe { Self::open_with_startup(revision, input, expect)? };
        tasks::attach_tape(tape.group());
        Ok((tape, stored.arg))
    }

    #[expect(clippy::expect_used, reason = "an indexed stream")]
    pub(super) unsafe fn open_with_startup(
        revision: [u8; 32],
        input: TapeInput<'_>,
        expect: &Expect,
    ) -> Result<(Tape, Startup), OpenError> {
        let mut differs = false;
        let (live, startup) = match input {
            TapeInput::Record { dir, name, header } => {
                if !matches!(
                    header.chooser,
                    format::CHOOSER_FIFO | format::CHOOSER_COMMIT
                ) {
                    return Err(OpenError::Unreadable(Fault::Corrupt));
                }
                let buffer = header
                    .encode(revision)
                    .map_err(|_| OpenError::Refused(Refusal::HeaderTooLarge))?;
                // SAFETY: forwarded.
                let mut file =
                    unsafe { ProviderFile::open(dir, 3, name) }.map_err(OpenError::Io)?;
                // SAFETY: the file is open in this run's provider.
                let sink = match unsafe {
                    hirsel_rt_host::os::duplicate_file(&dir.provider, file.handle())
                } {
                    Some(fd) => {
                        file.close().map_err(OpenError::Io)?;
                        Sink::Writer(writer::Stream::new(fd))
                    }
                    None => Sink::Provider(file),
                };
                let mut recorder = Recorder {
                    sink,
                    stream: 0,
                    spawns: 0,
                    truncated: false,
                    tape_id: header.tape_id,
                    encoder: Encoder::default(),
                    buffer: {
                        let mut b = Recorder::fresh(Vec::with_capacity(
                            BLOCK_HEAD + buffer.len() + BLOCK_CHECK,
                        ));
                        b.extend_from_slice(&buffer);
                        b
                    },
                    seq: 0,
                    chooses: [None, None],
                    repeat: 0,
                    frames: 0,
                    written_frames: 0,
                    failed: None,
                };
                recorder.close(0).map_err(OpenError::Io)?;
                let live = Live {
                    tape_id: header.tape_id,
                    waiting: BTreeMap::new(),
                    pending: BTreeMap::new(),
                    schedule: schedule::Schedule::new(header.chooser),
                    mode: Mode::Record,
                    fault: None,
                    replay_abort: None,
                    objects: vec![],
                    replay_net_rules: BTreeMap::new(),
                    takes: units::Takes::default(),
                    exec_rules: BTreeMap::new(),
                    typed_resources: BTreeMap::new(),
                    udp_retirements: BTreeMap::new(),
                    clocks: BTreeMap::new(),
                    grants: BTreeMap::new(),
                    sockets: BTreeMap::new(),
                    recorder: Some(recorder),
                    replayer: None,
                };
                (
                    live,
                    Startup {
                        arg: header.arg.clone(),
                        net_rules: vec![],
                        secret_grants: vec![],
                        cred_grants: vec![],
                        env: None,
                    },
                )
            }
            TapeInput::Replay(replay) => {
                // `--unit` naming a helper replays that helper alone, and
                // the root's stream is not opened (`run::invoke`).
                let (stream, unit) = (0, String::from("root"));
                replay.admit(revision, expect)?;
                let ReplayInput {
                    source,
                    mut index,
                    streams,
                    stored,
                    origin,
                    unit: alone,
                } = replay;
                let blocks = index.take(stream).expect("an indexed stream");
                differs = stored.revision != revision;
                let live = Live {
                    tape_id: stored.tape_id,
                    waiting: BTreeMap::new(),
                    pending: BTreeMap::new(),
                    schedule: schedule::Schedule::new(stored.chooser),
                    mode: Mode::Replay,
                    fault: None,
                    replay_abort: None,
                    objects: vec![],
                    replay_net_rules: BTreeMap::new(),
                    takes: units::Takes::default(),
                    exec_rules: BTreeMap::new(),
                    typed_resources: BTreeMap::new(),
                    udp_retirements: BTreeMap::new(),
                    clocks: BTreeMap::new(),
                    grants: BTreeMap::new(),
                    sockets: BTreeMap::new(),
                    recorder: None,
                    replayer: Some(Replayer {
                        reader: FrameReader::open(source, blocks).map_err(OpenError::Unreadable)?,
                        closes: Closes::new(origin, stored.tape_id, stream),
                        lookahead: None,
                        taken: 0,
                        comparison: None,
                        pending_reads: BTreeMap::new(),
                        stream,
                        unit,
                        streams,
                        alone: alone.is_some(),
                        spawns: 0,
                    }),
                };
                (
                    live,
                    Startup {
                        arg: stored.arg,
                        net_rules: stored.net_rules,
                        secret_grants: stored.secret_grants,
                        cred_grants: stored.cred_grants,
                        env: stored.env,
                    },
                )
            }
        };
        let cell = cell();
        let mut s = cell.lock();
        let Some(generation) = s.generation.checked_add(1) else {
            drop(s);
            stop_static(b"TapeSlots");
        };
        cell.set_panic_stream(generation, &live);
        (s.generation, s.live) = (generation, Some(live));
        drop(s);
        Ok((
            Tape {
                cell,
                generation,
                differs,
                drop_unsealed: |tape| {
                    let _ = tape.finish(Seal::Unsealed);
                },
            },
            startup,
        ))
    }

    /// `tape.end`: Record writes the END block with the domain's outcome
    /// `ending`; Replay requires END next, with that outcome (else
    /// `Diverged(Outcome)` at the END frame), and nothing after it. Either
    /// way the tape's handles end here.
    pub fn end(self, ending: &Ending) -> Result<(), Fault> {
        tasks::before_tape_frame(self.group(), true);
        let result = self.finish(Seal::Explicit(ending));
        std::mem::forget(self);
        match result {
            Ok(None) => Ok(()),
            Ok(Some((_, e))) => Err(Fault::Io(e)),
            Err(f) => Err(f),
        }
    }
    pub(crate) fn end_with_truncation(
        self,
        ending: &Ending,
    ) -> Result<Option<(u64, IoError)>, Fault> {
        tasks::before_tape_frame(self.group(), true);
        let result = self.finish(Seal::Explicit(ending));
        std::mem::forget(self);
        result
    }
    fn finish(&self, seal: Seal<'_>) -> Result<Option<(u64, IoError)>, Fault> {
        tasks::detach_tape(self.group());
        finish(self.cell, self.generation, seal)
    }
}

#[expect(clippy::unwrap_used, reason = "an armed tape holds its live state")]
pub(super) fn finish(
    cell: &'static Cell,
    expected_generation: u32,
    seal: Seal<'_>,
) -> Result<Option<(u64, IoError)>, Fault> {
    let mut s = cell.lock();
    if s.generation != expected_generation {
        return Err(Fault::Ended);
    }
    let (generation, mut live) = (s.generation, s.live.take().unwrap());
    let Some(next) = generation.checked_add(1) else {
        drop(s);
        stop_static(b"TapeSlots");
    };
    s.generation = next;
    for (i, o) in live.objects.iter().enumerate() {
        if let (true, Some(inner)) = (o.open_resource, o.inner) {
            s.orphans.insert(handle(generation, i + 1), inner);
        }
    }
    drop(s);
    for pending in live.pending.values() {
        if let Some(token) = pending.port_next {
            crate::provide::retire_dir_next(pending.inner.provider, pending.inner.handle, token);
        }
    }
    let deadlock = matches!(seal, Seal::Deadlock).then(|| Ending::deadlock(live.schedule.events));
    let end = match seal {
        Seal::Unsealed => None,
        Seal::Explicit(ending) => Some(ending),
        Seal::Deadlock => deadlock.as_ref(),
    };
    let mut result = live.fault.map_or(Ok(()), Err);
    if matches!(seal, Seal::Explicit(_))
        && result.is_ok()
        && (!live.waiting.is_empty()
            || !live.pending.is_empty()
            || live
                .replayer
                .as_ref()
                .is_some_and(|rep| !rep.pending_reads.is_empty()))
    {
        result = Err(Fault::Diverged(Divergence {
            at: live.replayer.as_ref().map_or(1, |r| r.taken + 1),
            kind: Mismatch::Schedule,
        }));
    }
    let mut truncated = None;
    if let Some(rec) = live.recorder.as_mut() {
        if !rec.truncated && rec.failed.is_none() {
            let gap = live.schedule.events - live.schedule.last;
            if rec.stream != 0 && deadlock.is_some() {
                let _ = rec.frame(&helper::deadlock(gap, live.schedule.events));
            } else if let Some(e) = end {
                let _ = rec.frame(&Frame::End {
                    gap,
                    ending: e.clone(),
                });
            } else if !rec.empty() {
                let _ = rec.close(0);
            }
        }
        let closed = rec.sink.close();
        if rec.failed.is_none()
            && let Err(e) = closed
        {
            rec.failed = Some((rec.written_frames, e));
        }
        truncated = rec.failed;
    }
    let helper = live.replayer.as_ref().is_some_and(|rep| rep.stream != 0);
    if let (Some(_), Ok(()), Some(rep), true) = (&deadlock, result, live.replayer.as_mut(), helper)
    {
        // A helper's stream ends with its own END: kind 3 for a deadlock.
        let gap = live.schedule.events - live.schedule.last;
        result = helper_replay::ended(rep, &helper::deadlock(gap, live.schedule.events));
    }
    if let (Some(ending), Ok(()), Some(rep), false) = (end, result, live.replayer.as_mut(), helper)
    {
        result = match rep.next() {
            Ok(ref frame @ Frame::End { gap, .. }) if !live.schedule.at(gap) => Err(rep.compared(
                Mismatch::Schedule,
                frame,
                format_args!("END gap={}", live.schedule.events - live.schedule.last),
            )),
            Ok(ref frame @ Frame::End { ending: ref e, .. }) if e != ending => {
                let kind = if deadlock.is_some() {
                    Mismatch::Schedule
                } else {
                    Mismatch::Outcome
                };
                Err(rep.compared(
                    kind,
                    frame,
                    format_args!(
                        "END outcome_kind={} charge={} (payload redacted)",
                        ending.kind, ending.charge
                    ),
                ))
            }
            Ok(Frame::End { .. }) => rep.closes.finish().and_then(|()| {
                rep.reader.next(rep.taken + 1).map_or_else(
                    |f| match f {
                        Fault::Diverged(Divergence {
                            kind: Mismatch::Extra,
                            ..
                        }) => Ok(()),
                        f => Err(f),
                    },
                    |_| Err(Fault::Corrupt),
                )
            }),
            Ok(frame) => {
                let kind = if deadlock.is_some()
                    || matches!(
                        frame,
                        Frame::Wake { .. }
                            | Frame::Turn { .. }
                            | Frame::Cancel { .. }
                            | Frame::Retired { .. }
                            | Frame::Done { .. }
                            | Frame::Choose { .. }
                            | Frame::Wait { .. }
                    ) {
                    Mismatch::Schedule
                } else {
                    Mismatch::Extra
                };
                Err(rep.compared(
                    kind,
                    &frame,
                    format_args!("END outcome_kind={}", ending.kind),
                ))
            }
            Err(f) => Err(f),
        };
    }
    if let Some(rep) = live.replayer.as_mut() {
        let closed = rep.reader.source.close().map_err(Fault::Io);
        result = result.and(closed);
    }
    if let Err(f) = result {
        live.abort_replay(f, 0);
    } else if helper && deadlock.is_some() {
        units::verdicts::ended(live.unit(), None);
    } else if !helper && end.is_some() {
        live.conclude_sealed();
    }
    if !helper && deadlock.is_some() && result.is_ok() && live.replay_abort.is_some() {
        replay_delivery::outputs::finish(0);
        crate::coverage::exiting(0);
        // SAFETY: launcher replay sealed cleanly.
        unsafe { libc::_exit(0) };
    }
    FREE.with_borrow_mut(|f| f.push(cell));
    result.map(|()| truncated)
}
impl Drop for Tape {
    fn drop(&mut self) {
        (self.drop_unsealed)(self);
    }
}
