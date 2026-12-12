//! Zstd-framed pooled closure packing and bounded streaming unpacking.
//! Packed chunks are stored under `ObjectKind::Body` in `CodeStore` and transferred
//! over the existing control socket protocol with zero wire-tag changes.
use super::{BodySource, ObjectKind};
use crate::code_store::CodeStore;
use crate::instances::BodyCode;
pub(crate) use hirsel_code_admission::packed::decode_pack;
#[cfg(test)]
pub(crate) use hirsel_code_admission::packed::decompress_pack;
use hirsel_core_ids::ContentHash;
use hirsel_core_ir::normal::PackedClosureBuilder;
use hirsel_core_ir::release_recipe::ObjectRef;
use std::{borrow::Cow, collections::BTreeMap, io, io::Read, sync::Arc};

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

/// Local bytes for a newly prepared pair. An absent payload is in the store.
pub(crate) type Payload = (BodyCode, Arc<[u8]>);
pub(crate) type PackInput = (ObjectRef, ObjectRef, Option<Payload>);

pub(crate) fn read(store: &CodeStore, kind: ObjectKind, object: ObjectRef) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    store.open(kind, object.hash)?.read_to_end(&mut bytes)?;
    Ok(bytes)
}

#[cfg(test)]
pub(crate) type PackItem = (ObjectRef, ObjectRef, Arc<[u8]>, Arc<[u8]>);

#[cfg(test)]
pub(crate) fn pack_body_bytes(
    store: &CodeStore,
    items: Vec<PackItem>,
) -> io::Result<(Vec<ObjectRef>, BTreeMap<ContentHash, u32>)> {
    pack_bodies(
        store,
        items
            .into_iter()
            .map(|(body, annex, code, sites)| (body, annex, Some((code.into(), sites))))
            .collect(),
    )
}

/// Pack canonical pairs into zstd-compressed `PackedClosure` chunks, store
/// each chunk in `store` under `ObjectKind::Body`, and return
/// `(sorted_packs, body_hash -> pack_idx)`. A chunk is a pure function of its
/// members' references, so a resident publisher republishes the object it
/// encoded for the same members instead of encoding them again.
pub(crate) fn pack_bodies(
    store: &CodeStore,
    items: Vec<PackInput>,
) -> io::Result<(Vec<ObjectRef>, BTreeMap<ContentHash, u32>)> {
    pack_bodies_with(store, items, |body, annex| {
        Ok((
            Arc::<[u8]>::from(read(store, ObjectKind::Body, body)?).into(),
            read(store, ObjectKind::Annex, annex)?.into(),
        ))
    })
}

/// Chunks are contiguous in body-hash order. When one member changes,
/// recover its unchanged neighbours from the old chunk instead of repeating
/// specialization. Keep only the upper bound and object ref per chunk.
#[derive(Default)]
pub(crate) struct ChunkRanges {
    ends: Vec<ContentHash>,
    packs: Vec<ObjectRef>,
}

impl ChunkRanges {
    fn payload(&self, source: &BodySource, body: ObjectRef, annex: ObjectRef) -> Option<Payload> {
        let index = self.ends.partition_point(|end| *end < body.hash);
        self.packs.get(index)?;
        let pair = hirsel_core_ir::release_recipe::BodyRef {
            body,
            annex,
            pack: Some(index.try_into().ok()?),
        };
        // This is a hint, potentially from another store or an evicted
        // generation. Only the current publication decides both references.
        let sites = source.read_annex(&pair).ok()?;
        if ObjectKind::Annex.hash(&sites) != annex.hash {
            return None;
        }
        let bytes = source.read_body(&pair).ok()?;
        if ObjectKind::Body.hash(&bytes) != body.hash {
            return None;
        }
        crate::meter::trace::count("recipe neighbours unpacked", 1);
        Some((Arc::<[u8]>::from(bytes).into(), sites.into()))
    }
}

/// Like [`pack_bodies`], resolving absent payloads only for chunks that miss
/// `PUBLISHED_PACKS` (or whose published pack is absent from `store`).
pub(crate) fn pack_bodies_with(
    store: &CodeStore,
    mut items: Vec<PackInput>,
    mut load_missing: impl FnMut(ObjectRef, ObjectRef) -> io::Result<Payload>,
) -> io::Result<(Vec<ObjectRef>, BTreeMap<ContentHash, u32>)> {
    let _phase = crate::meter::trace::span("recipe pack encode and store");
    if items.is_empty() {
        return Ok((Vec::new(), BTreeMap::new()));
    }
    let ranges = (crate::working_sets::retaining() && !store.is_cache())
        .then(|| crate::working_sets::CHUNK_RANGES.previous_or_default());
    let previous = ranges.as_ref().map(|slot| {
        let prior = std::mem::take(&mut *slot.lock().unwrap());
        let source = BodySource::store(store.clone(), None, &prior.packs);
        (prior, source)
    });
    let mut load_missing = |body, annex| {
        if let Some((prior, source)) = &previous
            && let Some(payload) = prior.payload(source, body, annex)
        {
            return Ok(payload);
        }
        load_missing(body, annex)
    };
    items.sort_unstable_by_key(|(body, ..)| body.hash);
    let mut chunks: Vec<(ObjectRef, Vec<ContentHash>)> = Vec::new();
    let mut members = Vec::new();
    let mut chunk_raw = 0usize;
    for (idx, (body, annex, ..)) in items.iter().enumerate() {
        let raw = (body.len as usize).saturating_add(annex.len as usize);
        if !members.is_empty() && chunk_raw.saturating_add(raw) > PACK_CHUNK_RAW_CAP {
            chunks.push(pack_chunk(
                store,
                &items,
                std::mem::take(&mut members),
                &mut load_missing,
            )?);
            chunk_raw = 0;
        }
        members.push(idx);
        chunk_raw = chunk_raw.saturating_add(raw);
        if ends_chunk(body.hash, raw) {
            chunks.push(pack_chunk(
                store,
                &items,
                std::mem::take(&mut members),
                &mut load_missing,
            )?);
            chunk_raw = 0;
        }
    }
    if !members.is_empty() {
        chunks.push(pack_chunk(store, &items, members, &mut load_missing)?);
    }

    if let Some(slot) = ranges {
        let (ends, packs) = chunks
            .iter()
            .map(|(pack, hashes)| (*hashes.last().expect("nonempty chunk"), *pack))
            .unzip();
        *slot.lock().unwrap() = ChunkRanges { ends, packs };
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
    items: &[PackInput],
    members: Vec<usize>,
    load_missing: &mut impl FnMut(ObjectRef, ObjectRef) -> io::Result<Payload>,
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
        let (body, annex, payload) = &items[idx];
        let loaded;
        let (body_bytes, annex_bytes) = match payload {
            Some((code, sites)) => (code.bytes(), Cow::Borrowed(sites.as_ref())),
            None => {
                loaded = load_missing(*body, *annex)?;
                (loaded.0.bytes(), Cow::Borrowed(loaded.1.as_ref()))
            }
        };
        builder
            .add_body(body.hash, &body_bytes, &annex_bytes)
            .map_err(|e| io::Error::other(format!("pack body {}: {e}", body.hash)))?;
        raw += body.len + annex.len;
    }
    let object = store.put(ObjectKind::Body, &compress_pack(&builder.encode())?)?;
    crate::working_sets::PUBLISHED_PACKS.insert(key, object);
    crate::meter::trace::count("recipe packs encoded", 1);
    crate::meter::trace::count("recipe pack raw bytes encoded", raw);
    Ok((object, hashes))
}
