use super::*;
use crate::fast_map::FxHashMap;
use crate::identity_ids::{IdentityIds, SharedInterner};
use hirsel_core_ir::release_recipe::BodyRef;
use hirsel_core_ir::static_data::StaticValue;
use std::borrow::Cow;
use std::collections::BTreeSet;
use std::sync::{Arc, OnceLock};

type Key = (ContentHash, u64);
type PairKey = (Key, Key);

fn key(object: &ObjectRef) -> Key {
    (object.hash, object.len)
}

struct AnnexSummary {
    key: Key,
    has_entry_params: bool,
    has_error_desc: bool,
    export_decl: Option<hirsel_core_ir::normal::ExportDeclaration>,
}

struct CachedBody {
    annex: AnnexSummary,
    identity: Identity,
    signature: ContentHash,
    slots: Arc<[SlotContract]>,
    constant_slots: Vec<hirsel_core_ids::DefPath>,
    pack_export: bool,
    has_pack_exports: bool,
    function_count: usize,
    engine_row: [u8; engine::ROW],
    wf_ok: bool,
    ids: OnceLock<IdentityIds>,
}

struct CachedGroup {
    group: Arc<Group>,
    addresses: Arc<[ContentHash]>,
}

struct CachedInstalledBody {
    identity: Identity,
    signature: ContentHash,
    slots: Arc<[SlotContract]>,
    pack_export: bool,
    has_pack_exports: bool,
    function_count: usize,
    has_error_desc: bool,
    export_decl: Option<hirsel_core_ir::normal::ExportDeclaration>,
    requirements: Box<[u16]>,
    members_debit: usize,
    slots_debit: usize,
    bytes_debit: usize,
    ids: OnceLock<IdentityIds>,
}

#[derive(Default)]
pub struct DevFrames {
    groups: FxHashMap<Key, Arc<CachedGroup>>,
    // A canonical recipe lists each body once. The WF verdict belongs
    // to the body alone, while replay must match its annex as well.
    bodies: FxHashMap<Key, Arc<CachedBody>>,
    installed_bodies: FxHashMap<PairKey, Arc<CachedInstalledBody>>,
    values: FxHashMap<Key, (ContentHash, ContentHash, StaticValue)>,
    packs: FxHashMap<Key, Arc<[PairKey]>>,
    /// The Serve entry as it decoded, before its constants bound.
    entry: Option<RetainedEntry>,
    decoded: FxHashMap<Key, (Arc<DecodedBody>, usize)>,
    bound: BTreeSet<BoundFact>,
    /// The ids every cached body's identities were given. It lives exactly
    /// as long as the facts that hold its ids.
    interner: SharedInterner,
}

pub(super) type BoundFact = (PairKey, Vec<(ContentHash, ContentHash)>);

#[derive(Clone)]
struct RetainedEntry {
    pair: PairKey,
    body: Arc<DecodedBody>,
    annex: Arc<Annex>,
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
    // Speculative workers must not prime the runtime cache for a serial fallback.
    pub(super) deferred: Option<Vec<ContentHash>>,
}

impl<'a> Frames<'a> {
    pub(super) fn new(previous: Option<&'a DevFrames>, reread: bool) -> Self {
        Self {
            previous,
            reread,
            next: DevFrames {
                interner: previous
                    .map(|prior| prior.interner.clone())
                    .unwrap_or_default(),
                ..DevFrames::default()
            },
            replayed_packed_pairs: 0,
            deferred: None,
        }
    }

