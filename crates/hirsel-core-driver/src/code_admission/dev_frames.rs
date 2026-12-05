//! Compact verified body summaries retained by a dev worker for its last admitted recipe.
//! Decoded `Module` and `Annex` allocations are streamed per body under `budget.scratch()`
//! and dropped immediately after WF/slot/engine checks.
use super::*;
use hirsel_core_ir::release_recipe::BodyRef;
use hirsel_core_ir::static_data::StaticValue;
use std::borrow::Cow;
use std::collections::BTreeMap;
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

#[derive(Clone, Copy, PartialEq, Eq)]
struct Coverage {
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
    groups: BTreeMap<Key, Group>,
    bodies: BTreeMap<Key, CachedBody>,
    annexes: BTreeMap<(Key, Key), AnnexSummary>,
    values: BTreeMap<Key, (ContentHash, ContentHash, StaticValue)>,
    /// The exact recipe member table of each pack object whose chunk verified.
    packs: BTreeMap<Key, Arc<[PairKey]>>,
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
                pair,
                cached,
                annex,
                recipe,
                budget,
                supports_tag,
                seen_tags,
                first_engine_err,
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
                pair,
                cached,
                annex,
                recipe,
                budget,
                supports_tag,
                seen_tags,
                first_engine_err,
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
            budget.absorb(body_scratch);
            *entry_candidate = Some((idx, decoded, Arc::new(annex)));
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
    /// holds. The Serve entry and constant-slot bodies take the full path.
    fn reusable(
        &self,
        pair: &BodyRef,
        prepared: Option<&PreparedObjects>,
    ) -> Option<(&'a CachedBody, &'a AnnexSummary)> {
        let prior = self.previous?;
        let core_key = key(&pair.body);
        let cached = prior.bodies.get(&core_key)?;
        let annex = prior.annexes.get(&(core_key, key(&pair.annex)))?;
        (cached.constant_slots.is_empty()
            && !annex.has_entry_params
            && cached.wf_ok
            && cached.holds(pair, prepared))
        .then_some((cached, annex))
    }

    /// Ask the engine the remembered questions of `pair` in body order and
    /// carry its facts into the next frames.
    #[allow(clippy::too_many_arguments)]
    fn replay(
        &mut self,
        pair: &BodyRef,
        cached: &CachedBody,
        annex: &AnnexSummary,
        recipe: &Recipe,
        budget: &Debit<'_>,
        supports_tag: &mut impl FnMut(EngineTag) -> bool,
        seen_tags: &mut [u8; engine::ROW],
        first_engine_err: &mut Option<AdmissionError>,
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
                pair,
                cached,
                annex,
                recipe,
                budget,
                supports_tag,
                seen_tags,
                first_engine_err,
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
    /// Verify a serving closure using this session's previous facts.
    /// The serving verifier still refuses foreign input before resolving it.
    pub fn admit_serving(
        &mut self,
        compiler: CompilerIdentity,
        store: &CodeStore,
        root: ContentHash,
        limits: &super::AdmissionLimits,
    ) -> Result<VerifiedRelease, AdmissionError> {
        super::prepared::admit_local_with_verifier::<false>(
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
        )
    }

    pub(crate) fn admit(
        &mut self,
        compiler: CompilerIdentity,
        store: &CodeStore,
        root: ContentHash,
    ) -> Result<VerifiedRelease, AdmissionError> {
        super::prepared::admit_local_with_verifier::<true>(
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
        )
    }
}
