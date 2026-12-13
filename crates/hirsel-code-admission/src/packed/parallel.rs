//! Check independent ranges of a local pack, then commit their summaries and
//! ask the embedding engine its questions in the original body order.
use super::*;
use hirsel_core_ir::{decode::DecodeBudget, normal::EngineTag};

pub(super) type PendingPack<'a> = (
    &'a ObjectRef,
    Vec<usize>,
    Option<Arc<[((ContentHash, u64), (ContentHash, u64))]>>,
);

/// Verify waves of independent packs in parallel (decompression, decoding,
/// and core verification) while keeping peak live memory strictly bounded and
/// committing summaries, errors, and dev frames in exact pack order.
/// Returns any packs that could not run in parallel (e.g. tight memory budget
/// or single remaining pack) for the single-pack path.
#[allow(clippy::too_many_arguments)]
pub(super) fn verify_packs<'a>(
    root: ContentHash,
    recipe: &Recipe,
    pending: Vec<PendingPack<'a>>,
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
    load: &mut impl FnMut(ObjectKind, &ObjectRef, &Debit<'_>) -> Result<Vec<u8>, AdmissionError>,
) -> Result<Vec<PendingPack<'a>>, AdmissionError> {
    if matches!(verifier, VerifyCore::Strict) || pending.len() < 2 {
        return Ok(pending);
    }
    let jobs = hirsel_guard::jobs();
    let runtime = matches!(verifier, VerifyCore::Runtime(_));
    if jobs == 1 || (!runtime && budget.local_worker_limits(1).is_none()) {
        return Ok(pending);
    }
    let mut pending = pending.into_iter().peekable();
    let mut fallback = Vec::new();
    while pending.peek().is_some() {
        let Some(available) = hirsel_guard::limit()
            .zip(hirsel_guard::data_used())
            .map(|(limit, used)| limit.saturating_sub(used) as usize)
        else {
            fallback.extend(pending);
            return Ok(fallback);
        };
        let available = (available / 2).min(budget.remaining_bytes());
        // A runtime wave has one pack per share, including completed packs
        // whose summaries are still live. Leave room for expanded IR and WF
        // scratch alongside each decoded chunk.
        let per_pack = if runtime { 8 } else { 2 } * PACK_CHUNK_RAW_CAP;
        let threads = jobs.min(available / (hirsel_guard::JOB_STACK + per_pack));
        if threads < 2 {
            fallback.extend(pending);
            return Ok(fallback);
        }
        let wave_cap = if runtime { threads } else { threads * 16 };
        let compressed_cap = (available / 4).max(PACK_CHUNK_RAW_CAP);
        let wave_scratch = budget.scratch();
        let mut wave: Vec<(PendingPack<'a>, Result<Vec<u8>, AdmissionError>)> = Vec::new();
        let mut compressed_bytes = 0usize;
        while wave.len() < wave_cap {
            let Some((pack_ref, members, table)) = pending.next() else {
                break;
            };
            budget.check().map_err(|e| {
                AdmissionError::from(e).with_limit_context(
                    Some(root),
                    Some(ObjectKind::Body),
                    Some(pack_ref.hash),
                )
            })?;
            let loaded = load(ObjectKind::Body, pack_ref, &wave_scratch).map_err(|e| {
                e.with_limit_context(Some(root), Some(ObjectKind::Body), Some(pack_ref.hash))
            });
            let failed = loaded.is_err();
            if let Ok(bytes) = &loaded {
                compressed_bytes = compressed_bytes.saturating_add(bytes.len());
            }
            wave.push(((pack_ref, members, table), loaded));
            if failed || compressed_bytes >= compressed_cap {
                break;
            }
        }
        let work_available = available
            .saturating_sub(compressed_bytes)
            .min(budget.remaining_bytes());
        let threads = jobs
            .min(wave.len())
            .min(work_available / (hirsel_guard::JOB_STACK + 2 * PACK_CHUNK_RAW_CAP));
        let limits = if runtime {
            (threads >= 2 && threads == wave.len() && wave.iter().all(|(_, row)| row.is_ok())).then(
                || {
                    budget.pack_worker_limits(
                        work_available / threads - hirsel_guard::JOB_STACK,
                        threads,
                    )
                },
            )
        } else {
            (threads >= 2)
                .then(|| work_available / threads - hirsel_guard::JOB_STACK)
                .and_then(|per_worker| budget.local_worker_limits(per_worker))
        };
        let Some(limits) = limits else {
            drop(wave_scratch);
            for (item, _) in wave {
                fallback.push(item);
            }
            fallback.extend(pending);
            return Ok(fallback);
        };
        let reservation = budget.scratch();
        reservation.charge_bytes(work_available)?;
        let previous = frames.previous();
        let tasks: Vec<_> = wave
            .iter_mut()
            .map(|((pack_ref, members, _), loaded)| {
                (*pack_ref, members.as_slice(), loaded.as_deref().ok())
            })
            .collect();
        // Verify each loaded pack in parallel; a load error propagates in exact
        // pack order after all earlier packs in the wave succeed.
        let work = hirsel_guard::in_order_on(
            hirsel_guard::Pool {
                threads,
                stack: hirsel_guard::JOB_STACK,
            },
            tasks,
            |(pack_ref, members, compressed)| {
                let Some(compressed) = compressed else {
                    return Ok(None);
                };
                let local = DecodeBudget::new(limits);
                let held = local.debit();
                let chunk_scratch = held.scratch();
                let pack = decode_pack(compressed, pack_ref.hash, &chunk_scratch).map_err(|e| {
                    e.with_limit_context(Some(root), Some(ObjectKind::Body), Some(pack_ref.hash))
                })?;
                let mut frames = dev_frames::Frames::new(previous, false);
                let mut tags = Vec::new();
                let scratch = held.scratch();
                if runtime {
                    scratch.reserve(frames.deferred.insert(Vec::new()), members.len())?;
                }
                scratch.reserve(&mut tags, engine::ROW * 8)?;
                let mut local_seen = [0; engine::ROW];
                let mut engine_error = None;
                let mut wf_error = None;
                let mut entry = None;
                let mut summaries = Vec::new();
                scratch.reserve(&mut summaries, members.len())?;
                for &idx in members {
                    let pair = &recipe.bodies[idx];
                    let row = pack
                        .find_body(pair.body.hash)
                        .ok_or(AdmissionError::Missing(pair.body.hash))?;
                    let summary = frames.stream_packed_body(
                        root,
                        idx,
                        pair,
                        &pack,
                        row,
                        recipe,
                        &held,
                        &mut |tag| {
                            tags.push(tag);
                            true
                        },
                        verifier,
                        prepared,
                        &mut local_seen,
                        &mut engine_error,
                        &mut wf_error,
                        &mut entry,
                    )?;
                    summaries.push((idx, summary));
                }
                if members.len() != pack.len() {
                    for row in 0..pack.len() {
                        let hash = pack.body_hash(row);
                        if members
                            .binary_search_by_key(&hash, |&i| recipe.bodies[i].body.hash)
                            .is_err()
                        {
                            return Err(AdmissionError::Extra(hash));
                        }
                    }
                }
                drop((pack, chunk_scratch));
                Ok(Some(VerifiedRange {
                    verdicts: frames.deferred.unwrap_or_default(),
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
                }))
            },
        );
        let results = match work {
            // No speculative verdict or debit has escaped. Use the original
            // budget for this wave and every following pack, so a scheduling
            // limit never changes the first error or its cumulative usage.
            Err(AdmissionError::Limit(Limit::DecodeBytes | Limit::Members | Limit::Edges, _))
                if runtime =>
            {
                fallback.extend(wave.into_iter().map(|(item, _)| item));
                fallback.extend(pending);
                return Ok(fallback);
            }
            Ok(results) => results,
            Err(AdmissionError::Limit(Limit::DecodeBytes, _)) => {
                drop((reservation, wave_scratch));
                for (item, _) in wave {
                    fallback.push(item);
                }
                continue;
            }
            Err(error) => return Err(error),
        };
        let total_retained = results
            .iter()
            .filter_map(|r| r.as_ref())
            .fold(0usize, |acc, r| acc.saturating_add(r.bytes));
        if total_retained > work_available {
            drop((reservation, wave_scratch));
            for (item, _) in wave {
                fallback.push(item);
            }
            continue;
        }
        let mut retained = 0usize;
        for (((pack_ref, members, table), loaded), verified) in wave.into_iter().zip(results) {
            let Some(range) = verified else {
                // Earlier packs in this wave all succeeded; surface this pack's load error.
                loaded?;
                unreachable!("None result only produced for failed load");
            };
            hirsel_meter::trace::count("admission packs decoded", 1);
            hirsel_meter::trace::count("admission pairs decoded", members.len() as u64);
            retained += range.bytes;
            budget.charge_members(range.members)?;
            budget.charge_slots(range.edges)?;
            if let VerifyCore::Runtime(rows) = verifier {
                hirsel_meter::trace::count("admission body WF checks", range.verdicts.len() as u64);
                for key in range.verdicts {
                    rows.record(key);
                }
            }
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
            if let Some(table) = table {
                frames.record_pack(pack_ref, table);
            }
        }
        drop(wave_scratch);
        reservation.refund(work_available - retained);
        budget.absorb(reservation);
    }
    Ok(fallback)
}

struct VerifiedRange {
    verdicts: Vec<ContentHash>,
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
    if matches!(verifier, VerifyCore::Strict) || members.len() < 2 {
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
    let available = (available / 2).min(budget.remaining_bytes());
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
                    verifier,
                    prepared,
                    &mut local_seen,
                    &mut engine_error,
                    &mut wf_error,
                    &mut entry,
                )?;
                summaries.push((idx, summary));
            }
            Ok(VerifiedRange {
                verdicts: Vec::new(),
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
