//! Object products retained across admitted Place recipes in the dev compiler.
use super::place_objects;
use super::*;
use crate::native::module::activation;
use hirsel_core_ir::extent::{ViewContracts, ViewUses};
use hirsel_native_link::module_link::{Binding, Layout, LinkMember};
use rustc_hash::{FxHashMap, FxHashSet};

use place_objects::{Member, PlaceMember};
type Definitions = Arc<[(ContentHash, Member)]>;
type PlaceDefinitions = BTreeMap<ContentHash, PlaceMember>;
type Unit = crate::code_admission::AssemblyUnit<crate::code_admission::AdmittedModule>;

/// Cold links can reopen admitted frames in pack order. Other misses carry
/// their assembly unit, which may still be lazy.
enum PendingUnit<'a> {
    Decoded(Box<Unit>),
    Stored {
        source: &'a crate::code_admission::BodySource,
        code: BodyRef,
        values: Vec<(DefPath, Arc<hirsel_core_ir::StaticValue>)>,
    },
}

impl PendingUnit<'_> {
    fn pack(&self) -> Option<u32> {
        match self {
            Self::Decoded(unit) => unit.code.pack,
            Self::Stored { code, .. } => code.pack,
        }
    }

    fn into_parts(self) -> Result<(Module, Arc<Annex>, BodyRef), NativeStop> {
        let (source, code, values) = match self {
            Self::Decoded(unit) => {
                let annex = Arc::clone(unit.annex.shared());
                return Ok((unit.module.into_module(), annex, unit.code));
            }
            Self::Stored {
                source,
                code,
                values,
            } => (source, code, values),
        };
        let mut module = source.read_module(&code)?;
        module
            .bind_constants(|path| {
                values
                    .iter()
                    .find(|(p, _)| p == path)
                    .map(|(_, v)| v.as_ref().clone())
            })
            .map_err(|path| NativeStop::Link(format!("missing admitted constant {path}")))?;
        let annex = Annex::read_frame(
            &source.read_annex(&code)?,
            module.functions.len(),
            &crate::code_admission::limits::local_budget().debit(),
        )
        .map_err(AdmissionError::from)?;
        Ok((module, Arc::new(annex), code))
    }
}

fn held_place(definitions: BTreeMap<ContentHash, place_objects::Held>) -> PlaceDefinitions {
    definitions
        .into_iter()
        .map(|(identity, held)| (identity, held.member))
        .collect()
}

#[derive(Clone)]
struct Product {
    body: ContentHash,
    annex: ContentHash,
    optimized: bool,
    builtins: Arc<[u32]>,
    values: Arc<[(DefPath, Arc<hirsel_core_ir::StaticValue>)]>,
    member: Member,
    sites: Arc<binding::Bound>,
    definitions: Definitions,
}

enum UnitDefs {
    Retained(Definitions),
    Fresh(PlaceDefinitions),
}

struct UnitProduct {
    body: ContentHash,
    annex: ContentHash,
    builtins: Arc<[u32]>,
    values: Arc<[(DefPath, Arc<hirsel_core_ir::StaticValue>)]>,
    member: PlaceMember,
    sites: Arc<binding::Bound>,
    definitions: UnitDefs,
}

/// What a unit's body decides alone. An equal body hash decodes to an equal
/// module, so these are kept by that hash.
pub(super) struct Facts {
    uses: ViewUses,
    pub(super) bindings: Binding,
    pub(super) view: bool,
}

impl Facts {
    pub(super) fn compute(module: &hirsel_core_ir::Module) -> Result<Self, NativeStop> {
        let mut bindings = Binding::default();
        activation::collect_bindings(module, &mut bindings)?;
        Ok(Self {
            uses: ViewUses::of(module, &module.link_symbols()),
            bindings,
            view: crate::instances::view_results::defines_view(module),
        })
    }
}

/// The contracts of the view-defining units, named by identity and body.
type Contracts = (Vec<(Identity, ContentHash)>, Arc<ViewContracts>);

