//! Cross-unit published register (`Posted[T]` / `Publisher[T]` / `Reader[T]`)
//! tape recording and replay (`FORMAT = 36`).
//!
//! - `posted.new(first)`: no frame; allocates `(reg_ord, pub_ord, rdr_ord)` in
//!   home stream and registers `(home_stream, home_reg_ord, flat_bytes, owners)`
//!   in `POSTED_ROOTS` (or per-unit `live.takes.replay_posted_roots` on replay).
//! - `posted.reader(r)`: no frame; allocates local `rdr_ord`.
//! - `posted.publish(p, v)`: pushes `v`'s `BlobKind::SharedPayload` to
//!   `BLOB_STREAM` (O(1) dedup) and emits `OP(POST_PUBLISH)`. On replay:
//!   verifies `(pub_ord, home_stream, home_reg_ord, new_version, blob_digest)`
//!   (`Diverged(Op)` on mismatch).
//! - `posted.read(r)` / `posted.read_if_newer(r, since)`: coalesces consecutive
//!   identical-version polls in memory into inline `repeat_count >= 1` on
//!   `Arrival::PostedRead`. On replay: validates `(rdr_ord, kind, since)`,
//!   expands `repeat_count`, resolves `blob_digest` via `Arc<BlobStore>` into a
//!   cached per-unit uncharged `Shared[T]` stand-in (`shared_share` across
//!   repeats), and for `ReadIfNewerNone` checks `version <= since` without
//!   touching `BlobStore`.
//! - Crossings use snapshot tags `16` (`POSTED_PUBLISHER`) and `17`
//!   (`POSTED_READER`), drops emit `CLOSE(handle_ord, part)` (`0` = Publisher,
//!   `1` = Reader), and last-handle refunds emit `Arrival::PostedRelease` (or
//!   `SurvivorKind::Posted` = tag `8` on helper end).
use super::super::*;
use super::item_grants::{self, Granted};
use super::replay::Receiver;
use super::shared::{SharedSink, ensure_shared_blob, node_layout, shared_dir_mounts};
use super::{CAPABILITY_ITEM, UNDECODED, cell_at, noting, noting_metadata, recording, stream};
use format::{Arrival, CLOSE_FRAMES, PostedRead, PostedReadKind};
use hirsel_core_layout::cross::{CAPABILITY, SECRET, SHARED};
use hirsel_rt_kernel::Context;
use hirsel_rt_kernel::recording::group::Group;
use std::collections::HashMap;
use std::ptr;

/// Recording-only metadata for every live `PostedRoot`, keyed by root address.
/// Replay never touches `POSTED_ROOTS`; it stores homed and stand-in roots
/// per-unit inside `Live.takes.replay_posted_roots`.
pub(super) struct PostedRootMeta {
    pub(super) home_stream: u32,
    pub(super) home_reg_ord: u64,
    pub(super) flat_bytes: u64,
    pub(super) owners: Vec<[u64; 4]>,
}

/// Replay-only per-unit metadata for a homed or stand-in `PostedRoot`.
pub(in crate::tape) struct ReplayPostedRoot {
    pub(in crate::tape) home_stream: u32,
    pub(in crate::tape) home_reg_ord: u64,
    pub(in crate::tape) flat_bytes: u64,
    pub(in crate::tape) owners: Vec<[u64; 4]>,
    pub(in crate::tape) homed: bool,
}

/// Replay-only active run-length expansion of a coalesced `Arrival::PostedRead`.
pub(in crate::tape) struct PostedReplayRun {
    pub(in crate::tape) reader_ordinal: u64,
    pub(in crate::tape) home_stream: u32,
    pub(in crate::tape) home_reg_ord: u64,
    pub(in crate::tape) kind: PostedReadKind,
    pub(in crate::tape) version: u64,
    pub(in crate::tape) remaining: u64,
    /// Uncharged `Shared[T]` stand-in pinned with 1 extra refcount across repeats;
    /// null for `ReadIfNewerNone`.
    pub(in crate::tape) cached_node: *mut u8,
}

// SAFETY: `Live` is synchronized behind `Cell`'s mutex and `cached_node` is a
// heap-allocated `Shared` stand-in node with atomic refcount.
unsafe impl Send for PostedReplayRun {}

