//! Compact, body-free summary of an accepted recipe instance walk.
//!
//! A dev Place worker drops `MATERIALISED` and `TYPE_CLOSURES` before Place
//! emission so decoded bodies and type graphs do not push the worker over its
//! memory cap. Keeping only each reached instance's validity keys, edges,
//! metadata and a compact encoded closure slab lets the next warm edit skip
//! materializing unchanged instances while producing the exact same closure,
//! groups and recipe as a cold walk.
use super::*;
use rustc_hash::{FxHashMap, FxHashSet};

const CLOSURE_BLOCK_TARGET: usize = 64 * 1024;

/// Deduplicated type closures from the previous accepted recipe walk, stored as
/// zstd-compressed 64 KiB blocks of compact-encoded `Closure`s so unchanged
/// walks retain minimal RAM and decode a block only on a cache miss.
pub(crate) struct ClosurePool {
    /// `hash -> (block_idx, offset_in_block, len)`.
    offsets: FxHashMap<ContentHash, (u32, u32, u32)>,
    /// `(compressed_frame, raw_len)` per block.
    blocks: Vec<(Vec<u8>, u32)>,
}

impl ClosurePool {
    pub(crate) fn compressed_bytes(&self) -> usize {
        self.blocks.iter().map(|(frame, _)| frame.len()).sum()
    }

    pub(crate) fn decode(&self, hash: ContentHash) -> Option<Arc<hirsel_core_ir::Closure>> {
        let &(block_idx, offset, len) = self.offsets.get(&hash)?;
        let (frame, raw_len) = &self.blocks[block_idx as usize];
        let mut raw = Vec::with_capacity(*raw_len as usize);
        hirsel_zstd::decode_into(&mut raw, frame, *raw_len as usize)
            .expect("a recipe walk closure block decodes");
        let bytes = &raw[offset as usize..(offset as usize) + (len as usize)];
        let closure: hirsel_core_ir::Closure =
            encoding::read_compact(bytes).expect("a recipe walk closure decodes");
        debug_assert_eq!(closure.hash, hash);
        Some(Arc::new(closure))
    }

    fn build(
        needed: &FxHashSet<ContentHash>,
        prior: Option<&Arc<Self>>,
        resolver: &Resolver,
    ) -> Arc<Self> {
        if let Some(prior) = prior
            && prior.offsets.len() == needed.len()
            && needed.iter().all(|hash| prior.offsets.contains_key(hash))
        {
            return Arc::clone(prior);
        }
        let mut prior_decoded: Vec<Option<Vec<u8>>> = prior
            .map(|p| vec![None; p.blocks.len()])
            .unwrap_or_default();
        let mut offsets = FxHashMap::with_capacity_and_hasher(needed.len(), Default::default());
        let mut blocks: Vec<(Vec<u8>, u32)> = Vec::new();
        let mut staging: Vec<u8> = Vec::with_capacity(CLOSURE_BLOCK_TARGET);
        let flush = |blocks: &mut Vec<(Vec<u8>, u32)>, staging: &mut Vec<u8>| {
            if staging.is_empty() {
                return;
            }
            let raw_len = u32::try_from(staging.len()).expect("closure block fits in u32");
            let frame = hirsel_zstd::encode(staging, 1).expect("a recipe walk closure block packs");
            blocks.push((frame, raw_len));
            staging.clear();
        };
        for &hash in needed {
            let block_idx = u32::try_from(blocks.len()).expect("closure block count fits in u32");
            let start = staging.len();
            if let Some(prior) = prior
                && let Some(&(p_block, p_off, p_len)) = prior.offsets.get(&hash)
            {
                let slot = &mut prior_decoded[p_block as usize];
                let raw = slot.get_or_insert_with(|| {
                    let (frame, raw_len) = &prior.blocks[p_block as usize];
                    let mut out = Vec::with_capacity(*raw_len as usize);
                    hirsel_zstd::decode_into(&mut out, frame, *raw_len as usize)
                        .expect("a prior recipe walk closure block decodes");
                    out
                });
                staging
                    .extend_from_slice(&raw[p_off as usize..(p_off as usize) + (p_len as usize)]);
            } else if let Some(closure) = resolver.get(hash) {
                encoding::write_compact(&mut staging, closure.as_ref())
                    .expect("a recipe walk closure encodes");
            } else {
                unreachable!("every reached closure hash exists in prior or resolver");
            }
            let len = staging.len() - start;
            offsets.insert(
                hash,
                (
                    block_idx,
                    u32::try_from(start).expect("closure offset fits in u32"),
                    u32::try_from(len).expect("closure length fits in u32"),
                ),
            );
            if staging.len() >= CLOSURE_BLOCK_TARGET {
                flush(&mut blocks, &mut staging);
            }
        }
        flush(&mut blocks, &mut staging);
        blocks.shrink_to_fit();
        Arc::new(Self { offsets, blocks })
    }
}

