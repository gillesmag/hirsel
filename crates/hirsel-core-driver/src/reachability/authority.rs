//! Package authority follows checked instance identities before target specialization.
use super::*;
use hirsel_core_ir::{Callee, FuncId, HostOp, Inst, Module, RtOp, release_recipe::GrantKind};

pub mod card;
mod summary;
pub(crate) use card::{
    Card, Cards, Verdict, carried, carried_names, held_capabilities, holds_function, names,
};
use hirsel_core_materialize::{Child, Resolver};
use std::collections::VecDeque;
pub(crate) use summary::Summary;

#[derive(Clone, Default, Eq, PartialEq)]
pub(crate) struct Node {
    pub(crate) children: BTreeSet<Identity>,
    operations: BTreeMap<u8, String>,
    resolver_operations: BTreeSet<String>,
    unresolved: Option<String>,
    provided: u32,
    contained: Option<String>,
}

impl Node {
    fn from_blocks(
        body: &hirsel_core_ir::Body,
        blocks: &[usize],
        identity: &mut impl FnMut(FuncId) -> Identity,
        explicit: &mut BTreeSet<Identity>,
    ) -> Self {
        let mut node = Node::default();
        for inst in blocks
            .iter()
            .flat_map(|&block| body.blocks[block].insts.get(&body.insts).unwrap())
        {
            let callee = match inst {
                Inst::FunctionRef { function, .. } | Inst::DescriptorRef { function, .. } => {
                    *function
                }
                Inst::Call { call } => match body.calls[call.index()].callee {
                    Callee::Direct(f) => f,
                    Callee::Indirect(_) | Callee::PackExport(_) => continue,
                    Callee::Runtime(op) => {
                        node.runtime(op);
                        continue;
                    }
                },
                _ => continue,
            };
            let target = identity(callee);
            explicit.insert(target.clone());
            node.children.insert(target);
        }
        node
    }

