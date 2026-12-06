//! Zstd-framed pooled closure packing and bounded streaming unpacking.
//! Packed chunks are stored under `ObjectKind::Body` in `CodeStore` and transferred
//! over the existing control socket protocol with zero wire-tag changes.
use super::{
    AdmissionError, BackendSemantics, BodySummary, Limit, LimitContext, ObjectKind,
    PreparedObjects, VerifyCore, charge_rows, check_hash, dev_frames, engine,
};
use crate::code_store::CodeStore;
use hirsel_core_ids::ContentHash;
use hirsel_core_ir::address::Group;
use hirsel_core_ir::decode::Debit;
use hirsel_core_ir::normal::{self, Annex, DecodedBody, PackedClosure, PackedClosureBuilder};
use hirsel_core_ir::release_recipe::{ObjectRef, Recipe};
use std::collections::BTreeMap;
use std::io;
use std::sync::Arc;

/// Zstd compression level for release closure pack chunks: fast to publish
/// (~15-30x reduction on pooled HIR closures) and fast to decompress on admission.
const PACK_ZSTD_LEVEL: i32 = 3;

/// Bound on raw uncompressed input bytes per pack chunk. Keeps peak
/// decompression working set bounded per chunk during streaming admission
/// and cold Place assembly.
pub(crate) const PACK_CHUNK_RAW_CAP: usize = 8 << 20;

/// Mean raw input bytes per pack chunk. A chunk ends after a member whose own
/// body identity selects it, with probability proportional to the member's
/// raw size, so each boundary depends on that member alone: an edit changes
/// only the chunks that hold a changed member, and every other chunk keeps
/// its exact bytes and object.
const PACK_CHUNK_MEAN: u128 = 256 << 10;

/// Whether the chunk ends after the member with `body` and `raw` input bytes.
/// Members are ordered by body hash; its last word is independent of that order.
fn ends_chunk(body: ContentHash, raw: usize) -> bool {
    let word = u32::from_le_bytes(body.0[28..].try_into().expect("32-byte hash"));
    u128::from(word) * PACK_CHUNK_MEAN < (raw as u128) << 32
}

/// Compress one encoded `PackedClosure` payload into a zstd frame recording its exact size.
pub(crate) fn compress_pack(raw: &[u8]) -> io::Result<Vec<u8>> {
    let mut frame = Vec::with_capacity(zstd_safe::compress_bound(raw.len()));
    zstd_safe::compress(&mut frame, raw, PACK_ZSTD_LEVEL)
        .map_err(|code| io::Error::other(zstd_safe::get_error_name(code)))?;
    Ok(frame)
}

/// Decompress a zstd-framed `PackedClosure` under a live `Debit` and upper byte cap.
pub(crate) fn decompress_pack(
    frame: &[u8],
    pack_hash: ContentHash,
    max_bytes: usize,
    scratch: &Debit<'_>,
) -> Result<Vec<u8>, AdmissionError> {
    let raw_size = zstd_safe::get_frame_content_size(frame)
        .ok()
        .flatten()
        .ok_or(AdmissionError::Malformed(
            "packed closure frame records no content size",
        ))?;
    let size = usize::try_from(raw_size)
        .ok()
        .filter(|&size| size <= max_bytes)
        .ok_or_else(|| {
            AdmissionError::limit_with(
                Limit::DecodeBytes,
                LimitContext {
                    object_kind: Some(ObjectKind::Body),
                    hash: Some(pack_hash),
                    used: Some(raw_size),
                    limit: Some(max_bytes as u64),
                    ..LimitContext::default()
                },
            )
        })?;
    let mut out = Vec::new();
    scratch.reserve(&mut out, size).map_err(|e| {
        AdmissionError::from(e).with_limit_context(None, Some(ObjectKind::Body), Some(pack_hash))
    })?;
    zstd_safe::decompress(&mut out, frame)
        .map_err(|_| AdmissionError::Malformed("invalid zstd packed closure frame"))?;
    if out.len() != size {
        return Err(AdmissionError::Malformed(
            "packed closure frame length differs from header",
        ));
    }
    Ok(out)
}

