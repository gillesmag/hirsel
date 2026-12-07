//! Object products retained across admitted Place recipes in the dev compiler.
use super::place_objects;
use super::*;
use crate::native::module::activation;
use hirsel_core_ir::extent::{ViewContracts, ViewUses};
use hirsel_native_link::module_link::{Binding, Layout, LinkMember};

use place_objects::{Member, PlaceMember};
type Definitions = BTreeMap<ContentHash, Member>;
type PlaceDefinitions = BTreeMap<ContentHash, PlaceMember>;
type Unit = crate::code_admission::AssemblyUnit<crate::code_admission::AdmittedModule>;

/// Cold launcher misses can reopen their admitted inputs from the published
/// store. A retained dev link already owns decoded frames for the next edit.
enum PendingUnit<'a> {
    Decoded(Unit),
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
    annex: ContentHash,
    member: Member,
    sites: Arc<binding::Bound>,
    definitions: Definitions,
}

struct UnitProduct {
    annex: ContentHash,
    member: PlaceMember,
    sites: Arc<binding::Bound>,
    definitions: PlaceDefinitions,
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
    units: BTreeMap<ContentHash, Product>,
    shapes: BTreeMap<ContentHash, ContentHash>,
    facts: BTreeMap<ContentHash, Arc<Facts>>,
    contracts: Option<Contracts>,
    support: BTreeMap<ContentHash, Member>,
    pub(super) sources: Option<ProjectionSources>,
    revisions: Option<(super::place_revisions::Carriers, Member)>,
    cleanup_environment: Option<ContentHash>,
    definitions: BTreeMap<(bool, ContentHash), Member>,
    pub(super) layout: Layout,
    /// Retained block digests and Merkle tree from the last written Place module.
    pub(super) written: Option<hirsel_mod::WriteState>,
    /// The class helper projections of the last build (`class_install::project`).
    pub(super) helpers: super::place_image::Helpers,
    /// What the Place link roots read from their bodies, by root key.
    pub(super) roots: Option<Arc<Roots>>,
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
        let map = binding::projected_sources(&bound, files)?;
        let encoded = crate::native_entry::encode_module_sources(&map)
            .map_err(|e| NativeStop::Module(e.to_string()))?;
        let symbols = crate::native_entry::emit_site_symbols(target, &map)
            .map_err(|e| NativeStop::Module(e.to_string()))?;
        let table = reads.decode(&symbols).map_err(NativeStop::Module)?;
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
    units: BTreeMap<ContentHash, Product>,
    shapes: BTreeMap<ContentHash, ContentHash>,
    facts: BTreeMap<ContentHash, Arc<Facts>>,
    contracts: Option<Contracts>,
    support: BTreeMap<ContentHash, Member>,
    definitions: BTreeMap<(bool, ContentHash), Member>,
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
        self.observe(&bytes);
        LinkMember::read_shared(bytes).map(Arc::new)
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
        units: Vec<(Identity, Unit, &Facts)>,
        options: &NativeOptions,
        contracts: &ViewContracts,
    ) -> Result<Vec<(Identity, PlaceMember, Arc<binding::Bound>)>, NativeStop> {
        if options.backend == Backend::Llvm {
            return Err(NativeStop::Entry(
                "LLVM Place modules assemble through partitioned release emission".into(),
            ));
        }
        let cleanups = place_objects::Cleanups::new(
            self.retain,
            prior
                .filter(|link| link.cleanup_environment == Some(environment))
                .map(|link| &link.definitions),
            store,
            environment,
            &self.reads,
        );
        let mut placed = Vec::with_capacity(units.len());
        let mut misses = Vec::new();
        for (identity, unit, facts) in units {
            // The annex binds unit-local site ordinals. Their final locations
            // and all transitive revision words are supplied by this recipe's
            // support.
            let imports = contracts.bind(&facts.uses);
            let annex = unit.code.annex.hash;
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
                    unit.code.body.hash,
                    shape,
                    &unit.builtins,
                    &unit.values,
                    &imports,
                ),
            )?;
            let optimized = crate::native::options::optimized(options, &identity);
            let product = match prior.and_then(|p| p.units.get(&key)) {
                Some(hit) if hit.annex == annex => Some(UnitProduct {
                    annex,
                    member: PlaceMember::Loaded(hit.member.clone()),
                    sites: hit.sites.clone(),
                    definitions: hit
                        .definitions
                        .iter()
                        .map(|(&h, m)| (h, PlaceMember::Loaded(m.clone())))
                        .collect(),
                }),
                Some(hit) => Some(UnitProduct {
                    annex,
                    member: PlaceMember::Loaded(hit.member.clone()),
                    sites: Arc::new(hit.sites.at(&unit.annex)),
                    definitions: hit
                        .definitions
                        .iter()
                        .map(|(&h, m)| (h, PlaceMember::Loaded(m.clone())))
                        .collect(),
                }),
                None => place_objects::read(&cleanups, key, optimized)?.map(|stored| UnitProduct {
                    annex,
                    member: stored.member,
                    sites: Arc::new(binding::Bound::with(&unit.annex, stored.anchored)),
                    definitions: held_place(stored.definitions),
                }),
            };
            if product.is_none() {
                let pending = match published {
                    Some(source)
                        if !unit.module.is_owned() || unit.module.module().functions.is_empty() =>
                    {
                        PendingUnit::Stored {
                            source,
                            code: unit.code,
                            values: unit.values,
                        }
                    }
                    _ => PendingUnit::Decoded(unit),
                };
                misses.push((
                    placed.len(),
                    key,
                    optimized,
                    identity.clone(),
                    pending,
                    imports,
                ));
            }
            placed.push((identity, key, optimized, product));
        }
        let retain = self.retain;
        misses.sort_by_key(|(_, _, _, _, pending, _)| pending.pack());
        if let Some(source) = published {
            source.clear_pack_cache();
            crate::working_sets::release_unused_pages();
        }
        // A batch shares the cached pack until its final emitter returns.
        let mut misses = misses.into_iter().peekable();
        let mut emitted_count = 0;
        while let Some(first) = misses.next() {
            let pack = first.4.pack();
            let mut batch = vec![first];
            while let Some(next) = misses.next_if(|next| next.4.pack() == pack) {
                batch.push(next);
            }
            let emitted = hirsel_guard::in_order(
                batch,
                |(index, key, optimized, identity, pending, imports)| {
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
                    let large = !retain && object.bytes.len() >= 1 << 20;
                    let member = match (retain, written) {
                        (false, Some(bare)) => {
                            drop(object);
                            PlaceMember::Blob(bare)
                        }
                        _ => PlaceMember::Loaded(
                            cleanups
                                .reads
                                .decode_shared(Arc::from(object.bytes))
                                .map_err(NativeStop::Module)?,
                        ),
                    };
                    if large {
                        crate::working_sets::release_unused_pages();
                    }
                    let product = UnitProduct {
                        annex: code.annex.hash,
                        member,
                        sites: Arc::new(sites),
                        definitions: held_place(required.definitions),
                    };
                    Ok::<_, NativeStop>((index, product))
                },
            )?;
            emitted_count += emitted.len();
            for (index, product) in emitted {
                placed[index].3 = Some(product);
            }
        }
        drop(cleanups);
        if !self.retain {
            crate::working_sets::release_unused_pages();
        }
        self.emitted += emitted_count;
        let mut members = Vec::with_capacity(placed.len());
        for (identity, key, optimized, product) in placed {
            let product = product.expect("every miss was emitted");
            for (&hash, definition) in &product.definitions {
                if self.retain {
                    let loaded = definition
                        .as_loaded()
                        .expect("retained Place definitions are loaded")
                        .clone();
                    self.definitions.entry((optimized, hash)).or_insert(loaded);
                }
                self.glue.entry(hash).or_insert_with(|| definition.clone());
            }
            if self.retain {
                let loaded = product
                    .member
                    .as_loaded()
                    .expect("retained Place members are loaded")
                    .clone();
                let retained_defs: Definitions = product
                    .definitions
                    .into_iter()
                    .map(|(h, m)| {
                        (
                            h,
                            m.as_loaded()
                                .expect("retained Place definitions are loaded")
                                .clone(),
                        )
                    })
                    .collect();
                members.push((
                    identity,
                    PlaceMember::Loaded(loaded.clone()),
                    product.sites.clone(),
                ));
                self.units.insert(
                    key,
                    Product {
                        annex: product.annex,
                        member: loaded,
                        sites: product.sites,
                        definitions: retained_defs,
                    },
                );
            } else {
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
        use crate::working_sets::{GENERATION_ROWS, cap_rows};
        cap_rows(&mut self.definitions, GENERATION_ROWS);
        cap_rows(&mut self.units, GENERATION_ROWS);
        cap_rows(&mut self.shapes, GENERATION_ROWS);
        cap_rows(&mut self.facts, GENERATION_ROWS);
        cap_rows(&mut self.support, GENERATION_ROWS);
        next.cleanup_environment = Some(environment);
        next.definitions = self.definitions;
        next.units = self.units;
        next.shapes = self.shapes;
        next.facts = self.facts;
        next.contracts = self.contracts;
        next.support = self.support;
    }
}