    pub(crate) fn runtime(&mut self, op: RtOp) {
        let kinds: &[GrantKind] = match op {
            RtOp::Host(host) => {
                match host {
                    HostOp::Resolve => {
                        self.resolver_operations.insert("host.resolve".into());
                    }
                    HostOp::CredFetch => {
                        self.resolver_operations.insert("cred.fetch".into());
                    }
                    _ => {}
                }
                for kind in host.authority() {
                    if matches!(
                        host,
                        HostOp::ProvideClock
                            | HostOp::ProvideRandom
                            | HostOp::ProvideRandomTape
                            | HostOp::ProvideProcess
                            | HostOp::ProvideStdout
                            | HostOp::ProvideStderr
                            | HostOp::ProvideDir
                            | HostOp::ProvideNet
                            | HostOp::ProvideExec
                    ) {
                        self.provided |= 1 << *kind as u8;
                    }
                    self.operation(*kind, format!("{host:?}"));
                }
                return;
            }
            RtOp::Returnable(wait) => return self.runtime(wait.row()),
            RtOp::ArgsLen | RtOp::ArgsGet => &[GrantKind::Args],
            RtOp::Spawn { .. } | RtOp::SpawnUnit { .. } | RtOp::Join { .. } | RtOp::Cancel => {
                &[GrantKind::Tasks]
            }
            RtOp::CodeLoad | RtOp::CodeSlotNew => &[GrantKind::Loader],
            RtOp::SecretShare => &[GrantKind::Secret],
            RtOp::Closed(i) if hirsel_core_ir::CLOSED.get(usize::from(i)).is_none() => {
                self.unresolved = Some(format!(
                    "runtime function {i} is absent from the closed function table"
                ));
                return;
            }
            RtOp::CheckCancel
            | RtOp::ChannelNew { .. }
            | RtOp::ChannelSender
            | RtOp::Send { .. }
            | RtOp::TrySend { .. }
            | RtOp::Receive { .. }
            | RtOp::ReceiveUntil { .. }
            | RtOp::TryReceive { .. }
            | RtOp::LatestNew { .. }
            | RtOp::LatestHandle
            | RtOp::ConnNew { .. }
            | RtOp::ConnClient
            | RtOp::ConnSend { .. }
            | RtOp::ConnTrySend { .. }
            | RtOp::ConnReceive { .. }
            | RtOp::ConnTryReceive { .. }
            | RtOp::ConnReceiveUntil { .. }
            | RtOp::LatestPublish
            | RtOp::LatestRead
            | RtOp::SharedNew { .. }
            | RtOp::SharedShare
            | RtOp::SharedRelease { .. }
            | RtOp::DestId
            | RtOp::CompareBytes
            | RtOp::MapHashBytes
            | RtOp::MapHashWord
            | RtOp::MapHashStart
            | RtOp::MapHashAddWord
            | RtOp::MapHashAddBytes
            | RtOp::MapHashFinish
            | RtOp::MapPlaceWord
            | RtOp::MapPlaceBytes
            | RtOp::MapStrongWord
            | RtOp::MapStrongBytes
            | RtOp::MapStrongStart
            | RtOp::Sha256Blocks
            | RtOp::Sha512Blocks
            | RtOp::CauseNext
            | RtOp::CauseValue
            | RtOp::IsolateEnter
            | RtOp::IsolateLeave
            | RtOp::IsolateCatch
            | RtOp::StepEnter
            | RtOp::StepLeave
            | RtOp::StepCatch
            | RtOp::WorkSteps
            | RtOp::ByteGrant { .. }
            | RtOp::LaunchWord
            | RtOp::LaunchTarget { .. }
            | RtOp::DescribeEmit
            | RtOp::Flow(_)
            | RtOp::Sha1Blocks
            | RtOp::ZeroBytes
            | RtOp::Xxh3Short
            | RtOp::Xxh3Stripes
            | RtOp::FrontSession
            | RtOp::LaunchHandle
            | RtOp::Crc32c
            | RtOp::Crc64Nvme
            | RtOp::Crc32cCombine
            | RtOp::Crc64NvmeCombine
            | RtOp::Ed25519Verify
            | RtOp::P256Verify
            | RtOp::P256VerifyDer
            | RtOp::P384Verify
            | RtOp::P384VerifyDer
            | RtOp::RsaVerifyPkcs1Sha256
            | RtOp::RsaVerifyPssSha256
            | RtOp::Argon2id
            | RtOp::FrameRecord
            | RtOp::ReceiveRec { .. }
            | RtOp::Transfer { .. }
            | RtOp::Sha1Compress
            | RtOp::GlueMark
            | RtOp::GluePush
            | RtOp::GluePop
            | RtOp::GlueCut
            | RtOp::DataDecode { .. }
            | RtOp::HeldNew { .. }
            | RtOp::HeldTake { .. }
            | RtOp::ResourceOrigin { .. }
            | RtOp::CodeBind
            | RtOp::CodeShare
            | RtOp::CodeActivate
            | RtOp::CodeDispatchBegin
            | RtOp::CodeDispatchEnd
            | RtOp::CodeIdentity
            | RtOp::CodeRevision
            | RtOp::StaticString
            | RtOp::StaticFrozen
            | RtOp::ByteCapacity { .. }
            | RtOp::ShareStaticFrozen
            | RtOp::DropStaticStrings
            | RtOp::ReleaseStaticBytes
            | RtOp::Closed(_) => &[],
        };
        for kind in kinds {
            self.operation(*kind, format!("{op:?}"));
        }
    }
    fn operation(&mut self, kind: GrantKind, operation: String) {
        self.operations
            .entry(kind as u8)
            .and_modify(|prior| {
                if operation < *prior {
                    prior.clone_from(&operation);
                }
            })
            .or_insert(operation);
    }
}

pub(crate) type Graph = BTreeMap<Identity, Node>;
pub type Facts = BTreeMap<PackageId, Result<BTreeMap<u8, String>, String>>;