/// Decompress and decode one packed closure chunk under `chunk_scratch`.
pub(crate) fn decode_pack(
    compressed: &[u8],
    pack_hash: ContentHash,
    chunk_scratch: &Debit<'_>,
) -> Result<PackedClosure, AdmissionError> {
    let max_bytes = chunk_scratch.limit_bytes();
    let raw_scratch = chunk_scratch.scratch();
    let raw = decompress_pack(compressed, pack_hash, max_bytes, &raw_scratch)?;
    let decoded = PackedClosure::decode(&raw, chunk_scratch).map_err(|e| {
        AdmissionError::from(e).with_limit_context(None, Some(ObjectKind::Body), Some(pack_hash))
    })?;
    drop((raw, raw_scratch));
    Ok(decoded)
}

/// One recipe pair to pack: its body and annex references and bytes.
pub(crate) type PackItem = (ObjectRef, ObjectRef, Arc<[u8]>, Vec<u8>);

/// Pack canonical pairs into zstd-compressed `PackedClosure` chunks, store
/// each chunk in `store` under `ObjectKind::Body`, and return
/// `(sorted_packs, body_hash -> pack_idx)`. A chunk is a pure function of its
/// members' references, so a resident publisher republishes the object it
/// encoded for the same members instead of encoding them again.
pub(crate) fn pack_bodies(
    store: &CodeStore,
    mut items: Vec<PackItem>,
) -> io::Result<(Vec<ObjectRef>, BTreeMap<ContentHash, u32>)> {
    let _phase = crate::meter::trace::span("recipe pack encode and store");
    if items.is_empty() {
        return Ok((Vec::new(), BTreeMap::new()));
    }
    items.sort_unstable_by_key(|(body, ..)| body.hash);
    let mut chunks: Vec<(ObjectRef, Vec<ContentHash>)> = Vec::new();
    let mut members = Vec::new();
    let mut chunk_raw = 0usize;
    for (idx, (body, annex, ..)) in items.iter().enumerate() {
        let raw = (body.len as usize).saturating_add(annex.len as usize);
        if !members.is_empty() && chunk_raw.saturating_add(raw) > PACK_CHUNK_RAW_CAP {
            chunks.push(pack_chunk(store, &items, std::mem::take(&mut members))?);
            chunk_raw = 0;
        }
        members.push(idx);
        chunk_raw = chunk_raw.saturating_add(raw);
        if ends_chunk(body.hash, raw) {
            chunks.push(pack_chunk(store, &items, std::mem::take(&mut members))?);
            chunk_raw = 0;
        }
    }
    if !members.is_empty() {
        chunks.push(pack_chunk(store, &items, members)?);
    }

    // Order pack chunks canonically by ascending ObjectRef hash.
    chunks.sort_unstable_by_key(|(object, _)| object.hash);
    let mut packs = Vec::with_capacity(chunks.len());
    let mut body_to_pack = BTreeMap::new();
    for (pack_idx, (object, hashes)) in chunks.into_iter().enumerate() {
        let pack_idx = u32::try_from(pack_idx).map_err(|_| io::Error::other("too many packs"))?;
        packs.push(object);
        for hash in hashes {
            body_to_pack.insert(hash, pack_idx);
        }
    }
    Ok((packs, body_to_pack))
}

/// Store the chunk of `items` at `members`, republishing the object a
/// resident publisher encoded for exactly these member references.
fn pack_chunk(
    store: &CodeStore,
    items: &[PackItem],
    members: Vec<usize>,
) -> io::Result<(ObjectRef, Vec<ContentHash>)> {
    let mut refs = Vec::with_capacity(members.len() * 80);
    for &idx in &members {
        let (body, annex, ..) = &items[idx];
        for object in [body, annex] {
            refs.extend_from_slice(&object.hash.0);
            refs.extend_from_slice(&object.len.to_le_bytes());
        }
    }
    let key = ContentHash::of_parts("hirsel.recipe-pack-members.v1", [refs.as_slice()]);
    let hashes = members.iter().map(|&idx| items[idx].0.hash).collect();
    if let Some(object) = crate::working_sets::PUBLISHED_PACKS.get(&key)
        && store.republish(ObjectKind::Body, object)?
    {
        crate::meter::trace::count("recipe packs republished", 1);
        return Ok((object, hashes));
    }
    let mut builder = PackedClosureBuilder::default();
    let mut raw = 0u64;
    for &idx in &members {
        let (body, annex, body_bytes, annex_bytes) = &items[idx];
        builder
            .add_body(body.hash, body_bytes, annex_bytes)
            .map_err(|e| io::Error::other(format!("pack body {}: {e}", body.hash)))?;
        raw += body.len + annex.len;
    }
    let object = store.put(ObjectKind::Body, &compress_pack(&builder.encode())?)?;
    crate::working_sets::PUBLISHED_PACKS.insert(key, object);
    crate::meter::trace::count("recipe packs encoded", 1);
    crate::meter::trace::count("recipe pack raw bytes encoded", raw);
    Ok((object, hashes))
}