/// A single generation. A new recipe only takes products whose full emission
/// inputs match. The linker resolves all symbols against the new selection.
#[derive(Default)]
pub struct PlaceLink {
    pub(super) admission: crate::code_admission::DevFrames,
    units: FxHashMap<ContentHash, Product>,
    by_pair: FxHashMap<(ContentHash, ContentHash), ContentHash>,
    shapes: FxHashMap<ContentHash, ContentHash>,
    facts: FxHashMap<ContentHash, Arc<Facts>>,
    contracts: Option<Contracts>,
    support: FxHashMap<ContentHash, Member>,
    pub(super) sources: Option<ProjectionSources>,
    revisions: Option<(super::place_revisions::Carriers, Member)>,
    cleanup_environment: Option<ContentHash>,
    definitions: FxHashMap<(bool, ContentHash), Member>,
    pub(super) layout: Layout,
    /// Retained block digests and Merkle tree from the last written Place module.
    pub(super) written: Option<hirsel_mod::WriteState>,
    /// The class helper projections of the last build (`class_install::project`).
    pub(super) helpers: super::place_image::Helpers,
    /// What the Place link roots read from their bodies, by root key.
    pub(super) roots: Option<Arc<Roots>>,
}

/// A warm worker can reuse free pages in the next phase instead of
/// discarding and faulting them back in. DevRequest still purges on every
/// exit. Keep the full purge for cold links, multi-batch emission and when
/// less than a quarter of the data budget is known to be free.
pub(super) fn collect_for_place(prior: Option<&PlaceLink>) {
    if crate::working_sets::building_dev()
        && prior.is_some_and(|link| link.layout.image().is_some())
        && has_headroom(hirsel_guard::limit(), hirsel_guard::data_used())
    {
        return;
    }
    crate::working_sets::release_unused_pages();
}

fn has_headroom(limit: Option<u64>, used: Option<u64>) -> bool {
    matches!((limit, used), (Some(cap), Some(bytes)) if bytes <= cap - cap.div_ceil(4))
}

#[test]
fn warm_link_needs_measured_data_headroom_to_defer_collection() {
    let cap = Some(2 << 30);
    assert!(has_headroom(cap, Some(1536 << 20)));
    assert!(!has_headroom(cap, Some((1536 << 20) + 1)));
    assert!(!has_headroom(cap, None));
    assert!(!has_headroom(None, Some(0)));
}

/// The entry ABIs, descriptors and activation registration a Place link's
/// roots read from the factory, private Serves, server adapter and binder
/// bodies: a function of those bodies, their identities, the entry
/// declaration and the toolchain, so an unchanged set decodes no root body.
pub(super) struct Roots {
    pub(super) key: ContentHash,
    pub(super) factory: crate::native::entry_binding::EntryAbi,
    pub(super) install: crate::native::entry_binding::EntryAbi,
    pub(super) prepare: crate::native::entry_binding::EntryAbi,
    pub(super) server_descriptor: String,
    pub(super) activation_symbol: String,
    pub(super) activation_descriptor: String,
    pub(super) activation_signature: ContentHash,
}

/// Source ordinals depend on the bound identity and sites of every member.
/// File contents reach only the encoded table's digests.
pub(super) struct ProjectionSources {
    target: hirsel_core_layout::Target,
    bound: BTreeMap<Identity, Arc<binding::Bound>>,
    /// The table's files, in row order, and each one's digest.
    files: Vec<String>,
    digests: Vec<ContentHash>,
    /// Absolute site words in the program's complete coordinate table.
    pub(super) table: Member,
    pub(super) encoded: Vec<u8>,
}

impl ProjectionSources {
    pub(super) fn for_members(
        previous: Option<Self>,
        target: hirsel_core_layout::Target,
        bound: BTreeMap<Identity, Arc<binding::Bound>>,
        files: &[wire::SourceRow],
        reads: &Reads,
    ) -> Result<Self, NativeStop> {
        use crate::meter::trace::mark;
        match previous {
            None => mark("Place site table: no previous table"),
            Some(previous) if previous.target != target => mark("Place site table: target changed"),
            Some(mut previous) => match previous.redigested(&bound, files) {
                Some(digests) => {
                    for (file, digest) in digests {
                        hirsel_core_layout::source_positions::replace_source_digest(
                            &mut previous.encoded,
                            file,
                            digest.0,
                        );
                        previous.digests[file] = digest;
                    }
                    return Ok(Self { bound, ..previous });
                }
                None => mark("Place site table: members, sites or files differ"),
            },
        }
        let mut map = binding::projected_sources(&bound, files)?;
        let encoded = crate::native_entry::encode_module_sources(&map)
            .map_err(|e| NativeStop::Module(e.to_string()))?;
        let symbols = crate::native_entry::emit_site_symbols(target, &mut map)
            .map_err(|e| NativeStop::Module(e.to_string()))?;
        let table = reads.decode_backed(symbols).map_err(NativeStop::Module)?;
        Ok(Self {
            target,
            bound,
            digests: map.files.iter().map(|file| file.digest).collect(),
            files: map.files.into_iter().map(|file| file.path).collect(),
            table,
            encoded,
        })
    }

