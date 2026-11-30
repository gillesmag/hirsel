//! Reachable native instances are collected separately from one-pass source checking.
//! Each is named by its [`Identity`] and built by `hirsel_core_materialize` from its
//! arguments' closures, which the walk's [`Resolver`] finds by hash.
use super::*;
use hirsel_core_ir::{
    CodeRow, FuncId, Identity, address::code_groups_with_external, code_revision,
};
use hirsel_core_materialize::{Child, Published, Resolver};
use std::collections::BTreeSet;

mod materialise;
mod teardown;
pub(crate) use materialise::{Bindings, Materialised, bind_values};
use materialise::{MaterializedModule, materialise};

/// The records-free walk's units, retained until their consumer finishes. Native
/// compilation and evaluation materialize the same per-definition products.
pub struct Units {
    reached: Vec<Identity>,
    instances: InstanceSet,
}
impl Units {
    pub(crate) fn new(reached: Vec<Identity>, instances: InstanceSet) -> Self {
        Self { reached, instances }
    }
    pub fn modules(&self) -> io::Result<Vec<hirsel_core_materialize::Unit<'_>>> {
        self.reached
            .iter()
            .map(|identity| {
                let body = self.instances.get(identity);
                Ok(hirsel_core_materialize::Unit {
                    identity,
                    module: body.ir()?,
                    function: body.function,
                })
            })
            .collect()
    }
    /// The entry's revision, computed before any link remaps its units.
    pub fn revision(&self, root: &Identity) -> Option<ContentHash> {
        self.address(root).map(code_revision)
    }
    /// The code address before native linking.
    pub fn address(&self, root: &Identity) -> Option<ContentHash> {
        self.instances
            .addresses(&self.reached, None)?
            .get(root)
            .copied()
    }
    /// The code revision of each instance a reached unit describes, as a
    /// link of this walk gives its revision carriers.
    pub fn revisions(&self) -> Option<std::collections::BTreeMap<Identity, ContentHash>> {
        self.instances.revisions(&self.reached, None)
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum InstanceStop {
    Resource {
        limit: usize,
        next: Identity,
    },
    RecursiveInstantiation {
        next: Identity,
    },
    OutsideReached(DefPath),
    Input {
        definition: DefPath,
        message: String,
    },
    Incomplete {
        definition: DefPath,
        message: String,
    },
    Unsupported(Box<crate::unsupported_reach::Unsupported>),
}
impl InstanceStop {
    pub fn resource_instance(&self) -> Option<&Identity> {
        match self {
            Self::Resource { next, .. } | Self::RecursiveInstantiation { next } => Some(next),
            _ => None,
        }
    }
}
impl std::fmt::Display for InstanceStop {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Resource { limit, next } => write!(
                f,
                "`{}` needs instance {} past the limit of {limit}",
                next.definition,
                limit + 1
            ),
            Self::RecursiveInstantiation { next } => write!(
                f,
                "recursive instantiation of `{}` exceeds the limit of {} changes of type arguments on one call path",
                next.definition,
                crate::instance_walk::RECURSIVE_INSTANTIATIONS
            ),
            Self::OutsideReached(definition) => write!(
                f,
                "{definition}: body is unavailable. No selected source or library defines it. Check the entry path and package selection"
            ),
            Self::Input {
                definition,
                message,
            }
            | Self::Incomplete {
                definition,
                message,
            } => write!(f, "{definition}: {message}"),
            Self::Unsupported(unsupported) => unsupported.fmt(f),
        }
    }
}
pub use crate::instance_walk::collect_instances;
/// Per-build instances retain their materialized modules for native emission.
/// Nongeneric bodies keep the already-published module by reference. A walk
/// over instance records (`Records`) materialises only its misses unless the
/// set materialises hits: a hit keeps its record either way.
#[derive(Default)]
pub(crate) struct InstanceSet {
    addresses: std::sync::OnceLock<Option<BTreeMap<Identity, ContentHash>>>,
    rows: std::collections::BTreeMap<Identity, usize>,
    bodies: Vec<InstanceBody>,
    /// Each walked instance's key and the store its record lives in, when the
    /// walk was over instance records.
    pub keys: std::collections::BTreeMap<Identity, (ContentHash, Location)>,
    /// The record of each instance whose record hit. Its object is read
    /// only by a link, through its descriptor.
    pub hits: std::collections::BTreeMap<Identity, crate::native_object::Instance>,
    /// Each instance expanded from the reach record's table, by its index there.
    pub table: std::collections::BTreeMap<Identity, u32>,
    /// The record fields of each materialised instance, for its record.
    pub fields: std::collections::BTreeMap<Identity, Fields>,
    summarize_foreign: bool,
    compact_recipe: bool,
    /// Whether a record hit is materialised too. A prebuild takes the hit's
    /// object and still needs the instance's module for its recipe object.
    materialize_hits: bool,
    target: Option<hirsel_core_layout::BuildTarget>,
    /// A reached module reads the target or binds a computed constant's value.
    target_inputs: bool,
    pub(crate) foreign: BTreeSet<Identity>,
    pub(crate) foreign_addresses: BTreeMap<Identity, ContentHash>,
}
/// Which store an instance's object and record live in.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub(crate) enum Location {
    /// The request's store: a program definition or a glue instance.
    Request,
    /// The package image's store: an image definition.
    Library,
}
/// The ABI of the reached definition and its external references. Intrinsic
/// uses have no native link ABI to compare.
#[derive(Clone, Default, Eq, PartialEq, Serialize, Deserialize)]
pub(crate) struct CodeSignatures {
    pub own: ContentHash,
    pub slots: Vec<(Identity, ContentHash)>,
    /// The value hash of each constant slot, in slot order (PROG-10): the
    /// group binds them, and the body names only the constants.
    pub values: Vec<ContentHash>,
}