impl Drop for PostedReplayRun {
    fn drop(&mut self) {
        if !self.cached_node.is_null() {
            // SAFETY: `PostedReplayRun` holds one live refcount on this uncharged stand-in.
            unsafe { hirsel_rt_kernel::shared::drop_stand_in(self.cached_node) };
            self.cached_node = ptr::null_mut();
        }
    }
}

static POSTED_ROOTS: Mutex<Option<HashMap<usize, PostedRootMeta>>> = Mutex::new(None);

pub(super) fn roots<R>(f: impl FnOnce(&mut HashMap<usize, PostedRootMeta>) -> R) -> R {
    f(POSTED_ROOTS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get_or_insert_with(HashMap::new))
}

pub(super) const UNNAMED_POSTED: &str = "a Posted register the recording did not name";

fn lookup_root(live: &Live, root: usize) -> Option<(u32, u64, u64, Vec<[u64; 4]>)> {
    if live.replaying() {
        live.takes.replay_posted_roots.get(&root).map(|r| {
            (
                r.home_stream,
                r.home_reg_ord,
                r.flat_bytes,
                r.owners.clone(),
            )
        })
    } else {
        roots(|m| {
            m.get(&root).map(|r| {
                (
                    r.home_stream,
                    r.home_reg_ord,
                    r.flat_bytes,
                    r.owners.clone(),
                )
            })
        })
    }
}

/// `posted.new(first)`: allocate `(reg_ord, pub_ord, rdr_ord)` in home stream
/// and register `(home_stream, reg_ord, payload_layout)`. No frame emitted.
#[unsafe(export_name = "hirsel_rt_recording_posted_new")]
pub(crate) fn posted_new(group: Option<Group>, root: usize, first: usize) {
    noting_metadata(group, |live| {
        let own = stream(live);
        let reg_ord = live.unit_object();
        let pub_ord = live.unit_object();
        let rdr_ord = live.unit_object();
        let (flat_bytes, owners) = node_layout(live, first).unwrap_or((0, Vec::new()));
        let key = (own, reg_ord);
        live.takes.posted_publishers.insert(key, pub_ord);
        live.takes
            .posted_readers
            .entry(key)
            .or_default()
            .push(rdr_ord);
        if live.replaying() {
            live.takes.replay_posted_roots.insert(
                root,
                ReplayPostedRoot {
                    home_stream: own,
                    home_reg_ord: reg_ord,
                    flat_bytes,
                    owners,
                    homed: true,
                },
            );
        } else {
            roots(|m| {
                m.insert(
                    root,
                    PostedRootMeta {
                        home_stream: own,
                        home_reg_ord: reg_ord,
                        flat_bytes,
                        owners,
                    },
                );
            });
        }
    });
}

/// `posted.reader(r)`: allocate local `rdr_ord` for `root`. No frame emitted.
#[unsafe(export_name = "hirsel_rt_recording_posted_reader")]
pub(crate) fn posted_reader(group: Option<Group>, root: usize) {
    noting_metadata(group, |live| {
        let Some((home_stream, home_reg_ord, _, _)) = lookup_root(live, root) else {
            return;
        };
        let rdr_ord = live.unit_object();
        live.takes
            .posted_readers
            .entry((home_stream, home_reg_ord))
            .or_default()
            .push(rdr_ord);
    });
}

/// `Publisher`/`Reader` drop: emit (or on replay check) `CLOSE(handle_ord, part)`.
/// `part == 0` is `Publisher`, `part == 1` is `Reader`.
#[unsafe(export_name = "hirsel_rt_recording_posted_drop")]
pub(crate) fn posted_drop(group: Option<Group>, root: usize, part: u8) {
    noting(group, |live| {
        let Some((home_stream, home_reg_ord, _, _)) = lookup_root(live, root) else {
            return;
        };
        let key = (home_stream, home_reg_ord);
        let ordinal = if part == 0 {
            live.takes.posted_publishers.remove(&key)
        } else {
            let ord = live.takes.posted_readers.get_mut(&key).and_then(Vec::pop);
            if live
                .takes
                .posted_readers
                .get(&key)
                .is_some_and(Vec::is_empty)
            {
                live.takes.posted_readers.remove(&key);
            }
            ord
        };
        let Some(ordinal) = ordinal else {
            return;
        };
        let args = Args::Literal(vec![part]);
        if live.replaying() {
            if live.takes.posted_replay_run.is_some() {
                if let Some(rep) = live.side.replay() {
                    let fault = rep.diverged_next(Mismatch::Take);
                    live.stop_replay(fault);
                }
                return;
            }
            live.closed(ordinal, &args);
            return;
        }
        let frame = Frame::Op {
            task: 0,
            op: op::CLOSE,
            object: ordinal,
            args,
            out: Out::default(),
        };
        if let Some(rec) = live.side.record() {
            let _ = rec.frame(&frame);
        }
    });
}