fn reached(
    graph: &Graph,
    closure: &BTreeSet<PackageId>,
    roots: &BTreeSet<Identity>,
    mut detail: Option<&mut card::Reached>,
    mut consulted: Option<&mut BTreeSet<Identity>>,
) -> Result<BTreeMap<u8, String>, String> {
    let mut witnesses = BTreeMap::new();
    let mut parent = BTreeMap::new();
    let mut queue = VecDeque::new();
    for root in roots {
        parent.insert(root, None);
        queue.push_back(root);
    }
    while let Some(id) = queue.pop_front() {
        if let Some(reads) = consulted.as_deref_mut() {
            reads.insert(id.clone());
        }
        let node = graph.get(id).ok_or_else(|| {
            format!(
                "what {} reaches cannot be resolved: missing checked instance",
                id.definition
            )
        })?;
        if let Some(cause) = &node.unresolved {
            return Err(format!(
                "what {} reaches cannot be resolved: {cause}",
                id.definition
            ));
        }
        if let Some(detail) = detail.as_deref_mut() {
            detail.kinds |= node
                .operations
                .keys()
                .fold(0, |mask, kind| mask | (1 << kind));
            detail
                .operations
                .extend(node.resolver_operations.iter().cloned());
            detail.provided |= node.provided;
            detail.contained.extend(node.contained.iter().cloned());
        }
        for (&kind, operation) in &node.operations {
            witnesses.entry(kind).or_insert_with(|| {
                let mut path = vec![operation.clone()];
                let mut at = Some(id);
                while let Some(id) = at {
                    path.push(id.definition.to_string());
                    at = parent[id];
                }
                path.reverse();
                path.join(" -> ")
            });
        }
        for child in &node.children {
            if closure.contains(&child.definition.0.package) && !parent.contains_key(child) {
                parent.insert(child, Some(id));
                queue.push_back(child);
            }
        }
    }
    Ok(witnesses)
}

/// Check the current consumer rows against policy-independent facts. An older record
/// without a bound package's facts must fall through to the ordinary body walk.
pub fn enforce(facts: &Facts, inputs: &CorpusManifest) -> io::Result<bool> {
    let mut errors = Vec::new();
    for package in &inputs.packages {
        let Some(ns) = &package.namespace else {
            continue;
        };
        for (_, row, mask) in &ns.authority {
            let Some(found) = facts.get(&package.package) else {
                return Ok(false);
            };
            if let Err(error) = check_row(found, &package.package, row, *mask) {
                errors.push(error.to_string());
            }
        }
    }
    if errors.is_empty() {
        Ok(true)
    } else {
        Err(io::Error::other(errors.join("\nhirsel: ")))
    }
}

fn check_row(
    found: &Result<BTreeMap<u8, String>, String>,
    id: &PackageId,
    row: &str,
    mask: u32,
) -> io::Result<()> {
    let prefix = format!("{row}: {}@{}", id.name, id.version);
    let witnesses = found
        .as_ref()
        .map_err(|err| io::Error::other(format!("{prefix}: {err}")))?;
    let extra: Vec<_> = witnesses
        .iter()
        .filter(|(kind, _)| mask & (1 << **kind) == 0)
        .collect();
    if extra.is_empty() {
        return Ok(());
    }
    let names = &hirsel_pkg::grant::GRANT_NAMES;
    let denied = extra
        .iter()
        .map(|(kind, _)| names[**kind as usize])
        .collect::<Vec<_>>();
    let granted = names
        .iter()
        .enumerate()
        .filter(|(i, _)| mask & (1 << i) != 0)
        .map(|(_, name)| format!("{name:?}"))
        .collect::<Vec<_>>();
    let mut message = format!(
        "{prefix} reaches {}, which authority = [{}] does not grant",
        denied.join(", "),
        granted.join(", ")
    );
    for ((_, path), kind) in extra.into_iter().zip(denied) {
        message.push_str(&format!("\n  {kind}: {path}"));
    }
    Err(io::Error::other(message))
}

#[cfg(test)]
pub(crate) fn test_check(
    graph: &Graph,
    package: &PackageId,
    root: Identity,
    mask: u32,
) -> io::Result<()> {
    let facts = reached(graph, &[package.clone()].into(), &[root].into(), None, None);
    check_row(&facts, package, "row", mask)
}

