use std::collections::{BTreeMap, BTreeSet, VecDeque};

use crate::blobs::{BlobIndex, BlobKind, SharedPayload, encode_blob_payloads};
use crate::blocks::{check_digest, check_head, header_payload, read_block, sequence, stream};
use crate::{
    Arrival, BLOB_STREAM, Decoder, END, Frame, HelperOutcome, Index, PRUNED, ReadError, Settlement,
    Stop, StreamState, TRUNCATED, op, stream_block,
};

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct PruneOptions {
    pub drop_units: Vec<String>,
    pub keep_last_epochs: Option<usize>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PruneReport {
    pub kept_recorded: usize,
    pub opaque: usize,
    pub pruned_now: usize,
    pub pruned_total: usize,
    pub blobs_before: usize,
    pub blobs_kept: usize,
    pub blobs_dropped: usize,
    pub dropped_units: Vec<String>,
}

#[derive(Debug)]
pub enum PruneError<E, W> {
    Read(ReadError<E>),
    Write(W),
    CannotDropRoot,
    UnknownUnit(String),
    CannotDropOpaque { unit: String },
    UnfinishedStream { unit: String, stream: u32 },
    CorruptStream { unit: String, stream: u32 },
    MissingBlob { digest: [u8; 32] },
}

impl<E: std::fmt::Display, W: std::fmt::Display> std::fmt::Display for PruneError<E, W> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Read(ReadError::Source(e)) => write!(f, "{e}"),
            Self::Read(ReadError::Format(Stop::UnsupportedFormat(v))) => {
                write!(
                    f,
                    "unsupported tape format {v} (expected {})",
                    crate::FORMAT
                )
            }
            Self::Read(ReadError::Format(stop)) => write!(f, "unreadable tape ({stop:?})"),
            Self::Write(e) => write!(f, "{e}"),
            Self::CannotDropRoot => write!(f, "cannot prune root stream 0"),
            Self::UnknownUnit(unit) => write!(f, "unknown unit `{unit}`"),
            Self::CannotDropOpaque { unit } => {
                write!(f, "cannot prune opaque unit `{unit}`")
            }
            Self::UnfinishedStream { unit, stream } => {
                write!(
                    f,
                    "cannot prune unfinished or truncated unit `{unit}` (stream {stream})"
                )
            }
            Self::CorruptStream { unit, stream } => {
                write!(f, "corrupt recorded stream `{unit}` (stream {stream})")
            }
            Self::MissingBlob { digest } => {
                write!(
                    f,
                    "missing referenced blob sha256:{}",
                    hirsel_core_ids::hex::encode(digest)
                )
            }
        }
    }
}

pub fn pruned_tombstone_block(
    tape_id: &[u8; 16],
    stream_id: u32,
    parent_stream: u32,
    spawn_index: u64,
) -> Vec<u8> {
    let mut payload = Vec::with_capacity(12);
    payload.extend_from_slice(&parent_stream.to_le_bytes());
    payload.extend_from_slice(&spawn_index.to_le_bytes());
    stream_block(tape_id, PRUNED, stream_id, 0, &payload)
}

pub fn collect_frame_blob_digests(frame: &Frame, out: &mut BTreeSet<[u8; 32]>) {
    match frame {
        Frame::Op {
            op: op::POST_PUBLISH,
            out: frame_out,
            ..
        } => {
            if let Some(meta) = frame_out.post_publish {
                out.insert(meta.blob_digest);
            }
        }
        Frame::Take { body, .. } => match body.arrival() {
            Arrival::Item(_, _, _, val) => {
                out.extend(val.shared_digests());
            }
            Arrival::Settlement(_, Settlement::Closed(val)) => {
                out.extend(val.shared_digests());
            }
            Arrival::HelperEnd(_, HelperOutcome::Returned(val), ..) => {
                out.extend(val.shared_digests());
            }
            Arrival::PostedRead(pr) => {
                if let Some(d) = pr.blob_digest {
                    out.insert(d);
                }
            }
            _ => {}
        },
        Frame::HelperEnd { ending, .. } => {
            if let HelperOutcome::Returned(cv) = ending.outcome() {
                out.extend(cv.shared_digests());
            }
        }
        _ => {}
    }
}

pub fn index_blob_blocks<E>(
    tape_id: [u8; 16],
    read: impl FnMut(u64, &mut [u8]) -> Result<usize, E>,
) -> Result<BlobIndex, ReadError<E>> {
    Index::index_blob_stream(tape_id, read)
}