/// Resolve nested capability/secret words of a live `Shared[T]` node before
/// locking the tape cell.
/// # Safety
/// `context` is live or null; `node` is a live `Shared[T]` holder pointer.
unsafe fn resolve_shared_grants(context: *const Context, node: usize) -> Vec<Granted> {
    if context.is_null() || node == 0 {
        return Vec::new();
    }
    let mut words = Vec::new();
    // SAFETY: live `Shared` node pinned by caller.
    let _ = unsafe {
        helper::walk_shared_nested_handles(node as u64, &mut |k, w| {
            if matches!(k, CAPABILITY | SECRET) {
                words.push((k, w));
            }
            Ok(())
        })
    };
    if words.is_empty() {
        return Vec::new();
    }
    // SAFETY: `context` is live; open its host files if any.
    let files = unsafe { (*context).host_files.existing() };
    if files.is_null() {
        return Vec::new();
    }
    // SAFETY: `files` is this unit's live host files.
    unsafe {
        let files = hirsel_rt_host::host_file::Files::from_handle(files);
        item_grants::resolve(context, &(*files).registry, &words)
    }
}

/// `posted.publish(p, v)`: push `v`'s `SharedPayload` blob to `BLOB_STREAM`
/// and emit `OP(POST_PUBLISH)`.
/// # Safety
/// `context` is live and `node` is a pinned live `Shared[T]` holder.
#[unsafe(export_name = "hirsel_rt_recording_posted_publish")]
pub(crate) unsafe fn posted_publish(
    group: Option<Group>,
    context: *const Context,
    root: usize,
    node: usize,
    new_version: u64,
) {
    // SAFETY: by the contract.
    let grants = unsafe { resolve_shared_grants(context, node) };
    let mut mounts = Vec::new();
    recording(group, |live| {
        let Some((home_stream, home_reg_ord, _, _)) = lookup_root(live, root) else {
            return live.cut(UNNAMED_POSTED);
        };
        let Some(&pub_ord) = live
            .takes
            .posted_publishers
            .get(&(home_stream, home_reg_ord))
        else {
            return live.cut(UNNAMED_POSTED);
        };
        let blob_digest = {
            let mut sink = SharedSink::Live { live, handle: None };
            match ensure_shared_blob(node as u64, &grants, &mut sink) {
                Ok((_, _, digest)) => digest,
                Err(why) => return live.cut(why),
            }
        };
        mounts = shared_dir_mounts(&[blob_digest]);
        let task = group.map_or(0, |g| g.task);
        live.unit_commit(task);
        let frame = Frame::Op {
            task,
            op: op::POST_PUBLISH,
            object: pub_ord,
            args: Args::Literal(Vec::new()),
            out: Out {
                status: Status::Ok,
                value: new_version,
                post_publish: Some(format::PostPublishMeta {
                    home_stream,
                    home_reg_ord,
                    blob_digest,
                }),
                ..Out::default()
            },
        };
        if let Some(rec) = live.side.record() {
            let _ = rec.frame(&frame);
        }
        live.schedule.events += 1;
    });
    dir_grants::mounts::crossed(group, &mounts);
}

