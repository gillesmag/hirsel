//! Reachable native instances are collected separately from one-pass source checking.
//! Each is named by its [`Identity`] and built by `hirsel_core_materialize` from its
//! arguments' closures, which the walk's [`Resolver`] finds by hash.
use super::*;
use hirsel_core_ir::{
    CodeRow, FuncId, Identity, address::code_groups_with_external, code_revision,
};
use hirsel_core_materialize::{Child, Published, Resolver};
use std::collections::BTreeSet;

mod body_stops;
mod code;
mod materialise;
mod recipe_walk;
mod shared;
mod step;
mod teardown;
pub(crate) mod view_results;
pub use code::BodyCode;
pub(crate) use code::CompactSites;
pub(crate) use materialise::{Bindings, Materialised, bind_values};
use materialise::{MaterializedModule, materialise};
pub(crate) use recipe_walk::{InstanceMeta, RecipeWalk};
pub(crate) use shared::Shared;
use step::Walk;
use view_results::Views;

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

    /// The units joined, each decoded for the join alone and gone once its
    /// bodies are taken: the consumer of a compact walk holds the joined
    /// program and one unit, never a decoding of every unit beside it.
    pub fn joined(&self, entry: &Identity) -> io::Result<(Module, FuncId)> {
        let mut join = hirsel_core_materialize::Join::new(entry);
        for identity in &self.reached {
            let body = self.instances.get(identity);
            join.add(identity, body.transient_ir()?, body.function)
                .map_err(io::Error::other)?;
        }
        join.finish().map_err(io::Error::other)
    }
    #[cfg(any(test, feature = "native-test-fixtures"))]
    pub(crate) fn has_decoded_modules(&self) -> bool {
        self.instances.has_decoded_modules()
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
    EvaluatorResource {
        next: Identity,
        resource: &'static str,
    },
    Resource {
        limit: InstanceLimit,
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
    DamagedBody {
        definition: DefPath,
        damaged: crate::DamagedBody,
    },
    Incomplete {
        definition: DefPath,
        message: String,
    },
    Unsupported(Box<crate::unsupported_reach::Unsupported>),
}
impl InstanceStop {
    pub(crate) fn from_io(definition: DefPath, error: io::Error) -> Self {
        match crate::body::damaged_body_of(&error) {
            Some(damaged) => Self::DamagedBody {
                definition,
                damaged,
            },
            None => Self::Input {
                definition,
                message: error.to_string(),
            },
        }
    }
    /// The instance a resource stop refused, measured or not.
    pub fn resource_instance(&self) -> Option<&Identity> {
        match self {
            Self::EvaluatorResource { next, .. }
            | Self::Resource { next, .. }
            | Self::RecursiveInstantiation { next } => Some(next),
            _ => None,
        }
    }

    /// The message of a resource stop, naming the setting that chose its limit.
    pub(crate) fn resource_message(&self) -> String {
        match self {
            Self::Resource {
                limit:
                    InstanceLimit {
                        setting: Some(setting),
                        ..
                    },
                ..
            } => format!("{self}. Choose the native instance limit with `--set {setting}=N`"),
            _ => self.to_string(),
        }
    }

    /// The amount a resource stop needed past its limit, with the setting that
    /// chose the limit. An evaluator stop measured nothing and has none.
    pub(crate) fn resource_budget(&self) -> Option<crate::RefusalBudget> {
        let (limit, setting, unit) = match self {
            Self::Resource { limit, .. } => (limit.count, limit.setting, "instances"),
            Self::RecursiveInstantiation { .. } => (
                crate::instance_walk::RECURSIVE_INSTANTIATIONS,
                None,
                "type argument changes",
            ),
            _ => return None,
        };
        Some(crate::RefusalBudget {
            measured: hirsel_core_front::ResourceBudget::new(limit as u128 + 1, limit as u64, unit),
            setting: setting.map(str::to_owned),
        })
    }
}
impl std::fmt::Display for InstanceStop {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::EvaluatorResource { next, resource } => write!(
                f,
                "host exhausted {resource} for initializer {}",
                next.definition
            ),
            Self::Resource { limit, next } => write!(
                f,
                "`{}` needs instance {} past the limit of {}",
                next.definition,
                limit.count + 1,
                limit.count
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
            Self::DamagedBody {
                definition,
                damaged,
            } => write!(f, "{definition}: {damaged}"),
            Self::Unsupported(unsupported) => unsupported.fmt(f),
        }
    }
}
impl std::error::Error for InstanceStop {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::DamagedBody { damaged, .. } => Some(damaged),
            _ => None,
        }
    }
}
pub use crate::instance_walk::{InstanceLimit, collect_instances};
/// Per-build instances retain their materialized modules for native emission.
/// Nongeneric bodies keep the already-published module by reference. A walk
/// over instance records (`Records`) materialises only its misses unless the
/// set materialises hits: a hit keeps its record either way.
#[derive(Default)]
pub struct InstanceSet {
    pub(crate) view_imports: BTreeMap<Identity, hirsel_core_ir::extent::ViewImports>,
    addresses: std::sync::OnceLock<Option<BTreeMap<Identity, ContentHash>>>,
    rows: std::collections::BTreeMap<Identity, usize>,
    bodies: Vec<InstanceBody>,
    /// Each walked instance's key and the store its record lives in, when the
    /// walk was over instance records.
    pub keys: std::collections::BTreeMap<Identity, (ContentHash, Location)>,
    /// The record of each instance whose record hit. Its object is read
    /// only by a link, through its descriptor.
    pub hits: std::collections::BTreeMap<Identity, Arc<crate::native_object::Instance>>,
    /// Each instance expanded from the reach record's table, by its index there.
    pub table: std::collections::BTreeMap<Identity, u32>,
    /// Each instance expanded from a resident recipe walk summary, by its index there.
    pub(crate) recipe_table: recipe_walk::RecipeHits,
    /// The prior recipe walk summary that `recipe_table` indexes into.
    pub(crate) recipe_prior: Option<Arc<RecipeWalk>>,
    /// The record fields of each materialised instance, for its record.
    pub fields: std::collections::BTreeMap<Identity, Fields>,
    teardown_constructor: Option<DefPath>,
    summarize_foreign: bool,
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

type GroupRows<'a> = BTreeMap<&'a Identity, (ContentHash, &'a [Identity], &'a CodeSignatures)>;

/// The fields of an instance record that are read from its module.
pub(crate) struct Fields {
    pub own: Option<ContentHash>,
    pub children: Vec<Identity>,
    pub closures: Vec<Arc<hirsel_core_ir::Closure>>,
}
/// A walk over Cranelift development instance records: the encoded
/// environment every key starts with, and its digest.
pub struct Records {
    pub env: Vec<u8>,
    pub digest: ContentHash,
    pub store: Store,
    pub library: Option<Store>,
    /// The remote cache this build reads and offers instances to.
    pub remote: Option<std::sync::Arc<crate::remote::Remote>>,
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
        if prior
            .entry(entry)
            .pass
            .view_reads
            .iter()
            .any(|path| prior.row(path).is_none_or(|row| self.changed[row]))
        {
            return None;
        }
        Some(entry)
    }
}
pub struct InstanceBody {
    pub(crate) pass: Arc<crate::test_inputs::PassFacts>,
    /// The published definition; None for a glue instance.
    pub product: Option<Arc<DefinitionProduct>>,
    module: Option<Arc<MaterializedModule>>,
    pub function: hirsel_core_ir::FuncId,
    /// The module's PROG-10 body hash.
    pub body: ContentHash,
    /// The normal-form body bytes `body` hashes; the module is their decoding.
    pub code: BodyCode,
    pub slots: Arc<[Identity]>,
    pub signatures: Arc<CodeSignatures>,
    pub adapters: Arc<[Adapter]>,
    /// The instances the module describes (`revision::described`).
    pub described: Arc<[Identity]>,
    /// The module's signature-only rows the walk reached, by ascending row, with
    /// the instance each names.
    externals: Arc<[(hirsel_core_ir::FuncId, Identity)]>,
    /// The values its constant slots bind, for each decoding of `code`.
    pub values: Bindings,
    pub(crate) own: Option<ContentHash>,
    pub(crate) from_image: bool,
    pub(crate) has_computed: bool,
    pub(crate) is_placement: bool,
    pub(crate) target_inputs: bool,
}
impl InstanceSet {
    /// The row of `key`, if it is materialised here.
    pub(crate) fn row(&self, key: &Identity) -> Option<usize> {
        self.rows.get(key).copied()
    }
    /// Move each body of `staged`, a completed records-free walk's set whose
    /// bodies own their compact IR and source anchors, that this set lacks into
    /// it, with its view imports. The identities of the new rows, in row order.
    pub(crate) fn absorb(&mut self, staged: InstanceSet) -> Vec<Identity> {
        debug_assert!(
            staged
                .bodies
                .iter()
                .all(|body| body.product.is_none() && body.module.is_some())
        );
        let mut bodies: Vec<Option<InstanceBody>> = staged.bodies.into_iter().map(Some).collect();
        let mut fresh = Vec::new();
        for (identity, row) in staged.rows {
            if let std::collections::btree_map::Entry::Vacant(entry) =
                self.rows.entry(identity.clone())
            {
                entry.insert(self.bodies.len());
                self.bodies
                    .push(bodies[row].take().expect("each row names its own body"));
                fresh.push(identity);
            }
        }
        for (identity, imports) in staged.view_imports {
            self.view_imports.entry(identity).or_insert(imports);
        }
        fresh
    }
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
        match self.module.as_deref() {
            Some(module) => Ok(module.transient(&self.code, &self.values)),
            None => self.ir().map(std::borrow::Cow::Borrowed),
        }
    }
    pub fn anchored_items(&self) -> io::Result<Vec<DefPath>> {
        match self.module.as_deref() {
            Some(module) => Ok(module.sites.anchored_items()),
            None => Ok(hirsel_core_ir::source::anchored_items(self.ir()?)),
        }
    }
    pub(crate) fn annex(
        &self,
        sources: &hirsel_core_ir::source::SourcePositions<'_>,
    ) -> io::Result<hirsel_core_ir::normal::Annex> {
        match self.module.as_deref() {
            Some(module) => Ok(module.sites.annex(sources)),
            None => Ok(hirsel_core_ir::normal::retained_annex(self.ir()?, sources)),
        }
    }
    pub fn prepare_assembly(
        &self,
        sources: &hirsel_core_ir::source::SourcePositions<'_>,
    ) -> io::Result<(hirsel_core_ir::normal::Annex, Module)> {
        use hirsel_core_ir::normal;
        match self.module.as_deref() {
            Some(module) => {
                let mut ir = normal::assembly_module(&self.code.bytes());
                bind_values(&mut ir, self.values.as_deref().unwrap_or_default());
                Ok((module.sites.annex(sources), ir))
            }
            None => Ok(normal::prepare_retained_assembly(self.ir()?, sources)),
        }
    }
    /// The module and the digest used by its development object key.
    pub fn hashed_ir(
        &self,
        scratch: &mut Vec<u8>,
    ) -> io::Result<(std::borrow::Cow<'_, Module>, ContentHash)> {
        let module = self.transient_ir()?;
        let hash = match (&self.module, &self.product) {
            (Some(_), _) => crate::body::ir_hash(&module, scratch)?,
            (None, Some(product)) => product.ir_hash(),
            (None, None) => unreachable!("a glue instance is materialised"),
        };
        Ok((module, hash))
    }
}
impl InstanceSet {
    /// A set that keeps each materialised module as a compact recipe and
    /// otherwise walks as the default set does.
    pub(crate) fn compact() -> Self {
        Self::default()
    }
    pub(crate) fn for_reach() -> Self {
        Self {
            summarize_foreign: true,
            ..Self::default()
        }
    }
    /// Release `DefinitionProduct` references once every body's key and view
    /// imports have been captured for a staged build.
    pub(crate) fn drop_products(&mut self) {
        for body in &mut self.bodies {
            debug_assert!(
                body.module.is_some(),
                "staged instances retain their own materialized module"
            );
            body.product = None;
        }
    }
    #[cfg(any(test, feature = "native-test-fixtures"))]
    pub(crate) fn is_compact(&self) -> bool {
        self.bodies.iter().all(|body| {
            body.module
                .as_deref()
                .is_some_and(MaterializedModule::is_compact_recipe)
        })
    }
    #[cfg(any(test, feature = "native-test-fixtures"))]
    pub(crate) fn has_decoded_modules(&self) -> bool {
        self.bodies.iter().any(|body| {
            body.module
                .as_deref()
                .is_some_and(MaterializedModule::is_decoded)
        })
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
    pub(crate) fn get_opt(&self, key: &Identity) -> Option<&InstanceBody> {
        self.rows.get(key).map(|&row| &self.bodies[row])
    }
    pub(crate) fn rows_len(&self) -> usize {
        self.rows.len()
    }
    pub(crate) fn meta(&self, key: &Identity) -> InstanceMeta<'_> {
        if let Some(&row) = self.rows.get(key) {
            return InstanceMeta::from_body(&self.bodies[row]);
        }
        let idx = self
            .recipe_row(key)
            .expect("a materialized or retained instance") as usize;
        InstanceMeta::from_entry(
            self.recipe_prior
                .as_ref()
                .expect("a recipe table hit has its prior walk")
                .entry(idx),
        )
    }
    pub(crate) fn law_sites<'a>(
        &'a self,
        key: &Identity,
        prior: Option<&'a crate::reach::Reach>,
    ) -> &'a [(u64, DefPath, u32)] {
        if let Some(&row) = self.rows.get(key) {
            return &self.bodies[row].pass.law_sites;
        }
        if let Some(idx) = self.recipe_row(key) {
            return &self
                .recipe_prior
                .as_ref()
                .expect("a recipe table hit has its prior walk")
                .entry(idx as usize)
                .law_sites;
        }
        if let Some(row) = self.hits.get(key) {
            return &row.pass.law_sites;
        }
        let prior = prior.expect("a retained instance has its record");
        &prior
            .entry(prior.instance(key).expect("the instance is in its record"))
            .pass
            .law_sites
    }
    #[allow(clippy::type_complexity)]
    pub(crate) fn pass_row<'a>(
        &'a self,
        product: &CheckProduct,
        key: &Identity,
        prior: Option<&'a crate::reach::Reach>,
    ) -> Result<
        (
            ContentHash,
            &'a [Identity],
            &'a [ContentHash],
            Arc<crate::test_inputs::PassFacts>,
        ),
        InstanceStop,
    > {
        if let Some(&row) = self.rows.get(key) {
            let body = &self.bodies[row];
            return Ok((
                body.body,
                &body.slots,
                &body.signatures.values,
                Arc::clone(&body.pass),
            ));
        }
        if let Some(idx) = self.recipe_row(key) {
            let entry = self
                .recipe_prior
                .as_ref()
                .expect("a recipe table hit has its prior walk")
                .entry(idx as usize);
            let target = self
                .target
                .unwrap_or_else(|| crate::reachability::default_target().into());
            let pass = if entry.own != Some(ContentHash::default())
                && let Some(made) =
                    crate::working_sets::MATERIALISED.get(&(key.clone(), entry.own, target))
            {
                made.pass
            } else {
                product.materialize_recipe_instance(key, self)?.pass
            };
            return Ok((entry.body, &entry.slots, &entry.signatures.values, pass));
        }
        if let Some(row) = self.hits.get(key) {
            return Ok((
                row.body,
                &row.slots,
                &row.signatures.values,
                Arc::clone(&row.pass),
            ));
        }
        let prior = prior.expect("a retained instance has its record");
        let row = prior.entry(prior.instance(key).expect("the instance is in its record"));
        Ok((
            row.body,
            &row.slots,
            &row.signatures.values,
            Arc::clone(&row.pass),
        ))
    }

    /// The source items `key`'s module names: its record's, on a hit.
    pub fn items(&self, key: &Identity) -> io::Result<&[DefPath]> {
        match self.hits.get(key) {
            Some(record) => Ok(&record.items),
            None => {
                let body = self.get(key);
                match body.module.as_deref() {
                    Some(module) => Ok(module.sites.items()),
                    None => Ok(&body.ir()?.items),
                }
            }
        }
    }
    /// `key`'s module's [`Module::link_symbols`]. Its root and every external row
    /// the walk reached name an instance of this set, whose symbol `names` holds
    /// once per set row ([`Self::symbol_names`]), so no row's closure is taken
    /// again; a callable code variant names its variant, any other row its module.
    pub fn link_symbols(
        &self,
        key: &Identity,
        module: &Module,
        names: &[std::sync::OnceLock<String>],
    ) -> Vec<String> {
        let name = |identity: &Identity| -> String {
            match self.rows.get(identity) {
                Some(&row) => names[row].get_or_init(|| identity.symbol()).clone(),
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
    pub fn addresses(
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
                    slots: (*slots).to_vec(),
                    values: signatures.values.clone(),
                })
            },
            |identity| foreign.get(identity).copied(),
            group,
        )
    }
    pub(crate) fn group_plan(
        &self,
        roots: &[Identity],
        instances: &[Identity],
    ) -> Option<hirsel_core_ir::address::GroupPlan> {
        let rows = self.group_rows(instances, None, &self.foreign_addresses)?;
        hirsel_core_ir::address::GroupPlan::new(
            roots.iter().cloned(),
            |identity| {
                let (body, slots, signatures) = rows.get(identity)?;
                Some(CodeRow {
                    body: *body,
                    slots: (*slots).to_vec(),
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
            let (body, slots, signatures, adapters): (
                ContentHash,
                &[Identity],
                &CodeSignatures,
                &[Adapter],
            ) = if let Some(&row) = self.rows.get(identity) {
                let body = &self.bodies[row];
                (body.body, &body.slots, &body.signatures, &body.adapters)
            } else if let Some(idx) = self.recipe_row(identity) {
                let entry = self.recipe_prior.as_ref()?.entry(idx as usize);
                (entry.body, &entry.slots, &entry.signatures, &entry.adapters)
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
            } else if let Some(idx) = self.recipe_row(identity) {
                let entry = self.recipe_prior.as_ref()?.entry(idx as usize);
                described.extend(entry.described.iter().cloned());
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
    #[cfg(any(test, feature = "native-test-fixtures"))]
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
    pub(crate) fn instances_into(
        &self,
        roots: impl IntoIterator<Item = Identity>,
        limit: InstanceLimit,
        instances: &mut InstanceSet,
    ) -> Result<Vec<Identity>, InstanceStop> {
        self.instances_observed(
            roots,
            limit,
            instances,
            None,
            false,
            hirsel_guard::jobs(),
            &|_, _| {},
        )
    }
    /// Measure library loading and mechanical specialization without changing the
    /// native collection path. The walk runs on the calling thread, so `observe`
    /// sees each instance's phases one instance at a time.
    pub fn observe_instances(
        &self,
        roots: impl IntoIterator<Item = Identity>,
        limit: InstanceLimit,
        observe: &(dyn Fn(&Identity, &'static str) + Sync),
    ) -> Result<Vec<Identity>, InstanceStop> {
        self.instances_observed(
            roots,
            limit,
            &mut InstanceSet::default(),
            None,
            false,
            1,
            observe,
        )
    }
    /// The instances `roots` reach, walked on up to `jobs` workers into
    /// `instances`. The result and the set are the same at any job count.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn instances_observed(
        &self,
        roots: impl IntoIterator<Item = Identity>,
        limit: InstanceLimit,
        instances: &mut InstanceSet,
        records: Option<(&Records, Expand<'_>)>,
        store_teardown: bool,
        jobs: usize,
        observe: &(dyn Fn(&Identity, &'static str) + Sync),
    ) -> Result<Vec<Identity>, InstanceStop> {
        self.instances_observed_recipe(
            roots,
            limit,
            instances,
            records,
            None,
            false,
            store_teardown,
            jobs,
            observe,
        )
        .0
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn instances_observed_recipe(
        &self,
        roots: impl IntoIterator<Item = Identity>,
        limit: InstanceLimit,
        instances: &mut InstanceSet,
        records: Option<(&Records, Expand<'_>)>,
        recipe_prior: Option<&Arc<RecipeWalk>>,
        capture_recipe_walk: bool,
        store_teardown: bool,
        jobs: usize,
        observe: &(dyn Fn(&Identity, &'static str) + Sync),
    ) -> (Result<Vec<Identity>, InstanceStop>, Option<Arc<RecipeWalk>>) {
        instances.teardown_constructor = store_teardown
            .then(|| DefPath::from_full(hirsel_core_ir::law::STORE_EMPTY_DB).unwrap());
        instances.recipe_prior = recipe_prior.cloned();
        let mut walk = Walk {
            resolver: Resolver::default(),
            instances,
            recipe_prior: recipe_prior.map(Arc::as_ref),
        };
        let prepare = |walk: &Walk<'_>, key: &Identity, row: Option<u32>| {
            self.instance_prepare(
                key,
                limit,
                walk.instances,
                records,
                walk.recipe_prior,
                row,
                &walk.resolver,
                observe,
            )
        };
        let merge = |walk: &mut Walk<'_>, key: &Identity, stepped| {
            Ok(walk.instances.merge(&mut walk.resolver, key, stepped))
        };
        let result = crate::instance_walk::walk(
            roots,
            limit,
            jobs,
            &mut walk,
            recipe_prior.map(Arc::as_ref),
            prepare,
            merge,
        );
        let (result, next_walk) = match result {
            Ok(mut reached) => {
                if !walk.instances.foreign.is_empty() {
                    reached.retain(|identity| !walk.instances.foreign.contains(identity));
                }
                let next_walk = capture_recipe_walk.then(|| {
                    let verifier = store_teardown.then(|| self.store_teardown_def()).flatten();
                    RecipeWalk::build(
                        self.image.as_ref().map(|i| i.identity),
                        store_teardown,
                        verifier,
                        &reached,
                        walk.instances,
                        recipe_prior,
                        &walk.resolver,
                    )
                });
                (Ok(reached), next_walk)
            }
            Err(stop) => (Err(stop), None),
        };
        drop(walk);
        self.shared.prune();
        (result, next_walk)
    }
}