/// Merge decoded loose groups (`recipe.groups`) and inline groups (`recipe.inline_groups`)
/// into one strictly-ascending-hash table so binding checks and projection stay uniform.
pub(super) fn merge_groups(
    root: ContentHash,
    recipe: &Recipe,
    loose_groups: Vec<Group>,
    budget: &Debit<'_>,
) -> Result<(Vec<Group>, Vec<ContentHash>, Vec<bool>), AdmissionError> {
    let total = recipe.total_groups();
    charge_rows::<Group>(budget, recipe.inline_groups.len())
        .map_err(|e| e.with_limit_context(Some(root), Some(ObjectKind::Group), None))?;
    charge_rows::<ContentHash>(budget, total)
        .map_err(|e| e.with_limit_context(Some(root), Some(ObjectKind::Group), None))?;
    charge_rows::<bool>(budget, total)
        .map_err(|e| e.with_limit_context(Some(root), Some(ObjectKind::Group), None))?;
    let mut groups = Vec::with_capacity(total);
    let mut hashes = Vec::with_capacity(total);
    let mut is_loose = Vec::with_capacity(total);
    let mut loose_iter = recipe.groups.iter().zip(loose_groups).peekable();
    let mut inline_iter = recipe.inline_groups.iter().peekable();
    loop {
        match (loose_iter.peek(), inline_iter.peek()) {
            (Some((loose_ref, _)), Some(inline)) => {
                if loose_ref.hash < inline.hash {
                    let (obj, group) = loose_iter.next().unwrap();
                    hashes.push(obj.hash);
                    groups.push(group);
                    is_loose.push(true);
                } else {
                    let inline = inline_iter.next().unwrap();
                    hashes.push(inline.hash);
                    groups.push(inline.to_group());
                    is_loose.push(false);
                }
            }
            (Some(_), None) => {
                let (obj, group) = loose_iter.next().unwrap();
                hashes.push(obj.hash);
                groups.push(group);
                is_loose.push(true);
            }
            (None, Some(_)) => {
                let inline = inline_iter.next().unwrap();
                hashes.push(inline.hash);
                groups.push(inline.to_group());
                is_loose.push(false);
            }
            (None, None) => break,
        }
    }
    Ok((groups, hashes, is_loose))
}

