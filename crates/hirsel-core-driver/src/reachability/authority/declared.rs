use super::*;
use hirsel_core_front::authority_dependencies::{BoundUse, Call, Dependencies};
use hirsel_core_resolve::{Containment, DefinitionKind};

use std::sync::Arc;

pub(super) type Exports = BTreeMap<DefPath, BTreeSet<DefPath>>;

#[derive(Default, Eq, PartialEq)]
pub(crate) struct Declaration {
    node: Node,
    dependencies: Dependencies,
    /// The body could not be read: a later read may succeed under the same record.
    unread: bool,
}

struct Source<'a> {
    product: &'a CheckProduct,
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
            if *how == Containment::Native {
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
        let dependencies = (|| {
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
            let Some(root) = body.check.function else {
                if self.constants.contains(path) {
                    return Ok(Arc::new(Declaration::default()));
                }
                return Err(missing().0);
            };
            let key = (body.record != ContentHash::default()).then(|| (path.clone(), body.record));
            crate::working_sets::AUTHORITY.get_or(key, || {
                let module = body.transient_ir().map_err(|e| e.to_string())?;
                let mut dependencies = hirsel_core_front::authority_dependencies::dependencies(
                    &module,
                    root,
                    body.check.template.as_ref(),
                );
                let mut node = Node::default();
                for op in dependencies.runtime.drain(..) {
                    node.runtime(op);
                }
                Ok(Arc::new(Declaration {
                    node,
                    dependencies,
                    unread: false,
                }))
            })
        })();
        dependencies.unwrap_or_else(|error| {
            declaration.node.unresolved = Some(error);
            Arc::new(declaration)
        })
    }
}

struct State {
    declaration: Arc<Declaration>,
    calls: BTreeSet<Call>,
    bound: BTreeSet<BoundUse>,
    callers: BTreeSet<DefPath>,
}

impl State {
    fn new(declaration: Arc<Declaration>) -> Self {
        Self {
            calls: declaration.dependencies.body.calls.clone(),
            bound: declaration.dependencies.body.bound.clone(),
            declaration,
            callers: BTreeSet::new(),
        }
    }
}

/// Each call substitutes a callee's bound uses into a finite set of links in the
/// caller's checked body. Recursive calls can add links or uses only once.
fn solve(
    source: &mut Source<'_>,
    closure: &BTreeSet<PackageId>,
    roots: &BTreeSet<DefPath>,
) -> Graph {
    let mut states: BTreeMap<_, _> = roots
        .iter()
        .map(|path| (path.clone(), State::new(source.body(path))))
        .collect();
    let mut pending = roots.clone();
    while let Some(path) = pending.pop_first() {
        let mut calls = BTreeSet::new();
        let mut bound = BTreeSet::new();
        let current = states[&path].calls.clone();
        let declaration = Arc::clone(&states[&path].declaration);
        for call in &current {
            let callee = &call.definition;
            if !closure.contains(&callee.0.package) {
                continue;
            }
            let state = states.entry(callee.clone()).or_insert_with(|| {
                pending.insert(callee.clone());
                State::new(source.body(callee))
            });
            state.callers.insert(path.clone());
            for use_ in &state.bound {
                let ty = call.arguments[use_.parameter];
                let links = &declaration.dependencies.arguments[&(ty, use_.hook)];
                calls.extend(links.calls.iter().cloned());
                bound.extend(&links.bound);
            }
        }
        let state = states.get_mut(&path).unwrap();
        if !calls.is_subset(&state.calls) {
            state.calls.extend(calls);
            pending.insert(path.clone());
        }
        if !bound.is_subset(&state.bound) {
            state.bound.extend(bound);
            pending.extend(state.callers.iter().cloned());
        }
    }
    states
        .into_iter()
        .map(|(path, state)| {
            let mut node = state.declaration.node.clone();
            node.children = state
                .calls
                .into_iter()
                .map(|call| call.definition)
                .filter(|path| closure.contains(&path.0.package))
                .collect();
            (path, node)
        })
        .collect()
}

pub(crate) struct Summary {
    key: ContentHash,
    facts: Facts,
    exports: BTreeMap<PackageId, Exports>,
    /// Each bound package's dependency closure: its facts read only bodies
    /// of these packages.
    closures: BTreeMap<PackageId, BTreeSet<PackageId>>,
    bodies: BTreeMap<DefPath, (ContentHash, Arc<Declaration>)>,
}

impl Summary {
    /// Record every declaration `source` read under its body's current
    /// record. False when a read body has no record to key it by or could
    /// not be read.
    fn absorb(&mut self, source: Source<'_>) -> bool {
        for (path, declaration) in source.declarations {
            if let Some(body) = source.product.definitions.get(&path) {
                if body.record == ContentHash::default() || declaration.unread {
                    return false;
                }
                self.bodies.insert(path, (body.record, declaration));
            }
        }
        true
    }

