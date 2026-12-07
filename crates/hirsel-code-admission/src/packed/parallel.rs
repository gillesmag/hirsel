//! Check independent ranges of a local pack, then commit their summaries and
//! ask the embedding engine its questions in the original body order.
use super::*;
use hirsel_core_ir::{decode::DecodeBudget, normal::EngineTag};

struct VerifiedRange {
    summaries: Vec<(usize, BodySummary)>,
    tags: Vec<EngineTag>,
    engine_error: Option<AdmissionError>,
    wf_error: Option<AdmissionError>,
    entry: Option<(usize, DecodedBody, Arc<Annex>)>,
    frames: dev_frames::DevFrames,
    replayed_packed_pairs: u64,
    bytes: usize,
    members: usize,
    edges: usize,
}

#[allow(clippy::too_many_arguments)]
pub(super) fn verify_chunk(
    root: ContentHash,
    recipe: &Recipe,
    pack: &PackedClosure,
    members: &[usize],
    budget: &Debit<'_>,
    frames: &mut dev_frames::Frames<'_>,
    verifier: &VerifyCore<'_>,
    prepared: Option<PreparedEvidence<'_>>,
    supports_tag: &mut impl FnMut(EngineTag) -> bool,
    seen: &mut [u8; engine::ROW],
    engine_error: &mut Option<AdmissionError>,
    wf_error: &mut Option<AdmissionError>,
    entry: &mut Option<(usize, DecodedBody, Arc<Annex>)>,
    slots: &mut [Option<BodySummary>],
) -> Result<bool, AdmissionError> {
    if !matches!(verifier, VerifyCore::Admission | VerifyCore::Dev { .. }) || members.len() < 2 {
        return Ok(false);
    }
    let jobs = hirsel_guard::jobs();
    if jobs == 1 {
        return Ok(false);
    }
    let Some(available) = hirsel_guard::limit()
        .zip(hirsel_guard::data_used())
        .map(|(limit, used)| limit.saturating_sub(used) as usize)
    else {
        return Ok(false);
    };
    // Leave half the remaining process allowance for allocator overhead, the
    // main thread and unmetered runtime data. An oversized partition runs
    // serially with the caller's full allowance.
    let available = available / 2;
    let threads = jobs
        .min(members.len())
        .min(available / (hirsel_guard::JOB_STACK + PACK_CHUNK_RAW_CAP));
    if threads < 2 {
        return Ok(false);
    }
    let per_worker = available / threads - hirsel_guard::JOB_STACK;
    let Some(limits) = budget.local_worker_limits(per_worker) else {
        return Ok(false);
    };
    let reservation = budget.scratch();
    reservation.charge_bytes(available)?;
    let previous = frames.previous();
    let ranges = members.chunks(members.len().div_ceil(threads)).collect();
    let work = hirsel_guard::in_order_on(
        hirsel_guard::Pool {
            threads,
            stack: hirsel_guard::JOB_STACK,
        },
        ranges,
        |range: &[usize]| {
            let local = DecodeBudget::new(limits);
            let held = local.debit();
            // A worker authenticates every member it is given from the pack.
            let mut frames = dev_frames::Frames::new(previous, false);
            let mut tags = Vec::new();
            // stream_packed_body asks about each distinct tag at most once.
            let scratch = held.scratch();
            scratch.reserve(&mut tags, engine::ROW * 8)?;
            let mut local_seen = [0; engine::ROW];
            let mut engine_error = None;
            let mut wf_error = None;
            let mut entry = None;
            let mut summaries = Vec::new();
            scratch.reserve(&mut summaries, range.len())?;
            for &idx in range {
                let pair = &recipe.bodies[idx];
                let row = pack
                    .find_body(pair.body.hash)
                    .ok_or(AdmissionError::Missing(pair.body.hash))?;
                let summary = frames.stream_packed_body(
                    root,
                    idx,
                    pair,
                    pack,
                    row,
                    recipe,
                    &held,
                    &mut |tag| {
                        tags.push(tag);
                        true
                    },
                    &VerifyCore::Admission,
                    prepared,
                    prepared,
                    &mut local_seen,
                    &mut engine_error,
                    &mut wf_error,
                    &mut entry,
                )?;
                summaries.push((idx, summary));
            }
            Ok(VerifiedRange {
                summaries,
                tags,
                engine_error,
                wf_error,
                entry,
                frames: frames.next,
                replayed_packed_pairs: frames.replayed_packed_pairs,
                bytes: held.held_bytes(),
                members: local.used_members(),
                edges: local.used_slots(),
            })
        },
    );
    let results = match work {
        Ok(results) => results,
        // A worker's share is a scheduling limit. Recheck on the original
        // debit so an earlier large but valid body cannot mask a later error.
        Err(AdmissionError::Limit(Limit::DecodeBytes, _)) => return Ok(false),
        Err(error) => return Err(error),
    };
    let mut retained = 0;
    for range in results {
        retained += range.bytes;
        budget.charge_members(range.members)?;
        budget.charge_slots(range.edges)?;
        for tag in range.tags {
            if engine_error.is_none()
                && engine::insert_tag(seen, engine::Requirement::Tag(tag))
                && !supports_tag(tag)
            {
                *engine_error = Some(AdmissionError::Unsupported("engine operation tag"));
            }
        }
        if engine_error.is_none() {
            *engine_error = range.engine_error;
        }
        if wf_error.is_none() {
            *wf_error = range.wf_error;
        }
        if entry.is_none() {
            *entry = range.entry;
        }
        frames.merge_bodies(range.frames);
        frames.replayed_packed_pairs += range.replayed_packed_pairs;
        for (idx, summary) in range.summaries {
            slots[idx] = Some(summary);
        }
    }
    // Keep the worker allocations covered until their retained summaries and
    // entry move to the caller. Each range held at most its assigned share.
    reservation.refund(available - retained);
    budget.absorb(reservation);
    Ok(true)
}