    /// Each file of this table whose digest in `files` (the recipe's source
    /// rows) changed, by row, with its new digest, when `bound` has the
    /// members, sites and anchors of this table. `None` sends any other
    /// difference, and a file with no row, to the full projection.
    fn redigested(
        &self,
        bound: &BTreeMap<Identity, Arc<binding::Bound>>,
        files: &[wire::SourceRow],
    ) -> Option<Vec<(usize, ContentHash)>> {
        if self.bound.len() != bound.len() {
            return None;
        }
        for ((old_id, old), (id, new)) in self.bound.iter().zip(bound) {
            if old_id != id || !(Arc::ptr_eq(old, new) || old == new) {
                return None;
            }
        }
        let mut digests = Vec::new();
        for (row, (path, digest)) in self.files.iter().zip(&self.digests).enumerate() {
            let now = crate::source_delta::file_digest(files, path)?;
            if now != *digest {
                digests.push((row, now));
            }
        }
        Some(digests)
    }
}

#[derive(Default)]
pub(super) struct Members {
    retain: bool,
    units: FxHashMap<ContentHash, Product>,
    by_pair: FxHashMap<(ContentHash, ContentHash), ContentHash>,
    shapes: FxHashMap<ContentHash, ContentHash>,
    facts: FxHashMap<ContentHash, Arc<Facts>>,
    contracts: Option<Contracts>,
    support: FxHashMap<ContentHash, Member>,
    definitions: FxHashMap<(bool, ContentHash), Member>,
    pub(super) glue: PlaceDefinitions,
    pub(super) emitted: usize,
    pub(super) reads: Reads,
}

pub(super) struct Reads {
    observed: Option<std::sync::Mutex<Vec<String>>>,
}

impl Default for Reads {
    fn default() -> Self {
        Self {
            observed: crate::meter::trace::enabled().then(Default::default),
        }
    }
}

impl Reads {
    pub(super) fn is_observing(&self) -> bool {
        self.observed.is_some()
    }

    pub(super) fn observe(&self, bytes: &[u8]) {
        if let Some(hashes) = &self.observed {
            let hash = ContentHash::of_bytes(bytes).to_string();
            hashes.lock().unwrap_or_else(|e| e.into_inner()).push(hash);
        }
    }

    pub(super) fn decode(&self, bytes: &[u8]) -> Result<Member, String> {
        self.decode_shared(Arc::from(bytes))
    }

    pub(super) fn decode_shared(&self, bytes: Arc<[u8]>) -> Result<Member, String> {
        self.decode_backed(bytes)
    }

    pub(super) fn decode_backed(
        &self,
        bytes: impl AsRef<[u8]> + Send + Sync + 'static,
    ) -> Result<Member, String> {
        self.observe(bytes.as_ref());
        LinkMember::read_backed(bytes).map(Arc::new)
    }

    pub(super) fn report(&self) {
        if let Some(hashes) = &self.observed {
            let hashes = hashes.lock().unwrap_or_else(|e| e.into_inner());
            eprintln!(
                "hirsel-build-work {}",
                serde_json::json!({"module_objects_read": *hashes})
            );
        }
    }
}

impl Members {
    pub(super) fn new(retain: bool) -> Self {
        Self {
            retain,
            ..Self::default()
        }
    }

    /// The facts of the unit whose body is `body`, read from `module` only
    /// when the previous recipe had no unit of that body.
    pub(super) fn facts(
        &mut self,
        prior: Option<&PlaceLink>,
        body: ContentHash,
        module: &crate::code_admission::AdmittedModule,
    ) -> Result<Arc<Facts>, NativeStop> {
        let facts = match prior.and_then(|p| p.facts.get(&body)) {
            Some(hit) => hit.clone(),
            None => Arc::new(Facts::compute(&module.transient())?),
        };
        if self.retain {
            self.facts.insert(body, facts.clone());
        }
        Ok(facts)
    }