/// Compact summary of one reached instance from the previous accepted recipe walk.
#[derive(Clone)]
pub(crate) struct RecipeEntry {
    pub(crate) identity: Identity,
    /// Full `own`: definition record folded with computed constant values and
    /// optional store-teardown verifier fold, or placement adapter hash, or
    /// `None` for glue.
    pub(crate) own: Option<ContentHash>,
    /// Raw `product.record` (`None` for glue or placement adapter).
    pub(crate) record: Option<ContentHash>,
    pub(crate) from_image: bool,
    pub(crate) has_computed: bool,
    pub(crate) is_placement: bool,
    pub(crate) target_inputs: bool,
    pub(crate) function: hirsel_core_ir::FuncId,
    pub(crate) body: ContentHash,
    pub(crate) slots: Arc<[Identity]>,
    pub(crate) signatures: Arc<CodeSignatures>,
    pub(crate) adapters: Arc<[Adapter]>,
    pub(crate) described: Arc<[Identity]>,
    pub(crate) values: Bindings,
    pub(crate) law_sites: Box<[(u64, DefPath, u32)]>,
    /// Range into `RecipeWalk::children_pool` for non-foreign children.
    pub(crate) children_start: u32,
    pub(crate) children_len: u32,
}

/// Read-only view over an instance's metadata, whether freshly materialized or
/// expanded from a previous accepted `RecipeWalk`.
#[derive(Clone, Copy)]
pub(crate) struct InstanceMeta<'a> {
    pub(crate) record: Option<ContentHash>,
    pub(crate) body: ContentHash,
    pub(crate) function: hirsel_core_ir::FuncId,
    pub(crate) slots: &'a Arc<[Identity]>,
    pub(crate) signatures: &'a Arc<CodeSignatures>,
    pub(crate) adapters: &'a Arc<[Adapter]>,
    pub(crate) described: &'a [Identity],
    pub(crate) values: &'a Bindings,
}

impl<'a> InstanceMeta<'a> {
    pub(super) fn from_body(body: &'a InstanceBody) -> Self {
        Self {
            record: body.product.as_ref().map(|p| p.record),
            body: body.body,
            function: body.function,
            slots: &body.slots,
            signatures: &body.signatures,
            adapters: &body.adapters,
            described: &body.described,
            values: &body.values,
        }
    }

    pub(super) fn from_entry(entry: &'a RecipeEntry) -> Self {
        Self {
            record: entry.record,
            body: entry.body,
            function: entry.function,
            slots: &entry.slots,
            signatures: &entry.signatures,
            adapters: &entry.adapters,
            described: &entry.described,
            values: &entry.values,
        }
    }
}

/// Membership in the prior sorted table. Its existing identity index is
/// shared by every consumer, so a hit never clones a generic's arguments.
#[derive(Default)]
pub(crate) struct RecipeHits {
    bits: Vec<bool>,
    count: usize,
}

impl RecipeHits {
    pub(super) fn insert(&mut self, row: u32, len: usize) {
        if self.bits.is_empty() {
            self.bits.resize(len, false);
        }
        if !std::mem::replace(&mut self.bits[row as usize], true) {
            self.count += 1;
        }
    }

    pub(crate) fn len(&self) -> usize {
        self.count
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.count == 0
    }

    fn contains(&self, row: u32) -> bool {
        self.bits.get(row as usize).copied().unwrap_or(false)
    }
}

impl InstanceSet {
    pub(super) fn recipe_row(&self, key: &Identity) -> Option<u32> {
        self.recipe_prior
            .as_ref()?
            .lookup(key)
            .filter(|&row| self.recipe_table.contains(row))
    }

    /// The position in the current walk is a hint only. Insertions and
    /// removals move rows, and a newly prepared body supersedes its old row.
    pub(crate) fn recipe_row_at(&self, pos: usize, key: &Identity) -> Option<u32> {
        let prior = self.recipe_prior.as_ref()?;
        if prior
            .entries
            .get(pos)
            .is_some_and(|entry| entry.identity == *key)
        {
            return self.recipe_table.contains(pos as u32).then_some(pos as u32);
        }
        self.recipe_row(key)
    }

