//! Object products retained across admitted Place recipes in the dev compiler.
use super::*;
use crate::native::module::activation;
use hirsel_core_ir::extent::{ViewContracts, ViewUses};
use hirsel_native_link::module_link::{Binding, Layout, LinkMember};

type Member = Arc<LinkMember>;
type Definitions = BTreeMap<ContentHash, Member>;

#[derive(Clone)]
struct Product {
    annex: ContentHash,
    member: Member,
    sites: Arc<binding::Bound>,
    definitions: Definitions,
}

/// What a unit's body decides alone. An equal body hash decodes to an equal
/// module, so these are kept by that hash.
pub(super) struct Facts {
    uses: ViewUses,
    pub(super) bindings: Binding,
    view: bool,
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
}

/// Source ordinals depend on the bound identity and sites of every member.
/// File contents reach only the encoded table's digests.
pub(super) struct ProjectionSources {
    target: hirsel_core_layout::Target,
    bound: BTreeMap<Identity, Arc<binding::Bound>>,
    /// The table's files, in row order.
    files: Vec<String>,
    /// The absolute site word of every bound item.
    pub(super) table: Member,
    pub(super) encoded: Vec<u8>,
}

impl ProjectionSources {
    pub(super) fn for_members(
        previous: Option<Self>,
        target: hirsel_core_layout::Target,
        bound: BTreeMap<Identity, Arc<binding::Bound>>,
        reads: &mut Reads,
    ) -> Result<Self, NativeStop> {
        if let Some(mut previous) = previous
            && previous.target == target
            && let Some(digests) = previous.redigested(&bound)
        {
            for (path, digest) in digests {
                let file = previous
                    .files
                    .binary_search_by(|file| file.as_str().cmp(path))
                    .expect("a bound point names a file of the table");
                hirsel_core_layout::source_positions::replace_source_digest(
                    &mut previous.encoded,
                    file,
                    digest.0,
                );
            }
            return Ok(Self { bound, ..previous });
        }
        let map = binding::projected_sources(&bound)?;
        let encoded = crate::native_entry::encode_module_sources(&map)
            .map_err(|e| NativeStop::Module(e.to_string()))?;
        let symbols = crate::native_entry::emit_site_symbols(target, &map)
            .map_err(|e| NativeStop::Module(e.to_string()))?;
        let table = reads.decode(&symbols).map_err(NativeStop::Module)?;
        Ok(Self {
            target,
            bound,
            files: map.files.into_iter().map(|file| file.path).collect(),
            table,
            encoded,
        })
    }

    /// The new contents of each changed file when `bound` has the members,
    /// sites and anchors of this table and its members agree on every changed
    /// file. `None` sends any other difference, and a disagreement the full
    /// projection refuses, to that projection.
    fn redigested<'a>(
        &self,
        bound: &'a BTreeMap<Identity, Arc<binding::Bound>>,
    ) -> Option<BTreeMap<&'a str, ContentHash>> {
        if self.bound.len() != bound.len() {
            return None;
        }
        let mut digests = BTreeMap::new();
        for ((old_id, old), (id, new)) in self.bound.iter().zip(bound) {
            if old_id != id {
                return None;
            }
            if Arc::ptr_eq(old, new) {
                continue;
            }
            if old.anchored != new.anchored || old.points.len() != new.points.len() {
                return None;
            }
            for (was, now) in old.points.iter().zip(&new.points) {
                if (&was.0, was.1, was.2) != (&now.0, now.1, now.2) {
                    return None;
                }
                if was.3 != now.3 {
                    digests.insert(now.0.as_str(), now.3);
                }
            }
        }
        let agree = digests.is_empty()
            || bound.values().flat_map(|sites| &sites.points).all(|point| {
                digests
                    .get(point.0.as_str())
                    .is_none_or(|digest| *digest == point.3)
            });
        agree.then_some(digests)
    }
}

#[derive(Default)]
pub(super) struct Members {
    units: BTreeMap<ContentHash, Product>,
    shapes: BTreeMap<ContentHash, ContentHash>,
    facts: BTreeMap<ContentHash, Arc<Facts>>,
    contracts: Option<Contracts>,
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
    /// The facts of the unit whose body is `body`, read from `module` only
    /// when the previous recipe had no unit of that body.
    pub(super) fn facts(
        &mut self,
        prior: Option<&PlaceLink>,
        body: ContentHash,
        module: &hirsel_core_ir::Module,
    ) -> Result<Arc<Facts>, NativeStop> {
        let facts = match prior.and_then(|p| p.facts.get(&body)) {
            Some(hit) => hit.clone(),
            None => {
                let mut bindings = Binding::default();
                activation::collect_bindings(module, &mut bindings)?;
                Arc::new(Facts {
                    uses: ViewUses::of(module, &module.link_symbols()),
                    bindings,
                    view: crate::instances::view_results::defines_view(module),
                })
            }
        };
        self.facts.insert(body, facts.clone());
        Ok(facts)
    }

    /// The view contracts of `units`. They are a function of the units that
    /// define a view, so an equal set of those keeps the previous contracts.
    pub(super) fn contracts(
        &mut self,
        prior: Option<&PlaceLink>,
        units: &BTreeMap<
            Identity,
            crate::code_admission::AssemblyUnit<crate::code_admission::AdmittedModule>,
        >,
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
                views().map(|(id, u)| (id, std::borrow::Cow::Borrowed(u.module.module()))),
            )?),
        };
        self.contracts = Some((key, contracts.clone()));
        Ok(contracts)
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn unit(
        &mut self,
        prior: Option<&PlaceLink>,
        environment: ContentHash,
        identity: &Identity,
        unit: crate::code_admission::AssemblyUnit<crate::code_admission::AdmittedModule>,
        options: &NativeOptions,
        contracts: &ViewContracts,
        facts: &Facts,
    ) -> Result<(Member, Arc<binding::Bound>), NativeStop> {
        // The annex binds unit-local site ordinals. Their final locations and
        // all transitive revision words are supplied by this recipe's support.
        let imports = contracts.bind(&facts.uses);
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
                let _phase = crate::meter::trace::span("Place unit emit");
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
                    None,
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
        self.support.insert(key, member.clone());
        Ok(member)
    }

    pub(super) fn retain(self, next: &mut PlaceLink, environment: ContentHash) {
        next.cleanup_environment = Some(environment);
        next.definitions = self.definitions;
        next.units = self.units;
        next.shapes = self.shapes;
        next.facts = self.facts;
        next.contracts = self.contracts;
        next.support = self.support;
    }
}
