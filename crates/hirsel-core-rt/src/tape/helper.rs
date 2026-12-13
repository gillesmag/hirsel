//! A helper unit's recording (docs/recording.md, "Unit recordings", slice
//! U2). Each helper that a recorded unit spawns gets its own cell and its own
//! recorder, writing its own stream of the recording's file: the header block
//! with its parent's stream number, its spawn index and its entry, then the
//! frames of its own operations, then its `END`.
//!
//! A capability its entry holds is designated again on its cell, so the
//! helper's operations on it reach its own stream and never its parent's.
//! An entry holding an unsupported value (a handle other than a
//! capability, a closure, a capability without a snapshot) gives the helper
//! a stream truncated at 0 and the reason in the launcher's report.
use super::{
    lifetime::{Seal, finish},
    *,
};
use hirsel_core_layout::cross::{
    CAPABILITY, CLIENT, FUNCTION, MEDIA, POSTED_PUBLISHER, POSTED_READER, SECRET, SHARED, SOCKET,
};
use hirsel_rt_host::host_file;

#[path = "helper_value.rs"]
mod value_codec;
use hirsel_rt_kernel::unit::spawn::SpawnEntry;
use hirsel_rt_kernel::{
    cause::{CANCELLED, CAPACITY, Cause, FAIL},
    recording::group::Group,
    unit::cross::Cross,
};
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
pub(super) use value_codec::{capability_words, value, walk_shared_nested_handles};

/// Stream numbers: unique in the process, so in each recording's file.
static NEXT_STREAM: AtomicU32 = AtomicU32::new(1);

fn next_stream() -> u32 {
    let s = NEXT_STREAM.fetch_add(1, Relaxed);
    if s == 0 || s == format::BLOB_STREAM {
        hirsel_rt_kernel::run_stop::stop_static(b"TapeSlots");
    }
    s
}

/// A helper's recording: its tape group, and its own designation of each
/// capability word its entry holds. A helper whose stream is cut at its
/// entry has no group: each capability word designates the source the
/// recording substituted, so the helper runs as it would unrecorded.
pub(crate) struct Helper {
    group: Option<Group>,
    /// The stream number its parent's `UNIT_SPAWN` delivers, cut or not.
    stream: u32,
    /// The parts of its `UNIT_SPAWN` arguments, one after another: the code
    /// descriptor, `n` and `x` in canonical form. None when its entry is cut.
    spawn_args: Option<Vec<u8>>,
    grants: Vec<units::item_grants::Designation>,
    sources: Vec<(u64, Box<Provider>, u64)>,
    blobs: Option<writer::BlobHandle>,
    /// True for a native-reaching opaque helper (`Side::Opaque`): carries a
    /// lightweight group for crossing metadata without taping its own ops.
    opaque: bool,
}

impl Helper {
    /// A helper replaying its own stream on `group`'s cell: the entry's
    /// capabilities are already designated there, by words of the run.
    pub(super) fn replaying(group: Group, stream: u32) -> Self {
        Self {
            group: Some(group),
            stream,
            spawn_args: None,
            grants: vec![],
            sources: vec![],
            blobs: None,
            opaque: false,
        }
    }

    fn record_spawn(&self, key: usize) {
        super::units::spawn(
            hirsel_rt_kernel::tasks::running::current_group(),
            key,
            self.stream,
            self.spawn_args.as_deref(),
        );
    }

    /// The helper's taped sockets: carriers of its own stream's objects, as
    /// the root's are of its stream's. None when its stream is cut or opaque.
    fn net_tape(&self) -> Option<hirsel_rt_host::net::SocketTape> {
        (!self.opaque).then_some(self.group).flatten().map(|g| {
            hirsel_rt_host::net::SocketTape::new(g.cell().provider, handle(g.generation, 0))
        })
    }

    fn secret_tape(&self) -> Option<hirsel_rt_host::secret::sink::MacTape> {
        (!self.opaque).then_some(self.group).flatten().map(|g| {
            hirsel_rt_host::secret::sink::MacTape::new(g.cell().provider, handle(g.generation, 0))
        })
    }