/// Stream-verify all loose and packed bodies in `recipe`, keeping peak live memory
/// bounded to one pack chunk + one unpacked body at a time.
#[allow(clippy::too_many_arguments)]
pub(super) fn stream_verify_bodies(
    root: ContentHash,
    recipe: &Recipe,
    frames: &mut dev_frames::Frames<'_>,
    budget: &Debit<'_>,
    semantics: &impl BackendSemantics,
    verify_core: &VerifyCore<'_>,
    trusted: Option<&PreparedObjects>,
    prepared: Option<&PreparedObjects>,
    first_engine_err: &mut Option<AdmissionError>,
    first_wf_err: &mut Option<AdmissionError>,
    entry_candidate: &mut Option<(usize, DecodedBody, Arc<Annex>)>,
    load: &mut impl FnMut(ObjectKind, &ObjectRef, &Debit<'_>) -> Result<Vec<u8>, AdmissionError>,
) -> Result<Vec<BodySummary>, AdmissionError> {
    let mut supports_tag = |tag| semantics.supports_tag(recipe.launch.backend, tag);
    let mut seen_tags = [0u8; engine::ROW];
    charge_rows::<BodySummary>(budget, recipe.bodies.len())
        .map_err(|e| e.with_limit_context(Some(root), Some(ObjectKind::Body), None))?;
    let mut slots: Vec<Option<BodySummary>> = vec![None; recipe.bodies.len()];
    // Recipe decoding bounds every pack index by `recipe.packs`.
    let index_scratch = budget.scratch();
    charge_rows::<Vec<usize>>(&index_scratch, recipe.packs.len())
        .map_err(|e| e.with_limit_context(Some(root), Some(ObjectKind::Body), None))?;
    let mut by_pack = vec![Vec::new(); recipe.packs.len()];
    for (idx, pair) in recipe.bodies.iter().enumerate() {
        if let Some(pack) = pair.pack {
            let members = &mut by_pack[pack as usize];
            index_scratch.reserve(members, 1).map_err(|e| {
                AdmissionError::from(e).with_limit_context(
                    Some(root),
                    Some(ObjectKind::Body),
                    Some(recipe.packs[pack as usize].hash),
                )
            })?;
            members.push(idx);
        }
    }

    for (idx, pair) in recipe.bodies.iter().enumerate() {
        if pair.pack.is_some() {
            continue;
        }
        budget.check().map_err(|e| {
            AdmissionError::from(e).with_limit_context(
                Some(root),
                Some(ObjectKind::Body),
                Some(pair.body.hash),
            )
        })?;
        let summary = frames.stream_body(
            root,
            idx,
            pair,
            recipe,
            budget,
            &mut supports_tag,
            verify_core,
            trusted,
            prepared,
            &mut seen_tags,
            first_engine_err,
            first_wf_err,
            entry_candidate,
            &mut *load,
        )?;
        slots[idx] = Some(summary);
    }

    for (pack_ref, members) in recipe.packs.iter().zip(by_pack) {
        budget.check().map_err(|e| {
            AdmissionError::from(e).with_limit_context(
                Some(root),
                Some(ObjectKind::Body),
                Some(pack_ref.hash),
            )
        })?;
        let table = frames.pack_table(recipe, &members);
        if let Some(table) = &table
            && frames.replay_pack(
                root,
                pack_ref,
                table,
                &members,
                recipe,
                budget,
                &mut supports_tag,
                prepared,
                &mut seen_tags,
                first_engine_err,
                entry_candidate,
                &mut slots,
                &mut *load,
            )?
        {
            continue;
        }
        crate::meter::trace::count("admission packs decoded", 1);
        crate::meter::trace::count("admission pairs decoded", members.len() as u64);
        let chunk_scratch = budget.scratch();
        let compressed = load(ObjectKind::Body, pack_ref, &chunk_scratch).map_err(|e| {
            e.with_limit_context(Some(root), Some(ObjectKind::Body), Some(pack_ref.hash))
        })?;
        let pack = decode_pack(&compressed, pack_ref.hash, &chunk_scratch).map_err(|e| {
            e.with_limit_context(Some(root), Some(ObjectKind::Body), Some(pack_ref.hash))
        })?;
        drop(compressed);
        let parallel = parallel::verify_chunk(
            root,
            recipe,
            &pack,
            &members,
            budget,
            frames,
            verify_core,
            prepared,
            &mut supports_tag,
            &mut seen_tags,
            first_engine_err,
            first_wf_err,
            entry_candidate,
            &mut slots,
        )?;
        if !parallel {
            for &idx in &members {
                let pair = &recipe.bodies[idx];
                budget.check().map_err(|e| {
                    AdmissionError::from(e).with_limit_context(
                        Some(root),
                        Some(ObjectKind::Body),
                        Some(pair.body.hash),
                    )
                })?;
                let entry = pack
                    .find_body(pair.body.hash)
                    .ok_or(AdmissionError::Missing(pair.body.hash))?;
                slots[idx] = Some(frames.stream_packed_body(
                    root,
                    idx,
                    pair,
                    &pack,
                    entry,
                    recipe,
                    budget,
                    &mut supports_tag,
                    verify_core,
                    trusted,
                    prepared,
                    &mut seen_tags,
                    first_engine_err,
                    first_wf_err,
                    entry_candidate,
                )?);
            }
        }
        // Both tables have unique, sorted body hashes. Each recipe member above
        // was found, so only a cardinality mismatch can leave an extra pack row.
        if members.len() != pack.len() {
            for entry in 0..pack.len() {
                let hash = pack.body_hash(entry);
                if members
                    .binary_search_by_key(&hash, |&i| recipe.bodies[i].body.hash)
                    .is_err()
                {
                    return Err(AdmissionError::Extra(hash));
                }
            }
        }
        drop((pack, chunk_scratch));
        if let Some(table) = table {
            frames.record_pack(pack_ref, table);
        }
    }

    crate::meter::trace::count(
        "admission packed pairs replayed",
        frames.replayed_packed_pairs,
    );
    drop(index_scratch);
    Ok(slots
        .into_iter()
        .map(|slot| slot.expect("every recipe body verified"))
        .collect())
}

/// Single-chunk admission cache for on-demand body decoding during binding/constant checks.
pub(super) type PackCache<'b> = Option<(u32, PackedClosure, Debit<'b>)>;

