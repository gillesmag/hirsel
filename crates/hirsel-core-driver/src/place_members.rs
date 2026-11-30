//! Object products retained across admitted Place recipes in the dev compiler.
use super::*;
use hirsel_native_link::module_link::{Layout, LinkMember};

type Member = Arc<LinkMember>;
type Definitions = BTreeMap<ContentHash, Member>;

#[derive(Clone)]
struct Product {
    annex: ContentHash,
    member: Member,
    sites: Arc<binding::Bound>,
    definitions: Definitions,
}

/// A single generation. A new recipe only takes products whose full emission
/// inputs match. The linker resolves all symbols against the new selection.
#[derive(Default)]
pub struct PlaceLink {
    pub(super) admission: crate::code_admission::DevFrames,
    units: BTreeMap<ContentHash, Product>,
    shapes: BTreeMap<ContentHash, ContentHash>,
    support: BTreeMap<ContentHash, Member>,
    pub(super) sources: Option<ProjectionSources>,
    revisions: Option<super::place_revisions::Carriers>,
    cleanup_environment: Option<ContentHash>,
    definitions: BTreeMap<(bool, ContentHash), Member>,
    pub(super) layout: Layout,
}

/// Source ordinals depend on the bound identity and sites of every member.
pub(super) struct ProjectionSources {
    bound: BTreeMap<Identity, Arc<binding::Bound>>,
    pub(super) map: SourceMap,
    pub(super) digest: ContentHash,
    pub(super) encoded: Vec<u8>,
}

impl ProjectionSources {
    pub(super) fn for_members(
        previous: Option<Self>,
        bound: BTreeMap<Identity, Arc<binding::Bound>>,
    ) -> Result<Self, NativeStop> {
        if let Some(previous) = previous
            && previous.bound.len() == bound.len()
            && previous
                .bound
                .iter()
                .zip(&bound)
                .all(|((old_id, old), (id, sites))| {
                    old_id == id && (Arc::ptr_eq(old, sites) || old == sites)
                })
        {
            return Ok(Self { bound, ..previous });
        }
        let map = binding::projected_sources(&bound)?;
        let digest = key("hirsel.place-source-map.v1", &map)?;
        let encoded = crate::native_entry::encode_module_sources(&map)
            .map_err(|e| NativeStop::Module(e.to_string()))?;
        Ok(Self {
            bound,
            map,
            digest,
            encoded,
        })
    }
}

#[derive(Default)]
pub(super) struct Members {
    units: BTreeMap<ContentHash, Product>,
    shapes: BTreeMap<ContentHash, ContentHash>,
    support: BTreeMap<ContentHash, Member>,
    definitions: BTreeMap<(bool, ContentHash), Member>,
    pub(super) glue: Definitions,
    pub(super) emitted: usize,
    pub(super) reads: Reads,
}

pub(super) struct Reads {
    observed: Option<Vec<String>>,
}

impl Default for Reads {
    fn default() -> Self {
        Self {
            observed: crate::meter::trace::enabled().then(Vec::new),
        }
    }
}

impl Reads {
    fn decode(&mut self, bytes: &[u8]) -> Result<Member, String> {
        if let Some(hashes) = &mut self.observed {
            hashes.push(ContentHash::of_bytes(bytes).to_string());
        }
        LinkMember::read(bytes).map(Arc::new)
    }

    pub(super) fn report(&self) {
        if let Some(hashes) = &self.observed {
            eprintln!(
                "hirsel-build-work {}",
                serde_json::json!({"module_objects_read": hashes})
            );
        }
    }
}

struct Cleanup<'a> {
    optimized: bool,
    prior: Option<&'a BTreeMap<(bool, ContentHash), Member>>,
    shared: &'a mut BTreeMap<(bool, ContentHash), Member>,
    definitions: Definitions,
    reads: &'a mut Reads,
}

impl hirsel_core_ir::source::CleanupObjects for Cleanup<'_> {
    fn require(
        &mut self,
        identity: ContentHash,
        emit: &mut dyn FnMut() -> Result<Vec<u8>, String>,
    ) -> Result<(), String> {
        let member = match self.shared.entry((self.optimized, identity)) {
            std::collections::btree_map::Entry::Occupied(slot) => slot.into_mut(),
            std::collections::btree_map::Entry::Vacant(slot) => {
                let member = match self
                    .prior
                    .and_then(|definitions| definitions.get(slot.key()))
                {
                    Some(hit) => hit.clone(),
                    None => self.reads.decode(&emit()?)?,
                };
                slot.insert(member)
            }
        };
        self.definitions.insert(identity, member.clone());
        Ok(())
    }
}