    /// Designate the entry's capabilities in the helper's registry: on its
    /// cell, or on their sources when its stream is cut.
    fn designate(&self, registry: &mut host_file::Registry) {
        if let Some(group) = self.group {
            for d in &self.grants {
                d.apply(&group.cell().provider, registry);
            }
        }
        for (word, provider, handle) in &self.sources {
            registry.designate_in_unit(*word, &**provider, *handle);
        }
    }

    /// Write the helper's `END` as `join` delivers it: its result, or its
    /// causes. Its scheduler has stopped, so no other frame follows. Returns
    /// the outcome for the parent's end `TAKE`, or why it has none. The
    /// result's capabilities and `Secret` words resolve through `context`, the
    /// helper's, and its registry. `residual` is its step grant's unused
    /// part (MEM-30), which the owner's take carries back to the donor,
    /// `charge` what its limit holds before the owner takes its survivors
    /// over, which replay compares, and `run_grants` what the owner keeps
    /// charged through its own end, which the owner's take carries.
    /// # Safety
    /// `result` holds an initialized `R` of `bytes` bytes, with `owners`,
    /// when `failed` is false; `context` and its host files are live.
    unsafe fn end(
        &self,
        failed: bool,
        causes: &[&Cause],
        result: *const u8,
        bytes: u64,
        owners: &[[u64; 4]],
        context: *const hirsel_rt_kernel::Context,
        sockets: Option<&CrossingSockets>,
        (residual, charge, run_grants): (u64, u64, u64),
    ) -> Result<EndTake, &'static str> {
        let mut handles = Vec::new();
        let mut grants = Vec::new();
        if !failed {
            let r = Cross {
                bytes,
                owners: owners.as_ptr(),
                count: owners.len() as u64,
                at: 0,
                len: bytes,
            };
            // SAFETY: forwarded.
            let words = unsafe { capability_words(result, &r, None) };
            if !words.is_empty() {
                // SAFETY: by the contract.
                grants = unsafe {
                    units::item_grants::resolve(
                        context,
                        &(*host_file::files(context)).registry,
                        &words,
                    )
                };
            }
        }
        let mut locked = self.group.map(|g| (g, g.cell().lock()));
        let written = if failed {
            Ok(None)
        } else {
            let r = Cross {
                bytes,
                owners: owners.as_ptr(),
                count: owners.len() as u64,
                at: 0,
                len: bytes,
            };
            let mut live_opt = locked
                .as_mut()
                .and_then(|(g, s)| (s.generation == g.generation).then(|| s.live.as_mut()))
                .flatten();
            // The END leaves out the ordinals. The owner's take gives each
            // handle its ordinal there.
            let mut handle = |kind, word: u64| {
                handles.push((kind, word));
                match kind {
                    CLIENT => units::client_snapshot(word, 0),
                    SHARED => {
                        let (hs, ho, digest) = match live_opt.as_deref_mut() {
                            Some(live) if live.side.mode() == Mode::Replay => {
                                let mut sink = units::SharedSink::Replay(live);
                                units::ensure_shared_blob(word, &grants, &mut sink)?
                            }
                            Some(live) => {
                                let mut sink = units::SharedSink::Live {
                                    live,
                                    handle: self.blobs.as_ref(),
                                };
                                units::ensure_shared_blob(word, &grants, &mut sink)?
                            }
                            None => {
                                let mut sink = units::SharedSink::Handle(self.blobs.as_ref());
                                units::ensure_shared_blob(word, &grants, &mut sink)?
                            }
                        };
                        let mut nested_count = 0usize;
                        // SAFETY: a live holder pins its node and nested handles.
                        unsafe {
                            walk_shared_nested_handles(word, &mut |nk, nw| {
                                handles.push((nk, nw));
                                nested_count += 1;
                                Ok(())
                            })?;
                        }
                        Ok(units::encode_shared_snapshot(
                            0,
                            hs,
                            ho,
                            &digest,
                            &vec![0u64; nested_count],
                        ))
                    }
                    // SAFETY: the initialized result uniquely holds this media word.
                    MEDIA => unsafe { hirsel_rt_host::media::snapshot(word, None) },
                    SOCKET => units::crossing::sent(sockets, word, Some(0)),
                    POSTED_PUBLISHER => units::posted_snapshot(live_opt.as_deref(), word, 0, true),
                    POSTED_READER => units::posted_snapshot(live_opt.as_deref(), word, 0, false),
                    _ => units::item_grants::sent(&grants, kind, word),
                }
            };
            // SAFETY: forwarded.
            unsafe { value(result, &r, None, &mut handle) }.map(Some)
        };
        // The END holds the result in canonical form, or the causes.
        let body = written.and_then(|written| {
            let canonical;
            let outcome = match &written {
                Some(w) => {
                    canonical = format::Value::decode(w).map_err(|_| NO_CAUSE)?.canonical();
                    let value = format::CanonicalValue::decode(&canonical).map_err(|_| NO_CAUSE)?;
                    HelperOutcome::Returned(value)
                }
                None if causes.is_empty() => return Err(NO_CAUSE),
                None => {
                    let wire = causes.iter().map(|c| wire_cause(c)).collect();
                    if causes[0].kind() == CANCELLED {
                        HelperOutcome::Cancelled(wire)
                    } else {
                        HelperOutcome::Failed(wire)
                    }
                }
            };
            Ok((HelperEnding::encode(&outcome, residual, charge), written))
        });
        let take = |ending, written| EndTake {
            ending,
            run_grants,
            written,
            handles,
            grants,
            sockets: sockets.cloned(),
        };
        let Some((group, mut state)) = locked else {
            return body.map(|(ending, written)| take(ending, written));
        };
        if state.generation != group.generation {
            return body.map(|(ending, written)| take(ending, written));
        }
        let Some(live) = state.live.as_mut() else {
            return body.map(|(ending, written)| take(ending, written));
        };
        if live.side.mode() == Mode::Replay {
            // The helper's replay ends at its `END`: the outcome it reached is
            // the recorded one, and its stream holds nothing after it.
            let out = match body {
                Ok((ending, written)) => {
                    let gap = live.schedule.events - live.schedule.last;
                    let frame = Frame::HelperEnd {
                        gap,
                        ending: ending.clone(),
                    };
                    let ended = if live.takes.posted_replay_run.is_some() {
                        Err(Fault::Diverged(Divergence {
                            at: live.side.replay_ref().map_or(1, |r| r.taken + 1),
                            kind: Mismatch::Schedule,
                        }))
                    } else {
                        match live.side.replay() {
                            Some(rep) => super::helper_replay::ended(rep, &frame),
                            None => Err(Fault::Corrupt),
                        }
                    };
                    match ended {
                        Ok(()) => Ok(take(ending, written)),
                        Err(fault) => {
                            live.fault = Some(refuse(fault));
                            live.abort_replay(fault, 0);
                            Err(DIVERGED)
                        }
                    }
                }
                Err(why) => {
                    live.refuse_replay(why);
                    Err(why)
                }
            };
            let (unit, launcher) = (live.unit().to_owned(), live.replay_abort.is_some());
            drop(state);
            let _ = finish(group.cell(), group.generation, Seal::Unsealed);
            if launcher && out.is_ok() {
                units::verdicts::ended(&unit, None);
            }
            return out;
        }
        if live.opaque() {
            drop(state);
            let _ = finish(group.cell(), group.generation, Seal::Unsealed);
            return body.map(|(ending, written)| take(ending, written));
        }
        let Some(rec) = live.side.record() else {
            return body.map(|(ending, written)| take(ending, written));
        };
        let out = match body {
            Ok((ending, written)) => {
                let gap = live.schedule.events - live.schedule.last;
                live.schedule.last = live.schedule.events;
                let _ = rec.frame(&Frame::HelperEnd {
                    gap,
                    ending: ending.clone(),
                });
                Ok(take(ending, written))
            }
            Err(why) => {
                rec.cut(why);
                Err(why)
            }
        };
        drop(state);
        let _ = finish(group.cell(), group.generation, Seal::Unsealed);
        out
    }
}