    /// The facts of every unit in `units`, reusing `prior` hits and computing
    /// unique misses in pack order across `hirsel_guard::in_order` workers.
    pub(super) fn facts_all(
        &mut self,
        prior: Option<&PlaceLink>,
        units: &BTreeMap<Identity, Unit>,
    ) -> Result<Vec<Arc<Facts>>, NativeStop> {
        let mut by_hash: FxHashMap<ContentHash, Arc<Facts>> =
            FxHashMap::with_capacity_and_hasher(units.len(), Default::default());
        let mut misses: Vec<(
            Option<u32>,
            ContentHash,
            &crate::code_admission::AdmittedModule,
        )> = Vec::new();
        let mut seen_miss: FxHashSet<ContentHash> = FxHashSet::default();
        for unit in units.values() {
            let hash = unit.code.body.hash;
            if by_hash.contains_key(&hash) || seen_miss.contains(&hash) {
                continue;
            }
            if let Some(hit) = prior.and_then(|p| p.facts.get(&hash)) {
                by_hash.insert(hash, hit.clone());
            } else {
                seen_miss.insert(hash);
                misses.push((unit.code.pack, hash, &unit.module));
            }
        }
        misses.sort_by_key(|(pack, _, _)| *pack);
        let computed = hirsel_guard::in_order(misses, |(_, hash, module)| {
            Ok::<_, NativeStop>((hash, Arc::new(Facts::compute(&module.transient())?)))
        })?;
        for (hash, fact) in computed {
            by_hash.insert(hash, fact);
        }
        let facts = units
            .values()
            .map(|unit| by_hash[&unit.code.body.hash].clone())
            .collect();
        if self.retain {
            self.facts = by_hash;
        }
        Ok(facts)
    }

    /// The view contracts of `units`. They are a function of the units that
    /// define a view, so an equal set of those keeps the previous contracts.
    pub(super) fn contracts(
        &mut self,
        prior: Option<&PlaceLink>,
        units: &BTreeMap<Identity, Unit>,
        facts: &[Arc<Facts>],
    ) -> Result<Arc<ViewContracts>, NativeStop> {
        let views = || {
            units
                .iter()
                .zip(facts)
                .filter(|(_, facts)| facts.view)
                .map(|(unit, _)| unit)
        };
        let key: Vec<_> = views()
            .map(|(id, unit)| (id.clone(), unit.code.body.hash))
            .collect();
        let contracts = match prior.and_then(|p| p.contracts.as_ref()) {
            Some((held, contracts)) if *held == key => contracts.clone(),
            _ => Arc::new(crate::instances::view_results::recipe_contracts(
                views().map(|(id, u)| (id, u.module.transient())),
            )?),
        };
        if self.retain {
            self.contracts = Some((key, contracts.clone()));
        }
        Ok(contracts)
    }

