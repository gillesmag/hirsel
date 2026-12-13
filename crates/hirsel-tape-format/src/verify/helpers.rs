use std::collections::{BTreeMap, BTreeSet, VecDeque};

use super::{CausalEdge, FramePos, Violation};
use crate::blobs::BlobEntry;
use crate::blocks::{check_digest, check_head, header_payload, read_block, sequence, stream};
use crate::{
    BLOB_STREAM, Entry, HelperEnding, HelperOutcome, ReadError, Stop, SurvivorKind, SurvivorName,
    put_varint,
};

#[allow(clippy::too_many_arguments)]
pub(super) fn check_release(
    kind_name: &'static str,
    kind: SurvivorKind,
    unit_stream: u32,
    unit_name: &str,
    frame: u64,
    home_stream: u32,
    home_ordinal: u64,
    adopted: &BTreeMap<u32, BTreeSet<SurvivorName>>,
    seen: &mut BTreeMap<(&'static str, u32, u64), (String, u64)>,
    violations: &mut Vec<Violation>,
) {
    let key = (kind_name, home_stream, home_ordinal);
    if let Some((first_unit, first_frame)) = seen.get(&key) {
        violations.push(Violation::DuplicateRelease {
            kind: kind_name,
            home_stream,
            home_ordinal,
            first_unit: first_unit.clone(),
            first_frame: *first_frame,
            second_unit: unit_name.to_owned(),
            second_frame: frame,
        });
    } else {
        seen.insert(key, (unit_name.to_owned(), frame));
    }
    if home_stream != unit_stream {
        let surv = SurvivorName {
            kind,
            stream: home_stream,
            ordinal: home_ordinal,
        };
        let is_adopted = adopted
            .get(&unit_stream)
            .is_some_and(|set| set.contains(&surv));
        if !is_adopted {
            violations.push(Violation::UnadoptedSurvivorRelease {
                kind: kind_name,
                home_stream,
                home_ordinal,
                unit: unit_name.to_owned(),
                frame,
            });
        }
    }
}

pub(super) fn read_blob_raw<E>(
    tape_id: [u8; 16],
    entry: &BlobEntry,
    read: &mut impl FnMut(u64, &mut [u8]) -> Result<usize, E>,
) -> Result<Vec<u8>, ReadError<E>> {
    let total = usize::try_from(entry.total_len).map_err(|_| Stop::Corrupt)?;
    let mut body = Vec::with_capacity(total);
    let mut block_buf = Vec::new();
    let mut loaded: Option<u64> = None;
    for slice in &entry.chunks {
        if loaded != Some(slice.block_offset) {
            let mut off = slice.block_offset;
            read_block(&mut block_buf, slice.block_number, &mut |buf| {
                let n = read(off, buf)?;
                off += n as u64;
                Ok(n)
            })?;
            check_head(&block_buf, slice.block_number)?;
            check_digest(&block_buf, &tape_id, slice.block_number)?;
            if stream(&block_buf) != BLOB_STREAM || sequence(&block_buf) != slice.block_seq {
                return Err(Stop::Damaged(slice.block_number).into());
            }
            loaded = Some(slice.block_offset);
        }
        let payload = header_payload(&block_buf);
        let start = slice.payload_offset as usize;
        let end = start.checked_add(slice.len as usize).ok_or(Stop::Corrupt)?;
        let chunk = payload.get(start..end).ok_or(Stop::Corrupt)?;
        body.extend_from_slice(chunk);
    }
    if body.len() != total {
        return Err(Stop::Corrupt.into());
    }
    Ok(body)
}

pub(super) fn find_blob_cycle(deps: &BTreeMap<[u8; 32], Vec<[u8; 32]>>) -> Option<Vec<[u8; 32]>> {
    // 0 = unvisited, 1 = on stack, 2 = done
    let mut state: BTreeMap<[u8; 32], u8> = BTreeMap::new();
    let mut stack: Vec<[u8; 32]> = Vec::new();
    fn dfs(
        node: [u8; 32],
        deps: &BTreeMap<[u8; 32], Vec<[u8; 32]>>,
        state: &mut BTreeMap<[u8; 32], u8>,
        stack: &mut Vec<[u8; 32]>,
    ) -> Option<Vec<[u8; 32]>> {
        state.insert(node, 1);
        stack.push(node);
        if let Some(children) = deps.get(&node) {
            for &next in children {
                match state.get(&next).copied().unwrap_or(0) {
                    1 => {
                        let start = stack.iter().position(|&d| d == next).unwrap_or(0);
                        let mut cycle = stack[start..].to_vec();
                        cycle.push(next);
                        return Some(cycle);
                    }
                    0 => {
                        if let Some(cycle) = dfs(next, deps, state, stack) {
                            return Some(cycle);
                        }
                    }
                    _ => {}
                }
            }
        }
        stack.pop();
        state.insert(node, 2);
        None
    }
    for &node in deps.keys() {
        if state.get(&node).copied().unwrap_or(0) == 0
            && let Some(cycle) = dfs(node, deps, &mut state, &mut stack)
        {
            return Some(cycle);
        }
    }
    None
}

pub(super) fn extract_shortest_cycle(
    nodes: &[FramePos],
    adj: &[Vec<(usize, &'static str)>],
    indegree: &[usize],
) -> Vec<CausalEdge> {
    let in_cycle: Vec<bool> = indegree.iter().map(|&d| d > 0).collect();
    let mut best: Option<Vec<CausalEdge>> = None;
    for start in 0..nodes.len() {
        if !in_cycle[start] {
            continue;
        }
        let mut parent: Vec<Option<(usize, &'static str)>> = vec![None; nodes.len()];
        let mut queue = VecDeque::new();
        for &(v, kind) in &adj[start] {
            if in_cycle[v] && parent[v].is_none() {
                parent[v] = Some((start, kind));
                queue.push_back(v);
            }
        }
        while let Some(u) = queue.pop_front() {
            if u == start {
                let mut edges = Vec::new();
                let mut cur = start;
                loop {
                    let Some((prev, kind)) = parent[cur] else {
                        break;
                    };
                    edges.push(CausalEdge {
                        from: nodes[prev],
                        to: nodes[cur],
                        kind,
                    });
                    cur = prev;
                    if cur == start {
                        break;
                    }
                }
                edges.reverse();
                if best.as_ref().is_none_or(|b| edges.len() < b.len()) {
                    if edges.len() <= 2 {
                        return edges;
                    }
                    best = Some(edges);
                }
                break;
            }
            for &(v, kind) in &adj[u] {
                if in_cycle[v] && parent[v].is_none() {
                    parent[v] = Some((u, kind));
                    queue.push_back(v);
                }
            }
        }
    }
    best.unwrap_or_default()
}

pub(super) fn literal_spawn_descriptor(args: &crate::Args) -> Option<&[u8]> {
    let crate::Args::Literal(bytes) = args else {
        return None;
    };
    let mut c = crate::Cursor::new(bytes);
    c.bytes().ok()
}

pub(super) fn unit_spawn_args(entry: &Entry) -> Vec<u8> {
    let b = entry.body();
    let mut args = Vec::new();
    put_varint(&mut args, b.descriptor.len() as u64);
    args.extend_from_slice(b.descriptor);
    args.extend_from_slice(&b.n.to_le_bytes());
    args.extend(b.value.canonical());
    args
}

pub(super) fn canonical_helper_outcome_bytes(outcome: &HelperOutcome<'_>) -> Vec<u8> {
    let mut out = Vec::new();
    match outcome {
        HelperOutcome::Returned(v) => out.extend(v.canonical()),
        HelperOutcome::Failed(causes) | HelperOutcome::Cancelled(causes) => {
            put_varint(&mut out, causes.len() as u64);
            for c in causes {
                out.push(c.kind);
                out.extend_from_slice(&c.site.to_le_bytes());
                match c.detail {
                    crate::CauseDetail::None => {}
                    crate::CauseDetail::Fail { message, capacity } => {
                        put_varint(&mut out, message.len() as u64);
                        out.extend_from_slice(message);
                        put_varint(&mut out, capacity);
                    }
                    crate::CauseDetail::Capacity {
                        requested,
                        available,
                    } => {
                        out.extend_from_slice(&requested.to_le_bytes());
                        out.extend_from_slice(&available.to_le_bytes());
                    }
                }
            }
        }
        HelperOutcome::Deadlock(n) => put_varint(&mut out, *n),
    }
    out
}

pub(super) fn canonical_helper_ending_outcome_bytes(ending: &HelperEnding) -> Vec<u8> {
    let mut out = Vec::new();
    match ending.outcome() {
        HelperOutcome::Returned(cv) => out.extend_from_slice(cv.bytes()),
        HelperOutcome::Failed(causes) | HelperOutcome::Cancelled(causes) => {
            put_varint(&mut out, causes.len() as u64);
            for c in causes {
                out.push(c.kind);
                out.extend_from_slice(&c.site.to_le_bytes());
                match c.detail {
                    crate::CauseDetail::None => {}
                    crate::CauseDetail::Fail { message, capacity } => {
                        put_varint(&mut out, message.len() as u64);
                        out.extend_from_slice(message);
                        put_varint(&mut out, capacity);
                    }
                    crate::CauseDetail::Capacity {
                        requested,
                        available,
                    } => {
                        out.extend_from_slice(&requested.to_le_bytes());
                        out.extend_from_slice(&available.to_le_bytes());
                    }
                }
            }
        }
        HelperOutcome::Deadlock(n) => put_varint(&mut out, n),
    }
    out
}