const NO_CAUSE: &str = "the helper failed without a cause its END can carry";
const DIVERGED: &str = "the helper's replay diverged at its END";

impl hirsel_rt_kernel::recording::units::Helper for Helper {
    fn group(&self) -> Option<Group> {
        self.group
    }

    fn record_spawn(&self, key: usize) {
        Helper::record_spawn(self, key);
    }

    unsafe fn bind_files(&self, files: *mut hirsel_rt_reactor::Sockets) {
        let files = host_file::Files::from_handle(files);
        // SAFETY: by the contract.
        unsafe {
            self.designate(&mut (*files).registry);
            (*files).net_tape = self.net_tape();
            (*files).secret_mac_tape = self.secret_tape();
            units::replay::install_arrived_sockets(self.group, files);
        }
    }

    unsafe fn end(
        &self,
        failed: bool,
        causes: &[&Cause],
        result: *const u8,
        bytes: u64,
        owners: &[[u64; 4]],
        context: *const hirsel_rt_kernel::Context,
        sockets: Option<&CrossingSockets>,
        accounts: (u64, u64, u64),
    ) -> Result<hirsel_rt_kernel::recording::units::EndTake, &'static str> {
        // SAFETY: by the contract.
        unsafe {
            Helper::end(
                self, failed, causes, result, bytes, owners, context, sockets, accounts,
            )
        }
        .map(|end| hirsel_rt_kernel::recording::units::EndTake(Box::new(end)))
    }
}