/// `posted.read(r)` / `posted.read_if_newer(r, since)`: record (or coalesce
/// inline `repeat_count`) `Arrival::PostedRead`.
/// # Safety
/// `context` is live or null; when `node != 0`, `node` is a pinned live `Shared[T]` holder.
#[unsafe(export_name = "hirsel_rt_recording_posted_read")]
pub(crate) unsafe fn posted_read(
    group: Option<Group>,
    context: *const Context,
    root: usize,
    is_if_newer: bool,
    snap_version: u64,
    node: usize,
    observed_version: u64,
) {
    // SAFETY: by the contract.
    let grants = unsafe { resolve_shared_grants(context, node) };
    let files = if context.is_null() {
        ptr::null_mut()
    } else {
        // SAFETY: `context` is live.
        unsafe { (*context).host_files.existing() }
    };
    let mut designations = Vec::new();
    let mut mounts = Vec::new();
    recording(group, |live| {
        let Some((home_stream, home_reg_ord, _, _)) = lookup_root(live, root) else {
            return live.cut(UNNAMED_POSTED);
        };
        let Some(&reader_ordinal) = live
            .takes
            .posted_readers
            .get(&(home_stream, home_reg_ord))
            .and_then(|v| v.first())
        else {
            return live.cut(UNNAMED_POSTED);
        };
        let (kind, version, blob_digest) = if is_if_newer && snap_version == 0 {
            (PostedReadKind::ReadIfNewerNone, observed_version, None)
        } else {
            let kind = if is_if_newer {
                PostedReadKind::ReadIfNewerSome
            } else {
                PostedReadKind::Read
            };
            let digest = {
                let mut sink = SharedSink::Live { live, handle: None };
                match ensure_shared_blob(node as u64, &grants, &mut sink) {
                    Ok((_, _, digest)) => digest,
                    Err(why) => return live.cut(why),
                }
            };
            mounts = shared_dir_mounts(&[digest]);
            (kind, snap_version, Some(digest))
        };

        // Fast-path inline coalescing into the currently open `PendingPostedRead`.
        if let Some(rec) = live.side.record()
            && let Some(pending) = rec.pending_posted_read.as_mut()
            && pending.read.reader_ordinal == reader_ordinal
            && pending.read.home_stream == home_stream
            && pending.read.home_reg_ord == home_reg_ord
            && pending.read.kind == kind
            && pending.read.version == version
            && pending.read.blob_digest == blob_digest
            && pending.read.nested_ordinals.is_empty()
            && pending.read.repeat_count < CLOSE_FRAMES as u64
        {
            pending.read.repeat_count += 1;
            return;
        }

        // Flush any previous distinct pending read before starting the new run.
        if let Some(rec) = live.side.record() {
            rec.flush_posted_read();
        }

        let mut nested_ordinals = Vec::new();
        if node != 0 {
            let generation = group.map_or(0, |g| g.generation);
            // SAFETY: `node` is a live `Shared[T]` holder pinned by the read snapshot.
            let walked = unsafe {
                helper::walk_shared_nested_handles(node as u64, &mut |nested_kind, nested_word| {
                    match nested_kind {
                        SHARED => {
                            let o = live.unit_object();
                            live.takes.nodes.insert(nested_word as usize, o);
                            nested_ordinals.push(o);
                            Ok(())
                        }
                        CAPABILITY | SECRET => {
                            let snap = item_grants::arrived(
                                live,
                                generation,
                                &grants,
                                nested_kind,
                                nested_word,
                                &mut designations,
                            )?;
                            let o = format::Cursor::new(&snap[1..])
                                .varint()
                                .map_err(|_| UNDECODED)?;
                            nested_ordinals.push(o);
                            Ok(())
                        }
                        _ => Err(CAPABILITY_ITEM),
                    }
                })
            };
            if let Err(why) = walked {
                return live.cut(why);
            }
        }

        live.fresh_takes();
        let gap = live.schedule.events - live.schedule.last;
        live.schedule.last = live.schedule.events;
        let count = live.takes.count;
        if let Some(rec) = live.side.record() {
            rec.pending_posted_read = Some(PendingPostedRead {
                gap,
                count,
                read: PostedRead {
                    reader_ordinal,
                    home_stream,
                    home_reg_ord,
                    kind,
                    version,
                    blob_digest,
                    repeat_count: 1,
                    nested_ordinals,
                },
            });
        }
    });
    if let Some(group) = group.filter(|_| !designations.is_empty() && !files.is_null()) {
        // SAFETY: `files` is this unit's live host files, reached only from its thread.
        let registry =
            unsafe { &mut (*hirsel_rt_host::host_file::Files::from_handle(files)).registry };
        item_grants::designate(group, registry, &designations);
    }
    dir_grants::mounts::crossed(group, &mounts);
}