pub fn collect_spool_blob_digests<E>(
    tape_id: &[u8; 16],
    stream_id: u32,
    mut read: impl FnMut(u64, &mut [u8]) -> Result<usize, E>,
) -> Result<BTreeSet<[u8; 32]>, ReadError<E>> {
    let mut offset = 0u64;
    let mut next = |current: &mut u64, buf: &mut [u8]| {
        let n = read(*current, buf)?;
        *current += n as u64;
        Ok(n)
    };
    let mut bytes = Vec::new();
    let mut digests = BTreeSet::new();
    let mut decoder: Option<Decoder> = None;
    for seq in 0u64.. {
        match read_block(&mut bytes, seq, &mut |buf| next(&mut offset, buf)) {
            Ok(()) => {}
            Err(ReadError::Format(Stop::Missing | Stop::Truncated)) => break,
            Err(other) => return Err(other),
        }
        check_head(&bytes, seq)?;
        check_digest(&bytes, tape_id, seq)?;
        if stream(&bytes) != stream_id || sequence(&bytes) != seq {
            return Err(Stop::Damaged(seq).into());
        }
        let flags = bytes[0];
        let payload = header_payload(&bytes);
        if seq == 0 {
            decoder = Some(if stream_id == 0 {
                Decoder::default()
            } else {
                Decoder::helper(payload).map_err(Stop::from)?
            });
            if let Some(entry) = decoder.as_mut().and_then(Decoder::take_entry) {
                digests.extend(entry.body().value.shared_digests());
            }
            continue;
        }
        if flags == TRUNCATED {
            break;
        }
        let Some(dec) = decoder.as_mut() else {
            return Err(Stop::Corrupt.into());
        };
        let frames = dec.block(payload, flags & END != 0).map_err(Stop::from)?;
        if let Some(entry) = dec.take_entry() {
            digests.extend(entry.body().value.shared_digests());
        }
        for frame in &frames {
            collect_frame_blob_digests(frame, &mut digests);
        }
    }
    Ok(digests)
}

pub fn collect_reachable_blobs<E>(
    blobs: &BlobIndex,
    roots: &BTreeSet<[u8; 32]>,
    allow_missing: bool,
    mut read: impl FnMut(u64, &mut [u8]) -> Result<usize, E>,
) -> Result<BTreeMap<[u8; 32], (BlobKind, Vec<u8>)>, PruneError<E, std::convert::Infallible>> {
    let mut visited: BTreeSet<[u8; 32]> = roots.clone();
    let mut queue: VecDeque<[u8; 32]> = roots.iter().copied().collect();
    let mut reachable: BTreeMap<[u8; 32], (BlobKind, Vec<u8>)> = BTreeMap::new();
    while let Some(digest) = queue.pop_front() {
        let (kind, body) = match blobs.read_blob(&digest, &mut read) {
            Ok(blob) => blob,
            Err(ReadError::Format(Stop::Corrupt | Stop::Truncated))
                if !blobs.entries().contains_key(&digest) =>
            {
                if allow_missing {
                    continue;
                }
                return Err(PruneError::MissingBlob { digest });
            }
            Err(err) => return Err(PruneError::Read(err)),
        };
        if kind == BlobKind::SharedPayload {
            let payload =
                SharedPayload::decode(&body).map_err(|e| PruneError::Read(Stop::from(e).into()))?;
            for nested in payload.value.shared_digests() {
                if visited.insert(nested) {
                    queue.push_back(nested);
                }
            }
        }
        reachable.insert(digest, (kind, body));
    }
    Ok(reachable)
}

pub fn write_reachable_blobs<W>(
    tape_id: &[u8; 16],
    reachable: &BTreeMap<[u8; 32], (BlobKind, Vec<u8>)>,
    mut write: impl FnMut(&[u8]) -> Result<(), W>,
) -> Result<u64, W> {
    let mut seq = 0u64;
    for (&digest, (kind, body)) in reachable {
        for payload in encode_blob_payloads(digest, *kind, body) {
            let block = stream_block(tape_id, 0, BLOB_STREAM, seq, &payload);
            write(&block)?;
            seq += 1;
        }
    }
    Ok(seq)
}