/// A generated adapter may be emitted weak by several owners. Each owner
/// describes the same local body and the same ordered binding identities.
#[derive(Clone, Eq, PartialEq, Serialize, Deserialize)]
pub(crate) struct Adapter {
    identity: Identity,
    body: ContentHash,
    slots: Vec<Identity>,
}

type GroupRows<'a> = BTreeMap<&'a Identity, (ContentHash, &'a Vec<Identity>, &'a CodeSignatures)>;

/// The fields of an instance record that are read from its module.
pub(crate) struct Fields {
    pub own: Option<ContentHash>,
    /// The module's PROG-10 body hash.
    pub body: ContentHash,
    pub children: Vec<Identity>,
    pub slots: Vec<Identity>,
    pub signatures: CodeSignatures,
    pub adapters: Vec<Adapter>,
    /// The instances the module describes (`revision::described`).
    pub described: Vec<Identity>,
    pub closures: Vec<Arc<hirsel_core_ir::Closure>>,
}
/// A walk over Cranelift development instance records: the encoded
/// environment every key starts with, and its digest.
pub(crate) struct Records {
    pub env: Vec<u8>,
    pub digest: ContentHash,
    pub store: Store,
    pub library: Option<Store>,
    /// The remote cache this build reads and offers instances to.
    pub remote: Option<std::sync::Arc<crate::store::remote::Remote>>,
}
impl Records {
    /// An instance's key: `hirsel.core-instance.v2` over the encoded
    /// `(env, identity, own)` (a tuple encodes as its fields in order).
    pub fn key(&self, identity: &Identity, own: Option<ContentHash>) -> io::Result<ContentHash> {
        let mut bytes = self.env.clone();
        bytes.extend(encode(&(identity, own))?);
        Ok(ContentHash::of_parts(
            "hirsel.core-instance.v2",
            [&bytes[..]],
        ))
    }
    pub fn store(&self, location: Location) -> &Store {
        match location {
            Location::Library => self.library.as_ref().unwrap_or(&self.store),
            Location::Request => &self.store,
        }
    }
}
/// The reach record a walk over instance records expands from: an instance
/// whose definition's row is live keeps its table entry. `damaged` names the
/// instances whose stored object failed its check, which are rebuilt.
#[derive(Clone, Copy)]
pub(crate) struct Expand<'r> {
    pub prior: Option<&'r crate::reach::Reach>,
    pub changed: &'r [bool],
    pub damaged: &'r BTreeSet<Identity>,
}
impl Expand<'_> {
    fn entry(&self, key: &Identity) -> Option<usize> {
        let prior = self.prior?;
        if self.damaged.contains(key) {
            return None;
        }
        let entry = prior.instance(key)?;
        if !hirsel_core_front::is_glue(&key.definition) {
            let row = prior.row(&key.definition)?;
            if self.changed[row] {
                return None;
            }
        }
        Some(entry)
    }
}
pub(crate) struct InstanceBody {
    pub(crate) pass: Arc<crate::test_inputs::PassFacts>,
    /// The published definition; None for a glue instance.
    pub product: Option<Arc<DefinitionProduct>>,
    module: Option<Arc<MaterializedModule>>,
    pub function: hirsel_core_ir::FuncId,
    /// The module's PROG-10 body hash.
    pub body: ContentHash,
    /// The normal-form body bytes `body` hashes; the module is their decoding.
    pub code: Arc<[u8]>,
    pub slots: Vec<Identity>,
    pub signatures: CodeSignatures,
    pub adapters: Vec<Adapter>,
    /// The instances the module describes (`revision::described`).
    pub described: Vec<Identity>,
    /// The module's signature-only rows the walk reached, by ascending row, with
    /// the instance each names.
    externals: Vec<(hirsel_core_ir::FuncId, Identity)>,
    /// The values its constant slots bind, for each decoding of `code`.
    pub values: Bindings,
}
impl InstanceBody {
    pub fn ir(&self) -> io::Result<&Module> {
        match (&self.module, &self.product) {
            (Some(module), _) => Ok(module.ir(&self.code, &self.values)),
            (None, Some(product)) => product.ir(),
            (None, None) => unreachable!("a glue instance is materialised"),
        }
    }
    /// The module, decoded afresh from a compact recipe and not kept, so a
    /// caller visiting many instances holds one decoding at a time.
    pub(crate) fn transient_ir(&self) -> io::Result<std::borrow::Cow<'_, Module>> {
        use std::borrow::Cow;
        match self.module.as_deref() {
            Some(MaterializedModule::Recipe { sites, decoded }) => Ok(decoded.get().map_or_else(
                || {
                    let mut module = sites.restore(&self.code);
                    bind_values(&mut module, self.values.as_deref().unwrap_or_default());
                    Cow::Owned(module)
                },
                Cow::Borrowed,
            )),
            _ => self.ir().map(Cow::Borrowed),
        }
    }
    pub(crate) fn anchored_items(&self) -> io::Result<Vec<DefPath>> {
        match self.module.as_deref() {
            Some(MaterializedModule::Recipe { sites, .. }) => Ok(sites.anchored_items()),
            _ => Ok(hirsel_core_ir::source::anchored_items(self.ir()?)),
        }
    }
    pub(crate) fn annex(
        &self,
        sources: &hirsel_core_ir::source::SourcePositions<'_>,
    ) -> io::Result<hirsel_core_ir::normal::Annex> {
        match self.module.as_deref() {
            Some(MaterializedModule::Recipe { sites, .. }) => Ok(sites.annex(sources)),
            _ => Ok(hirsel_core_ir::normal::retained_annex(self.ir()?, sources)),
        }
    }
    pub(crate) fn prepare_assembly(
        &self,
        sources: &hirsel_core_ir::source::SourcePositions<'_>,
    ) -> io::Result<(hirsel_core_ir::normal::Annex, Module)> {
        use hirsel_core_ir::normal;
        match self.module.as_deref() {
            Some(MaterializedModule::Recipe { sites, .. }) => {
                let mut module = normal::assembly_module(&self.code);
                bind_values(&mut module, self.values.as_deref().unwrap_or_default());
                Ok((sites.annex(sources), module))
            }
            _ => Ok(normal::prepare_retained_assembly(self.ir()?, sources)),
        }
    }
    /// A published body's module is hashed in its record; a materialized
    /// one is hashed here, by the same rule, through the caller's `scratch`.
    pub fn ir_hash(&self, scratch: &mut Vec<u8>) -> io::Result<ContentHash> {
        match (&self.module, &self.product) {
            (Some(module), _) => crate::body::ir_hash(module.ir(&self.code, &self.values), scratch),
            (None, Some(product)) => Ok(product.ir_hash()),
            (None, None) => unreachable!("a glue instance is materialised"),
        }
    }
}
impl InstanceSet {
    /// A set that keeps each materialised module as a compact recipe and
    /// otherwise walks as the default set does.
    pub(crate) fn compact() -> Self {
        Self {
            compact_recipe: true,
            ..Self::default()
        }
    }
    pub(crate) fn for_reach(compact_recipe: bool) -> Self {
        Self {
            summarize_foreign: true,
            compact_recipe,
            ..Self::default()
        }
    }
    /// Materialise a record hit as well as taking its object. A prebuild needs
    /// the instance's module for its recipe object.
    pub(crate) fn materialize_hits(mut self) -> Self {
        self.materialize_hits = true;
        self
    }
    /// Materialise each instance's retained code for `target` (PROG-10).
    pub(crate) fn for_target(
        mut self,
        target: Option<impl Into<hirsel_core_layout::BuildTarget>>,
    ) -> Self {
        self.target = target.map(Into::into);
        self
    }
    /// After a complete records-free walk, whether all inputs to the reached
    /// code are shared across targets.
    pub(crate) fn is_target_independent(&self) -> bool {
        !self.target_inputs && self.foreign.is_empty()
    }
    /// Each of `instances`' index in the reach record's table, if expanded,
    /// by one walk of both: `instances` is in identity order, as the table is.
    pub(crate) fn expansions<'a>(
        &'a self,
        instances: &'a [Identity],
    ) -> impl Iterator<Item = Option<u32>> + 'a {
        debug_assert!(instances.is_sorted());
        let mut table = self.table.iter().peekable();
        instances.iter().map(move |instance| {
            while table.next_if(|(k, _)| *k < instance).is_some() {}
            table.next_if(|(k, _)| *k == instance).map(|(_, &i)| i)
        })
    }
    pub fn get(&self, key: &Identity) -> &InstanceBody {
        &self.bodies[self.rows[key]]
    }
    pub(crate) fn pass_row<'a>(
        &'a self,
        key: &Identity,
        prior: Option<&'a crate::reach::Reach>,
    ) -> (
        ContentHash,
        &'a [Identity],
        &'a [ContentHash],
        &'a crate::test_inputs::PassFacts,
    ) {
        if let Some(&row) = self.rows.get(key) {
            let body = &self.bodies[row];
            return (body.body, &body.slots, &body.signatures.values, &body.pass);
        }
        if let Some(row) = self.hits.get(key) {
            return (row.body, &row.slots, &row.signatures.values, &row.pass);
        }
        let prior = prior.expect("a retained instance has its record");
        let row = prior.entry(prior.instance(key).expect("the instance is in its record"));
        (row.body, &row.slots, &row.signatures.values, &row.pass)
    }

    /// The source items `key`'s module names: its record's, on a hit.
    pub fn items(&self, key: &Identity) -> io::Result<&[DefPath]> {
        match self.hits.get(key) {
            Some(record) => Ok(&record.items),
            None => {
                let body = self.get(key);
                match body.module.as_deref() {
                    Some(MaterializedModule::Recipe { sites, .. }) => Ok(sites.items()),
                    _ => Ok(&body.ir()?.items),
                }
            }
        }
    }
    /// `key`'s module's [`Module::link_symbols`]. Its root and every external row
    /// the walk reached name an instance of this set, whose symbol `names` holds
    /// once per set row, so no row's closure is taken again; a callable code
    /// variant names its variant, and any other row is named by its module.
    pub fn link_symbols(
        &self,
        key: &Identity,
        module: &Module,
        names: &mut Vec<Option<String>>,
    ) -> Vec<String> {
        names.resize(self.bodies.len(), None);
        let mut name = |identity: &Identity| -> String {
            match self.rows.get(identity) {
                Some(&row) => names[row].get_or_insert_with(|| identity.symbol()).clone(),
                None => identity.symbol(),
            }
        };
        let body = self.get(key);
        (0..module.functions.len() as u32)
            .map(hirsel_core_ir::FuncId)
            .map(|f| {
                hirsel_core_materialize::link_symbol(module, f, || {
                    if f == body.function {
                        name(key)
                    } else if let Ok(i) = body.externals.binary_search_by_key(&f, |(g, _)| *g) {
                        name(&body.externals[i].1)
                    } else {
                        hirsel_core_ir::symbol(module.code_identity(f))
                    }
                })
            })
            .collect()
    }
    /// One hash per group after the walk has chosen the current body for every
    /// identity. Warm records supply only local body hashes and slot order.
    pub(crate) fn addresses(
        &self,
        instances: &[Identity],
        prior: Option<&crate::reach::Reach>,
    ) -> Option<&BTreeMap<Identity, ContentHash>> {
        self.addresses
            .get_or_init(|| {
                self.groups(
                    instances,
                    prior,
                    instances.iter().cloned(),
                    &self.foreign_addresses,
                    |_, _| {},
                )
            })
            .as_ref()
    }
    /// Bind the canonical slots once, including the existing ABI and shared
    /// adapter agreement checks, and pass each group frame to the caller.
    pub(crate) fn groups(
        &self,
        instances: &[Identity],
        prior: Option<&crate::reach::Reach>,
        roots: impl IntoIterator<Item = Identity>,
        foreign: &BTreeMap<Identity, ContentHash>,
        group: impl FnMut(ContentHash, Vec<u8>),
    ) -> Option<BTreeMap<Identity, ContentHash>> {
        let rows = self.group_rows(instances, prior, foreign)?;
        code_groups_with_external(
            roots,
            |identity| {
                let (body, slots, signatures) = rows.get(identity)?;
                Some(CodeRow {
                    body: *body,
                    slots: (*slots).clone(),
                    values: signatures.values.clone(),
                })
            },
            |identity| foreign.get(identity).copied(),
            group,
        )
    }
    pub(crate) fn group_plan(
        &self,
        entry: &Identity,
        instances: &[Identity],
    ) -> Option<hirsel_core_ir::address::GroupPlan> {
        let rows = self.group_rows(instances, None, &self.foreign_addresses)?;
        hirsel_core_ir::address::GroupPlan::new(
            [entry.clone()],
            |identity| {
                let (body, slots, signatures) = rows.get(identity)?;
                Some(CodeRow {
                    body: *body,
                    slots: (*slots).clone(),
                    values: signatures.values.clone(),
                })
            },
            |identity| self.foreign_addresses.get(identity).copied(),
        )
    }
    fn group_rows<'a>(
        &'a self,
        instances: &'a [Identity],
        prior: Option<&'a crate::reach::Reach>,
        foreign: &BTreeMap<Identity, ContentHash>,
    ) -> Option<GroupRows<'a>> {
        let mut rows = BTreeMap::new();
        let mut generated = BTreeMap::new();
        for identity in instances {
            let (body, slots, signatures, adapters) = if let Some(&row) = self.rows.get(identity) {
                let body = &self.bodies[row];
                (body.body, &body.slots, &body.signatures, &body.adapters)
            } else if let Some(record) = self.hits.get(identity) {
                (
                    record.body,
                    &record.slots,
                    &record.signatures,
                    &record.adapters,
                )
            } else {
                let prior = prior?;
                let entry = prior.entry(prior.instance(identity)?);
                (entry.body, &entry.slots, &entry.signatures, &entry.adapters)
            };
            rows.insert(identity, (body, slots, signatures));
            for adapter in adapters {
                use std::collections::btree_map::Entry;
                match generated.entry(&adapter.identity) {
                    Entry::Vacant(entry) => {
                        entry.insert(adapter);
                    }
                    Entry::Occupied(entry) if *entry.get() == adapter => {}
                    Entry::Occupied(_) => return None,
                }
            }
        }
        for (_, _, signatures) in rows.values() {
            for (identity, expected) in &signatures.slots {
                match rows.get(identity) {
                    Some((_, _, actual)) if *expected == actual.own => (),
                    None if foreign.contains_key(identity) => (),
                    _ => return None,
                }
            }
        }
        Some(rows)
    }
    /// Each instance that one of `instances` describes, with its code
    /// revision over this walk (`revision`), by identity.
    pub(crate) fn revisions(
        &self,
        instances: &[Identity],
        prior: Option<&crate::reach::Reach>,
    ) -> Option<std::collections::BTreeMap<Identity, ContentHash>> {
        let mut described = BTreeSet::new();
        for identity in instances {
            if let Some(&row) = self.rows.get(identity) {
                described.extend(self.bodies[row].described.iter().cloned());
            } else if let Some(record) = self.hits.get(identity) {
                described.extend(record.described.iter().cloned());
            } else {
                let prior = prior?;
                let entry = prior.entry(prior.instance(identity)?);
                described.extend(
                    entry
                        .described
                        .iter()
                        .map(|&c| prior.entry(c as usize).identity.clone()),
                );
            }
        }
        let addresses = self.addresses(instances, prior)?;
        described
            .into_iter()
            .map(|identity| {
                let revision = code_revision(*addresses.get(&identity)?);
                Some((identity, revision))
            })
            .collect()
    }
    /// The materialised instance of `definition` whose type arguments' row names are
    /// `arguments`, for tests that name an instance by its source text.
    #[cfg(test)]
    pub fn named(&self, definition: &DefPath, arguments: &[&str]) -> Option<Identity> {
        self.rows.iter().find_map(|(identity, &row)| {
            let body = &self.bodies[row];
            let module = body.ir().ok()?;
            let key = &module.instances[module.functions[body.function.index()].instance.index()];
            (&identity.definition == definition && module.argument_names(key) == arguments)
                .then(|| identity.clone())
        })
    }
}
impl CheckProduct {
    pub(crate) fn is_foreign(&self, path: &DefPath) -> bool {
        self.foreign_inputs
            .get(&path.0.package)
            .is_some_and(|modules| modules.contains_key(&path.0.modules))
    }
    /// A body stopped before emission can have only a request-level refusal.
    /// Use the current sites, since a conflicting name can move in another item
    /// without changing this body's record.
    pub(crate) fn body_source_stop(&self, definition: &DefPath) -> io::Result<Option<String>> {
        let Some(header) = self.headers.get(definition) else {
            return Ok(None);
        };
        let (_, source, item) = header.anchor;
        let syntax = self
            .files
            .iter()
            .find(|f| f.file == source)
            .and_then(|f| f.syntax.items.get(item as usize))
            .filter(|range| range.has_errors);
        let owns = |site: &Site| {
            site.source == Some(source)
                && (site.item == item
                    || site.item == u32::MAX
                        && syntax.is_some_and(|range| {
                            range.owned.contains(&site.span.start)
                                || site.span.start == range.end && site.span.is_empty()
                        }))
        };
        if let Some(refusal) = self.diagnostics.iter().find(|r| owns(&r.primary)) {
            return self.render_refusal(refusal).map(Some);
        }
        if let Some(resource) = self.resources.iter().find(|r| owns(&r.primary)) {
            return Ok(Some(format!(
                "{}: resource {}",
                self.render_site(&resource.primary)?,
                resource.message
            )));
        }
        Ok(None)
    }

