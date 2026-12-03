use super::*;
use hirsel_core_front::authority_dependencies::{BoundUse, Dependencies};
use hirsel_core_resolve::{Containment, DefinitionKind};

use std::sync::Arc;

pub(super) type Exports = BTreeMap<DefPath, BTreeSet<DefPath>>;

/// The links a checked body declares. Compiled code reads the ones its
/// record keeps; the differential law also walks the body's IR afresh.
pub(crate) type Links<'a> =
    &'a dyn Fn(&DefPath, &DefinitionProduct) -> io::Result<Arc<Dependencies>>;

/// The links a body's record keeps.
pub(crate) fn persisted(_: &DefPath, body: &DefinitionProduct) -> io::Result<Arc<Dependencies>> {
    Ok(Arc::clone(&body.authority))
}

/// A body's own authority: its operations, and the links its checked record
/// carries (`DefinitionProduct::authority`), read without its IR.
#[derive(Default, Eq, PartialEq)]
pub(crate) struct Declaration {
    node: Node,
    dependencies: Arc<Dependencies>,
    /// The body could not be read: a later read may succeed under the same record.
    unread: bool,
}

struct Source<'a> {
    product: &'a CheckProduct,
    links: Links<'a>,
    contained: BTreeMap<DefPath, Containment>,
    constants: BTreeSet<DefPath>,
    declarations: BTreeMap<DefPath, Arc<Declaration>>,
}

impl Source<'_> {
    fn body(&mut self, path: &DefPath) -> Arc<Declaration> {
        if let Some(body) = self.declarations.get(path) {
            return Arc::clone(body);
        }
        let body = self.read(path);
        self.declarations.insert(path.clone(), Arc::clone(&body));
        body
    }

    fn read(&self, path: &DefPath) -> Arc<Declaration> {
        let mut declaration = Declaration::default();
        if let Some(how) = self.contained.get(path) {
            if matches!(how, Containment::Native(_)) {
                declaration
                    .node
                    .operation(GrantKind::Foreign, "Foreign".into());
            } else {
                let package = &path.0.package;
                declaration.node.contained = Some(format!(
                    "{}@{}/{}",
                    package.name,
                    package.version,
                    path.0.modules.join("/")
                ));
            }
            return Arc::new(declaration);
        }
        // PROG-6 rejects the selected build before this compiler marker can run.
        if path.is_core("target.unsupported") {
            return Arc::new(declaration);
        }
        // A body stopped by its own source refusal reports that refusal; any
        // other missing body may read under the same record later.
        let missing = || match self.product.body_source_stop(path) {
            Ok(Some(reason)) => (reason, false),
            Ok(None) => (self.product.missing_body_reason(path).to_owned(), true),
            Err(error) => (error.to_string(), true),
        };
        let read = (|| {
            let body = self.product.demand_body(path).map_err(|_| {
                let (reason, unread) = missing();
                declaration.unread = unread;
                reason
            })?;
            if let Some(refusal) = body.check.refusals.first() {
                return Err(format!("{}: {}", refusal.rule, refusal.message));
            }
            if let Some(gap) = body.incomplete.first() {
                return Err(gap.message.clone());
            }
            if body.check.function.is_none() {
                if self.constants.contains(path) {
                    return Ok(Arc::new(Declaration::default()));
                }
                return Err(missing().0);
            }
            let dependencies = (self.links)(path, &body).map_err(|error| error.to_string())?;
            let mut node = Node::default();
            for op in &dependencies.runtime {
                node.runtime(*op);
            }
            Ok(Arc::new(Declaration {
                node,
                dependencies,
                unread: false,
            }))
        })();
        read.unwrap_or_else(|error| {
            declaration.node.unresolved = Some(error);
            Arc::new(declaration)
        })
    }
}

/// A definition while the fixpoint is solved, by its dense id.
struct State {
    declaration: Arc<Declaration>,
    /// Each of the declaration's calls' callee: `DEAD` while the call is not
    /// live, `LIVE` until its callee is taken, `OUTSIDE` for a callee outside
    /// the closure, else the callee's id.
    callees: Vec<u32>,
    /// The live calls, by their position in the declaration.
    calls: Vec<u32>,
    bound: BTreeSet<BoundUse>,
    /// The definitions with a live call to this one; a repeat is harmless.
    callers: Vec<u32>,
    queued: bool,
}

const DEAD: u32 = u32::MAX;
const LIVE: u32 = u32::MAX - 1;
const OUTSIDE: u32 = u32::MAX - 2;

