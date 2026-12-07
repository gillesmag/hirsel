//! Compact verified body summaries retained by a dev worker for its last admitted recipe.
//! Decoded `Module` and `Annex` allocations are streamed per body under `budget.scratch()`
//! and dropped after WF/slot/engine checks, except the decodes a next admission would
//! otherwise read again: the Serve entry before its constants bind, and the bodies the
//! binding checks open.
use super::*;
use hirsel_core_ir::release_recipe::BodyRef;
use hirsel_core_ir::static_data::StaticValue;
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

type Key = (ContentHash, u64);
type PairKey = (Key, Key);

fn key(object: &ObjectRef) -> Key {
    (object.hash, object.len)
}

#[derive(Clone)]
struct AnnexSummary {
    has_entry_params: bool,
    has_error_desc: bool,
    export_decl: Option<hirsel_core_ir::normal::ExportDeclaration>,
}

#[derive(Clone)]
struct CachedBody {
    identity: Identity,
    signature: ContentHash,
    slots: Vec<SlotContract>,
    constant_slots: Vec<hirsel_core_ids::DefPath>,
    pack_export: bool,
    function_count: usize,
    engine_row: [u8; engine::ROW],
    wf_ok: bool,
    /// Prepared coverage of the pair when these facts were checked: a covered
    /// annex is read as a frame and a covered body skips WF, so the facts hold
    /// only while the same coverage does.
    coverage: Coverage,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Coverage {
    body: bool,
    pair: bool,
}

impl Coverage {
    fn of(pair: &BodyRef, prepared: Option<&PreparedObjects>) -> Self {
        Self {
            body: prepared.is_some_and(|p| p.covers(pair)),
            pair: prepared.is_some_and(|p| p.covers_pair(pair)),
        }
    }
}

impl CachedBody {
    /// Facts checked without coverage were checked in full; covered facts
    /// replay only under the same coverage.
    fn holds(&self, pair: &BodyRef, prepared: Option<&PreparedObjects>) -> bool {
        let uncovered = Coverage {
            body: false,
            pair: false,
        };
        self.coverage == uncovered || self.coverage == Coverage::of(pair, prepared)
    }
}

/// Verified facts retained between builds or serving admissions in one dev session.
#[derive(Default)]
pub struct DevFrames {
    /// The compiler every fact below was checked by. Layout, WF and value
    /// hashing are its rules, so a fact replays only under the same compiler;
    /// admitting under another starts from no facts.
    compiler: Option<CompilerIdentity>,
    groups: BTreeMap<Key, Group>,
    bodies: BTreeMap<Key, CachedBody>,
    annexes: BTreeMap<(Key, Key), AnnexSummary>,
    values: BTreeMap<Key, (ContentHash, ContentHash, StaticValue)>,
    /// The exact recipe member table of each pack object whose chunk verified.
    packs: BTreeMap<Key, Arc<[PairKey]>>,
    /// The Serve entry as it decoded, before its constants bound.
    entry: Option<RetainedEntry>,
    /// Bodies a binding check decoded, by body key, with the bytes each charged.
    decoded: BTreeMap<Key, (Arc<DecodedBody>, usize)>,
    /// Constant-slot pairs whose slots bound these (claim, value object) rows
    /// and whose bound body passed WF under this coverage.
    bound: BTreeSet<BoundFact>,
}

/// A constant-slot pair, the (claim, value object) each slot binds in slot
/// order, and the coverage its bound body was checked under.
pub(super) type BoundFact = (PairKey, Vec<(ContentHash, ContentHash)>, Coverage);

#[derive(Clone)]
struct RetainedEntry {
    pair: PairKey,
    body: Arc<DecodedBody>,
    annex: Arc<Annex>,
    /// Bytes the full path's decode left absorbed into the request.
    bytes: usize,
}

pub(super) struct Frames<'a> {
    previous: Option<&'a DevFrames>,
    /// Read and hash-check a remembered object again before replaying its
    /// facts. A durable store's files can change between requests; a cache
    /// store checks each row once per process.
    reread: bool,
    pub(super) next: DevFrames,
    pub(super) replayed_packed_pairs: u64,
}