    pub(crate) fn meta_at(&self, pos: usize, key: &Identity) -> InstanceMeta<'_> {
        if let Some(row) = self.recipe_row_at(pos, key) {
            InstanceMeta::from_entry(self.recipe_prior.as_ref().unwrap().entry(row as usize))
        } else {
            InstanceMeta::from_body(self.get(key))
        }
    }
}

/// Complete, accepted recipe instance walk retained for the next warm edit.
pub(crate) struct RecipeWalk {
    pub(crate) image: Option<ContentHash>,
    pub(crate) store_teardown: bool,
    pub(crate) verifier: Option<DefPath>,
    /// Sorted by `RecipeEntry::identity` (matches `reached` order).
    entries: Vec<Arc<RecipeEntry>>,
    /// O(1) lookup index into `entries`.
    index: Arc<FxHashMap<Identity, u32>>,
    /// Flat CSR pool of non-foreign child indices into `entries`.
    children_pool: Vec<u32>,
    /// Sparse map from entry index to its foreign child identities.
    foreign_children: FxHashMap<u32, Box<[Identity]>>,
    pub(crate) closures: Arc<ClosurePool>,
}

impl RecipeWalk {
    pub(crate) fn entry(&self, i: usize) -> &RecipeEntry {
        &self.entries[i]
    }

    pub(crate) fn lookup(&self, key: &Identity) -> Option<u32> {
        self.index.get(key).copied()
    }

    fn entry_children(&self, entry: &RecipeEntry) -> &[u32] {
        let start = entry.children_start as usize;
        &self.children_pool[start..start + entry.children_len as usize]
    }

    pub(crate) fn len(&self) -> usize {
        self.entries.len()
    }

    pub(crate) fn children_of(&self, idx: u32) -> (&[u32], &[Identity]) {
        let local = self.entry_children(self.entry(idx as usize));
        let foreign = self.foreign_children.get(&idx).map_or(&[][..], Box::as_ref);
        (local, foreign)
    }