    /// The members of `units`, in order, with their bound sites. A unit is
    /// the previous recipe's product, else the content store's, else
    /// emitted; the misses are emitted on several threads (`place_objects`).
    pub(super) fn units(
        &mut self,
        prior: Option<&PlaceLink>,
        environment: ContentHash,
        (store, published): (&Store, Option<&crate::code_admission::BodySource>),
        units: Vec<(usize, Identity, Unit, &Facts)>,
        options: &NativeOptions,
        contracts: &Arc<ViewContracts>,
    ) -> Result<Vec<(Identity, PlaceMember, Arc<binding::Bound>)>, NativeStop> {
        if options.backend == Backend::Llvm {
            return Err(NativeStop::Entry(
                "LLVM Place modules assemble through partitioned release emission".into(),
            ));
        }
        let fast_prior = prior.filter(|link| {
            link.cleanup_environment == Some(environment)
                && link
                    .contracts
                    .as_ref()
                    .is_some_and(|(_, c)| Arc::ptr_eq(c, contracts))
        });
        let cleanups = place_objects::Cleanups::new(
            self.retain,
            prior
                .filter(|link| link.cleanup_environment == Some(environment))
                .map(|link| &link.definitions),
            store,
            environment,
            &self.reads,
        );
        // Annex misses open the same packs as body misses. Prepare them by
        // pack too, but keep each member's slot in the original link order.
        let mut placed: Vec<_> = (0..units.len()).map(|_| None).collect();
        if self.retain {
            self.shapes.reserve(units.len());
            self.by_pair.reserve(units.len());
            self.units.reserve(units.len());
        }
        // A retained member needs no pack I/O. Compact just the misses in
        // place before ordering them, leaving hits in canonical link order.
        let mut pending = units
            .into_iter()
            .filter_map(|(index, identity, unit, facts)| {
                let body = unit.code.body.hash;
                let annex = unit.code.annex.hash;
                if let Some(link) = fast_prior
                    && let Some(&key) = link.by_pair.get(&(body, annex))
                    && let Some(hit) = link.units.get(&key)
                    && hit.body == body
                    && hit.annex == annex
                    && hit.optimized == crate::native::options::optimized(options, &identity)
                    && *hit.builtins == *unit.builtins
                    && *hit.values == *unit.values
                {
                    let optimized = hit.optimized;
                    if self.retain
                        && let Some(&shape) = link.shapes.get(&annex)
                    {
                        self.shapes.insert(annex, shape);
                    }
                    placed[index] = Some((
                        identity,
                        key,
                        optimized,
                        Some(UnitProduct {
                            body,
                            annex,
                            builtins: Arc::clone(&hit.builtins),
                            values: Arc::clone(&hit.values),
                            member: PlaceMember::Loaded(hit.member.clone()),
                            sites: hit.sites.clone(),
                            definitions: UnitDefs::Retained(Arc::clone(&hit.definitions)),
                        }),
                    ));
                    None
                } else {
                    Some((index, identity, unit, facts))
                }
            })
            .collect::<Vec<_>>();
        pending.sort_unstable_by_key(|(index, _, unit, _)| (unit.code.pack, *index));
        let mut misses = Vec::new();
        for (index, identity, unit, facts) in pending {
            let body = unit.code.body.hash;
            let annex = unit.code.annex.hash;
            let optimized = crate::native::options::optimized(options, &identity);
            // The annex binds unit-local site ordinals. Their final locations
            // and all transitive revision words are supplied by this recipe's
            // support.
            let imports = contracts.bind(&facts.uses);
            let shape = match prior.and_then(|p| p.shapes.get(&annex)) {
                Some(shape) => *shape,
                None => binding::emission_shape(&unit.annex)?,
            };
            if self.retain {
                self.shapes.insert(annex, shape);
            }
            let key = super::key(
                "hirsel.place-unit.v3",
                &(
                    environment,
                    body,
                    shape,
                    &unit.builtins,
                    &unit.values,
                    &imports,
                ),
            )?;
            let product = match prior.and_then(|p| p.units.get(&key)) {
                Some(hit) if hit.annex == annex => Some(UnitProduct {
                    body,
                    annex,
                    builtins: Arc::clone(&hit.builtins),
                    values: Arc::clone(&hit.values),
                    member: PlaceMember::Loaded(hit.member.clone()),
                    sites: hit.sites.clone(),
                    definitions: UnitDefs::Retained(Arc::clone(&hit.definitions)),
                }),
                Some(hit) => Some(UnitProduct {
                    body,
                    annex,
                    builtins: Arc::clone(&hit.builtins),
                    values: Arc::clone(&hit.values),
                    member: PlaceMember::Loaded(hit.member.clone()),
                    sites: Arc::new(hit.sites.at(&unit.annex)),
                    definitions: UnitDefs::Retained(Arc::clone(&hit.definitions)),
                }),
                None => place_objects::read(&cleanups, key, optimized)?.map(|stored| UnitProduct {
                    body,
                    annex,
                    builtins: unit.builtins.clone().into(),
                    values: unit.values.clone().into(),
                    member: stored.member,
                    sites: Arc::new(binding::Bound::with(&unit.annex, stored.anchored)),
                    definitions: UnitDefs::Fresh(held_place(stored.definitions)),
                }),
            };
            if product.is_none() {
                let builtins: Arc<[u32]> = unit.builtins.clone().into();
                let values_arc: Arc<[(DefPath, Arc<hirsel_core_ir::StaticValue>)]> =
                    unit.values.clone().into();
                let pending = match published {
                    Some(source)
                        if !self.retain
                            && (!unit.module.is_owned()
                                || unit.module.module().functions.is_empty()) =>
                    {
                        PendingUnit::Stored {
                            source,
                            code: unit.code,
                            values: unit.values,
                        }
                    }
                    _ => PendingUnit::Decoded(Box::new(unit)),
                };
                misses.push((
                    index,
                    key,
                    optimized,
                    identity.clone(),
                    pending,
                    imports,
                    builtins,
                    values_arc,
                ));
            }
            placed[index] = Some((identity, key, optimized, product));
        }
        misses.sort_by_key(|(_, _, _, _, pending, _, _, _)| pending.pack());
        let warm = fast_prior.filter(|_| misses.len() <= hirsel_guard::jobs());
        if let Some(source) = published {
            source.clear_pack_cache();
            collect_for_place(warm);
        }
        // Emit misses in pack order on one pool so small packs do not serialize
        // workers behind per-pack barriers; `BodySource` caches one active pack
        // per worker.
        let emitted = hirsel_guard::in_order(
            misses,
            |(index, key, optimized, identity, pending, imports, builtins, values)| {
                let _phase = crate::meter::trace::span("Place unit emit");
                let mut required = place_objects::Required::new(&cleanups, optimized);
                let (mut module, annex, code) = pending.into_parts()?;
                let added = bind_module(&mut module, &annex, Some(&identity.symbol()));
                let sites = binding::Bound::of(&annex, Some(added));
                drop(annex);
                let symbols = module.link_symbols();
                let object = hirsel_guard::with_memory_context(
                    format!("emitting Place member {}", identity.definition),
                    || {
                        crate::native::emit_bound(
                            Cow::Owned(module),
                            (symbols, &imports),
                            options,
                            code.body.hash,
                            &identity,
                            &mut required,
                            None,
                        )
                    },
                )
                .map_err(|message| NativeStop::Emit {
                    definition: identity.definition.clone(),
                    message,
                })?;
                let written = place_objects::write(
                    store,
                    key,
                    &object.bytes,
                    &required.definitions,
                    sites.anchored.clone(),
                )?;
                let large = object.bytes.len() >= 1 << 20;
                let member = match written {
                    Some(bare) => {
                        drop(object);
                        PlaceMember::Blob(bare)
                    }
                    None => PlaceMember::Loaded(
                        cleanups
                            .reads
                            .decode_backed(object.bytes)
                            .map_err(NativeStop::Module)?,
                    ),
                };
                if large {
                    crate::working_sets::release_unused_pages();
                }
                let product = UnitProduct {
                    body: code.body.hash,
                    annex: code.annex.hash,
                    builtins,
                    values,
                    member,
                    sites: Arc::new(sites),
                    definitions: UnitDefs::Fresh(held_place(required.definitions)),
                };
                Ok::<_, NativeStop>((index, product))
            },
        )?;
        let emitted_count = emitted.len();
        for (index, product) in emitted {
            placed[index].as_mut().expect("prepared miss").3 = Some(product);
        }
        drop(cleanups);
        if let Some(source) = published {
            source.release_request_packs();
        }
        if self.retain && emitted_count != 0 {
            // New objects have been staged as blobs, so emission doesn't
            // overlap a generation of decoded linker inputs. Pin their pack
            // ranges, not a second heap copy of the object bytes.
            store.commit()?;
        }
        collect_for_place(warm);
        self.emitted += emitted_count;
        let mut members = Vec::with_capacity(placed.len());
        for slot in placed {
            let (identity, key, optimized, product) = slot.expect("every slot was prepared");
            let product = product.expect("every miss was emitted");
            if self.retain {
                let loaded = product.member.into_loaded(store, &self.reads)?;
                let retained_defs: Definitions = match product.definitions {
                    UnitDefs::Retained(defs) => {
                        for (hash, member) in defs.iter() {
                            self.definitions
                                .entry((optimized, *hash))
                                .or_insert_with(|| member.clone());
                            self.glue
                                .entry(*hash)
                                .or_insert_with(|| PlaceMember::Loaded(member.clone()));
                        }
                        defs
                    }
                    UnitDefs::Fresh(defs) => {
                        let mut vec = Vec::with_capacity(defs.len());
                        for (hash, definition) in defs {
                            let member = match self.definitions.entry((optimized, hash)) {
                                std::collections::hash_map::Entry::Occupied(entry) => {
                                    entry.get().clone()
                                }
                                std::collections::hash_map::Entry::Vacant(entry) => entry
                                    .insert(definition.into_loaded(store, &self.reads)?)
                                    .clone(),
                            };
                            self.glue
                                .entry(hash)
                                .or_insert_with(|| PlaceMember::Loaded(member.clone()));
                            vec.push((hash, member));
                        }
                        vec.into()
                    }
                };
                members.push((
                    identity,
                    PlaceMember::Loaded(loaded.clone()),
                    product.sites.clone(),
                ));
                self.by_pair.insert((product.body, product.annex), key);
                self.units.insert(
                    key,
                    Product {
                        body: product.body,
                        annex: product.annex,
                        optimized,
                        builtins: product.builtins,
                        values: product.values,
                        member: loaded,
                        sites: product.sites,
                        definitions: retained_defs,
                    },
                );
            } else {
                match product.definitions {
                    UnitDefs::Retained(defs) => {
                        for (hash, member) in defs.iter() {
                            self.glue
                                .entry(*hash)
                                .or_insert_with(|| PlaceMember::Loaded(member.clone()));
                        }
                    }
                    UnitDefs::Fresh(defs) => {
                        for (hash, definition) in defs {
                            self.glue.entry(hash).or_insert(definition);
                        }
                    }
                }
                members.push((identity, product.member, product.sites));
            }
        }
        Ok(members)
    }