impl<'a> Frames<'a> {
    pub(super) fn new(previous: Option<&'a DevFrames>, reread: bool) -> Self {
        Self {
            previous,
            reread,
            next: DevFrames::default(),
            replayed_packed_pairs: 0,
        }
    }

    pub(super) fn previous(&self) -> Option<&'a DevFrames> {
        self.previous
    }

    pub(super) fn merge_bodies(&mut self, other: DevFrames) {
        self.next.bodies.extend(other.bodies);
        self.next.annexes.extend(other.annexes);
        if self.next.entry.is_none() {
            self.next.entry = other.entry;
        }
    }

    /// A body a binding check opens: the previous frames' decode of the same
    /// body, charged to `scratch` as its decode was, else `decode`'s, kept for
    /// the next admission. A durable store's body is decoded again.
    pub(super) fn binding_body(
        &mut self,
        pair: &BodyRef,
        scratch: &Debit<'_>,
        decode: impl FnOnce() -> Result<DecodedBody, AdmissionError>,
    ) -> Result<Arc<DecodedBody>, AdmissionError> {
        let k = key(&pair.body);
        let retained = self
            .previous
            .filter(|_| !self.reread)
            .and_then(|prior| prior.decoded.get(&k));
        let (body, bytes) = match retained {
            Some((body, bytes)) => {
                scratch.charge_bytes(*bytes).map_err(AdmissionError::from)?;
                (Arc::clone(body), *bytes)
            }
            None => {
                let before = scratch.held_bytes();
                let body = Arc::new(decode()?);
                (body, scratch.held_bytes() - before)
            }
        };
        if self.previous.is_some() {
            self.next.decoded.insert(k, (Arc::clone(&body), bytes));
        }
        Ok(body)
    }

    /// The bound fact of a constant-slot pair, carried forward when the
    /// previous frames hold it: its slots bind as before and need no decode.
    pub(super) fn bound_before(&mut self, fact: &BoundFact) -> bool {
        let hit = self
            .previous
            .is_some_and(|prior| prior.bound.contains(fact));
        if hit {
            self.next.bound.insert(fact.clone());
        }
        hit
    }

    pub(super) fn record_bound(&mut self, fact: BoundFact) {
        if self.previous.is_some() {
            self.next.bound.insert(fact);
        }
    }

    pub(super) fn bound_fact(
        pair: &BodyRef,
        values: Vec<(ContentHash, ContentHash)>,
        prepared: Option<&PreparedObjects>,
    ) -> BoundFact {
        (
            (key(&pair.body), key(&pair.annex)),
            values,
            Coverage::of(pair, prepared),
        )
    }

    pub(super) fn group(
        &mut self,
        object: &ObjectRef,
        budget: &Debit<'_>,
        load: impl FnOnce() -> Result<Vec<u8>, AdmissionError>,
    ) -> Result<Group, AdmissionError> {
        let k = key(object);
        let group = match self.previous.and_then(|prior| prior.groups.get(&k)) {
            Some(group) => {
                if self.reread {
                    load()?;
                }
                group.clone()
            }
            None => Group::decode(&load()?, budget)?,
        };
        if self.previous.is_some() {
            self.next.groups.insert(k, group.clone());
        }
        Ok(group)
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn stream_body(
        &mut self,
        root: ContentHash,
        idx: usize,
        pair: &BodyRef,
        recipe: &Recipe,
        budget: &Debit<'_>,
        supports_tag: &mut impl FnMut(EngineTag) -> bool,
        verify_core: &VerifyCore<'_>,
        trusted: Option<&PreparedObjects>,
        prepared: Option<&PreparedObjects>,
        seen_tags: &mut [u8; engine::ROW],
        first_engine_err: &mut Option<AdmissionError>,
        first_wf_err: &mut Option<AdmissionError>,
        entry_candidate: &mut Option<(usize, DecodedBody, Arc<Annex>)>,
        mut load: impl FnMut(ObjectKind, &ObjectRef, &Debit<'_>) -> Result<Vec<u8>, AdmissionError>,
    ) -> Result<BodySummary, AdmissionError> {
        if let Some((cached, annex)) = self.reusable(pair, prepared) {
            if self.reread {
                let wire_scratch = budget.scratch();
                load(ObjectKind::Body, &pair.body, &wire_scratch).map_err(|e| {
                    e.with_limit_context(Some(root), Some(ObjectKind::Body), Some(pair.body.hash))
                })?;
                load(ObjectKind::Annex, &pair.annex, &wire_scratch).map_err(|e| {
                    e.with_limit_context(Some(root), Some(ObjectKind::Annex), Some(pair.annex.hash))
                })?;
            }
            crate::meter::trace::count("admission pairs reused", 1);
            return self.replay(
                idx,
                pair,
                cached,
                annex,
                recipe,
                budget,
                supports_tag,
                seen_tags,
                first_engine_err,
                entry_candidate,
            );
        }
        crate::meter::trace::count("admission pairs decoded", 1);

        // Stream-verify this body under a per-body scratch debit. Everything except the
        // compact summary (and the single Serve entry) is dropped and refunded on exit.
        let wire_scratch = budget.scratch();
        let bytes = load(ObjectKind::Body, &pair.body, &wire_scratch).map_err(|e| {
            e.with_limit_context(Some(root), Some(ObjectKind::Body), Some(pair.body.hash))
        })?;
        let annex_bytes = load(ObjectKind::Annex, &pair.annex, &wire_scratch).map_err(|e| {
            e.with_limit_context(Some(root), Some(ObjectKind::Annex), Some(pair.annex.hash))
        })?;
        self.verify_body_payload(
            root,
            idx,
            pair,
            bytes,
            Cow::Owned(annex_bytes),
            wire_scratch,
            recipe,
            budget,
            supports_tag,
            verify_core,
            trusted,
            prepared,
            seen_tags,
            first_engine_err,
            first_wf_err,
            entry_candidate,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn stream_packed_body(
        &mut self,
        root: ContentHash,
        idx: usize,
        pair: &BodyRef,
        pack: &hirsel_core_ir::normal::PackedClosure,
        pack_entry: usize,
        recipe: &Recipe,
        budget: &Debit<'_>,
        supports_tag: &mut impl FnMut(EngineTag) -> bool,
        verify_core: &VerifyCore<'_>,
        trusted: Option<&PreparedObjects>,
        prepared: Option<&PreparedObjects>,
        seen_tags: &mut [u8; engine::ROW],
        first_engine_err: &mut Option<AdmissionError>,
        first_wf_err: &mut Option<AdmissionError>,
        entry_candidate: &mut Option<(usize, DecodedBody, Arc<Annex>)>,
    ) -> Result<BodySummary, AdmissionError> {
        let wire_scratch = budget.scratch();
        let body_bytes =
            packed::unpack_verified_body(root, pack, pack_entry, &pair.body, &wire_scratch)?;
        let annex_bytes = pack.annex_bytes(pack_entry);
        if annex_bytes.len() as u64 != pair.annex.len {
            return Err(AdmissionError::Hash(pair.annex.hash));
        }
        check_hash(ObjectKind::Annex.hash(annex_bytes), pair.annex.hash)?;
        // A repacked member can keep its verified pair. Authenticate its
        // current bytes before using the facts from its previous pack.
        if let Some((cached, annex)) = self.reusable(pair, prepared) {
            drop((body_bytes, wire_scratch));
            self.replayed_packed_pairs += 1;
            return self.replay(
                idx,
                pair,
                cached,
                annex,
                recipe,
                budget,
                supports_tag,
                seen_tags,
                first_engine_err,
                entry_candidate,
            );
        }
        self.verify_body_payload(
            root,
            idx,
            pair,
            body_bytes,
            Cow::Borrowed(annex_bytes),
            wire_scratch,
            recipe,
            budget,
            supports_tag,
            verify_core,
            trusted,
            prepared,
            seen_tags,
            first_engine_err,
            first_wf_err,
            entry_candidate,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn verify_body_payload(
        &mut self,
        root: ContentHash,
        idx: usize,
        pair: &BodyRef,
        bytes: Vec<u8>,
        annex_bytes: Cow<'_, [u8]>,
        wire_scratch: Debit<'_>,
        recipe: &Recipe,
        budget: &Debit<'_>,
        supports_tag: &mut impl FnMut(EngineTag) -> bool,
        verify_core: &VerifyCore<'_>,
        trusted: Option<&PreparedObjects>,
        prepared: Option<&PreparedObjects>,
        seen_tags: &mut [u8; engine::ROW],
        first_engine_err: &mut Option<AdmissionError>,
        first_wf_err: &mut Option<AdmissionError>,
        entry_candidate: &mut Option<(usize, DecodedBody, Arc<Annex>)>,
    ) -> Result<BodySummary, AdmissionError> {
        let core_key = key(&pair.body);
        let annex_key = key(&pair.annex);
        let pair_key = (core_key, annex_key);

        let mut check_requirement =
            |req: engine::Requirement,
             identity: &Identity,
             seen_tags: &mut [u8; engine::ROW],
             first_engine_err: &mut Option<AdmissionError>| {
                check_requirement(
                    req,
                    identity,
                    recipe,
                    budget,
                    supports_tag,
                    seen_tags,
                    first_engine_err,
                )
            };

        let body_scratch = budget.scratch();
        let mut decoded = normal::decode(&bytes, &body_scratch).map_err(|e| {
            AdmissionError::from(e).with_limit_context(
                Some(root),
                Some(ObjectKind::Body),
                Some(pair.body.hash),
            )
        })?;

        let identity = decoded.identity(FuncId(0), budget).map_err(|e| {
            AdmissionError::from(e).with_limit_context(
                Some(root),
                Some(ObjectKind::Body),
                Some(pair.body.hash),
            )
        })?;
        let signature = decoded.signature(FuncId(0), budget).map_err(|e| {
            AdmissionError::from(e).with_limit_context(
                Some(root),
                Some(ObjectKind::Body),
                Some(pair.body.hash),
            )
        })?;
        let slots = SlotContract::read_all(&mut decoded, budget).map_err(|e| {
            AdmissionError::from(e).with_limit_context(
                Some(root),
                Some(ObjectKind::Body),
                Some(pair.body.hash),
            )
        })?;
        if !decoded.constant_slots.is_empty() {
            budget
                .allocation::<hirsel_core_ids::DefPath>(decoded.constant_slots.len())
                .map_err(|e| {
                    AdmissionError::from(e).with_limit_context(
                        Some(root),
                        Some(ObjectKind::Body),
                        Some(pair.body.hash),
                    )
                })?;
        }
        let constant_slots = decoded.constant_slots.clone();
        let pack_export = decoded.module.functions[0].pack_export;
        let function_count = decoded.module.functions.len();
        let annex = if trusted.is_some_and(|p| p.covers_pair(pair)) {
            Annex::read_frame(&annex_bytes, function_count, &body_scratch)
        } else {
            Annex::decode(&annex_bytes, &decoded.module, &body_scratch)
        }
        .map_err(|e| {
            AdmissionError::from(e).with_limit_context(
                Some(root),
                Some(ObjectKind::Annex),
                Some(pair.annex.hash),
            )
        })?;
        drop((bytes, annex_bytes, wire_scratch));

        let has_entry_params = annex.1.is_some();
        let has_error_desc = annex.2.is_some();
        let export_decl = annex.3.clone();

        let mut engine_row = [0u8; engine::ROW];
        let collect_row = self.previous.is_some();
        if let Some(row) = trusted.and_then(|library| library.engine_row(pair.body.hash)) {
            if collect_row {
                engine_row.copy_from_slice(row);
            }
            engine::visit_installed(row, |req| {
                check_requirement(req, &identity, seen_tags, first_engine_err)
            })
            .map_err(|e| {
                e.with_limit_context(Some(root), Some(ObjectKind::Body), Some(pair.body.hash))
            })?;
        } else {
            engine::visit(&decoded.module, |req| {
                if collect_row {
                    req.insert(&mut engine_row);
                }
                check_requirement(req, &identity, seen_tags, first_engine_err)
            })
            .map_err(|e| {
                e.with_limit_context(Some(root), Some(ObjectKind::Body), Some(pair.body.hash))
            })?;
        }

        let mut wf_ok = true;
        if constant_slots.is_empty() && !self.verified_core(pair, prepared) {
            let wf_scratch = budget.scratch();
            match verify_core.check(pair, &decoded, prepared, &wf_scratch) {
                Ok(()) => {}
                Err(err @ AdmissionError::Limit(..)) => {
                    return Err(err.with_limit_context(
                        Some(root),
                        Some(ObjectKind::Body),
                        Some(pair.body.hash),
                    ));
                }
                Err(err) => {
                    wf_ok = false;
                    first_wf_err.get_or_insert(err);
                }
            }
            drop(wf_scratch);
        }

        if has_entry_params && entry_candidate.is_none() {
            let bytes = body_scratch.held_bytes();
            budget.absorb(body_scratch);
            let annex = Arc::new(annex);
            if self.previous.is_some() {
                self.next.entry = Some(RetainedEntry {
                    pair: pair_key,
                    body: Arc::new(decoded.clone()),
                    annex: Arc::clone(&annex),
                    bytes,
                });
            }
            *entry_candidate = Some((idx, decoded, annex));
        } else {
            drop((decoded, annex, body_scratch));
        }

        if self.previous.is_some() {
            self.next.bodies.insert(
                core_key,
                CachedBody {
                    identity: identity.clone(),
                    signature,
                    slots: slots.clone(),
                    constant_slots: constant_slots.clone(),
                    pack_export,
                    function_count,
                    engine_row,
                    wf_ok,
                    coverage: Coverage::of(pair, prepared),
                },
            );
            self.next.annexes.insert(
                pair_key,
                AnnexSummary {
                    has_entry_params,
                    has_error_desc,
                    export_decl: export_decl.clone(),
                },
            );
        }

        Ok(BodySummary {
            identity,
            signature,
            slots,
            constant_slots,
            pack_export,
            function_count,
            has_entry_params,
            has_error_desc,
            export_decl,
            values: Vec::new(),
        })
    }

    fn verified_core(&self, pair: &BodyRef, prepared: Option<&PreparedObjects>) -> bool {
        self.previous
            .and_then(|prior| prior.bodies.get(&key(&pair.body)))
            .is_some_and(|body| body.wf_ok && body.holds(pair, prepared))
    }

    /// The previous facts for `pair` when they replay without decoding: an
    /// unchanged body and annex that passed WF under coverage that still
    /// holds. A constant-slot body's facts precede its binding, which
    /// [`Frames::bound_before`] replays. The Serve entry replays only from
    /// its retained decode.
    fn reusable(
        &self,
        pair: &BodyRef,
        prepared: Option<&PreparedObjects>,
    ) -> Option<(&'a CachedBody, &'a AnnexSummary)> {
        let prior = self.previous?;
        let pair_key = (key(&pair.body), key(&pair.annex));
        let cached = prior.bodies.get(&pair_key.0)?;
        let annex = prior.annexes.get(&pair_key)?;
        let entry = || prior.entry.as_ref().is_some_and(|e| e.pair == pair_key);
        (cached.wf_ok && cached.holds(pair, prepared) && (!annex.has_entry_params || entry()))
            .then_some((cached, annex))
    }

    /// Ask the engine the remembered questions of `pair` in body order and
    /// carry its facts into the next frames.
    #[allow(clippy::too_many_arguments)]
    fn replay(
        &mut self,
        idx: usize,
        pair: &BodyRef,
        cached: &CachedBody,
        annex: &AnnexSummary,
        recipe: &Recipe,
        budget: &Debit<'_>,
        supports_tag: &mut impl FnMut(EngineTag) -> bool,
        seen_tags: &mut [u8; engine::ROW],
        first_engine_err: &mut Option<AdmissionError>,
        entry_candidate: &mut Option<(usize, DecodedBody, Arc<Annex>)>,
    ) -> Result<BodySummary, AdmissionError> {
        engine::visit_installed(&cached.engine_row, |req| {
            check_requirement(
                req,
                &cached.identity,
                recipe,
                budget,
                supports_tag,
                seen_tags,
                first_engine_err,
            )
        })?;
        if annex.has_entry_params && entry_candidate.is_none() {
            let entry = (self.previous.and_then(|prior| prior.entry.as_ref()))
                .expect("a reusable entry pair has its retained decode");
            // As the full path absorbs the entry's decode into the request.
            budget.charge_bytes(entry.bytes).map_err(|e| {
                AdmissionError::from(e).with_limit_context(
                    None,
                    Some(ObjectKind::Body),
                    Some(pair.body.hash),
                )
            })?;
            *entry_candidate = Some((idx, (*entry.body).clone(), Arc::clone(&entry.annex)));
            self.next.entry = Some(entry.clone());
        }
        let core_key = key(&pair.body);
        self.next.bodies.insert(core_key, cached.clone());
        self.next
            .annexes
            .insert((core_key, key(&pair.annex)), annex.clone());
        Ok(BodySummary {
            identity: cached.identity.clone(),
            signature: cached.signature,
            slots: cached.slots.clone(),
            constant_slots: cached.constant_slots.clone(),
            pack_export: cached.pack_export,
            function_count: cached.function_count,
            has_entry_params: annex.has_entry_params,
            has_error_desc: annex.has_error_desc,
            export_decl: annex.export_decl.clone(),
            values: Vec::new(),
        })
    }

    /// The member table of a pack whose `members` are recipe body indices, when
    /// these frames retain facts.
    pub(super) fn pack_table(&self, recipe: &Recipe, members: &[usize]) -> Option<Arc<[PairKey]>> {
        self.previous?;
        Some(
            members
                .iter()
                .map(|&idx| {
                    (
                        key(&recipe.bodies[idx].body),
                        key(&recipe.bodies[idx].annex),
                    )
                })
                .collect(),
        )
    }

    /// Replay every member of `pack` when the previous frames verified this
    /// exact object with this exact member table and every member replays.
    /// Equal pack bytes decode to the same rows, so Extra, Missing and annex
    /// hash refusals cannot differ from the verified chunk's. A durable pack is
    /// read and hash-checked first. Returns None to take the full path.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn replay_pack(
        &mut self,
        root: ContentHash,
        pack: &ObjectRef,
        table: &Arc<[PairKey]>,
        members: &[usize],
        recipe: &Recipe,
        budget: &Debit<'_>,
        supports_tag: &mut impl FnMut(EngineTag) -> bool,
        prepared: Option<&PreparedObjects>,
        seen_tags: &mut [u8; engine::ROW],
        first_engine_err: &mut Option<AdmissionError>,
        entry_candidate: &mut Option<(usize, DecodedBody, Arc<Annex>)>,
        slots: &mut [Option<BodySummary>],
        load: &mut impl FnMut(ObjectKind, &ObjectRef, &Debit<'_>) -> Result<Vec<u8>, AdmissionError>,
    ) -> Result<bool, AdmissionError> {
        let Some(prior) = self.previous else {
            return Ok(false);
        };
        if prior.packs.get(&key(pack)) != Some(table)
            || !members
                .iter()
                .all(|&idx| self.reusable(&recipe.bodies[idx], prepared).is_some())
        {
            return Ok(false);
        }
        if self.reread {
            load(ObjectKind::Body, pack, &budget.scratch()).map_err(|e| {
                e.with_limit_context(Some(root), Some(ObjectKind::Body), Some(pack.hash))
            })?;
        }
        for &idx in members {
            let pair = &recipe.bodies[idx];
            budget.check().map_err(|e| {
                AdmissionError::from(e).with_limit_context(
                    Some(root),
                    Some(ObjectKind::Body),
                    Some(pair.body.hash),
                )
            })?;
            let (cached, annex) = self
                .reusable(pair, prepared)
                .expect("checked above against unchanged previous frames");
            slots[idx] = Some(self.replay(
                idx,
                pair,
                cached,
                annex,
                recipe,
                budget,
                supports_tag,
                seen_tags,
                first_engine_err,
                entry_candidate,
            )?);
        }
        self.record_pack(pack, table.clone());
        crate::meter::trace::count("admission packs reused", 1);
        crate::meter::trace::count("admission pairs reused", members.len() as u64);
        Ok(true)
    }

    /// Remember the member table of a pack whose chunk verified.
    pub(super) fn record_pack(&mut self, pack: &ObjectRef, table: Arc<[PairKey]>) {
        self.next.packs.insert(key(pack), table);
    }

    pub(super) fn value(
        &mut self,
        object: &ObjectRef,
        budget: &Debit<'_>,
        load: impl FnOnce() -> Result<Vec<u8>, AdmissionError>,
    ) -> Result<(ContentHash, ContentHash, StaticValue), AdmissionError> {
        let k = key(object);
        let value = match self.previous.and_then(|prior| prior.values.get(&k)) {
            Some(value) => {
                if self.reread {
                    load()?;
                }
                value.clone()
            }
            None => {
                let (hash, value) =
                    hirsel_core_ir::static_data::decode_value_object(&load()?, budget)?;
                (hash, object.hash, value)
            }
        };
        if self.previous.is_some() {
            self.next.values.insert(k, value.clone());
        }
        Ok(value)
    }
}

fn check_requirement(
    req: engine::Requirement,
    identity: &Identity,
    recipe: &Recipe,
    budget: &Debit<'_>,
    supports_tag: &mut impl FnMut(EngineTag) -> bool,
    seen_tags: &mut [u8; engine::ROW],
    first_engine_err: &mut Option<AdmissionError>,
) -> Result<(), AdmissionError> {
    budget.check()?;
    if let engine::Requirement::Tag(_) = req
        && !engine::insert_tag(seen_tags, req)
    {
        return Ok(());
    }
    if first_engine_err.is_none()
        && let Err(err) = req.check(identity, recipe, supports_tag)
    {
        *first_engine_err = Some(err);
    }
    Ok(())
}

impl DevFrames {
    /// Keep at most [`crate::working_sets::GENERATION_ROWS`] rows of each
    /// replay table.
    pub(super) fn capped(mut self) -> Self {
        use crate::working_sets::{GENERATION_ROWS, cap_rows};
        cap_rows(&mut self.groups, GENERATION_ROWS);
        cap_rows(&mut self.bodies, GENERATION_ROWS);
        cap_rows(&mut self.annexes, GENERATION_ROWS);
        cap_rows(&mut self.values, GENERATION_ROWS);
        cap_rows(&mut self.packs, GENERATION_ROWS);
        cap_rows(&mut self.decoded, GENERATION_ROWS);
        while self.bound.len() > GENERATION_ROWS {
            self.bound.pop_last();
        }
        self
    }

    /// Verify a serving closure using this session's previous facts.
    /// The serving verifier still refuses foreign input before resolving it.
    pub fn admit_serving(
        &mut self,
        compiler: CompilerIdentity,
        store: &CodeStore,
        root: ContentHash,
        limits: &super::AdmissionLimits,
    ) -> Result<VerifiedRelease, AdmissionError> {
        self.checked_by(compiler);
        let verified = super::prepared::admit_local_with_verifier::<false>(
            store,
            root,
            limits,
            &NativeSemantics,
            HostInstallation::Current(compiler),
            VerifyCore::Dev {
                frames: self,
                reread: !store.is_cache(),
                hold: false,
            },
        );
        self.compiler = Some(compiler);
        verified
    }

    /// Drop every fact a different compiler checked.
    fn checked_by(&mut self, compiler: CompilerIdentity) {
        if self.compiler != Some(compiler) {
            *self = Self {
                compiler: Some(compiler),
                ..Self::default()
            };
        }
    }

    pub(crate) fn admit(
        &mut self,
        compiler: CompilerIdentity,
        store: &CodeStore,
        root: ContentHash,
    ) -> Result<VerifiedRelease, AdmissionError> {
        self.checked_by(compiler);
        let verified = super::prepared::admit_local_with_verifier::<true>(
            store,
            root,
            &limits::local_admission_limits(),
            &NativeSemantics,
            HostInstallation::Current(compiler),
            VerifyCore::Dev {
                frames: self,
                reread: !store.is_cache(),
                hold: true,
            },
        );
        self.compiler = Some(compiler);
        verified
    }
}