impl State {
    fn new(declaration: Arc<Declaration>) -> Self {
        let body = &declaration.dependencies.body;
        let mut callees = vec![DEAD; declaration.dependencies.calls.len()];
        for &call in &body.calls {
            callees[call as usize] = LIVE;
        }
        Self {
            calls: body.calls.clone(),
            bound: body.bound.iter().copied().collect(),
            callees,
            declaration,
            callers: Vec::new(),
            queued: true,
        }
    }
}

struct Solver<'s, 'a> {
    source: &'s mut Source<'a>,
    closure: &'s BTreeSet<PackageId>,
    graph: Graph,
    states: Vec<State>,
    pending: Vec<u32>,
}

impl Solver<'_, '_> {
    fn id(&mut self, path: &DefPath) -> u32 {
        if let Some(id) = self.graph.id(path) {
            return id;
        }
        let state = State::new(self.source.body(path));
        let id = self.graph.add(path.clone(), state.declaration.node.clone());
        self.states.push(state);
        self.pending.push(id);
        id
    }

    /// The callee of `state`'s `call`, once per call.
    fn callee(&mut self, state: u32, call: u32) -> Option<u32> {
        let at = &self.states[state as usize];
        match at.callees[call as usize] {
            LIVE => {}
            OUTSIDE => return None,
            known => return Some(known),
        }
        let declaration = Arc::clone(&at.declaration);
        let callee = &declaration.dependencies.calls[call as usize].definition;
        if !self.closure.contains(&callee.0.package) {
            self.states[state as usize].callees[call as usize] = OUTSIDE;
            return None;
        }
        let id = self.id(callee);
        self.states[state as usize].callees[call as usize] = id;
        self.states[id as usize].callers.push(state);
        Some(id)
    }

    fn step(&mut self, at: u32) {
        let declaration = Arc::clone(&self.states[at as usize].declaration);
        let dependencies = &declaration.dependencies;
        let mut calls = Vec::new();
        let mut bound = Vec::new();
        let mut live = 0;
        while let Some(&call) = self.states[at as usize].calls.get(live) {
            live += 1;
            let Some(callee) = self.callee(at, call) else {
                continue;
            };
            let arguments = &dependencies.calls[call as usize].arguments;
            for use_ in &self.states[callee as usize].bound {
                let ty = arguments[use_.parameter as usize];
                if let Some(links) = dependencies.argument(ty, use_.hook) {
                    calls.extend_from_slice(&links.calls);
                    bound.extend_from_slice(&links.bound);
                }
            }
        }
        let state = &mut self.states[at as usize];
        let mut more = false;
        for call in calls {
            if state.callees[call as usize] == DEAD {
                state.callees[call as usize] = LIVE;
                state.calls.push(call);
                more = true;
            }
        }
        let mut wider = false;
        for use_ in bound {
            wider |= state.bound.insert(use_);
        }
        if more {
            self.queue(at);
        }
        if wider {
            let callers = std::mem::take(&mut self.states[at as usize].callers);
            for &caller in &callers {
                self.queue(caller);
            }
            self.states[at as usize].callers = callers;
        }
    }

    fn queue(&mut self, at: u32) {
        let state = &mut self.states[at as usize];
        if !state.queued {
            state.queued = true;
            self.pending.push(at);
        }
    }
}

/// One fixpoint over every definition `roots` reach inside `closure`: each
/// call substitutes a callee's bound uses into a finite set of links in the
/// caller's checked body, so recursive calls add links or uses only once.
fn solve(
    source: &mut Source<'_>,
    closure: &BTreeSet<PackageId>,
    roots: &BTreeSet<DefPath>,
) -> Graph {
    let mut solver = Solver {
        source,
        closure,
        graph: Graph::default(),
        states: Vec::new(),
        pending: Vec::new(),
    };
    for root in roots {
        solver.id(root);
    }
    while let Some(at) = solver.pending.pop() {
        solver.states[at as usize].queued = false;
        solver.step(at);
    }
    let Solver {
        mut graph, states, ..
    } = solver;
    for (node, state) in graph.nodes.iter_mut().zip(states) {
        node.children = state
            .calls
            .iter()
            .map(|&call| state.callees[call as usize])
            .filter(|&callee| callee < OUTSIDE)
            .collect();
    }
    graph.order_children();
    graph
}

#[cfg(test)]
pub(crate) static SUMMARY_HITS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