    /// The carriers of `revisions`. A retained emission of the same symbols
    /// takes the changed words in place, and is read again only then.
    pub(super) fn revision_carriers(
        &mut self,
        prior: Option<&mut PlaceLink>,
        target: hirsel_core_layout::Target,
        revisions: &[(String, [u8; 32])],
    ) -> Result<Member, NativeStop> {
        let emit = || {
            crate::native_entry::emit_revision_carriers(target, revisions)
                .map_err(|error| NativeStop::Module(error.to_string()))
        };
        let Some(prior) = prior else {
            return self.reads.decode(&emit()?).map_err(NativeStop::Module);
        };
        let retained = match prior.revisions.take() {
            Some((mut carriers, member)) => match carriers.replace(target, revisions) {
                Some(false) => Some((carriers, member)),
                Some(true) => {
                    let member = self
                        .reads
                        .decode(carriers.bytes())
                        .map_err(NativeStop::Module)?;
                    Some((carriers, member))
                }
                None => None,
            },
            None => None,
        };
        let (carriers, member) = match retained {
            Some(retained) => retained,
            None => {
                let carriers =
                    super::place_revisions::Carriers::capture(target, revisions, emit()?)?;
                let member = self
                    .reads
                    .decode(carriers.bytes())
                    .map_err(NativeStop::Module)?;
                (carriers, member)
            }
        };
        prior.revisions = Some((carriers, member.clone()));
        Ok(member)
    }