    /// Build the next walk summary from a completed, accepted walk.
    pub(crate) fn build(
        image: Option<ContentHash>,
        store_teardown: bool,
        verifier: Option<DefPath>,
        reached: &[Identity],
        instances: &InstanceSet,
        prior: Option<&Arc<Self>>,
        resolver: &Resolver,
    ) -> Arc<Self> {
        debug_assert!(reached.is_sorted());
        let same_order = prior.is_some_and(|prior| {
            prior.entries.len() == reached.len()
                && prior
                    .entries
                    .iter()
                    .zip(reached)
                    .all(|(entry, id)| entry.identity == *id)
        });
        let mut entries = Vec::with_capacity(reached.len());
        let mut children_pool =
            Vec::with_capacity(prior.map_or(reached.len() * 4, |p| p.children_pool.len()));
        let mut foreign_children: FxHashMap<u32, Box<[Identity]>> = FxHashMap::default();
        let mut needed_closures = FxHashSet::default();
        let mut tmp_children: Vec<u32> = Vec::new();
        let mut tmp_foreign: Vec<Identity> = Vec::new();
        for (new_pos, identity) in reached.iter().enumerate() {
            for &hash in &identity.closures {
                needed_closures.insert(hash);
            }
            tmp_children.clear();
            tmp_foreign.clear();
            let children_start = children_pool.len() as u32;
            if let Some(old_idx) = instances.recipe_row_at(new_pos, identity) {
                let prior = prior.expect("a recipe table hit has its prior walk");
                let old = prior.entry(old_idx as usize);
                let old_foreign = prior
                    .foreign_children
                    .get(&old_idx)
                    .map(|f| &**f)
                    .unwrap_or(&[]);
                if same_order && old_foreign.is_empty() && instances.foreign.is_empty() {
                    let local = prior.entry_children(old);
                    children_pool.extend_from_slice(local);
                    // A changed caller can move the following rows' edge
                    // ranges even when the identity order stays the same.
                    entries.push(if old.children_start == children_start {
                        Arc::clone(&prior.entries[old_idx as usize])
                    } else {
                        Arc::new(RecipeEntry {
                            children_start,
                            ..old.clone()
                        })
                    });
                    continue;
                }
                for child_id in prior
                    .entry_children(old)
                    .iter()
                    .map(|&c| &prior.entry(c as usize).identity)
                    .chain(old_foreign)
                {
                    if instances.foreign.contains(child_id) {
                        for &hash in &child_id.closures {
                            needed_closures.insert(hash);
                        }
                        tmp_foreign.push(child_id.clone());
                    } else if let Ok(new_idx) = reached.binary_search(child_id) {
                        tmp_children.push(new_idx as u32);
                    }
                }
                tmp_children.sort_unstable();
                tmp_children.dedup();
                children_pool.extend_from_slice(&tmp_children);
                if !tmp_foreign.is_empty() {
                    tmp_foreign.sort_unstable();
                    tmp_foreign.dedup();
                    foreign_children.insert(new_pos as u32, tmp_foreign.as_slice().into());
                }
                entries.push(Arc::new(RecipeEntry {
                    children_start,
                    children_len: tmp_children.len() as u32,
                    ..old.clone()
                }));
            } else {
                let body = instances.get(identity);
                for (_, child_id) in body.externals.iter() {
                    if instances.foreign.contains(child_id) {
                        for &hash in &child_id.closures {
                            needed_closures.insert(hash);
                        }
                        tmp_foreign.push(child_id.clone());
                    } else if let Ok(new_idx) = reached.binary_search(child_id) {
                        tmp_children.push(new_idx as u32);
                    }
                }
                tmp_children.sort_unstable();
                tmp_children.dedup();
                children_pool.extend_from_slice(&tmp_children);
                if !tmp_foreign.is_empty() {
                    tmp_foreign.sort_unstable();
                    tmp_foreign.dedup();
                    foreign_children.insert(new_pos as u32, tmp_foreign.as_slice().into());
                }
                entries.push(Arc::new(RecipeEntry {
                    identity: identity.clone(),
                    own: body.own,
                    record: body.product.as_ref().map(|p| p.record),
                    from_image: body.from_image,
                    has_computed: body.has_computed,
                    is_placement: body.is_placement,
                    target_inputs: body.target_inputs,
                    function: body.function,
                    body: body.body,
                    slots: Arc::clone(&body.slots),
                    signatures: Arc::clone(&body.signatures),
                    adapters: Arc::clone(&body.adapters),
                    described: Arc::clone(&body.described),
                    values: body.values.clone(),
                    law_sites: body.pass.law_sites.as_slice().into(),
                    children_start,
                    children_len: tmp_children.len() as u32,
                }));
            }
        }
        children_pool.shrink_to_fit();
        let closures = ClosurePool::build(&needed_closures, prior.map(|p| &p.closures), resolver);
        crate::meter::trace::count(
            "recipe walk closure bytes",
            closures.compressed_bytes() as u64,
        );
        let index = if let Some(prior) = prior.filter(|_| same_order) {
            Arc::clone(&prior.index)
        } else {
            Arc::new(
                entries
                    .iter()
                    .enumerate()
                    .map(|(i, entry)| (entry.identity.clone(), i as u32))
                    .collect(),
            )
        };
        Arc::new(Self {
            image,
            store_teardown,
            verifier,
            entries,
            index,
            children_pool,
            foreign_children,
            closures,
        })
    }
}

impl CheckProduct {
    /// Whether `entry` from `prior` produces the exact same materialized
    /// instance in `self` on `target`. Caller has already checked
    /// `check_columns_instance` and `is_foreign`.
    pub(super) fn recipe_entry_valid(
        &self,
        key: &Identity,
        entry: &RecipeEntry,
        prior: &RecipeWalk,
        instances: &InstanceSet,
        target: hirsel_core_layout::BuildTarget,
    ) -> Result<bool, InstanceStop> {
        if self.image.as_ref().map(|i| i.identity) != prior.image {
            return Ok(false);
        }
        let placement = self.placement_adapter(key)?;
        let glue = hirsel_core_front::is_glue(&key.definition);
        if glue {
            return Ok(!entry.is_placement && entry.record.is_none());
        }
        if let Some(decl) = placement {
            return Ok(entry.is_placement && entry.own == Some(decl.adapter_hash()));
        }
        if entry.is_placement {
            return Ok(false);
        }
        let is_teardown = instances.teardown_constructor.as_ref() == Some(&key.definition);
        let verifier = if is_teardown {
            self.store_teardown_def()
        } else {
            None
        };
        if is_teardown && verifier != prior.verifier {
            return Ok(false);
        }
        if entry.from_image {
            if self.definitions.contains_key(&key.definition) {
                return Ok(false);
            }
            if !entry.has_computed {
                return Ok(entry.record.is_some() && entry.record != Some(ContentHash::default()));
            }
            let product = self
                .demand_body(&key.definition)
                .map_err(|e| InstanceStop::Input {
                    definition: key.definition.clone(),
                    message: e.to_string(),
                })?;
            let values = self.instance_constants(key, Some(&product), target)?;
            let mut own = crate::comptime::own_with_values(product.record, &values);
            if verifier.is_some() {
                own = ContentHash::of_parts("hirsel.test-db-constructor.v1", [own.0.as_slice()]);
            }
            return Ok(Some(own) == entry.own && own != ContentHash::default());
        }
        let Some(product) = self.definitions.get(&key.definition) else {
            return Ok(false);
        };
        if !product.check.refusals.is_empty()
            || !product.incomplete.is_empty()
            || product.check.function.is_none()
        {
            return Ok(false);
        }
        if product.record == ContentHash::default() || Some(product.record) != entry.record {
            return Ok(false);
        }
        if product.check.computed.is_empty() && !entry.has_computed {
            return Ok(true);
        }
        let values = self.instance_constants(key, Some(product), target)?;
        let mut own = crate::comptime::own_with_values(product.record, &values);
        if verifier.is_some() {
            own = ContentHash::of_parts("hirsel.test-db-constructor.v1", [own.0.as_slice()]);
        }
        Ok(Some(own) == entry.own && own != ContentHash::default())
    }