struct Walk<'a> {
    product: &'a CheckProduct,
    resolver: Resolver,
    graph: Graph,
    pending: BTreeSet<Identity>,
    expansions: Option<summary::Expansions>,
    retained: summary::Expansions,
    packages: BTreeMap<PackageId, summary::PackageWalk>,
    overlaps: BTreeSet<Identity>,
    failures: BTreeMap<Identity, String>,
    seeds: Option<summary::Seeds>,
}

impl Walk<'_> {
    fn expand(&mut self, id: &Identity) -> Result<(), String> {
        // PROG-6 rejects the selected build before this compiler marker can run.
        if id.definition.is_core("target.unsupported") {
            self.graph.insert(id.clone(), Node::default());
            return Ok(());
        }
        let retained = self
            .retained
            .get(&id.definition)
            .and_then(|instances| instances.get(id));
        let expansion = match retained {
            Some(expansion) => Arc::clone(expansion),
            None => self.expansion(id)?,
        };
        if let Some(expansions) = &mut self.expansions
            && self.product.definitions.contains_key(&id.definition)
        {
            expansions
                .entry(id.definition.clone())
                .or_default()
                .insert(id.clone(), Arc::clone(&expansion));
        }
        self.resolver.add(&expansion.children);
        self.pending
            .extend(expansion.children.iter().map(|c| c.identity.clone()));
        for (node_id, node) in &expansion.nodes {
            if self.graph.insert(node_id.clone(), node.clone()).is_some()
                && self.expansions.is_some()
            {
                self.overlaps.insert(node_id.clone());
            }
        }
        Ok(())
    }
    fn expansion(&self, id: &Identity) -> Result<Arc<Expansion>, String> {
        let args = self
            .resolver
            .arguments(id)
            .map_err(|_| "missing type argument".to_string())?;
        let body = if hirsel_core_front::is_glue(&id.definition) {
            None
        } else {
            Some(
                self.product
                    .demand_body(&id.definition)
                    .map_err(|e| e.to_string())?,
            )
        };
        let own = body.as_ref().map(|body| body.record);
        let key = (own != Some(ContentHash::default())).then(|| (id.clone(), own));
        crate::working_sets::AUTHORITY.get_or(key, || {
            let expansion = match body.as_deref() {
                None => {
                    let (module, root) = hirsel_core_front::materialize_glue(id, &args)?;
                    Expansion::new(id, &module, root)
                }
                Some(body) => {
                    if let Some(refusal) = body.check.refusals.first() {
                        return Err(format!("{}: {}", refusal.rule, refusal.message));
                    }
                    if let Some(gap) = body.incomplete.first() {
                        return Err(gap.message.clone());
                    }
                    let root = body
                        .check
                        .function
                        .ok_or_else(|| self.missing_body(&id.definition))?;
                    let module = body.transient_ir().map_err(|e| e.to_string())?;
                    if let Some(template) = &body.check.template {
                        let (module, root) =
                            hirsel_core_front::materialize(&module, root, template, id, &args)?;
                        Expansion::new(id, &module, root)
                    } else {
                        Expansion::new(id, &module, root)
                    }
                }
            };
            Ok::<_, String>(Arc::new(expansion))
        })
    }
    fn missing_body(&self, definition: &DefPath) -> String {
        match self.product.body_source_stop(definition) {
            Ok(Some(refusal)) => refusal,
            Ok(None) => self.product.missing_body_reason(definition).to_owned(),
            Err(error) => error.to_string(),
        }
    }
}

pub(crate) struct Expansion {
    nodes: Graph,
    children: Vec<Child>,
}