    pub(super) fn support(
        &mut self,
        prior: Option<&PlaceLink>,
        key: ContentHash,
        emit: impl FnOnce() -> Result<Vec<u8>, String>,
    ) -> Result<Member, NativeStop> {
        let member = match prior.and_then(|p| p.support.get(&key)) {
            Some(hit) => hit.clone(),
            None => self
                .reads
                .decode(&emit().map_err(NativeStop::Module)?)
                .map_err(NativeStop::Module)?,
        };
        if self.retain {
            self.support.insert(key, member.clone());
        }
        Ok(member)
    }

    pub(super) fn retain(mut self, next: &mut PlaceLink, environment: ContentHash) {
        use crate::working_sets::GENERATION_ROWS;
        fn cap_fx<K: Eq + std::hash::Hash, V>(rows: &mut FxHashMap<K, V>, cap: usize) {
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
        cap_fx(&mut self.definitions, GENERATION_ROWS);
        cap_fx(&mut self.units, GENERATION_ROWS);
        self.by_pair.retain(|_, key| self.units.contains_key(key));
        cap_fx(&mut self.shapes, GENERATION_ROWS);
        cap_fx(&mut self.facts, GENERATION_ROWS);
        cap_fx(&mut self.support, GENERATION_ROWS);
        next.cleanup_environment = Some(environment);
        next.definitions = self.definitions;
        next.units = self.units;
        next.by_pair = self.by_pair;
        next.shapes = self.shapes;
        next.facts = self.facts;
        next.contracts = self.contracts;
        next.support = self.support;
    }
}