    /// Materialize one instance that was skipped during an incremental recipe
    /// walk because its metadata was reused from `instances.recipe_prior`.
    pub(crate) fn materialize_recipe_instance(
        &self,
        key: &Identity,
        instances: &InstanceSet,
    ) -> Result<InstanceBody, InstanceStop> {
        let prior = instances
            .recipe_prior
            .as_ref()
            .ok_or_else(|| InstanceStop::Input {
                definition: key.definition.clone(),
                message: "missing prior recipe walk for deferred materialization".into(),
            })?;
        let target = instances
            .target
            .unwrap_or_else(|| crate::reachability::default_target().into());
        self.materialize_from_walk(key, prior, target, instances.teardown_constructor.is_some())
    }

    /// Materialize one instance using `prior`'s compact closure pool.
    pub(crate) fn materialize_from_walk(
        &self,
        key: &Identity,
        prior: &RecipeWalk,
        target: hirsel_core_layout::BuildTarget,
        store_teardown: bool,
    ) -> Result<InstanceBody, InstanceStop> {
        let input = |message: String| InstanceStop::Input {
            definition: key.definition.clone(),
            message,
        };
        let owned_args: Vec<Arc<hirsel_core_ir::Closure>> = key
            .closures
            .iter()
            .map(|&hash| {
                prior.closures.decode(hash).ok_or_else(|| {
                    input(format!(
                        "no closure {} in recipe walk pool",
                        hirsel_core_ir::symbol(hash)
                    ))
                })
            })
            .collect::<Result<_, _>>()?;
        let arguments: Vec<&hirsel_core_ir::Closure> = owned_args.iter().map(|c| &**c).collect();
        let placement = self.placement_adapter(key)?;
        let glue = hirsel_core_front::is_glue(&key.definition);
        let product = if glue || placement.is_some() {
            None
        } else {
            Some(
                self.demand_body(&key.definition)
                    .map_err(|e| input(e.to_string()))?,
            )
        };
        let values = self.instance_constants(key, product.as_deref(), target)?;
        let verifier = if store_teardown
            && DefPath::from_full(hirsel_core_ir::law::STORE_EMPTY_DB).as_ref()
                == Some(&key.definition)
        {
            self.store_teardown_def()
        } else {
            None
        };
        let mut own = product
            .as_ref()
            .map(|p| crate::comptime::own_with_values(p.record, &values))
            .or_else(|| placement.map(crate::PackExportDecl::adapter_hash));
        if verifier.is_some() {
            own = own.map(|hash| {
                ContentHash::of_parts("hirsel.test-db-constructor.v1", [hash.0.as_slice()])
            });
        }
        let made = materialise(
            key,
            product.as_deref(),
            placement,
            &arguments,
            &|_, _| {},
            verifier,
            target,
            &values,
        )?;
        let from_image = product.is_some() && !self.definitions.contains_key(&key.definition);
        let has_computed = product
            .as_ref()
            .is_some_and(|p| !p.check.computed.is_empty());
        let target_inputs = made.selected_target || made.values.is_some();
        Ok(InstanceBody {
            product,
            pass: made.pass,
            module: made.module,
            function: made.function,
            body: made.body,
            code: made.code,
            slots: made.slots,
            signatures: made.signatures,
            adapters: made.adapters,
            described: made.described,
            externals: made.externals,
            values: made.values,
            own,
            from_image,
            has_computed,
            is_placement: placement.is_some(),
            target_inputs,
        })
    }
}