/// A helper's outcome as its owner's end `TAKE` holds it: its `END`, a
/// result as written, with its handles in the order written, each with
/// ordinal 0 until the take gives it the owner's, and its capabilities'
/// grants.
pub(crate) struct EndTake {
    pub(super) ending: HelperEnding,
    /// The run grants the owner keeps charged through its own end.
    pub(super) run_grants: u64,
    pub(super) written: Option<Vec<u8>>,
    pub(super) handles: Vec<(u64, u64)>,
    pub(super) grants: Vec<units::item_grants::Granted>,
    /// The result's sockets in transit, which the owner's take names.
    pub(super) sockets: Option<CrossingSockets>,
}

/// The `END` a helper's stream ends with when its unit deadlocks.
pub(super) fn deadlock(gap: u64, events: u64) -> Frame {
    Frame::HelperEnd {
        gap,
        ending: HelperEnding::encode(&HelperOutcome::Deadlock(events), 0, 0),
    }
}

impl Recorder {
    /// End this stream at its next frame for `why`: it records nothing more.
    pub(super) fn cut(&mut self, why: &'static str) {
        if let Some(Sink::Writer(stream)) = &self.sink
            && self.stopped.is_none()
        {
            writer::cut(
                stream.path().to_vec(),
                self.written_frames,
                writer::Cut::Entry(why),
            );
        }
        self.stop(Stopped::Truncated);
    }
}