impl Expansion {
    fn new(id: &Identity, module: &Module, root: FuncId) -> Self {
        let mut nodes = Graph::new();
        let mut explicit = BTreeSet::new();
        let mut identities = BTreeMap::new();
        let mut identity = |function: FuncId| {
            identities
                .entry(function)
                .or_insert_with(|| module.identity(module.functions[function.index()].instance))
                .clone()
        };
        let reach =
            hirsel_core_ir::normal::RetainedReach::visit(module, root, |function, body, blocks| {
                let node = Node::from_blocks(body, blocks, &mut identity, &mut explicit);
                let own = if function == root {
                    id.clone()
                } else {
                    identity(function)
                };
                nodes.insert(own, node);
            });
        let mut children =
            hirsel_core_materialize::children_for_functions(module, reach.external_functions());
        crate::working_sets::share_dev_closures(&mut children);
        let node = nodes.get_mut(id).unwrap();
        node.children.extend(
            children
                .iter()
                .filter(|c| !explicit.contains(&c.identity))
                .map(|c| c.identity.clone()),
        );
        for f in reach.finalizers() {
            node.children.insert(identity(f));
        }
        Self { nodes, children }
    }
}

pub(crate) fn collect(
    product: &CheckProduct,
    inputs: &CorpusManifest,
    cards: Option<&mut Cards>,
    tests: impl Iterator<Item = SourceId>,
    cache: Option<(&mut Option<Summary>, ContentHash)>,
) -> io::Result<Facts> {
    if !inputs.packages.iter().any(|p| p.namespace.is_some()) {
        return Ok(Facts::new());
    }
    let mut walk = Walk {
        product,
        resolver: Resolver::default(),
        graph: Graph::new(),
        pending: BTreeSet::new(),
        expansions: None,
        retained: Default::default(),
        packages: BTreeMap::new(),
        overlaps: BTreeSet::new(),
        failures: BTreeMap::new(),
        seeds: None,
    };
    let image = product.image.as_ref().map(|i| i.directory()).transpose()?;
    let mut test_sources = image
        .as_ref()
        .map(|i| i.test_sources.clone())
        .unwrap_or_default();
    test_sources.extend(tests);
    test_sources.extend(
        product
            .files
            .iter()
            .filter(|f| f.test_source)
            .map(|f| f.file),
    );
    let cache = cache.filter(|_| cards.is_none() && product.accepted());
    if let Some((prior, shape)) = cache {
        let policy_inputs: Vec<_> = inputs
            .packages
            .iter()
            .map(|p| {
                (
                    &p.package,
                    p.sources.iter().map(|s| s.foreign).collect::<Vec<_>>(),
                )
            })
            .collect();
        let key = crate::native::key(
            "hirsel.dev-authority-context.v1",
            &(shape, &test_sources, policy_inputs),
        )?;
        if let Some(summary) = prior
            && summary.key == key
            && summary.refresh(&mut walk)
        {
            return Ok(summary.facts.clone());
        }
        walk.expansions = Some(Default::default());
        let mut previous = prior.take();
        if let Some(summary) = &mut previous
            && summary.key == key
        {
            walk.retained = summary.take_unchanged(product);
        }
        let facts = collect_walk(
            &mut walk,
            inputs,
            cards,
            &test_sources,
            image.as_deref(),
            previous.as_ref(),
        )?;
        *prior = Summary::new(key, walk, &facts);
        Ok(facts)
    } else {
        collect_walk(
            &mut walk,
            inputs,
            cards,
            &test_sources,
            image.as_deref(),
            None,
        )
    }
}