    pub(crate) fn missing_body_reason(&self, definition: &DefPath) -> &'static str {
        if self.headers.get(definition).is_some_and(|h| !h.has_body) {
            "only a declaration is available. Supply its implementation or use an installed package that provides it"
        } else {
            "no checked implementation is available in the selected sources or library product"
        }
    }
    /// Materialize every unit reached from `roots`, without native object records.
    /// A program entry is one root; source corpora can select several definitions.
    pub fn units(
        &self,
        roots: impl IntoIterator<Item = Identity>,
        limit: usize,
    ) -> Result<Units, InstanceStop> {
        self.units_for(roots, limit, crate::reachability::default_target())
    }
    pub fn units_for(
        &self,
        roots: impl IntoIterator<Item = Identity>,
        limit: usize,
        target: hirsel_core_layout::Target,
    ) -> Result<Units, InstanceStop> {
        let mut instances = InstanceSet::default().for_target(Some(target));
        let reached = self.instances_into(roots, limit, &mut instances)?;
        Ok(Units { reached, instances })
    }
    pub fn instances(
        &self,
        roots: impl IntoIterator<Item = Identity>,
        limit: usize,
    ) -> Result<Vec<Identity>, InstanceStop> {
        self.instances_into(roots, limit, &mut InstanceSet::default())
    }
    pub(crate) fn instances_into(
        &self,
        roots: impl IntoIterator<Item = Identity>,
        limit: usize,
        instances: &mut InstanceSet,
    ) -> Result<Vec<Identity>, InstanceStop> {
        self.instances_observed(roots, limit, instances, None, false, |_, _| {})
    }
    /// Measure library loading and mechanical specialization without changing the
    /// native collection path. The ordinary path erases the no-op observer.
    pub fn observe_instances(
        &self,
        roots: impl IntoIterator<Item = Identity>,
        limit: usize,
        observe: impl FnMut(&Identity, &'static str),
    ) -> Result<Vec<Identity>, InstanceStop> {
        self.instances_observed(
            roots,
            limit,
            &mut InstanceSet::default(),
            None,
            false,
            observe,
        )
    }
    pub(crate) fn instances_observed(
        &self,
        roots: impl IntoIterator<Item = Identity>,
        limit: usize,
        instances: &mut InstanceSet,
        records: Option<(&Records, Expand<'_>)>,
        store_teardown: bool,
        mut observe: impl FnMut(&Identity, &'static str),
    ) -> Result<Vec<Identity>, InstanceStop> {
        let mut resolver = Resolver::default();
        let step = |key: &Identity| {
            self.instance_step(key, instances, records, &mut resolver, &mut observe)
        };
        let mut reached = if store_teardown {
            self.collect_with_teardown(roots, limit, step)?
        } else {
            collect_instances(roots, limit, step)?
        };
        if !instances.foreign.is_empty() {
            reached.retain(|identity| !instances.foreign.contains(identity));
        }
        Ok(reached)
    }
    /// Walk one instance: its record on a hit, else its materialised body
    /// (both when the set materialises hits), into `instances`; the instances
    /// it reaches.
    pub(crate) fn instance_step(
        &self,
        key: &Identity,
        instances: &mut InstanceSet,
        records: Option<(&Records, Expand<'_>)>,
        resolver: &mut Resolver,
        observe: &mut impl FnMut(&Identity, &'static str),
    ) -> Result<Vec<Identity>, InstanceStop> {
        {
            observe(key, "start");
            self.check_columns_instance(&key.definition)?;
            if self.is_foreign(&key.definition) {
                if instances.summarize_foreign {
                    instances.foreign.insert(key.clone());
                    return Ok(Vec::new());
                }
                return Err(InstanceStop::Incomplete {
                    definition: key.definition.clone(),
                    message: "foreign code requires a native build".into(),
                });
            }
            if let Some((_, expand)) = records
                && let Some(i) = expand.entry(key)
            {
                // An unchanged instance: its table entry, by M2 rule 1.
                let prior = expand.prior.unwrap();
                let entry = prior.entry(i);
                observe(key, "table");
                resolver.add_closures(prior.closures_of(entry));
                instances.table.insert(key.clone(), i as u32);
                return Ok(entry
                    .children
                    .iter()
                    .map(|&c| &prior.entry(c as usize).identity)
                    .chain(
                        entry
                            .slots
                            .iter()
                            .filter(|slot| self.is_foreign(&slot.definition)),
                    )
                    .cloned()
                    .collect());
            }
            let input = |message: String| InstanceStop::Input {
                definition: key.definition.clone(),
                message,
            };
            let placement = self.placement_adapter(key)?;
            let glue = hirsel_core_front::is_glue(&key.definition);
            // Glue and placement adapters have no separate source definition.
            let product = if glue || placement.is_some() {
                None
            } else {
                let installed = self
                    .image
                    .as_ref()
                    .map(|i| i.has_body(&key.definition))
                    .transpose()
                    .map_err(|e| input(e.to_string()))?
                    .unwrap_or(false);
                if !self.definitions.contains_key(&key.definition) && !installed {
                    if let Some(message) = self
                        .body_source_stop(&key.definition)
                        .map_err(|e| input(e.to_string()))?
                    {
                        return Err(input(message));
                    }
                    if let Some(header) = self.headers.get(&key.definition) {
                        let site = self
                            .render_site(&header.site)
                            .map_err(|e| input(e.to_string()))?;
                        let reason = self.missing_body_reason(&key.definition);
                        return Err(input(format!("{site}: body is unavailable. {reason}")));
                    }
                    let path = &key.definition.0;
                    if let Some(module) = self.index.module_at(&path.package, &path.modules) {
                        if let Some(refusal) = self
                            .diagnostics
                            .iter()
                            .find(|r| r.primary.module == module && r.primary.item == u32::MAX)
                        {
                            let message = self
                                .render_refusal(refusal)
                                .map_err(|e| input(e.to_string()))?;
                            return Err(input(message));
                        }
                        if let Some(file) = self.files.iter().find(|file| file.module == module) {
                            let site = self
                                .render_site(&Site {
                                    module,
                                    source: Some(file.file),
                                    item: u32::MAX,
                                    span: Default::default(),
                                })
                                .map_err(|e| input(e.to_string()))?;
                            return Err(input(format!(
                                "{site}: body is unavailable. This module has no declaration named `{}`. Check the entry path",
                                path.name
                            )));
                        }
                    }
                    return Err(InstanceStop::OutsideReached(key.definition.clone()));
                }
                let product = self
                    .demand_body(&key.definition)
                    .map_err(|e| input(e.to_string()))?;
                let message = if let Some(refusal) = product.check.refusals.first() {
                    Some(format!("{}: {}", refusal.rule, refusal.message))
                } else if let Some(gap) = product.incomplete.first() {
                    Some(gap.message.clone())
                } else if product.check.function.is_none() {
                    Some(
                        self.body_source_stop(&key.definition)
                            .map_err(|e| input(e.to_string()))?
                            .unwrap_or_else(|| "body has no complete native product".to_owned()),
                    )
                } else {
                    None
                };
                if let Some(message) = message {
                    return Err(InstanceStop::Incomplete {
                        definition: key.definition.clone(),
                        message,
                    });
                }
                Some(product)
            };
            let target = instances
                .target
                .unwrap_or_else(|| crate::reachability::default_target().into());
            // The values of the constants the body reads, on this target: a
            // changed value changes the instance's record, its memo and its group.
            let values = self.instance_constants(key, product.as_deref(), target)?;
            let own = product
                .as_ref()
                .map(|p| crate::comptime::own_with_values(p.record, &values))
                .or_else(|| placement.map(crate::PackExportDecl::adapter_hash));
            if let Some((records, expand)) = records {
                let location = if glue
                    || placement.is_some()
                    || self.definitions.contains_key(&key.definition)
                {
                    Location::Request
                } else {
                    Location::Library
                };
                let instance_key = records.key(key, own).map_err(|e| input(e.to_string()))?;
                instances.keys.insert(key.clone(), (instance_key, location));
                let hit = match expand.damaged.contains(key) {
                    true => None,
                    false => (records.load(location, instance_key))
                        .map_err(|e| input(e.to_string()))?
                        .filter(|r| r.identity == *key && r.own == own && r.env == records.digest),
                };
                if let Some(mut record) = hit {
                    observe(key, "hit");
                    for closure in &mut record.closures {
                        *closure = Arc::clone(resolver.intern(closure));
                    }
                    let pending = record.children.clone();
                    instances.hits.insert(key.clone(), record);
                    if !instances.materialize_hits {
                        return Ok(pending);
                    }
                }
            }
            let arguments = resolver.arguments(key).map_err(|hash| {
                input(format!(
                    "no closure {} reached this instance",
                    hirsel_core_ir::symbol(hash)
                ))
            })?;
            // A resident compiler retains both code and its representation.
            let memo_key = (own != Some(ContentHash::default()))
                .then(|| (key.clone(), own, target, instances.compact_recipe));
            let made = crate::working_sets::MATERIALISED.get_or(memo_key, || {
                materialise(
                    key,
                    product.as_deref(),
                    placement,
                    &arguments,
                    observe,
                    instances.compact_recipe,
                    target,
                    &values,
                )
            })?;
            let Materialised {
                module,
                function,
                children,
                body,
                code,
                slots,
                signatures,
                adapters,
                described,
                pass,
                selected_target,
                unsupported,
                values,
            } = made;
            if let Some(why) = unsupported {
                let stop = crate::unsupported_reach::Unsupported {
                    why,
                    target,
                    chain: Vec::new(),
                };
                return Err(InstanceStop::Unsupported(Box::new(stop)));
            }
            instances.target_inputs |= selected_target || values.is_some();
            if records.is_some() {
                let mut closures = std::collections::BTreeMap::new();
                for closure in children.iter().flat_map(|c| &c.closures) {
                    closures
                        .entry(closure.hash)
                        .or_insert_with(|| Arc::clone(resolver.intern(closure)));
                }
                instances.fields.insert(
                    key.clone(),
                    Fields {
                        own,
                        body,
                        children: children
                            .iter()
                            .map(|c| c.identity.clone())
                            .collect::<BTreeSet<_>>()
                            .into_iter()
                            .collect(),
                        slots: slots.clone(),
                        signatures: signatures.clone(),
                        adapters: adapters.clone(),
                        described: described.clone(),
                        closures: closures.into_values().collect(),
                    },
                );
            } else {
                resolver.add(&children);
            }
            let mut externals: Vec<_> = children
                .into_iter()
                .map(
                    |Child {
                         function, identity, ..
                     }| (function, identity),
                )
                .collect();
            externals.sort_by_key(|(function, _)| *function);
            let pending = externals
                .iter()
                .map(|(_, identity)| identity.clone())
                .collect::<BTreeSet<_>>();
            let row = instances.bodies.len();
            instances.rows.insert(key.clone(), row);
            instances.bodies.push(InstanceBody {
                product,
                pass,
                module,
                function,
                body,
                code,
                slots,
                signatures,
                adapters,
                described,
                externals,
                values,
            });
            observe(key, "dependencies");
            Ok(pending.into_iter().collect())
        }
    }
}