pub fn prune_tape<E, W>(
    mut read: impl FnMut(u64, &mut [u8]) -> Result<usize, E>,
    mut write: impl FnMut(&[u8]) -> Result<(), W>,
    options: &PruneOptions,
) -> Result<PruneReport, PruneError<E, W>> {
    let (mut index, _header) = Index::open(&mut read).map_err(PruneError::Read)?;
    let tape_id = index.tape_id();
    let paths: Vec<(u32, String)> = index.paths().collect();
    let mut name_to_id: BTreeMap<String, u32> = BTreeMap::new();
    let mut id_to_name: BTreeMap<u32, String> = BTreeMap::new();
    let mut stream_states: BTreeMap<u32, StreamState> = BTreeMap::new();
    let mut stream_parents: BTreeMap<u32, (u32, u64)> = BTreeMap::new();
    let mut raw_locations: BTreeMap<u32, Vec<(u64, u64)>> = BTreeMap::new();

    for (id, name) in &paths {
        name_to_id.insert(name.clone(), *id);
        id_to_name.insert(*id, name.clone());
        if let Some(state) = index.stream_state(*id) {
            stream_states.insert(*id, state);
        }
        if let Some(parent) = index.stream_parent(*id) {
            stream_parents.insert(*id, parent);
        }
        if let Some(locs) = index.stream_locations(*id) {
            raw_locations.insert(*id, locs);
        }
    }

    let mut drop_set: BTreeSet<u32> = BTreeSet::new();
    for unit in &options.drop_units {
        if unit == "root" {
            return Err(PruneError::CannotDropRoot);
        }
        let Some(&id) = name_to_id.get(unit) else {
            return Err(PruneError::UnknownUnit(unit.clone()));
        };
        if id == 0 {
            return Err(PruneError::CannotDropRoot);
        }
        match stream_states.get(&id) {
            Some(StreamState::Recorded { ended: true, .. }) => {
                drop_set.insert(id);
            }
            Some(StreamState::Recorded { ended: false, .. }) => {
                return Err(PruneError::UnfinishedStream {
                    unit: unit.clone(),
                    stream: id,
                });
            }
            Some(StreamState::Opaque { .. }) => {
                return Err(PruneError::CannotDropOpaque { unit: unit.clone() });
            }
            Some(StreamState::Pruned { .. }) => {}
            None => return Err(PruneError::UnknownUnit(unit.clone())),
        }
    }

    if let Some(keep_n) = options.keep_last_epochs {
        let mut root_epochs: Vec<(u64, u32, bool)> = Vec::new();
        for (&id, &(parent, spawn_index)) in &stream_parents {
            if parent == 0
                && let Some(StreamState::Recorded { ended, .. }) = stream_states.get(&id)
            {
                root_epochs.push((spawn_index, id, *ended));
            }
        }
        root_epochs.sort_by_key(|&(spawn_index, _, _)| spawn_index);
        if root_epochs.len() > keep_n {
            let drop_count = root_epochs.len() - keep_n;
            for &(_, id, ended) in &root_epochs[..drop_count] {
                if !ended {
                    let unit = id_to_name
                        .get(&id)
                        .cloned()
                        .unwrap_or_else(|| format!("stream.{id}"));
                    return Err(PruneError::UnfinishedStream { unit, stream: id });
                }
                drop_set.insert(id);
            }
        }
    }

    let mut root_digests: BTreeSet<[u8; 32]> = BTreeSet::new();
    let blob_index = index.blob_index();
    let blobs_before = blob_index.len();

    for (id, name) in &paths {
        if drop_set.contains(id) {
            continue;
        }
        if !matches!(stream_states.get(id), Some(StreamState::Recorded { .. })) {
            continue;
        }
        let Some(mut blocks) = index.take(*id) else {
            continue;
        };
        let mut decoder = blocks.decoder(&mut read).map_err(PruneError::Read)?;
        if let Some(entry) = decoder.take_entry() {
            root_digests.extend(entry.body().value.shared_digests());
        }
        loop {
            let (flags, payload) = match blocks.next(&mut read) {
                Ok(Some(block)) => block,
                Ok(None) => break,
                Err(ReadError::Format(Stop::Truncated | Stop::Missing)) => break,
                Err(err) => return Err(PruneError::Read(err)),
            };
            let frames = decoder.block(payload, flags & END != 0).map_err(|_| {
                PruneError::CorruptStream {
                    unit: name.clone(),
                    stream: *id,
                }
            })?;
            if let Some(entry) = decoder.take_entry() {
                root_digests.extend(entry.body().value.shared_digests());
            }
            for frame in &frames {
                collect_frame_blob_digests(frame, &mut root_digests);
            }
        }
    }

    let reachable_blobs = collect_reachable_blobs(&blob_index, &root_digests, false, &mut read)
        .map_err(|err| match err {
            PruneError::Read(e) => PruneError::Read(e),
            PruneError::MissingBlob { digest } => PruneError::MissingBlob { digest },
            PruneError::CannotDropRoot => PruneError::CannotDropRoot,
            PruneError::UnknownUnit(u) => PruneError::UnknownUnit(u),
            PruneError::CannotDropOpaque { unit } => PruneError::CannotDropOpaque { unit },
            PruneError::UnfinishedStream { unit, stream } => {
                PruneError::UnfinishedStream { unit, stream }
            }
            PruneError::CorruptStream { unit, stream } => {
                PruneError::CorruptStream { unit, stream }
            }
            PruneError::Write(never) => match never {},
        })?;

    let root_locs = raw_locations
        .get(&0)
        .ok_or(PruneError::Read(Stop::Missing.into()))?;
    let (hdr_num, hdr_off) = root_locs[0];
    let hdr_bytes =
        Index::read_raw_block(&tape_id, hdr_num, hdr_off, &mut read).map_err(PruneError::Read)?;
    write(&hdr_bytes).map_err(PruneError::Write)?;

    write_reachable_blobs(&tape_id, &reachable_blobs, &mut write).map_err(PruneError::Write)?;

    let mut dropped_units = Vec::new();
    let mut pruned_total = 0usize;
    let mut opaque = 0usize;
    let mut kept_recorded = 0usize;
    for (id, name) in &paths {
        if drop_set.contains(id) {
            let &(parent_stream, spawn_index) = stream_parents
                .get(id)
                .ok_or(PruneError::Read(Stop::Corrupt.into()))?;
            let tombstone = pruned_tombstone_block(&tape_id, *id, parent_stream, spawn_index);
            write(&tombstone).map_err(PruneError::Write)?;
            dropped_units.push(name.clone());
            pruned_total += 1;
        } else if let Some(StreamState::Pruned {
            parent: (parent_stream, spawn_index),
        }) = stream_states.get(id)
        {
            let tombstone = pruned_tombstone_block(&tape_id, *id, *parent_stream, *spawn_index);
            write(&tombstone).map_err(PruneError::Write)?;
            pruned_total += 1;
        }
    }

    for (id, _) in &paths {
        if matches!(stream_states.get(id), Some(StreamState::Opaque { .. })) {
            opaque += 1;
            let locs = &raw_locations[id];
            for &(num, off) in locs {
                let block = Index::read_raw_block(&tape_id, num, off, &mut read)
                    .map_err(PruneError::Read)?;
                write(&block).map_err(PruneError::Write)?;
            }
        }
    }

    for (id, _) in &paths {
        if *id == 0 || drop_set.contains(id) {
            continue;
        }
        if matches!(stream_states.get(id), Some(StreamState::Recorded { .. })) {
            kept_recorded += 1;
            let locs = &raw_locations[id];
            for &(num, off) in locs {
                let block = Index::read_raw_block(&tape_id, num, off, &mut read)
                    .map_err(PruneError::Read)?;
                write(&block).map_err(PruneError::Write)?;
            }
        }
    }

    kept_recorded += 1;
    let mut root_end_block: Option<Vec<u8>> = None;
    for &(num, off) in &root_locs[1..] {
        let block =
            Index::read_raw_block(&tape_id, num, off, &mut read).map_err(PruneError::Read)?;
        if block[0] == END {
            root_end_block = Some(block);
        } else {
            write(&block).map_err(PruneError::Write)?;
        }
    }
    if let Some(end_block) = root_end_block {
        write(&end_block).map_err(PruneError::Write)?;
    }

    let blobs_kept = reachable_blobs.len();
    Ok(PruneReport {
        kept_recorded,
        opaque,
        pruned_now: dropped_units.len(),
        pruned_total,
        blobs_before,
        blobs_kept,
        blobs_dropped: blobs_before.saturating_sub(blobs_kept),
        dropped_units,
    })
}

#[cfg(test)]
mod tests;