/// Encode a `POSTED_PUBLISHER` (tag 16) or `POSTED_READER` (tag 17) snapshot
/// (without the leading part tag `1`).
pub(in crate::tape) fn posted_snapshot(
    live: Option<&Live>,
    word: u64,
    ordinal: u64,
    is_publisher: bool,
) -> Result<Vec<u8>, &'static str> {
    let root = word as usize;
    let info = match live {
        Some(live) => lookup_root(live, root),
        None => roots(|m| {
            m.get(&root).map(|r| {
                (
                    r.home_stream,
                    r.home_reg_ord,
                    r.flat_bytes,
                    r.owners.clone(),
                )
            })
        }),
    };
    let Some((home_stream, home_reg_ord, flat_bytes, owners)) = info else {
        return Err(UNNAMED_POSTED);
    };
    let mut out = Vec::with_capacity(32 + owners.len() * 8);
    if is_publisher {
        out.push(format::POSTED_PUBLISHER);
        put_varint(&mut out, ordinal);
        out.extend_from_slice(&home_stream.to_le_bytes());
        put_varint(&mut out, home_reg_ord);
        // SAFETY: caller pins this live affine `Publisher[T]` root pointer.
        let cur_ver = unsafe {
            hirsel_rt_kernel::posted::current_version(
                word as *const hirsel_rt_kernel::posted::PostedRoot,
            )
        };
        put_varint(&mut out, cur_ver);
    } else {
        out.push(format::POSTED_READER);
        put_varint(&mut out, ordinal);
        out.extend_from_slice(&home_stream.to_le_bytes());
        put_varint(&mut out, home_reg_ord);
    }
    put_varint(&mut out, flat_bytes);
    put_varint(&mut out, owners.len() as u64);
    for row in &owners {
        for &w in row {
            put_varint(&mut out, w);
        }
    }
    Ok(out)
}

/// Recording arrival of a `Publisher[T]` or `Reader[T]` handle in a receiving unit.
pub(in crate::tape) fn arrive_record(
    live: &mut Live,
    word: u64,
    is_publisher: bool,
) -> Result<Vec<u8>, &'static str> {
    let root = word as usize;
    let Some((home_stream, home_reg_ord, _, _)) = lookup_root(live, root) else {
        return Err(UNNAMED_POSTED);
    };
    let ord = live.unit_object();
    let key = (home_stream, home_reg_ord);
    if is_publisher {
        live.takes.posted_publishers.insert(key, ord);
    } else {
        live.takes.posted_readers.entry(key).or_default().push(ord);
    }
    posted_snapshot(Some(live), word, ord, is_publisher)
}

/// Remove a homed `PostedRoot` from global `POSTED_ROOTS` on `Arrival::PostedRelease`.
pub(super) fn take_posted_release(live: &mut Live, root: usize) -> Option<(u32, u64)> {
    let _ = live;
    roots(|m| m.remove(&root).map(|r| (r.home_stream, r.home_reg_ord)))
}

/// Replay `posted.publish(p, v)`: verify `OP(POST_PUBLISH)` against the stream.
/// # Safety
/// `context` is live and `node` is a live `Shared[T]` holder.
#[unsafe(export_name = "hirsel_rt_replay_posted_publish")]
pub(crate) unsafe fn replay_posted_publish(
    group: Option<Group>,
    context: *const Context,
    root: usize,
    node: usize,
    new_version: u64,
) {
    // SAFETY: by the contract.
    let grants = unsafe { resolve_shared_grants(context, node) };
    let mut mounts = Vec::new();
    super::replay::replaying(group, |live| {
        if live.takes.posted_replay_run.is_some() {
            let Some(rep) = live.side.replay() else {
                return;
            };
            let fault = rep.diverged_next(Mismatch::Take);
            live.stop_replay(fault);
            return;
        }
        let Some((home_stream, home_reg_ord, _, _)) = lookup_root(live, root) else {
            return live.refuse_replay(UNNAMED_POSTED);
        };
        let Some(&pub_ord) = live
            .takes
            .posted_publishers
            .get(&(home_stream, home_reg_ord))
        else {
            return live.refuse_replay(UNNAMED_POSTED);
        };
        let blob_digest = {
            let mut sink = SharedSink::Replay(live);
            match ensure_shared_blob(node as u64, &grants, &mut sink) {
                Ok((_, _, digest)) => digest,
                Err(why) => return live.refuse_replay(why),
            }
        };
        let task = group.map_or(0, |g| g.task);
        let expected = format::PostPublishMeta {
            home_stream,
            home_reg_ord,
            blob_digest,
        };
        if live.checked_post_publish(task, pub_ord, new_version, expected)
            && let Some(rep) = live.side.replay()
        {
            mounts = rep.blobs.dir_mounts(&[blob_digest]);
        }
    });
    dir_grants::mounts::crossed(group, &mounts);
}

