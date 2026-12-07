//! Zstd-framed pooled closure packing and bounded streaming unpacking.
//! Packed chunks are stored under `ObjectKind::Body` in `CodeStore` and transferred
//! over the existing control socket protocol with zero wire-tag changes.
use super::ObjectKind;
use crate::code_store::CodeStore;
pub(crate) use hirsel_code_admission::packed::decode_pack;
#[cfg(test)]
pub(crate) use hirsel_code_admission::packed::decompress_pack;
use hirsel_core_ids::ContentHash;
use hirsel_core_ir::normal::PackedClosureBuilder;
use hirsel_core_ir::release_recipe::ObjectRef;
use std::{collections::BTreeMap, io, sync::Arc};

/// Zstd compression level for release closure pack chunks: fast to publish
/// (~15-30x reduction on pooled HIR closures) and fast to decompress on admission.
const PACK_ZSTD_LEVEL: i32 = 3;

/// Bound on raw uncompressed input bytes per pack chunk. Keeps peak
/// decompression working set bounded per chunk during streaming admission
/// and cold Place assembly.
pub(crate) use hirsel_code_admission::packed::PACK_CHUNK_RAW_CAP;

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
    hirsel_zstd::encode(raw, PACK_ZSTD_LEVEL)
}

/// One recipe pair to pack: its body and annex references and bytes.
pub(crate) type PackItem = (ObjectRef, ObjectRef, Arc<[u8]>, Arc<[u8]>);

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
