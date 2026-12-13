//! A build walks the entry's closure and is refused by every diagnostic of its sources, as check is.
pub mod authority;
pub mod unit_opacity;
use super::*;
use crate::reach::Graph;
use hirsel_core_ir::Identity;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Serialize)]
pub struct GapStop {
    pub definition: String,
    pub rule: String,
    pub construct: String,
    pub primary: SourceSite,
}
/// A census counts the first stop of each refused definition, not every message.
/// Behind an incomplete body, resolved source names expose the remaining closure.
/// Completed bodies use their emitted calls and function references.
pub struct Reachable<'a> {
    /// How many bodies and declarations the build demands.
    pub bodies: usize,
    pub declarations: usize,
    pub diagnostics: Vec<&'a Refusal>,
    pub incomplete: Vec<&'a Incomplete>,
    /// Resource refusals the build needs: the product's, and instance collection's.
    pub resources: Vec<ResourceRefusal>,
    pub first_stops: Vec<GapStop>,
    /// The stop a refused build reports, rendered with its source location:
    /// a source refusal ahead of a checker gap, and either ahead of an
    /// instance-collection stop, which a refusal elsewhere can cause (a body
    /// that calls a refused definition has no native product of its own).
    pub(crate) leading: Option<String>,
    pub instances: Result<Vec<Identity>, InstanceStop>,
    pub counters: crate::reach::ReachCounters,
    pub(crate) materialized: crate::instances::InstanceSet,
    /// The header walk's nodes, when this walk ran it.
    pub(crate) graph: Option<Arc<Graph>>,
    /// The native inputs of a development object build.
    pub(crate) native: Option<crate::native::NativeInputs>,
    /// A Cranelift development request's reach record.
    pub(crate) reach: Option<crate::reach::Use>,
}

/// A complete recipe header walk. The instance walk still supplies the
/// current bodies. Its result and the source constants are the graph roots.
pub(crate) struct RecipeGraph {
    target: Option<hirsel_core_layout::Target>,
    instances: Vec<Identity>,
    constants: Vec<DefPath>,
    rows: rustc_hash::FxHashMap<DefPath, crate::reach::Row>,
    graph: Arc<Graph>,
    counts: (usize, usize),
    walk: Option<Arc<crate::instances::RecipeWalk>>,
}