fn collect_walk(
    walk: &mut Walk<'_>,
    inputs: &CorpusManifest,
    mut cards: Option<&mut Cards>,
    test_sources: &BTreeSet<SourceId>,
    image: Option<&crate::image::ImageDirectory>,
    prior: Option<&Summary>,
) -> io::Result<Facts> {
    let exports = match walk.seeds.take() {
        Some(seeds) => {
            walk.graph.clone_from(&seeds.graph);
            walk.pending.clone_from(&seeds.pending);
            let exports = seeds.exports.clone();
            walk.seeds = Some(seeds);
            exports
        }
        None => {
            let exports = seeds(walk, cards.is_some(), test_sources, image)?;
            if walk.expansions.is_some() {
                walk.seeds = Some(summary::Seeds {
                    graph: walk.graph.clone(),
                    pending: walk.pending.clone(),
                    exports: exports.clone(),
                });
            }
            exports
        }
    };
    while let Some(id) = walk.pending.pop_first() {
        if !walk.graph.contains_key(&id)
            && let Err(e) = walk.expand(&id)
        {
            if walk.expansions.is_some() {
                walk.failures.insert(id.clone(), e.clone());
            }
            walk.graph.insert(
                id,
                Node {
                    unresolved: Some(e),
                    ..Node::default()
                },
            );
        }
    }
    let mut result = Facts::new();
    for bound in &inputs.packages {
        // A consumer can change which workspace rows bind the checked packages
        // without changing the request key. Store facts for every eligible package.
        if bound.namespace.is_none() {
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
        let mut roots = BTreeSet::new();
        for (id, node) in &walk.graph {
            if id.definition.0.package == bound.package && exports.contains(&id.definition) {
                roots.insert(id.clone());
            }
            if !closure.contains(&id.definition.0.package) {
                roots.extend(
                    node.children
                        .iter()
                        .filter(|c| c.definition.0.package == bound.package)
                        .cloned(),
                );
            }
        }
        let facts = if walk.expansions.is_some() {
            let (facts, reads) = match prior
                .and_then(|p| p.package(&bound.package, &closure, &roots, &walk.graph))
            {
                Some((facts, reads)) => (facts.clone(), reads.clone()),
                None => {
                    let mut reads = BTreeSet::new();
                    let facts = reached(&walk.graph, &closure, &roots, None, Some(&mut reads));
                    (facts, reads)
                }
            };
            walk.packages.insert(
                bound.package.clone(),
                summary::PackageWalk {
                    closure: closure.clone(),
                    roots: roots.clone(),
                    reads,
                },
            );
            facts
        } else {
            reached(&walk.graph, &closure, &roots, None, None)
        };
        if let Some(cards) = cards.as_deref_mut() {
            let card = cards.entry(bound.package.clone()).or_default();
            card.set_reach(&walk.graph, &closure, &roots, &exports, &facts);
        }
        result.insert(bound.package.clone(), facts);
    }
    Ok(result)
}

fn seeds(
    walk: &mut Walk<'_>,
    cards: bool,
    test_sources: &BTreeSet<SourceId>,
    image: Option<&crate::image::ImageDirectory>,
) -> io::Result<BTreeSet<DefPath>> {
    let product = walk.product;
    let mut exports = BTreeSet::new();
    for (key, def) in product.index.definitions() {
        if !matches!(
            def.kind,
            hirsel_core_resolve::DefinitionKind::Function
                | hirsel_core_resolve::DefinitionKind::Constant
        ) {
            continue;
        }
        let path = product.index.definition_path(key);
        let id = Identity::plain(path);
        let package = &id.definition.0.package;
        if let Some(how) = product.index.module_containment(def.site.module) {
            let mut node = Node::default();
            if how == hirsel_core_resolve::Containment::Native {
                node.operation(GrantKind::Foreign, "Foreign".into());
            } else if cards {
                let module = &id.definition.0.modules;
                node.contained = Some(format!(
                    "{}@{}/{}",
                    package.name,
                    package.version,
                    module.join("/")
                ));
            }
            walk.graph.insert(id.clone(), node);
        } else if package.name_is("core") || package.name_is("std") {
            continue;
        }
        if def.visibility.is_public()
            && !def
                .site
                .source
                .is_some_and(|file| test_sources.contains(&file))
        {
            exports.insert(id.definition.clone());
        }
        if walk.graph.contains_key(&id) {
            continue;
        }
        if product.definitions.contains_key(&id.definition)
            || image
                .as_ref()
                .is_some_and(|i| i.definitions.contains_key(&id.definition))
        {
            let body = product.demand_body(&id.definition)?;
            if body.check.template.is_none()
                && (def.kind == hirsel_core_resolve::DefinitionKind::Function
                    || body.check.function.is_some()
                    || !body.incomplete.is_empty()
                    || !body.check.refusals.is_empty())
            {
                walk.pending.insert(id);
            }
        } else if def.kind == hirsel_core_resolve::DefinitionKind::Function {
            let reason = walk.missing_body(&id.definition);
            walk.graph.insert(
                id,
                Node {
                    unresolved: Some(reason),
                    ..Node::default()
                },
            );
        }
    }
    Ok(exports)
}