/// Replay `posted.read(r)` / `posted.read_if_newer(r, since)`: consume or expand
/// `Arrival::PostedRead`, resolve `blob_digest` via `BlobStore`, and return
/// `(version, node)` (`(0, 0)` for `None`).
/// # Safety
/// `context` is live or null.
#[unsafe(export_name = "hirsel_rt_replay_posted_read")]
#[expect(
    clippy::unreachable,
    reason = "a replaying run holds its replayer and the peeked frame"
)]
pub(crate) unsafe fn replay_posted_read(
    group: Option<Group>,
    context: *const Context,
    root: usize,
    is_if_newer: bool,
    since: u64,
) -> (u64, usize) {
    let files = if context.is_null() {
        ptr::null_mut()
    } else {
        // SAFETY: `context` is live.
        unsafe { (*context).host_files.existing() }
    };
    let host_files = hirsel_rt_host::host_file::Files::from_handle(files);
    let result = super::replay::replaying(group, |live| {
        let Some((home_stream, home_reg_ord, _, _)) = lookup_root(live, root) else {
            live.refuse_replay(UNNAMED_POSTED);
            return (0, 0);
        };
        let Some(&reader_ordinal) = live
            .takes
            .posted_readers
            .get(&(home_stream, home_reg_ord))
            .and_then(|v| v.first())
        else {
            live.refuse_replay(UNNAMED_POSTED);
            return (0, 0);
        };

        // 1. Expand an active coalesced run if present.
        if let Some(run) = live.takes.posted_replay_run.as_mut() {
            let kind_ok = if !is_if_newer {
                run.kind == PostedReadKind::Read
            } else {
                match run.kind {
                    PostedReadKind::ReadIfNewerSome => run.version > since,
                    PostedReadKind::ReadIfNewerNone => run.version <= since,
                    PostedReadKind::Read => false,
                }
            };
            if run.reader_ordinal != reader_ordinal
                || run.home_stream != home_stream
                || run.home_reg_ord != home_reg_ord
                || !kind_ok
            {
                let Some(rep) = live.side.replay() else {
                    return (0, 0);
                };
                let fault = rep.diverged_next(Mismatch::Take);
                live.stop_replay(fault);
                return (0, 0);
            }
            if run.kind == PostedReadKind::ReadIfNewerNone {
                run.remaining -= 1;
                if run.remaining == 0 {
                    live.takes.posted_replay_run = None;
                }
                return (0, 0);
            }
            let version = run.version;
            if run.remaining == 1 {
                // Transfer the run's held refcount directly on the last repeat.
                if let Some(mut done) = live.takes.posted_replay_run.take() {
                    let node = done.cached_node;
                    done.cached_node = ptr::null_mut();
                    return (version, node as usize);
                }
                return (0, 0);
            }
            run.remaining -= 1;
            let node = run.cached_node;
            // SAFETY: `PostedReplayRun` pins `node` with a live refcount.
            unsafe { hirsel_rt_kernel::shared::hirsel_core_shared_share(node) };
            return (version, node as usize);
        }

        // 2. Otherwise consume the next `Arrival::PostedRead` frame.
        if !super::replay::take_at(live, false) {
            if live.fault.is_none()
                && let Some(rep) = live.side.replay()
            {
                let fault = rep.diverged_next(Mismatch::Take);
                live.stop_replay(fault);
            }
            return (0, 0);
        }
        let events = live.schedule.events;
        let is_posted_read = matches!(
            live.side.replay().map(|r| r.peek()),
            Some(Ok(Frame::Take { body, .. })) if matches!(body.arrival(), Arrival::PostedRead(_))
        );
        if !is_posted_read {
            if let Some(rep) = live.side.replay() {
                let fault = rep.diverged_next(Mismatch::Take);
                live.stop_replay(fault);
            }
            return (0, 0);
        }
        let Some(rep) = live.side.replay() else {
            return (0, 0);
        };
        let Ok(frame) = rep.next() else {
            unreachable!("the peeked PostedRead TAKE")
        };
        live.schedule.last = events;
        let Frame::Take { body, .. } = &frame else {
            unreachable!("the peeked PostedRead TAKE")
        };
        let Arrival::PostedRead(pr) = body.arrival() else {
            unreachable!("the peeked PostedRead TAKE")
        };

        let kind_ok = if !is_if_newer {
            pr.kind == PostedReadKind::Read
        } else {
            match pr.kind {
                PostedReadKind::ReadIfNewerSome => pr.version > since,
                PostedReadKind::ReadIfNewerNone => pr.version <= since,
                PostedReadKind::Read => false,
            }
        };
        if pr.reader_ordinal != reader_ordinal
            || pr.home_stream != home_stream
            || pr.home_reg_ord != home_reg_ord
            || !kind_ok
        {
            if let Some(rep) = live.side.replay() {
                let fault = rep.compared(
                    Mismatch::Take,
                    &frame,
                    format_args!(
                        "PostedRead reader={reader_ordinal} reg=({home_stream}, {home_reg_ord}) if_newer={is_if_newer} since={since}"
                    ),
                );
                live.stop_replay(fault);
            }
            return (0, 0);
        }

        if pr.kind == PostedReadKind::ReadIfNewerNone {
            if pr.repeat_count > 1 {
                live.takes.posted_replay_run = Some(PostedReplayRun {
                    reader_ordinal,
                    home_stream,
                    home_reg_ord,
                    kind: pr.kind,
                    version: pr.version,
                    remaining: pr.repeat_count - 1,
                    cached_node: ptr::null_mut(),
                });
            }
            return (0, 0);
        }

        let Some(digest) = pr.blob_digest else {
            live.stop_replay(Fault::Corrupt);
            return (0, 0);
        };
        let Some(group) = group else {
            return (0, 0);
        };
        let Some(blobs) = live
            .side
            .replay_ref()
            .map(|r| std::sync::Arc::clone(&r.blobs))
        else {
            return (0, 0);
        };
        // SAFETY: `context` is null or points to the unit's live task context.
        let run_config = if context.is_null() {
            ptr::null()
        } else {
            unsafe { (*context).run }
        };
        // SAFETY: `host_files` is null or the unit's live host files.
        let registry = unsafe { host_files.as_ref() }.map(|f| &f.registry);
        let into = Receiver {
            registry,
            stream: stream(live),
            provider: group.cell().provider,
            generation: group.generation,
            blobs: &blobs,
            run_config,
        };
        let node = match super::replay::unpack_posted_shared(
            live,
            into,
            home_stream,
            digest,
            pr.nested_ordinals,
        ) {
            Ok(node) => node as *mut u8,
            Err(super::replay::Unpacked::Unsupported(why)) => {
                live.refuse_replay(why);
                return (0, 0);
            }
            Err(super::replay::Unpacked::Fault(fault)) => {
                live.stop_replay(fault);
                return (0, 0);
            }
            Err(error @ (super::replay::Unpacked::Layout | super::replay::Unpacked::MissingCode)) => {
                if let Some(rep) = live.side.replay() {
                    let observed = error.observed("a Posted payload of another layout");
                    let fault = rep.compared(Mismatch::Take, &frame, format_args!("{observed}"));
                    live.stop_replay(fault);
                }
                return (0, 0);
            }
        };

        if pr.repeat_count > 1 {
            // Keep one extra refcount alive on `PostedReplayRun` across repeats.
            // SAFETY: `node` is a freshly allocated stand-in with count 1.
            unsafe { hirsel_rt_kernel::shared::hirsel_core_shared_share(node) };
            live.takes.posted_replay_run = Some(PostedReplayRun {
                reader_ordinal,
                home_stream,
                home_reg_ord,
                kind: pr.kind,
                version: pr.version,
                remaining: pr.repeat_count - 1,
                cached_node: node,
            });
        }
        (pr.version, node as usize)
    })
    .unwrap_or((0, 0));
    let _ = cell_at(group);
    if result.1 != 0 {
        // SAFETY: `host_files` is null or the unit's live host files.
        unsafe { super::replay::install_arrived_sockets(group, host_files) };
    }
    result
}