impl RecipeGraph {
    fn reuse(
        &mut self,
        product: &CheckProduct,
        instances: &[Identity],
        constants: &[DefPath],
        image: Option<&crate::image::ImageDirectory>,
    ) -> io::Result<bool> {
        if self.instances != instances || self.constants != constants {
            return Ok(false);
        }
        let mut rows = crate::reach::WalkRows::new(product, self.target);
        for (path, row) in &self.rows {
            if rows.is_current(path, row) {
                continue;
            }
            for body in [false, true] {
                let Some(edges) = self.graph.get(&(path.clone(), body)) else {
                    continue;
                };
                let live = product.expand(&mut rows, path, body, image, false)?;
                // A declared body that is now unavailable stops the walk that
                // finds it, so the record no longer describes the graph.
                if *edges != live || live.1 && product.headers.get(path).is_some() {
                    return Ok(false);
                }
            }
        }
        self.rows.extend(rows.rows);
        Ok(true)
    }
}
impl Reachable<'_> {
    /// Whether this reach stores materialized instances as compact recipes.
    #[cfg(any(test, feature = "native-test-fixtures"))]
    pub fn is_compact(&self) -> bool {
        self.materialized.is_compact()
    }

    /// Whether any materialized instance in this reach holds a decoded `Module`.
    #[cfg(any(test, feature = "native-test-fixtures"))]
    pub fn has_decoded_modules(&self) -> bool {
        self.materialized.has_decoded_modules()
    }

    /// The retained native IR for an identity in this reach, decoded for this
    /// call only when the reach keeps compact recipes, so a caller visiting
    /// every reached instance holds one decoding at a time.
    pub fn transient_instance_ir(
        &self,
        identity: &Identity,
    ) -> io::Result<std::borrow::Cow<'_, Module>> {
        self.materialized.get(identity).transient_ir()
    }

    /// Law-call sites across every reached instance `(callee, item, byte_offset)`,
    /// read from each instance's `PassFacts` (materialised body, recipe walk,
    /// instance record, or reach table) without a second reach walk or IR decode.
    pub fn law_sites(&self) -> Result<Vec<(u64, DefPath, u32)>, NativeStop> {
        let prior = self.reach.as_ref().and_then(|r| r.prior.as_ref());
        let mut sites = Vec::new();
        for identity in self.require()? {
            sites.extend(self.materialized.law_sites(identity, prior).iter().cloned());
        }
        Ok(sites)
    }

    /// A published recipe owns the units it will assemble. Release the
    /// instance bodies while keeping the request's reach report.
    pub fn finish(&mut self) -> crate::reach::ReachCounters {
        self.materialized = crate::instances::InstanceSet::default();
        self.counters
    }

    /// The bodyless foreign definitions selected by this entry's checked slot closure.
    pub fn foreign_functions(&self) -> impl Iterator<Item = &DefPath> {
        self.materialized
            .foreign
            .iter()
            .map(|identity| &identity.definition)
    }

    /// The reached functions of native foreign modules (FFI-8). A contained module's
    /// functions are recorded and replayed like Hirsel code (FFI-14).
    pub fn native_foreign_functions<'s>(
        &'s self,
        product: &'s CheckProduct,
    ) -> impl Iterator<Item = &'s DefPath> {
        self.foreign_functions()
            .filter(|function| !product.is_contained(function))
    }

    /// Static per-unit native opacity analysis (FFI-8, P6b).
    pub fn unit_opacity(
        &self,
        product: &CheckProduct,
        entry: &DefPath,
    ) -> Result<unit_opacity::UnitOpacity, NativeStop> {
        unit_opacity::analyze(self, product, entry)
    }

    pub fn recording_stop(
        &self,
        product: &CheckProduct,
        entry: &DefPath,
    ) -> Result<Option<NativeStop>, NativeStop> {
        if !self.accepted() {
            return Ok(None);
        }
        let opacity = self.unit_opacity(product, entry)?;
        let Some(function) = opacity.root_native else {
            return Ok(None);
        };
        let reason = recording_refusal(entry, &function);
        // Reach records decide the refusal. Read the checked bodies for its
        // site only, so cached call sites never outlive the current source.
        let fresh = if self.reach.is_some()
            || !self.materialized.hits.is_empty()
            || !self.materialized.recipe_table.is_empty()
        {
            let limit = self.require()?.len() + self.materialized.foreign.len();
            Some(product.reachable(entry, InstanceLimit::fixed(limit))?)
        } else {
            None
        };
        let reached = fresh.as_ref().unwrap_or(self);
        let site = reached.foreign_site(product, &function)?;
        Ok(Some(NativeStop::ForeignRecording { reason, site }))
    }

    fn foreign_site(
        &self,
        product: &CheckProduct,
        function: &DefPath,
    ) -> Result<String, NativeStop> {
        use hirsel_core_ir::{Callee, Inst};

        for identity in self.require()? {
            let instance = self.materialized.get(identity);
            let module = instance.transient_ir()?;
            let Some(body) = &module.functions[instance.function.index()].body else {
                continue;
            };
            let anchors = body
                .insts
                .iter()
                .zip(&body.inst_anchors)
                .filter_map(|(inst, anchor)| {
                    let Inst::Call { call } = inst else {
                        return None;
                    };
                    let Callee::Direct(callee) = body.calls[call.index()].callee else {
                        return None;
                    };
                    let path = module
                        .identity(module.functions[callee.index()].instance)
                        .definition;
                    (&path == function).then_some(*anchor).flatten()
                })
                .collect::<Vec<_>>();
            if anchors.is_empty() {
                continue;
            }
            let items = anchors
                .iter()
                .map(|anchor| module.items[anchor.item.index()].clone())
                .collect::<Vec<_>>();
            let sources = product.native_sources(&items)?;
            let positions = sources.positions();
            if let Some(((file, line, column), item)) = anchors
                .iter()
                .zip(&items)
                .filter_map(|(anchor, item)| Some((positions.position(item, anchor.start)?, item)))
                .min_by_key(|((file, line, column), _)| (&file.path, *line, *column))
            {
                let disk_path = product
                    .headers
                    .get(item)
                    .and_then(|header| product.diagnostic_files.get(&header.anchor.1))
                    .map(PathBuf::as_path);
                let path = product
                    .diagnostic_paths
                    .display(Path::new(&file.path), disk_path);
                return Ok(format!("{path}:{line}:{column}"));
            }
        }
        // An implicit release can contribute a slot without a source call.
        Ok(function.to_string())
    }

    pub(crate) fn require_native(
        &self,
        product: &CheckProduct,
        entry: &DefPath,
        options: &NativeOptions,
    ) -> Result<&[Identity], NativeStop> {
        let instances = self.require()?;
        if options.recording
            && let Some(stop) = self.recording_stop(product, entry)?
        {
            return Err(stop);
        }
        Ok(instances)
    }

    /// The entry's code address. A complete reach hit holds it in the record head.
    pub fn address(&self, entry: &DefPath) -> Result<ContentHash, NativeStop> {
        if let Some(crate::reach::Use {
            hit: true,
            prior: Some(prior),
            ..
        }) = &self.reach
        {
            return Ok(prior.head.address);
        }
        let prior = self.reach.as_ref().and_then(|r| r.prior.as_ref());
        self.materialized
            .addresses(self.require()?, prior)
            .and_then(|addresses| addresses.get(&Identity::plain(entry.clone())).copied())
            .ok_or_else(|| {
                NativeStop::Entry(format!("{entry}: a reached instance has no code address"))
            })
    }
    /// The code revision of each instance this walk's instances describe:
    /// the rows a link's entry object defines (`ir::revision_symbol`).
    pub(crate) fn revisions(&self) -> Result<BTreeMap<Identity, ContentHash>, NativeStop> {
        let prior = self.reach.as_ref().and_then(|r| r.prior.as_ref());
        self.materialized
            .revisions(self.require()?, prior)
            .ok_or_else(|| NativeStop::Entry("a described instance has no revision row".into()))
    }
    pub fn accepted(&self) -> bool {
        self.diagnostics.is_empty()
            && self.incomplete.is_empty()
            && self.resources.is_empty()
            && self.instances.is_ok()
    }
    /// Whether the walk demanded `path`'s declaration part.
    #[cfg(test)]
    pub(crate) fn declares(&self, path: &DefPath) -> bool {
        match (
            &self.graph,
            self.reach.as_ref().and_then(|r| r.prior.as_ref()),
        ) {
            (Some(graph), _) => graph.contains_key(&(path.clone(), false)),
            (None, Some(prior)) => prior.node(path, false).is_some(),
            (None, None) => false,
        }
    }
    pub fn require(&self) -> Result<&[Identity], NativeStop> {
        if !self.diagnostics.is_empty() || !self.incomplete.is_empty() {
            let stop = self
                .leading
                .clone()
                .expect("a refused walk has a leading stop");
            return Err(NativeStop::Check(stop));
        }
        if let Some(r) = self.resources.first() {
            return Err(NativeStop::Resource(r.clone()));
        }
        self.instances
            .as_deref()
            .map_err(|e| NativeStop::Instances(e.clone()))
    }
    pub fn census(&self) -> BTreeMap<&str, usize> {
        let mut counts = BTreeMap::new();
        for stop in &self.first_stops {
            *counts.entry(stop.construct.as_str()).or_default() += 1;
        }
        counts
    }
}
/// Which nodes the walk reached: its own graph, or the reach record's.
enum Reached<'g> {
    Graph(&'g Graph),
    Record(&'g crate::reach::Reach),
}
impl Reached<'_> {
    fn body(&self, path: &DefPath) -> bool {
        self.has(path, true)
    }
    fn has(&self, path: &DefPath, body: bool) -> bool {
        match self {
            Reached::Graph(graph) => graph.contains_key(&(path.clone(), body)),
            Reached::Record(reach) => reach.node(path, body).is_some(),
        }
    }
    fn bodies(&self) -> Vec<DefPath> {
        match self {
            Reached::Graph(graph) => graph
                .keys()
                .filter(|(_, b)| *b)
                .map(|(p, _)| p.clone())
                .collect(),
            Reached::Record(reach) => reach
                .nodes()
                .filter(|n| n.body)
                .map(|n| reach.row_path(n.row as usize).clone())
                .collect(),
        }
    }
    fn unavailable(&self) -> Vec<DefPath> {
        match self {
            Reached::Graph(graph) => graph
                .iter()
                .filter(|(_, (_, u))| *u)
                .map(|((p, _), _)| p.clone())
                .collect(),
            Reached::Record(reach) => reach
                .nodes()
                .filter(|n| n.unavailable)
                .map(|n| reach.row_path(n.row as usize).clone())
                .collect(),
        }
    }
}
impl CheckProduct {
    pub fn reachable(&self, entry: &DefPath, limit: InstanceLimit) -> io::Result<Reachable<'_>> {
        hirsel_core_ids::published::catch_io(|| {
            self.reachable_inner(entry, limit, None, None, None, false)
        })
    }

    pub fn reachable_recipe(
        &self,
        entry: &DefPath,
        options: &NativeOptions,
    ) -> io::Result<Reachable<'_>> {
        let _phase = crate::meter::trace::span("reach/keys");
        let (limit, target, td) = (
            options.instances(),
            build_target(options)?,
            options.store_teardown,
        );
        if !crate::working_sets::retaining() {
            return hirsel_core_ids::published::catch_io(|| {
                self.reachable_inner(entry, limit, None, None, Some(target), td)
            });
        }
        let key = crate::native::key(
            "hirsel.recipe-reach.v1",
            &(
                self.environment,
                self.image.as_ref().map(|i| i.identity),
                entry,
                limit.count,
                target.triple(),
                td,
            ),
        )?;
        let record = crate::working_sets::RECIPE_REACH
            .get_or(Some(key), || Ok::<_, io::Error>(Arc::default()))?;
        self.reachable_recipe_record(entry, limit, &mut record.lock().unwrap(), Some(target), td)
    }

    pub(crate) fn reachable_recipe_record(
        &self,
        entry: &DefPath,
        limit: InstanceLimit,
        record: &mut Option<RecipeGraph>,
        target: Option<hirsel_core_layout::Target>,
        store_teardown: bool,
    ) -> io::Result<Reachable<'_>> {
        hirsel_core_ids::published::catch_io(|| {
            self.reachable_inner(entry, limit, None, Some(record), target, store_teardown)
        })
    }
    /// The build's reachable set for `options`. A Cranelift development build
    /// reads its reach record: if every row it holds is live, the walk's result
    /// is the record's; otherwise unchanged instances expand from its table and
    /// the rest walk their instance records, so a hit materialises nothing.
    pub fn reachable_objects(
        &self,
        entry: &DefPath,
        options: &NativeOptions,
    ) -> io::Result<Reachable<'_>> {
        self.reachable_rebuilding(entry, options, &BTreeSet::new(), false)
    }
    /// [`Self::reachable_objects`], rebuilding the instances in `damaged`.
    /// Plans, modules, and development object builds (Cranelift and LLVM)
    /// decode compact bodies per instance.
    pub fn reachable_rebuilding(
        &self,
        entry: &DefPath,
        options: &NativeOptions,
        damaged: &BTreeSet<Identity>,
        _compact: bool,
    ) -> io::Result<Reachable<'_>> {
        let _phase = crate::meter::trace::span("reach");
        let inputs = crate::native::native_inputs(self, options)?;
        let target = Some(build_target(options)?);
        let (lim, td) = (options.instances(), options.store_teardown);
        let mut reached = hirsel_core_ids::published::catch_io(|| {
            let Some(records) = inputs.records.as_ref() else {
                return self.reachable_inner(entry, lim, None, None, target, td);
            };
            let Some(selection) = crate::reach::selection(self, records, entry, options)? else {
                return self.reachable_inner(
                    entry,
                    lim,
                    Some((records, None, damaged)),
                    None,
                    target,
                    td,
                );
            };
            let loaded = crate::reach::load(&records.store, selection)?;
            let record_bytes = loaded.as_ref().map_or(0, |(_, n)| *n);
            let prior = loaded.map(|(r, _)| r);
            let clean = self.diagnostics.is_empty()
                && self.incomplete.is_empty()
                && self.resources.is_empty();
            let constants = self.own_constants()?;
            let live = crate::reach::WalkRows::new(self, target);
            let changed = prior.as_ref().map(|p| p.changed(&live)).unwrap_or_default();
            let entry_live = prior
                .as_ref()
                .is_some_and(|p| p.row(entry).is_some_and(|i| !changed[i]));
            let hit = prior.as_ref().is_some_and(|prior| {
                clean
                    && damaged.is_empty()
                    && prior.constants() == constants
                    && !changed.contains(&true)
                    // A contained module's import table needs its targets'
                    // bodies, which a held record does not keep (FFI-16).
                    && !prior.foreign().any(|function| {
                        self.foreign_capture(function)
                            .is_ok_and(|(_, capture)| capture.imports().is_some_and(|m| !m.is_empty()))
                    })
            });
            if let (true, Some(held)) = (hit, &prior) {
                let (bodies, declarations) = held.counts();
                let instances = (0..held.len())
                    .map(|i| held.entry(i).identity.clone())
                    .collect();
                let mut materialized = crate::instances::InstanceSet::default();
                materialized
                    .foreign
                    .extend(held.foreign().cloned().map(Identity::plain));
                self.bind_foreign_addresses(&mut materialized, &[], None)?;
                return Ok(Reachable {
                    bodies,
                    declarations,
                    diagnostics: vec![],
                    incomplete: vec![],
                    resources: vec![],
                    first_stops: vec![],
                    leading: None,
                    instances: Ok(instances),
                    counters: crate::reach::ReachCounters {
                        expanded: held.len() as u64,
                        record_bytes: record_bytes as u64,
                        vector: held.rows() as u64,
                        ..Default::default()
                    },
                    materialized,
                    graph: None,
                    native: None,
                    reach: Some(crate::reach::Use {
                        selection,
                        prior: Some(prior.expect("a hit holds its record")),
                        hit: true,
                        entry_live,
                        constants,
                        // A hit keeps the record's sections; its build
                        // writes them under a new head when the head moved.
                        draft: None,
                    }),
                });
            }
            let prior_rec = Some((
                records,
                Some((prior.as_ref(), &changed[..], &constants[..])),
                damaged,
            ));
            let mut reached = self.reachable_inner(entry, lim, prior_rec, None, target, td)?;
            reached.counters.record_bytes = record_bytes as u64;
            let complete = reached.accepted() && reached.first_stops.is_empty();
            let draft = match (complete, reached.graph.take()) {
                (false, _) => None,
                (true, Some(graph)) => {
                    let mut rows = crate::reach::WalkRows::new(self, target);
                    // The walk's rows, recorded again over the nodes it reached.
                    for (path, _) in graph.keys() {
                        rows.header(path);
                    }
                    let draft = crate::reach::Draft::walked(rows.rows, &graph);
                    reached.graph = Some(graph);
                    Some(draft)
                }
                (true, None) => Some(crate::reach::patched(
                    &live,
                    prior.as_ref().unwrap(),
                    &changed,
                )),
            };
            reached.counters.vector = draft.as_ref().map_or(0, |d| d.len(prior.as_ref())) as u64;
            reached.reach = Some(crate::reach::Use {
                selection,
                prior,
                hit: false,
                entry_live,
                constants,
                draft,
            });
            Ok(reached)
        })?;
        reached.native = Some(inputs);
        Ok(reached)
    }
    /// One node of the header walk: the nodes it reaches, and whether its body
    /// is unavailable. Every index read goes through `rows`.
    fn expand(
        &self,
        rows: &mut crate::reach::WalkRows<'_>,
        path: &DefPath,
        body: bool,
        image_directory: Option<&crate::image::ImageDirectory>,
        stopped: bool,
    ) -> io::Result<(Vec<(DefPath, bool)>, bool)> {
        let mut edges = Vec::new();
        let header = rows.header(path);
        if !body {
            if let Some(header) = header {
                edges.extend(
                    header
                        .reads
                        .iter()
                        .map(|&id| (self.index.definition_path(id), false)),
                );
            }
            return Ok((edges, false));
        }
        edges.push((path.clone(), false));
        if let Some(header) = header {
            // Named types/signatures are needed even when folding removes a call.
            edges.extend(
                header
                    .body_reads
                    .iter()
                    .map(|&id| (self.index.definition_path(id), false)),
            );
        }
        if !rows.defined(path) && !image_directory.is_some_and(|i| i.definitions.contains_key(path))
        {
            return Ok((edges, true));
        }
        let product = self.demand_body(path)?;
        if let Some(function) = product.check.function {
            // A complete walk reached every callee as an instance; one that
            // stopped reaches the rest through the body's module.
            if stopped {
                let ir = &*product.transient_ir()?;
                edges.extend(
                    hirsel_core_materialize::external_functions(ir, function)
                        .into_iter()
                        .map(|f| &ir.instances[ir.functions[f.index()].instance.index()])
                        .filter(|key| !hirsel_core_front::is_glue(&key.definition))
                        .map(|key| (key.definition.clone(), !self.is_foreign(&key.definition))),
                );
            }
        } else if let Some(header) = header {
            // Failed lowering has no call graph. Keep its resolved references
            // for diagnostics/census rather than hiding everything after its gap.
            for id in &header.body_reads {
                let read = self.index.definition_path(*id);
                if rows.header(&read).is_some_and(|h| h.has_body) {
                    edges.push((read, true));
                }
            }
        }
        Ok((edges, false))
    }
    #[allow(clippy::type_complexity)]
    fn reachable_inner(
        &self,
        entry: &DefPath,
        limit: InstanceLimit,
        records: Option<(
            &crate::instances::Records,
            Option<(Option<&crate::reach::Reach>, &[bool], &[DefPath])>,
            &BTreeSet<Identity>,
        )>,
        mut recipe_record: Option<&mut Option<RecipeGraph>>,
        target: Option<hirsel_core_layout::Target>,
        store_teardown: bool,
    ) -> io::Result<Reachable<'_>> {
        let prior_walk = recipe_record
            .as_deref()
            .and_then(|r| r.as_ref())
            .and_then(|r| r.walk.clone());
        let (mut materialized, instances, next_walk) = self.walk_instances_with_teardown(
            entry,
            limit,
            records,
            prior_walk.as_ref(),
            recipe_record.is_some(),
            target,
            store_teardown,
        );
        let image_directory = self.image.as_ref().map(|i| i.directory()).transpose()?;
        let constants = match records.and_then(|(_, p, _)| p) {
            Some((_, _, constants)) => constants.to_vec(),
            None => self.own_constants()?,
        };
        // The record's graph matches when its roots and changed edges match.
        let mut reuse = None;
        if let (Some((Some(prior), changed, _)), Ok(reached)) =
            (records.and_then(|(_, p, _)| p), &instances)
            && prior.constants() == constants
        {
            let definitions: BTreeSet<&DefPath> = reached
                .iter()
                .map(|i| &i.definition)
                .filter(|d| !hirsel_core_front::is_glue(d))
                .collect();
            if definitions == prior.definitions() {
                let mut rows = crate::reach::WalkRows::new(self, target);
                let mut same = true;
                for node in prior.nodes() {
                    if changed[node.row as usize] {
                        let path = prior.row_path(node.row as usize);
                        let live = self.expand(
                            &mut rows,
                            path,
                            node.body,
                            image_directory.as_deref(),
                            false,
                        )?;
                        if live != (prior.edges(&node), node.unavailable) {
                            same = false;
                            break;
                        }
                    }
                }
                if same {
                    reuse = Some(prior);
                }
            }
        }
        let clean =
            self.diagnostics.is_empty() && self.incomplete.is_empty() && self.resources.is_empty();
        let mut recipe_counts = None;
        let mut recipe_rows = None;
        let graph = match reuse {
            Some(_) => None,
            None => {
                if clean
                    && let (Some(Some(record)), Ok(instances)) =
                        (recipe_record.as_deref_mut(), &instances)
                    && record.reuse(self, instances, &constants, image_directory.as_deref())?
                {
                    recipe_counts = Some(record.counts);
                    Some(Arc::clone(&record.graph))
                } else {
                    let mut rows = crate::reach::WalkRows::new(self, target);
                    let mut pending = BTreeSet::from([(entry.clone(), true)]);
                    // A glue instance has no definition; the hooks its body calls
                    // are reached instances of their own.
                    pending.extend(
                        instances
                            .iter()
                            .flatten()
                            .filter(|i| !hirsel_core_front::is_glue(&i.definition))
                            .map(|i| (i.definition.clone(), true)),
                    );
                    pending.extend(constants.iter().map(|c| (c.clone(), false)));
                    let mut graph = Graph::new();
                    while let Some(node) = pending.pop_first() {
                        if graph.contains_key(&node) {
                            continue;
                        }
                        let (edges, unavailable) = self.expand(
                            &mut rows,
                            &node.0,
                            node.1,
                            image_directory.as_deref(),
                            instances.is_err(),
                        )?;
                        pending.extend(edges.iter().filter(|e| !graph.contains_key(e)).cloned());
                        graph.insert(node, (edges, unavailable));
                    }
                    recipe_rows = Some(rows.rows);
                    Some(Arc::new(graph))
                }
            }
        };
        let reached = match (&graph, reuse) {
            (Some(graph), _) => Reached::Graph(graph),
            (None, Some(prior)) => Reached::Record(prior),
            (None, None) => unreachable!("a walk without a graph reuses the record's"),
        };
        let (bodies_len, declarations_len) = recipe_counts.unwrap_or_else(|| match &reached {
            Reached::Graph(graph) => {
                let bodies = graph.keys().filter(|(_, b)| *b).count();
                (bodies, graph.len() - bodies)
            }
            Reached::Record(prior) => prior.counts(),
        });
        let mut first_stops = BTreeMap::new();
        // Each stop's site, to render the leading one.
        let mut stop_sites: BTreeMap<String, Site> = BTreeMap::new();
        let mut diagnostics = vec![];
        let mut incomplete = vec![];
        let mut resources: Vec<ResourceRefusal> = vec![];
        // A reused graph is an accepted record's: its bodies, the image's and
        // the request's, carried no refusal, and the product has none.
        if recipe_counts.is_none() && !(clean && matches!(reached, Reached::Record(_))) {
            let owners: BTreeMap<_, _> = self
                .headers
                .rows
                .available()
                .into_iter()
                .filter_map(|(id, h)| {
                    let h = h.as_ref()?;
                    let path = self
                        .index
                        .definition_path(hirsel_core_resolve::DefinitionId(id as u32));
                    Some(((h.anchor.1, h.anchor.2), (path, h)))
                })
                .collect();
            let mut library_diagnostics = vec![];
            let mut library_incomplete = vec![];
            if let Some(image) = &self.image {
                for path in &reached.bodies() {
                    if !self.definitions.contains_key(path) && image.has_body(path)? {
                        let body = image.demand_ref(path)?;
                        library_diagnostics.extend(
                            body.check
                                .refusals
                                .iter()
                                .filter(|d| !self.diagnostics.contains(d)),
                        );
                        library_incomplete.extend(body.incomplete.iter().filter(|d| {
                            !self.incomplete.iter().any(|other| {
                                other.primary == d.primary && other.message == d.message
                            })
                        }));
                    }
                }
            }
            // Every definition of the request's sources refuses the build, reached
            // or not: a dependent can call what this entry does not.
            diagnostics = self.diagnostics.iter().chain(library_diagnostics).collect();
            incomplete = self.incomplete.iter().chain(library_incomplete).collect();
            for (site, rule, message) in diagnostics
                .iter()
                .map(|d| (&d.primary, d.rule.as_str(), d.message.as_str()))
                .chain(
                    incomplete
                        .iter()
                        .map(|d| (&d.primary, "checker gap", d.message.as_str())),
                )
            {
                let primary = self.source_site(site)?;
                let name = crate::item_at(site)
                    .and_then(|at| owners.get(&at))
                    .map(|(p, _)| p.to_string())
                    .unwrap_or_else(|| primary.module.clone());
                if let std::collections::btree_map::Entry::Vacant(slot) =
                    first_stops.entry(name.clone())
                {
                    stop_sites.insert(name.clone(), *site);
                    slot.insert(GapStop {
                        definition: name,
                        rule: rule.to_owned(),
                        construct: message.to_owned(),
                        primary,
                    });
                }
            }
            resources.clone_from(&self.resources);
        }
        let unavailable = if recipe_counts.is_some() {
            Vec::new()
        } else {
            reached.unavailable()
        };
        for path in unavailable {
            if let Some(h) = self.headers.get(&path) {
                stop_sites.entry(path.to_string()).or_insert(h.site);
                first_stops.entry(path.to_string()).or_insert(GapStop {
                    definition: path.to_string(),
                    rule: "instances".into(),
                    construct: format!(
                        "native body is unavailable. {}",
                        self.missing_body_reason(&path)
                    ),
                    primary: self.source_site(&h.site)?,
                });
            }
        }
        if let Err(stop) = &instances
            && let Some(next) = stop.resource_instance()
            && let Some(h) = self.headers.get(&next.definition)
        {
            resources.push(ResourceRefusal {
                primary: h.site,
                message: format!(
                    "instance collection resource refusal: {}",
                    stop.resource_message()
                ),
                budget: stop.resource_budget(),
            });
        }
        if let Err(stop) = &instances
            && stop.resource_instance().is_none()
        {
            let (path, construct) = match stop {
                InstanceStop::OutsideReached(p) => (p, "body is unavailable".to_owned()),
                InstanceStop::Incomplete {
                    definition,
                    message,
                }
                | InstanceStop::Input {
                    definition,
                    message,
                } => (definition, message.clone()),
                InstanceStop::DamagedBody {
                    definition,
                    damaged,
                } => (definition, damaged.to_string()),
                InstanceStop::Unsupported(stop) => {
                    (stop.chain.last().expect("a chain"), stop.to_string())
                }
                InstanceStop::EvaluatorResource { .. }
                | InstanceStop::Resource { .. }
                | InstanceStop::RecursiveInstantiation { .. } => {
                    unreachable!("a resource refusal, above")
                }
            };
            if let Some(h) = self.headers.get(path)
                && let std::collections::btree_map::Entry::Vacant(slot) =
                    first_stops.entry(path.to_string())
            {
                stop_sites.insert(path.to_string(), h.site);
                slot.insert(GapStop {
                    definition: path.to_string(),
                    rule: "instances".into(),
                    construct,
                    primary: self.source_site(&h.site)?,
                });
            }
        }
        let counters = crate::reach::ReachCounters {
            expanded: materialized.table.len() as u64,
            instance_path: materialized.keys.len() as u64,
            ..Default::default()
        };
        if let Ok(reached) = &instances
            && diagnostics.is_empty()
            && incomplete.is_empty()
            && resources.is_empty()
        {
            let prior = records
                .and_then(|(_, prior, _)| prior)
                .and_then(|(prior, _, _)| prior);
            self.bind_foreign_addresses(&mut materialized, reached, prior)?;
        }
        let rank = |rule: &str| match rule {
            "instances" => 2,
            "checker gap" => 1,
            _ => 0,
        };
        let leading = first_stops
            .iter()
            .min_by_key(|(name, stop)| (rank(&stop.rule), *name))
            .map(|(name, stop)| -> io::Result<String> {
                let location = self.render_site(&stop_sites[name])?;
                Ok(if stop.definition == stop.primary.module {
                    format!("{location}: {} {}", stop.rule, stop.construct)
                } else {
                    format!(
                        "{}: {location}: {} {}",
                        stop.definition, stop.rule, stop.construct
                    )
                })
            })
            .transpose()?;
        if let (Some(record), Some(graph), Ok(instances)) = (recipe_record, &graph, &instances)
            && clean
            && diagnostics.is_empty()
            && incomplete.is_empty()
            && resources.is_empty()
            && first_stops.is_empty()
        {
            if let Some(rows) = recipe_rows {
                *record = Some(RecipeGraph {
                    target,
                    instances: instances.clone(),
                    constants,
                    rows,
                    graph: Arc::clone(graph),
                    counts: (bodies_len, declarations_len),
                    walk: next_walk,
                });
            } else if let Some(existing) = record.as_mut() {
                existing.walk = next_walk;
            }
        }
        Ok(Reachable {
            bodies: bodies_len,
            declarations: declarations_len,
            diagnostics,
            incomplete,
            resources,
            first_stops: first_stops.into_values().collect(),
            leading,
            instances,
            counters,
            materialized,
            graph,
            native: None,
            reach: None,
        })
    }
}

/// The target a native build retains code for (PROG-10).
/// The target a build without `--target`, and an in-process evaluation, retains code for.
pub fn default_target() -> hirsel_core_layout::Target {
    hirsel_core_layout::Target::from_triple(crate::native::TARGET).expect("a supported target")
}
pub(crate) fn build_target(options: &NativeOptions) -> io::Result<hirsel_core_layout::Target> {
    hirsel_core_layout::Target::from_triple(&options.target).ok_or_else(|| {
        io::Error::other(format!(
            "PROG-6: `target` names no target {}",
            options.target
        ))
    })
}

pub use unit_opacity::foreign_recording_refusal;
use unit_opacity::recording_refusal;