#[derive(Serialize, Deserialize)]
struct StoredSummary {
    key: ContentHash,
    facts: Facts,
    exports: BTreeMap<PackageId, Exports>,
    bodies: Vec<(DefPath, ContentHash, Node, Dependencies)>,
}

struct Summary {
    key: ContentHash,
    facts: Facts,
    exports: BTreeMap<PackageId, Exports>,
    bodies: BTreeMap<DefPath, (ContentHash, Arc<Declaration>)>,
}

impl Summary {
    fn from_stored(stored: StoredSummary) -> Self {
        let bodies = stored
            .bodies
            .into_iter()
            .map(|(path, record, node, dependencies)| {
                (
                    path,
                    (
                        record,
                        Arc::new(Declaration {
                            node,
                            dependencies: Arc::new(dependencies),
                            unread: false,
                        }),
                    ),
                )
            })
            .collect();
        Self {
            key: stored.key,
            facts: stored.facts,
            exports: stored.exports,
            bodies,
        }
    }

    fn to_stored(&self) -> StoredSummary {
        let bodies = self
            .bodies
            .iter()
            .map(|(path, (record, declaration))| {
                (
                    path.clone(),
                    *record,
                    declaration.node.clone(),
                    (*declaration.dependencies).clone(),
                )
            })
            .collect();
        StoredSummary {
            key: self.key,
            facts: self.facts.clone(),
            exports: self.exports.clone(),
            bodies,
        }
    }

    /// Record every declaration `source` read under its body's current
    /// record. False when any read body could not be read or a non-imaged
    /// body has no record to key it by.
    fn absorb(&mut self, source: Source<'_>) -> bool {
        for (path, declaration) in source.declarations {
            if declaration.unread {
                return false;
            }
            if let Some(body) = source.product.definitions.get(&path) {
                if body.record == ContentHash::default() {
                    return false;
                }
                self.bodies.insert(path, (body.record, declaration));
            }
        }
        true
    }

    /// Whether a body changed declaration since the summary, and whether any
    /// body moved to a newer record while keeping its declaration. None when a
    /// remembered body is gone, unread, or has no record.
    fn refresh(&mut self, source: &mut Source<'_>) -> Option<(bool, bool)> {
        let mut changed = false;
        let mut updated = false;
        for (path, (record, declaration)) in &mut self.bodies {
            let body = source.product.definitions.get(path)?;
            if *record == body.record {
                continue;
            }
            if body.record == ContentHash::default() {
                return None;
            }
            let current = source.body(path);
            if current.unread {
                return None;
            }
            changed |= current != *declaration;
            *record = body.record;
            *declaration = current;
            updated = true;
        }
        Some((changed, updated))
    }
}