/// Start the recording of a helper that the running task spawns: `input` is
/// its wrapped input (`f` and `x`) as `x` describes it. None when the task's
/// unit is not recording.
/// # Safety
/// `context` is the spawner's, and `input` holds its initialized input.
#[unsafe(export_name = "hirsel_rt_helper_record")]
#[expect(clippy::expect_used, reason = "a recording run holds its recorder")]
unsafe fn spawn(
    context: *const hirsel_rt_kernel::Context,
    n: u64,
    steps: Option<u64>,
    input: *const u8,
    spawned: &SpawnEntry,
    sockets: Option<&CrossingSockets>,
) -> Option<Box<dyn hirsel_rt_kernel::recording::units::Helper>> {
    let spawner = hirsel_rt_kernel::tasks::running::current_group()?;
    let x = &spawned.x;
    // Resolve each capability word before any cell is locked: the registry's
    // resolution may itself reach the spawner's cell.
    // The wrapped input's first row is `f`'s, outside `x`'s span.
    let held = Cross {
        owners: x.owners()[1.min(x.owners().len())..].as_ptr(),
        count: x.count.saturating_sub(1),
        ..*x
    };
    // SAFETY: the input is initialized as `x` describes it.
    let words = unsafe { capability_words(input, &held, None) };
    let resolved: Vec<_> = words
        .iter()
        .filter(|&&(kind, _)| kind == CAPABILITY)
        .map(|&(_, word)| {
            // SAFETY: the spawner's context resolves its own capability words.
            unsafe {
                (
                    word,
                    hirsel_rt_host::entry::hirsel_core_capability_provider(context, word),
                    hirsel_rt_host::entry::hirsel_core_capability_handle(context, word),
                )
            }
        })
        .collect();
    // SAFETY: the spawner's context and its host files are live.
    let files = unsafe { host_file::files(context) };
    let granted = if words.is_empty() || files.is_null() {
        Vec::new()
    } else {
        // SAFETY: as above.
        // SAFETY: as above.
        unsafe { units::item_grants::resolve(context, &(*files).registry, &words) }
    };
    let cell = cell();
    let mut fresh = cell.lock();
    let Some(generation) = fresh.generation.checked_add(1) else {
        drop(fresh);
        hirsel_rt_kernel::run_stop::stop_static(b"TapeSlots");
    };
    let mut state = spawner.cell().lock();
    let current = state.generation == spawner.generation;
    let parent = state
        .live
        .as_mut()
        .filter(|live| current && matches!(live.side, Side::Record(_) | Side::Opaque(_)));
    let Some(parent) = parent else {
        drop(fresh);
        super::FREE.with_borrow_mut(|f| f.push(cell));
        return None;
    };
    let parent_is_record = matches!(parent.side, Side::Record(_));
    let tape_id = parent.tape_id;
    let parent_chooser = parent.schedule.chooser();
    let (index, parent_stream, parent_writer_stream) = match &mut parent.side {
        Side::Record(from) => {
            let index = from.spawns;
            from.spawns += 1;
            let ws = match &from.sink {
                Some(Sink::Writer(s)) => Some(s.clone()),
                _ => None,
            };
            (index, from.stream, ws)
        }
        Side::Opaque(from) => {
            let index = from.spawns;
            from.spawns += 1;
            (index, from.stream, from.writer_stream.clone())
        }
        _ => unreachable!(),
    };
    let parent_blobs = parent_writer_stream
        .as_ref()
        .map(|stream| stream.blob_handle(tape_id));
    let stream = match parent_writer_stream.as_ref() {
        Some(stream) => Ok(stream.helper(index)),
        None => Err((
            vec![index],
            "the recording is not written by the tape writer",
        )),
    };

    // Check whether the spawned helper entry is statically marked opaque (FFI-8).
    let opaque_identity = {
        let owners = x.owners();
        match owners.first() {
            Some(&[f, FUNCTION, ..]) => {
                // SAFETY: the input holds `f`'s code word at its row.
                let code = unsafe { input.add(f as usize).cast::<u64>().read_unaligned() };
                run::identities::identity_of(code).and_then(|identity| {
                    let (row, flags) = run::identities::spawn_entry_with_flags(identity)?;
                    (row.same(spawned) && flags & run::identities::SPAWN_OPAQUE != 0)
                        .then_some(identity)
                })
            }
            _ => None,
        }
    };

    if let Some(identity) = opaque_identity {
        let spawn_args = if parent_is_record {
            // Compute the parent's `UNIT_SPAWN` canonical args (without assigning
            // receiver ordinals or taping the opaque child's capabilities).
            // SAFETY: forwarded; `granted` resolved all capability words before lock.
            unsafe {
                entry(
                    context,
                    n,
                    steps,
                    input,
                    spawned,
                    &mut |kind, word| match kind {
                        CAPABILITY | SECRET => units::item_grants::sent(&granted, kind, word),
                        CLIENT => units::client_snapshot(word, 0),
                        SHARED => {
                            let mut sink = units::SharedSink::Handle(parent_blobs.as_ref());
                            units::shared_sender_snapshot(word, 0, &granted, &mut sink)
                        }
                        SOCKET => units::crossing::sent(sockets, word, Some(0)),
                        MEDIA => hirsel_rt_host::media::snapshot(word, None),
                        _ => Err(HANDLE),
                    },
                )
            }
            .ok()
            .and_then(|body| Entry::decode(parent_stream, index, body).ok())
            .map(|entry| unit_spawn_args(&entry))
        } else {
            None
        };
        drop(state);
        let stream_number = next_stream();
        let child_writer_stream = stream.ok();
        let child_blobs = child_writer_stream.as_ref().map(|s| s.blob_handle(tape_id));
        if let Some(child_stream) = &child_writer_stream {
            let mut payload = Vec::with_capacity(12 + 8 + identity.len());
            payload.extend_from_slice(&parent_stream.to_le_bytes());
            payload.extend_from_slice(&index.to_le_bytes());
            put_varint(&mut payload, identity.len() as u64);
            payload.extend_from_slice(identity);
            let block = format::stream_block(&tape_id, format::OPAQUE, stream_number, 0, &payload);
            let _ = writer::push(child_stream, block, 0, 0, true);
        }
        let live = Live {
            tape_id,
            waiting: BTreeMap::new(),
            pending: BTreeMap::new(),
            schedule: schedule::Schedule::new(parent_chooser),
            side: Side::Opaque(Box::new(Opaque {
                stream: stream_number,
                spawns: 0,
                writer_stream: child_writer_stream,
            })),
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
        };
        fresh.generation = generation;
        fresh.live = Some(live);
        drop(fresh);
        let sources = unwrap_sources(&resolved);
        return Some(Box::new(Helper {
            group: Some(Group::root(cell, generation)),
            stream: stream_number,
            spawn_args,
            grants: vec![],
            sources,
            blobs: child_blobs,
            opaque: true,
        }));
    }

    let mut live = Live {
        tape_id,
        waiting: BTreeMap::new(),
        pending: BTreeMap::new(),
        schedule: schedule::Schedule::new(parent_chooser),
        side: Side::Entering(Mode::Record),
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
    };
    let mut grants = Vec::new();
    // SAFETY: forwarded; each capability word designates a grant of the run.
    let body = unsafe {
        entry(context, n, steps, input, spawned, &mut |kind, word| {
            units::arrive(
                &mut live,
                cell.provider.state as usize,
                generation,
                &granted,
                &mut grants,
                sockets,
                parent_blobs.as_ref(),
                kind,
                word,
            )
        })
    };
    drop(state);
    let (stream, body) = match (stream, body) {
        (Ok(stream), Ok(body)) => (stream, body),
        (Ok(stream), Err(why)) => {
            writer::cut(stream.path().to_vec(), 0, writer::Cut::Entry(why));
            drop(fresh);
            return Some(Box::new(cut(cell, &resolved)));
        }
        (Err((path, why)), _) => {
            writer::cut(path, 0, writer::Cut::Entry(why));
            drop(fresh);
            return Some(Box::new(cut(cell, &resolved)));
        }
    };
    let helper_blobs = Some(stream.blob_handle(tape_id));
    let mut recorder = Recorder {
        sink: Some(Sink::Writer(stream)),
        stream: next_stream(),
        spawns: 0,
        tape_id,
        encoder: Encoder::default(),
        buffer: Recorder::fresh(Vec::new()),
        seq: 0,
        chooses: [None, None],
        repeat: 0,
        frames: 0,
        written_frames: 0,
        stopped: None,
        provider_blobs: (std::collections::HashSet::new(), 0),
        pending_posted_read: None,
    };
    let stream_number = recorder.stream;
    let entry = Entry::decode(parent_stream, index, body).expect("a well-formed entry");
    let spawn_args = unit_spawn_args(&entry);
    let rest = entry.encode(&mut recorder.buffer);
    let _ = recorder.close(0);
    for chunk in rest {
        format::put_data(&mut recorder.buffer, chunk);
        recorder.frames += 1;
        if recorder.full() {
            let _ = recorder.close(0);
        }
    }
    live.side = Side::Record(Box::new(recorder));
    cell.set_panic_stream(generation, &live);
    fresh.generation = generation;
    fresh.live = Some(live);
    drop(fresh);
    Some(Box::new(Helper {
        group: Some(Group::root(cell, generation)),
        stream: stream_number,
        spawn_args: Some(spawn_args),
        grants,
        sources: vec![],
        blobs: helper_blobs,
        opaque: false,
    }))
}