pub(super) fn unpack_verified_body(
    root: ContentHash,
    pack: &PackedClosure,
    entry: usize,
    body: &ObjectRef,
    wire: &Debit<'_>,
) -> Result<Vec<u8>, AdmissionError> {
    let bytes = pack
        .unpack_body(entry, body.len, wire)
        .map_err(|e| {
            AdmissionError::from(e).with_limit_context(
                Some(root),
                Some(ObjectKind::Body),
                Some(body.hash),
            )
        })?
        .ok_or(AdmissionError::Hash(body.hash))?;
    check_hash(ObjectKind::Body.hash(&bytes), body.hash)?;
    Ok(bytes)
}

/// Decode one body on demand during binding/constant/placement checks, handling both
/// loose and packed bodies while keeping at most one pack chunk cached under `budget`.
pub(super) fn decode_body_for<'b>(
    root: ContentHash,
    recipe: &Recipe,
    body_idx: usize,
    budget: &Debit<'b>,
    scratch: &Debit<'_>,
    pack_cache: &mut PackCache<'b>,
    load: &mut impl FnMut(ObjectKind, &ObjectRef, &Debit<'_>) -> Result<Vec<u8>, AdmissionError>,
) -> Result<DecodedBody, AdmissionError> {
    let pair = &recipe.bodies[body_idx];
    let wire_scratch = scratch.scratch();
    let raw = if let Some(pack_idx) = pair.pack {
        let hit = pack_cache
            .as_ref()
            .is_some_and(|(cached_idx, _, _)| *cached_idx == pack_idx);
        if !hit {
            *pack_cache = None;
            let pack_ref = recipe
                .packs
                .get(pack_idx as usize)
                .ok_or(AdmissionError::Malformed("body pack index out of range"))?;
            let pack_scratch = budget.scratch();
            let compressed = load(ObjectKind::Body, pack_ref, &pack_scratch).map_err(|e| {
                e.with_limit_context(Some(root), Some(ObjectKind::Body), Some(pack_ref.hash))
            })?;
            let pack = decode_pack(&compressed, pack_ref.hash, &pack_scratch).map_err(|e| {
                e.with_limit_context(Some(root), Some(ObjectKind::Body), Some(pack_ref.hash))
            })?;
            drop(compressed);
            *pack_cache = Some((pack_idx, pack, pack_scratch));
        }
        let (_, pack, _) = pack_cache.as_ref().expect("pack chunk cached");
        let entry = pack
            .find_body(pair.body.hash)
            .ok_or(AdmissionError::Missing(pair.body.hash))?;
        unpack_verified_body(root, pack, entry, &pair.body, &wire_scratch)?
    } else {
        load(ObjectKind::Body, &pair.body, &wire_scratch).map_err(|e| {
            e.with_limit_context(Some(root), Some(ObjectKind::Body), Some(pair.body.hash))
        })?
    };
    normal::decode(&raw, scratch).map_err(|e| {
        AdmissionError::from(e).with_limit_context(
            Some(root),
            Some(ObjectKind::Body),
            Some(pair.body.hash),
        )
    })
}

mod parallel;