pub(super) fn collect(
    product: &CheckProduct,
    inputs: &CorpusManifest,
    cards: Option<&mut Cards>,
    test_sources: &BTreeSet<SourceId>,
    cache: Option<(&crate::Store, ContentHash)>,
    links: Links<'_>,
) -> io::Result<Facts> {
    let mut source = Source {
        product,
        links,
        contained: BTreeMap::new(),
        constants: BTreeSet::new(),
        declarations: BTreeMap::new(),
    };
    let mut candidates = BTreeMap::new();
    let mut codecs = BTreeMap::new();
    for (key, def) in product.index.definitions() {
        let path = product.index.definition_path(key);
        if let Some(how) = product.index.module_containment(def.site.module) {
            source.contained.insert(path.clone(), how);
        }
        if def.kind == DefinitionKind::Constant {
            source.constants.insert(path.clone());
        }
        if path.0.package.name_is("core") || path.0.package.name_is("std") {
            continue;
        }
        if let Some(owner) = path.0.name.strip_suffix("$codec") {
            let mut ty = path.clone();
            ty.item_mut().name = owner.to_owned();
            codecs.insert(ty, path.clone());
        }
        if def.visibility.is_public()
            && !def
                .site
                .source
                .is_some_and(|file| test_sources.contains(&file))
        {
            candidates.insert(path, def.kind);
        }
    }
    let image = product
        .image
        .as_ref()
        .map(|image| image.directory())
        .transpose()?;
    let mut exports = BTreeMap::<PackageId, Exports>::new();
    for (path, kind) in candidates {
        let roots = match kind {
            DefinitionKind::Function => BTreeSet::from([path.clone()]),
            DefinitionKind::Constant => {
                let has_code = product.definitions.get(&path).is_some_and(|body| {
                    body.check.function.is_some()
                        || !body.check.refusals.is_empty()
                        || !body.incomplete.is_empty()
                }) || image
                    .as_ref()
                    .is_some_and(|image| image.definitions.contains_key(&path));
                if !has_code {
                    continue;
                }
                BTreeSet::from([path.clone()])
            }
            DefinitionKind::Type => {
                let mut roots = BTreeSet::new();
                if product
                    .definitions
                    .get(&path)
                    .is_some_and(|body| body.check.function.is_some())
                    || image
                        .as_ref()
                        .is_some_and(|image| image.definitions.contains_key(&path))
                {
                    roots.insert(path.clone());
                }
                roots.extend(codecs.get(&path).cloned());
                roots
            }
            DefinitionKind::Clone => continue,
        };
        if !roots.is_empty() {
            exports
                .entry(path.0.package.clone())
                .or_default()
                .insert(path, roots);
        }
    }
    // A bound package an image holds is solved once, when the image is
    // made: its facts are the image's.
    let imaged = image
        .as_ref()
        .filter(|_| cards.is_none())
        .map(|image| &image.authority);
    let cache = cache.filter(|_| cards.is_none() && product.accepted());
    let Some((store, key)) = cache else {
        return Ok(collect_packages(
            &mut source,
            inputs,
            cards,
            &exports,
            imaged,
        ));
    };
    let prior = store
        .get_shared(key)?
        .and_then(|bytes| crate::decode::<StoredSummary>(bytes.as_ref()))
        .map(Summary::from_stored);
    let reuse = match prior {
        None => Err("authority/summary absent"),
        Some(summary) if summary.key != key => Err("authority/summary shape differs"),
        Some(summary) if summary.exports != exports => Err("authority/summary exports differ"),
        Some(mut summary) => summary
            .refresh(&mut source)
            .map(|(changed, updated)| (summary, changed, updated))
            .ok_or("authority/summary body gone"),
    };
    if let Err(miss) = &reuse {
        crate::meter::trace::mark(*miss);
    }
    if let Ok((summary, false, updated)) = reuse {
        crate::meter::trace::mark("authority/summary unchanged");
        #[cfg(test)]
        SUMMARY_HITS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        if updated {
            store.put_keyed_value(key, &summary.to_stored())?;
        }
        return Ok(summary.facts);
    }
    let facts = collect_packages(&mut source, inputs, None, &exports, imaged);
    crate::meter::trace::mark("authority/summary rebuilt");
    let mut summary = Summary {
        key,
        facts: facts.clone(),
        exports,
        bodies: BTreeMap::new(),
    };
    if summary.absorb(source) {
        store.put_keyed_value(key, &summary.to_stored())?;
    } else {
        crate::meter::trace::mark("authority/summary not kept: unrecorded body");
    }
    Ok(facts)
}

/// Each bound package's facts: an image's where it holds them, else from one
/// fixpoint over the union of the other bound packages' closures.
fn collect_packages(
    source: &mut Source<'_>,
    inputs: &CorpusManifest,
    mut cards: Option<&mut Cards>,
    exports: &BTreeMap<PackageId, Exports>,
    imaged: Option<&Facts>,
) -> Facts {
    let mut result = Facts::new();
    let mut solved = Vec::new();
    let mut closure = BTreeSet::from([crate::package("core"), crate::package("std")]);
    for bound in &inputs.packages {
        if bound.namespace.is_none() {
            continue;
        }
        if let Some(facts) = imaged.and_then(|imaged| imaged.get(&bound.package)) {
            result.insert(bound.package.clone(), facts.clone());
            continue;
        }
        let mut pending = vec![&bound.package];
        while let Some(next) = pending.pop() {
            if closure.insert(next.clone())
                && let Some(p) = inputs.packages.iter().find(|p| &p.package == next)
            {
                pending.extend(&p.dependencies);
            }
        }
        solved.push(&bound.package);
    }
    let roots = |package: &PackageId| -> BTreeSet<DefPath> {
        exports
            .get(package)
            .into_iter()
            .flat_map(|rows| rows.values())
            .flatten()
            .cloned()
            .collect()
    };
    let all = solved.iter().flat_map(|package| roots(package)).collect();
    let graph = solve(source, &closure, &all);
    for package in solved {
        let facts = reached(&graph, &roots(package), None);
        if let (Some(cards), Some(exports)) = (cards.as_deref_mut(), exports.get(package)) {
            cards
                .entry(package.clone())
                .or_default()
                .set_reach(&graph, exports, &facts);
        }
        result.insert(package.clone(), facts);
    }
    result
}