impl Members {
    pub(super) fn unit(
        &mut self,
        prior: Option<&PlaceLink>,
        environment: ContentHash,
        identity: &Identity,
        unit: crate::code_admission::AssemblyUnit<crate::code_admission::AdmittedModule>,
        options: &NativeOptions,
        contracts: &hirsel_core_ir::extent::ViewContracts,
    ) -> Result<(Member, Arc<binding::Bound>), NativeStop> {
        // The annex binds unit-local site ordinals. Their final locations and
        // all transitive revision words are supplied by this recipe's support.
        let module = unit.module.module();
        let symbols = module.link_symbols();
        let imports = contracts.imports(module, &symbols);
        let annex = unit.code.annex.hash;
        let shape = match prior.and_then(|p| p.shapes.get(&annex)) {
            Some(shape) => *shape,
            None => binding::emission_shape(&unit.annex)?,
        };
        self.shapes.insert(annex, shape);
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
        let optimized = crate::native::options::optimized(options, identity);
        let product = match prior.and_then(|p| p.units.get(&key)) {
            Some(hit) if hit.annex == annex => hit.clone(),
            Some(hit) => Product {
                annex,
                sites: Arc::new(hit.sites.at(&unit.annex)),
                ..hit.clone()
            },
            None => {
                let mut cleanup = Cleanup {
                    optimized,
                    prior: prior
                        .filter(|link| link.cleanup_environment == Some(environment))
                        .map(|link| &link.definitions),
                    shared: &mut self.definitions,
                    definitions: BTreeMap::new(),
                    reads: &mut self.reads,
                };
                let mut module = unit.module.into_module();
                let added = bind_module(&mut module, &unit.annex, Some(&identity.symbol()));
                let sites = Arc::new(binding::Bound::of(&unit.annex, Some(added)));
                let object = crate::native::emit_bound(
                    &module,
                    (module.link_symbols(), &imports),
                    options,
                    unit.code.body.hash,
                    identity,
                    &mut cleanup,
                )
                .map_err(|message| NativeStop::Emit {
                    definition: identity.definition.clone(),
                    message,
                })?;
                let definitions = cleanup.definitions;
                let member = self
                    .reads
                    .decode(&object.bytes)
                    .map_err(NativeStop::Module)?;
                self.emitted += 1;
                Product {
                    annex,
                    sites,
                    member,
                    definitions,
                }
            }
        };
        for (&hash, definition) in &product.definitions {
            self.definitions
                .entry((optimized, hash))
                .or_insert_with(|| definition.clone());
            self.glue.entry(hash).or_insert_with(|| definition.clone());
        }
        let result = (product.member.clone(), product.sites.clone());
        self.units.insert(key, product);
        Ok(result)
    }

    pub(super) fn revision_support(
        &mut self,
        prior: Option<&mut PlaceLink>,
        target: hirsel_core_layout::Target,
        sources: &ProjectionSources,
        revisions: &[(String, [u8; 32])],
    ) -> Result<Member, NativeStop> {
        let emit = || {
            crate::native_entry::emit_module_support_with_sites(
                target,
                &sources.map,
                &[],
                revisions,
            )
            .map_err(|error| NativeStop::Module(error.to_string()))
        };
        let key = key(
            "hirsel.place-support.v2",
            &(target.triple(), sources.digest, revisions),
        )?;
        let member =
            match prior {
                Some(prior) => match prior.support.get(&key) {
                    Some(member) => member.clone(),
                    None => {
                        if !prior.revisions.as_mut().is_some_and(|carriers| {
                            carriers.replace(target, sources.digest, revisions)
                        }) {
                            prior.revisions = Some(super::place_revisions::Carriers::capture(
                                target,
                                sources.digest,
                                revisions,
                                emit()?,
                            )?);
                        }
                        self.reads
                            .decode(prior.revisions.as_ref().unwrap().bytes())
                            .map_err(NativeStop::Module)?
                    }
                },
                None => self.reads.decode(&emit()?).map_err(NativeStop::Module)?,
            };
        self.support.insert(key, member.clone());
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
        self.support.insert(key, member.clone());
        Ok(member)
    }

    pub(super) fn retain(self, next: &mut PlaceLink, environment: ContentHash) {
        next.cleanup_environment = Some(environment);
        next.definitions = self.definitions;
        next.units = self.units;
        next.shapes = self.shapes;
        next.support = self.support;
    }
}