/// The parts of a `UNIT_SPAWN`'s arguments: the entry's code descriptor, `n`
/// and `x` in canonical form.
fn unit_spawn_args(entry: &Entry) -> Vec<u8> {
    let b = entry.body();
    let mut args = Vec::new();
    put_varint(&mut args, b.descriptor.len() as u64);
    args.extend_from_slice(b.descriptor);
    args.extend_from_slice(&b.n.to_le_bytes());
    args.extend(b.value.canonical());
    args
}

#[expect(
    clippy::expect_used,
    reason = "spawn arguments were checked when recorded"
)]
pub(super) fn spawn_mounts_and_digests(args: &[u8]) -> (Vec<format::DirMount>, Vec<[u8; 32]>) {
    let mut c = Cursor::new(args);
    c.bytes().expect("checked spawn descriptor");
    c.u64().expect("checked spawn size");
    let val = format::CanonicalValue::decode(&args[c.at..]).expect("checked spawn value");
    (val.dir_mounts(), val.shared_digests())
}

/// A replayed spawn's `UNIT_SPAWN` arguments, as a recorded spawn writes
/// them, or why this build does not replay the spawn: an entry holding a
/// handle (docs/recording.md, "Replay of a run with helpers").
/// # Safety
/// As for `spawn`.
#[unsafe(export_name = "hirsel_rt_helper_replay_args")]
#[expect(clippy::expect_used, reason = "a recorded entry is well formed")]
unsafe fn replay_args(
    context: *const hirsel_rt_kernel::Context,
    n: u64,
    steps: Option<u64>,
    input: *const u8,
    spawned: &SpawnEntry,
    sockets: Option<&CrossingSockets>,
) -> Result<Vec<u8>, &'static str> {
    let x = &spawned.x;
    let held = Cross {
        owners: x.owners()[1.min(x.owners().len())..].as_ptr(),
        count: x.count.saturating_sub(1),
        ..*x
    };
    // SAFETY: the input is initialized as `x` describes it.
    let words = unsafe { capability_words(input, &held, None) };
    // SAFETY: the spawner's context and its host files are live.
    let files = unsafe { host_file::files(context) };
    let granted = if words.is_empty() || files.is_null() {
        Vec::new()
    } else {
        // SAFETY: as above; no cell is locked here.
        unsafe { units::item_grants::resolve(context, &(*files).registry, &words) }
    };
    let group = hirsel_rt_kernel::tasks::running::current_group();
    let mut locked = group.map(|g| (g, g.cell().lock()));
    let mut live_opt = locked
        .as_mut()
        .and_then(|(g, s)| (s.generation == g.generation).then(|| s.live.as_mut()))
        .flatten();
    // SAFETY: forwarded.
    let body = unsafe {
        entry(
            context,
            n,
            steps,
            input,
            spawned,
            &mut |kind, word| match kind {
                CAPABILITY | SECRET => units::item_grants::sent(&granted, kind, word),
                CLIENT => units::client_snapshot(word, 0),
                SHARED => match live_opt.as_deref_mut() {
                    Some(live) => {
                        let mut sink = units::SharedSink::Replay(live);
                        units::shared_sender_snapshot(word, 0, &granted, &mut sink)
                    }
                    None => Err(units::UNNAMED_NODE),
                },
                SOCKET => units::crossing::sent(sockets, word, Some(0)),
                MEDIA => hirsel_rt_host::media::snapshot(word, None),
                POSTED_PUBLISHER => units::posted_snapshot(live_opt.as_deref(), word, 0, true),
                POSTED_READER => units::posted_snapshot(live_opt.as_deref(), word, 0, false),
                _ => Err(HANDLE),
            },
        )
    }?;
    drop(locked);
    Ok(unit_spawn_args(
        &Entry::decode(0, 0, body).expect("a well-formed entry"),
    ))
}