    pub(super) fn previous(&self) -> Option<&'a DevFrames> {
        self.previous
    }

    pub(super) fn merge_bodies(&mut self, other: DevFrames) {
        self.next.bodies.extend(other.bodies);
        self.next.installed_bodies.extend(other.installed_bodies);
        if self.next.entry.is_none() {
            self.next.entry = other.entry;
        }
    }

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

    /// Each body's and slot's exact identity id, in recipe body order. A
    /// body whose facts this session cached keeps the ids it was given when
    /// it was decoded; only the bodies decoded by this admission intern.
    pub(super) fn identity_ids(
        &mut self,
        recipe: &Recipe,
        bodies: &[BodySummary],
    ) -> Vec<IdentityIds> {
        let handle = self.next.interner.clone();
        let mut interner = None;
        let next = &self.next;
        let cached = self.previous.is_some();
        bodies
            .iter()
            .zip(&recipe.bodies)
            .map(|(summary, pair)| {
                // The row this admission recorded for the body, when it is
                // the row the summary came from: same slot table and identity.
                let row = cached
                    .then(|| {
                        let pair_key = (key(&pair.body), key(&pair.annex));
                        let installed = next.installed_bodies.get(&pair_key).and_then(|row| {
                            (Arc::ptr_eq(&row.slots, &summary.slots)
                                && row.identity == summary.identity)
                                .then_some(&row.ids)
                        });
                        installed.or_else(|| {
                            next.bodies.get(&pair_key.0).and_then(|row| {
                                (Arc::ptr_eq(&row.slots, &summary.slots)
                                    && row.identity == summary.identity)
                                    .then_some(&row.ids)
                            })
                        })
                    })
                    .flatten();
                if let Some(ids) = row.and_then(OnceLock::get) {
                    return ids.clone();
                }
                let interner = interner.get_or_insert_with(|| handle.lock());
                let ids = IdentityIds {
                    body: interner.intern(&summary.identity),
                    slots: summary
                        .slots
                        .iter()
                        .map(|slot| interner.intern(&slot.identity))
                        .collect(),
                };
                if let Some(row) = row {
                    let _ = row.set(ids.clone());
                }
                ids
            })
            .collect()
    }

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

    pub(super) fn bound_fact(pair: &BodyRef, values: Vec<(ContentHash, ContentHash)>) -> BoundFact {
        ((key(&pair.body), key(&pair.annex)), values)
    }

    pub(super) fn group(
        &mut self,
        object: &ObjectRef,
        trusted: Option<PreparedEvidence<'_>>,
        budget: &Debit<'_>,
        load: impl FnOnce() -> Result<Vec<u8>, AdmissionError>,
    ) -> Result<(Arc<Group>, Option<Arc<[ContentHash]>>), AdmissionError> {
        let k = key(object);
        let cached = match self.previous.and_then(|prior| prior.groups.get(&k)) {
            Some(cached) => {
                if self.reread
                    && !trusted.is_some_and(|p| p.contains(ObjectKind::Group, object.hash))
                {
                    load()?;
                }
                Arc::clone(cached)
            }
            None => {
                let group = Arc::new(Group::decode(&load()?, budget)?);
                if self.previous.is_some() {
                    let addresses: Arc<[ContentHash]> = (0..group.members.len())
                        .map(|m| Group::member_address(object.hash, m as u32))
                        .collect();
                    Arc::new(CachedGroup { group, addresses })
                } else {
                    return Ok((group, None));
                }
            }
        };
        if self.previous.is_some() {
            self.next.groups.insert(k, Arc::clone(&cached));
        }
        Ok((
            Arc::clone(&cached.group),
            Some(Arc::clone(&cached.addresses)),
        ))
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
        prepared: Option<PreparedEvidence<'_>>,
        seen_tags: &mut [u8; engine::ROW],
        first_engine_err: &mut Option<AdmissionError>,
        first_wf_err: &mut Option<AdmissionError>,
        entry_candidate: &mut Option<(usize, DecodedBody, Arc<Annex>)>,
        mut load: impl FnMut(ObjectKind, &ObjectRef, &Debit<'_>) -> Result<Vec<u8>, AdmissionError>,
    ) -> Result<BodySummary, AdmissionError> {
        if let Some(summary) = self.installed_body(
            root,
            pair,
            recipe,
            budget,
            prepared,
            supports_tag,
            seen_tags,
            first_engine_err,
        )? {
            return Ok(summary);
        }
        if let Some(cached) = self.reusable(pair) {
            if self.reread {
                let wire_scratch = budget.scratch();
                load(ObjectKind::Body, &pair.body, &wire_scratch).map_err(|e| {
                    e.with_limit_context(Some(root), Some(ObjectKind::Body), Some(pair.body.hash))
                })?;
                load(ObjectKind::Annex, &pair.annex, &wire_scratch).map_err(|e| {
                    e.with_limit_context(Some(root), Some(ObjectKind::Annex), Some(pair.annex.hash))
                })?;
            }
            hirsel_meter::trace::count("admission pairs reused", 1);
            return self.replay(
                idx,
                pair,
                cached,
                recipe,
                budget,
                supports_tag,
                seen_tags,
                first_engine_err,
                entry_candidate,
            );
        }
        hirsel_meter::trace::count("admission pairs decoded", 1);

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
        prepared: Option<PreparedEvidence<'_>>,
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
        if let Some(summary) = self.installed_body(
            root,
            pair,
            recipe,
            budget,
            prepared,
            supports_tag,
            seen_tags,
            first_engine_err,
        )? {
            return Ok(summary);
        }
        // A repacked member can keep its verified pair. Authenticate its
        // current bytes before using the facts from its previous pack.
        if let Some(cached) = self.reusable(pair) {
            drop((body_bytes, wire_scratch));
            self.replayed_packed_pairs += 1;
            return self.replay(
                idx,
                pair,
                cached,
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
        let slots: Arc<[SlotContract]> = SlotContract::read_all(&mut decoded, budget)
            .map_err(|e| {
                AdmissionError::from(e).with_limit_context(
                    Some(root),
                    Some(ObjectKind::Body),
                    Some(pair.body.hash),
                )
            })?
            .into();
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
        let has_pack_exports = decoded
            .module
            .functions
            .iter()
            .any(|f| f.pack_export && f.body.is_some());
        let function_count = decoded.module.functions.len();
        let annex = Annex::decode(&annex_bytes, &decoded.module, &body_scratch).map_err(|e| {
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
        engine::visit(&decoded.module, |req| {
            if collect_row {
                req.insert(&mut engine_row);
            }
            check_requirement(req, &identity, seen_tags, first_engine_err)
        })
        .map_err(|e| {
            e.with_limit_context(Some(root), Some(ObjectKind::Body), Some(pair.body.hash))
        })?;

        let mut wf_ok = true;
        if constant_slots.is_empty() && !self.verified_core(pair) {
            let wf_scratch = budget.scratch();
            match verify_core.check(pair, &decoded, None, &wf_scratch, self.deferred.as_mut()) {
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
                Arc::new(CachedBody {
                    annex: AnnexSummary {
                        key: annex_key,
                        has_entry_params,
                        has_error_desc,
                        export_decl: export_decl.clone(),
                    },
                    identity: identity.clone(),
                    signature,
                    slots: slots.clone(),
                    constant_slots: constant_slots.clone(),
                    pack_export,
                    has_pack_exports,
                    function_count,
                    engine_row,
                    wf_ok,
                    ids: OnceLock::new(),
                }),
            );
        }

        Ok(BodySummary {
            identity,
            signature,
            slots,
            constant_slots,
            pack_export,
            has_pack_exports,
            function_count,
            has_entry_params,
            has_error_desc,
            export_decl,
            values: Vec::new(),
        })
    }

    fn verified_core(&self, pair: &BodyRef) -> bool {
        self.previous
            .and_then(|prior| prior.bodies.get(&key(&pair.body)))
            .is_some_and(|body| body.wf_ok)
    }

    fn reusable(&self, pair: &BodyRef) -> Option<&'a Arc<CachedBody>> {
        let prior = self.previous?;
        let pair_key = (key(&pair.body), key(&pair.annex));
        let cached = prior.bodies.get(&pair_key.0)?;
        let annex = &cached.annex;
        let entry = || prior.entry.as_ref().is_some_and(|e| e.pair == pair_key);
        (cached.wf_ok && annex.key == pair_key.1 && (!annex.has_entry_params || entry()))
            .then_some(cached)
    }

    #[allow(clippy::too_many_arguments)]
    fn replay(
        &mut self,
        idx: usize,
        pair: &BodyRef,
        cached: &Arc<CachedBody>,
        recipe: &Recipe,
        budget: &Debit<'_>,
        supports_tag: &mut impl FnMut(EngineTag) -> bool,
        seen_tags: &mut [u8; engine::ROW],
        first_engine_err: &mut Option<AdmissionError>,
        entry_candidate: &mut Option<(usize, DecodedBody, Arc<Annex>)>,
    ) -> Result<BodySummary, AdmissionError> {
        let annex = &cached.annex;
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
        self.next.bodies.insert(core_key, Arc::clone(cached));
        Ok(BodySummary {
            identity: cached.identity.clone(),
            signature: cached.signature,
            slots: cached.slots.clone(),
            constant_slots: cached.constant_slots.clone(),
            pack_export: cached.pack_export,
            has_pack_exports: cached.has_pack_exports,
            function_count: cached.function_count,
            has_entry_params: annex.has_entry_params,
            has_error_desc: annex.has_error_desc,
            export_decl: annex.export_decl.clone(),
            values: Vec::new(),
        })
    }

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
                .all(|&idx| self.reusable(&recipe.bodies[idx]).is_some())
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
            let cached = self
                .reusable(pair)
                .expect("checked above against unchanged previous frames");
            slots[idx] = Some(self.replay(
                idx,
                pair,
                cached,
                recipe,
                budget,
                supports_tag,
                seen_tags,
                first_engine_err,
                entry_candidate,
            )?);
        }
        self.record_pack(pack, table.clone());
        hirsel_meter::trace::count("admission packs reused", 1);
        hirsel_meter::trace::count("admission pairs reused", members.len() as u64);
        Ok(true)
    }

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
    #[allow(clippy::too_many_arguments)]
    fn installed_body(
        &mut self,
        root: ContentHash,
        pair: &BodyRef,
        recipe: &Recipe,
        budget: &Debit<'_>,
        prepared: Option<PreparedEvidence<'_>>,
        supports_tag: &mut impl FnMut(EngineTag) -> bool,
        seen_tags: &mut [u8; engine::ROW],
        first_engine_err: &mut Option<AdmissionError>,
    ) -> Result<Option<BodySummary>, AdmissionError> {
        let Some(prepared) = prepared else {
            return Ok(None);
        };
        if budget.limit_depth() < hirsel_core_ir::decode::NESTING {
            return Ok(None);
        }
        let pair_key = (key(&pair.body), key(&pair.annex));
        if let Some(hit) = self
            .previous
            .and_then(|prior| prior.installed_bodies.get(&pair_key))
            && prepared.covers_installed_pair(pair)
        {
            let ctx = |e: AdmissionError| {
                e.with_limit_context(Some(root), Some(ObjectKind::Body), Some(pair.body.hash))
            };
            budget
                .charge_members(hit.members_debit)
                .map_err(|e| ctx(AdmissionError::from(e)))?;
            budget
                .charge_slots(hit.slots_debit)
                .map_err(|e| ctx(AdmissionError::from(e)))?;
            budget
                .charge_bytes(hit.bytes_debit)
                .map_err(|e| ctx(AdmissionError::from(e)))?;
            for &code in &hit.requirements {
                check_requirement(
                    engine::Requirement::from_code(code)?,
                    &hit.identity,
                    recipe,
                    budget,
                    supports_tag,
                    seen_tags,
                    first_engine_err,
                )?;
            }
            self.next.installed_bodies.insert(pair_key, Arc::clone(hit));
            hirsel_meter::trace::count("admission installed pairs", 1);
            return Ok(Some(BodySummary {
                identity: hit.identity.clone(),
                signature: hit.signature,
                slots: Arc::clone(&hit.slots),
                constant_slots: Vec::new(),
                pack_export: hit.pack_export,
                has_pack_exports: hit.has_pack_exports,
                function_count: hit.function_count,
                has_entry_params: false,
                has_error_desc: hit.has_error_desc,
                export_decl: hit.export_decl.clone(),
                values: Vec::new(),
            }));
        }
        let before = budget.held_bytes();
        let Some((abi, requirements, members_debit, slots_debit)) =
            prepared.member_abi(pair, budget).map_err(|error| {
                error.with_limit_context(Some(root), Some(ObjectKind::Body), Some(pair.body.hash))
            })?
        else {
            return Ok(None);
        };
        let bytes_debit = budget.held_bytes().saturating_sub(before);
        let mut req_codes = if self.previous.is_some() {
            Vec::with_capacity(requirements.len() / 2)
        } else {
            Vec::new()
        };
        for code in requirements.as_chunks::<2>().0 {
            let raw = u16::from_le_bytes(*code);
            if self.previous.is_some() {
                req_codes.push(raw);
            }
            check_requirement(
                engine::Requirement::from_code(raw)?,
                &abi.identity,
                recipe,
                budget,
                supports_tag,
                seen_tags,
                first_engine_err,
            )?;
        }
        let slots: Arc<[SlotContract]> = abi.slots.into();
        if self.previous.is_some() {
            self.next.installed_bodies.insert(
                pair_key,
                Arc::new(CachedInstalledBody {
                    identity: abi.identity.clone(),
                    signature: abi.signature,
                    slots: Arc::clone(&slots),
                    pack_export: abi.pack_export,
                    has_pack_exports: abi.has_pack_exports,
                    function_count: abi.function_count,
                    has_error_desc: abi.has_error_desc,
                    export_decl: abi.export_decl.clone(),
                    requirements: req_codes.into_boxed_slice(),
                    members_debit,
                    slots_debit,
                    bytes_debit,
                    ids: OnceLock::new(),
                }),
            );
        }
        hirsel_meter::trace::count("admission installed pairs", 1);
        Ok(Some(BodySummary {
            identity: abi.identity,
            signature: abi.signature,
            slots,
            constant_slots: Vec::new(),
            pack_export: abi.pack_export,
            has_pack_exports: abi.has_pack_exports,
            function_count: abi.function_count,
            has_entry_params: false,
            has_error_desc: abi.has_error_desc,
            export_decl: abi.export_decl,
            values: Vec::new(),
        }))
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

fn cap_fx_rows<K: Eq + std::hash::Hash, V>(rows: &mut FxHashMap<K, V>, cap: usize) {
    if rows.len() > cap {
        let mut keep = cap;
        rows.retain(|_, _| {
            if keep > 0 {
                keep -= 1;
                true
            } else {
                false
            }
        });
    }
}

impl DevFrames {
    /// Whether the session's identity ids have outgrown the `live` identities
    /// the last admission used. The facts and their ids are then dropped together.
    pub(super) fn outgrown(&self, live: usize) -> bool {
        self.interner.outgrown(live)
    }

    pub(super) fn capped(mut self) -> Self {
        cap_fx_rows(&mut self.groups, GENERATION_ROWS);
        cap_fx_rows(&mut self.bodies, GENERATION_ROWS);
        cap_fx_rows(&mut self.installed_bodies, GENERATION_ROWS);
        cap_fx_rows(&mut self.values, GENERATION_ROWS);
        cap_fx_rows(&mut self.packs, GENERATION_ROWS);
        cap_fx_rows(&mut self.decoded, GENERATION_ROWS);
        while self.bound.len() > GENERATION_ROWS {
            self.bound.pop_last();
        }
        self
    }
}

/// Rows a dev worker's generation tables keep (`PlaceLink`'s member, shape,
/// fact, definition and support rows; `DevFrames`' replay rows): a build
/// reuses at most this many of each, and makes the rest again.
pub const GENERATION_ROWS: usize = 1 << 16;

pub fn cap_rows<K: Ord, V>(rows: &mut std::collections::BTreeMap<K, V>, cap: usize) {
    while rows.len() > cap {
        rows.pop_last();
    }
}