    /// The packages whose bodies changed declaration since the summary,
    /// with unchanged bodies moved to their current records. None when a
    /// remembered body is gone or has no record.
    fn refresh(&mut self, source: &mut Source<'_>) -> Option<BTreeSet<PackageId>> {
        let mut changed = BTreeSet::new();
        for (path, (record, declaration)) in &mut self.bodies {
            let body = source.product.definitions.get(path)?;
            if *record == body.record {
                continue;
            }
            if body.record == ContentHash::default() {
                return None;
            }
            let current = source.body(path);
            if current != *declaration {
                changed.insert(path.0.package.clone());
            }
            *record = body.record;
            *declaration = current;
        }
        Some(changed)
    }
}

pub(super) fn collect(
    product: &CheckProduct,
    inputs: &CorpusManifest,
    cards: Option<&mut Cards>,
    test_sources: &BTreeSet<SourceId>,
    cache: Option<(&mut Option<Summary>, ContentHash)>,
) -> io::Result<Facts> {
    let mut source = Source {
        product,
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
            ty.0.name = owner.to_owned();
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
    let cache = cache.filter(|_| cards.is_none() && product.accepted());
    let Some((prior, key)) = cache else {
        return Ok(collect_packages(&mut source, inputs, cards, &exports, None).0);
    };
    // A body's declaration reaches only the facts of packages whose closure
    // holds it: solve those again over the remembered declarations.
    let reuse = match prior {
        None => Err("authority/summary absent"),
        Some(summary) if summary.key != key => Err("authority/summary shape differs"),
        Some(summary) if summary.exports != exports => Err("authority/summary exports differ"),
        Some(summary) => summary
            .refresh(&mut source)
            .map(|changed| (summary, changed))
            .ok_or("authority/summary body gone"),
    };
    if let Err(miss) = &reuse {
        crate::meter::trace::mark(*miss);
    }
    if let Ok((summary, changed)) = reuse {
        if changed.is_empty() {
            crate::meter::trace::mark("authority/summary unchanged");
            return Ok(summary.facts.clone());
        }
        let stale = summary
            .closures
            .iter()
            .filter(|(_, closure)| !closure.is_disjoint(&changed))
            .map(|(package, _)| package.clone())
            .collect();
        let (facts, _) = collect_packages(&mut source, inputs, None, &exports, Some(&stale));
        crate::meter::trace::mark("authority/summary packages solved");
        summary.facts.extend(facts);
        let facts = summary.facts.clone();
        if !summary.absorb(source) {
            *prior = None;
        }
        return Ok(facts);
    }
    let (facts, closures) = collect_packages(&mut source, inputs, cards, &exports, None);
    crate::meter::trace::mark("authority/summary rebuilt");
    let mut summary = Summary {
        key,
        facts: facts.clone(),
        exports,
        closures,
        bodies: BTreeMap::new(),
    };
    *prior = if summary.absorb(source) {
        Some(summary)
    } else {
        crate::meter::trace::mark("authority/summary not kept: unrecorded body");
        None
    };
    Ok(facts)
}

fn collect_packages(
    source: &mut Source<'_>,
    inputs: &CorpusManifest,
    mut cards: Option<&mut Cards>,
    exports: &BTreeMap<PackageId, Exports>,
    only: Option<&BTreeSet<PackageId>>,
) -> (Facts, BTreeMap<PackageId, BTreeSet<PackageId>>) {
    let mut result = Facts::new();
    let mut closures = BTreeMap::new();
    for bound in &inputs.packages {
        if bound.namespace.is_none() || only.is_some_and(|only| !only.contains(&bound.package)) {
            continue;
        }
        let mut closure = BTreeSet::from([crate::package("core"), crate::package("std")]);
        let mut pending = vec![&bound.package];
        while let Some(next) = pending.pop() {
            if closure.insert(next.clone())
                && let Some(p) = inputs.packages.iter().find(|p| &p.package == next)
            {
                pending.extend(&p.dependencies);
            }
        }
        let exports = exports.get(&bound.package);

        let roots = exports
            .into_iter()
            .flat_map(|rows| rows.values())
            .flatten()
            .cloned()
            .collect();
        let graph = solve(source, &closure, &roots);
        let facts = reached(&graph, &roots, None);
        if let (Some(cards), Some(exports)) = (cards.as_deref_mut(), exports) {
            cards
                .entry(bound.package.clone())
                .or_default()
                .set_reach(&graph, exports, &facts);
        }
        result.insert(bound.package.clone(), facts);
        closures.insert(bound.package.clone(), closure);
    }
    (result, closures)
}