/// Unwrap taped capabilities in `resolved` back to their live host sources.
fn unwrap_sources(resolved: &[(u64, *const Provider, u64)]) -> Vec<(u64, Box<Provider>, u64)> {
    resolved
        .iter()
        .filter_map(|&(word, provider, handle)| {
            if provider.is_null() {
                return None;
            }
            // SAFETY: a resolved provider points at a live Provider.
            let provider = unsafe { &*provider };
            if !dispatch::owns(provider) {
                return None;
            }
            let (source, at) = dispatch::source(provider, handle)?;
            Some((word, Box::new(source), at))
        })
        .collect()
}

/// A helper whose stream is cut at its entry: its cell goes back unused, and
/// each capability word the recording substituted designates its source.
fn cut(cell: &'static Cell, resolved: &[(u64, *const Provider, u64)]) -> Helper {
    super::FREE.with_borrow_mut(|f| f.push(cell));
    Helper {
        group: None,
        stream: next_stream(),
        spawn_args: None,
        grants: vec![],
        sources: unwrap_sources(resolved),
        blobs: None,
        opaque: false,
    }
}

/// The joined entry: `f`'s identity, `n`, the bound and `x` as a value.
unsafe fn entry(
    context: *const hirsel_rt_kernel::Context,
    n: u64,
    steps: Option<u64>,
    input: *const u8,
    spawned: &SpawnEntry,
    handle: &mut dyn FnMut(u64, u64) -> Result<Vec<u8>, &'static str>,
) -> Result<Vec<u8>, &'static str> {
    let _ = context;
    let x = &spawned.x;
    let owners = x.owners();
    // The wrapped input's first field is `f`, so its row comes first.
    let Some(&[f, FUNCTION, ..]) = owners.first() else {
        return Err("the entry has no code word");
    };
    // SAFETY: the input holds `f`'s code word at its row.
    let code = unsafe { input.add(f as usize).cast::<u64>().read_unaligned() };
    let identity = run::identities::identity_of(code).ok_or(NO_IDENTITY)?;
    // A replay starts the helper from the link's row for its identity, so
    // the recording holds only entries that row starts as this spawn does.
    match run::identities::spawn_entry(identity) {
        Some(row) if row.same(spawned) => {}
        Some(_) => return Err(OTHER_ENTRY),
        None => return Err(NO_ENTRY),
    }
    let mut body = Vec::new();
    put_varint(&mut body, identity.len() as u64);
    body.extend_from_slice(identity);
    body.extend_from_slice(&n.to_le_bytes());
    match steps {
        None => body.push(0),
        Some(bound) => {
            body.push(1);
            body.extend_from_slice(&bound.to_le_bytes());
        }
    }
    let x = Cross {
        owners: owners[1..].as_ptr(),
        count: x.count - 1,
        ..*x
    };
    // SAFETY: forwarded.
    body.extend(unsafe { value(input, &x, None, handle) }?);
    Ok(body)
}

const HANDLE: &str = "the value holds a handle whose snapshot this build does not write";
const NO_IDENTITY: &str = "the entry's function has no code identity (a closure)";
const NO_ENTRY: &str = "the entry's function has no row in the link's spawn table";
const OTHER_ENTRY: &str =
    "the link's spawn table row for the entry's function differs from the spawn's";

/// A cause as a helper `END` writes it: its kind, site and detail.
fn wire_cause(cause: &Cause) -> format::Cause<'_> {
    let m = &cause.message;
    let detail = match cause.kind() {
        FAIL => format::CauseDetail::Fail {
            message: if m.len == 0 {
                &[]
            } else {
                // SAFETY: a live Fail cause owns its message bytes.
                unsafe { std::slice::from_raw_parts(m.data, m.len as usize) }
            },
            // Its String capacity, 0 for static text: the join charges it.
            capacity: m.capacity,
        },
        CAPACITY => format::CauseDetail::Capacity {
            requested: m.data as u64,
            available: m.len,
        },
        _ => format::CauseDetail::None,
    };
    format::Cause {
        kind: cause.kind(),
        site: cause.site,
        detail,
    }
}

use hirsel_rt_kernel::unit::sockets::CrossingSockets;
