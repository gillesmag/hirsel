//! Package authority follows checked declarations and the bound uses their calls supply.
use super::*;
use hirsel_core_ids::launch::GrantKind;
use hirsel_core_ir::{HostOp, RtOp};

pub mod card;
mod declared;
pub(crate) use card::{
    Card, Cards, Verdict, carried, carried_names, held_capabilities, holds_function, names,
};
#[cfg(test)]
pub(crate) use declared::{SUMMARY_HITS, persisted};
use std::collections::VecDeque;

#[derive(Clone, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct Node {
    /// The definitions this one calls, by id, in definition order.
    pub children: Vec<u32>,
    operations: BTreeMap<u8, String>,
    resolver_operations: BTreeSet<String>,
    unresolved: Option<String>,
    provided: u32,
    contained: Option<String>,
}

impl Node {
    pub fn runtime(&mut self, op: RtOp) {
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
            RtOp::Spawn { .. }
            | RtOp::SpawnUnit { .. }
            | RtOp::Join { .. }
            | RtOp::TryJoin { .. }
            | RtOp::Cancel
            | RtOp::Widen => &[GrantKind::Tasks],
            RtOp::SpawnUnitOn { .. } => &[GrantKind::Tasks, GrantKind::Cores],
            RtOp::CoresAvailable | RtOp::CoresSplit => &[GrantKind::Cores],
            RtOp::CodeLoad | RtOp::CodeSlotNew => &[GrantKind::Loader],
            RtOp::SecretShare => &[GrantKind::Secret],
            RtOp::TelemetryEmit
            | RtOp::TelemetryOpen
            | RtOp::TelemetryClose
            | RtOp::TelemetryAdd => &[GrantKind::Telemetry],
            RtOp::TelemetryDrain | RtOp::TelemetryCell => &[GrantKind::TelemetrySource],
            RtOp::Closed(i) if hirsel_core_ir::CLOSED.get(usize::from(i)).is_none() => {
                self.unresolved = Some(format!(
                    "runtime function {i} is absent from the closed function table"
                ));
                return;
            }
            RtOp::CheckCancel
            | RtOp::GiveBack
            | RtOp::ChannelNew { .. }
            | RtOp::ChannelDepth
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
            | RtOp::LatestPublish { .. }
            | RtOp::LatestRead { .. }
            | RtOp::PostedNew { .. }
            | RtOp::PostedReader
            | RtOp::PostedPublish { .. }
            | RtOp::PostedRead { .. }
            | RtOp::PostedReadIfNewer { .. }
            | RtOp::SharedNew { .. }
            | RtOp::SharedShare { .. }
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
            | RtOp::FailCauses
            | RtOp::GuestExit
            | RtOp::GuestTrap
            | RtOp::CauseNext
            | RtOp::CauseValue
            | RtOp::IsolateEnter
            | RtOp::IsolateLeave
            | RtOp::IsolateCatch
            | RtOp::StepRoom
            | RtOp::StepPaid
            | RtOp::StepEnter
            | RtOp::StepRemaining
            | RtOp::StepEnterClamped
            | RtOp::StepLeave
            | RtOp::StepCatch
            | RtOp::WorkSteps
            | RtOp::ByteGrant { .. }
            | RtOp::LaunchWord
            | RtOp::LaunchTarget { .. }
            | RtOp::InstalledBindings { .. }
            | RtOp::AdoptBindings { .. }
            | RtOp::ReleaseBindings
            | RtOp::RunnerCompute { .. }
            | RtOp::RunnerGranted { .. }
            | RtOp::RunnerTransactLocal { .. }
            | RtOp::RunnerTransactServe { .. }
            | RtOp::RunnerTransactResume { .. }
            | RtOp::RunnerTransactTrigger { .. }
            | RtOp::RunnerTransactAttempt { .. }
            | RtOp::RunnerQuery { .. }
            | RtOp::RunnerFencedAttempt { .. }
            | RtOp::PrepareFields { .. }
            | RtOp::ClassInstallFields { .. }
            | RtOp::ClassInstallReply
            | RtOp::ServingFields { .. }
            | RtOp::DescribeEmit
            | RtOp::Flow(_)
            | RtOp::Sha1Blocks
            | RtOp::ZeroBytes
            | RtOp::Xxh3Short
            | RtOp::Xxh3Stripes
            | RtOp::Xxh3Blocks
            | RtOp::FrontSession
            | RtOp::IngressRight
            | RtOp::SeatRight
            | RtOp::LifecycleSession
            | RtOp::StartupScratch
            | RtOp::CtBarrier
            | RtOp::TryAesRound
            | RtOp::TryClmul
            | RtOp::Crc32
            | RtOp::Crc32c
            | RtOp::Crc64Nvme
            | RtOp::Mldsa65Verify
            | RtOp::Argon2id
            | RtOp::FrameRecord(_)
            | RtOp::ReceiveRec { .. }
            | RtOp::Transfer { .. }
            | RtOp::Sha1Compress
            | RtOp::GlueMark
            | RtOp::GluePush { .. }
            | RtOp::GluePop { .. }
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
            | RtOp::WriterLast { .. }
            | RtOp::WriterCompleted { .. }
            | RtOp::WriterPush { .. }
            | RtOp::WriterCloseSequence { .. }
            | RtOp::WriterPlain { .. }
            | RtOp::BuildStream { .. }
            | RtOp::WriterAppend { .. }
            | RtOp::WriterEmitLeaf(_)
            | RtOp::WriterCloseText
            | RtOp::WriterScalar
            | RtOp::FinishBuilder { .. }
            | RtOp::LocatorElement { .. }
            | RtOp::LocatorField { .. }
            | RtOp::SequenceOffsets { .. }
            | RtOp::CloneLocator { .. }
            | RtOp::TextCopyIn { .. }
            | RtOp::SealBuilder { .. }
            | RtOp::FreezeSpan { .. }
            | RtOp::LocatorStep { .. }
            | RtOp::SeqIndexElement { .. }
            | RtOp::WriterEmitPlain { .. }
            | RtOp::WriterCase { .. }
            | RtOp::WriterField { .. }
            | RtOp::WriterFieldScalar { .. }
            | RtOp::WriterFieldValue { .. }
            | RtOp::WriterFinishRecord { .. }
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

/// Definitions by dense id: each id's path and node.
#[derive(Default)]
pub struct Graph {
    paths: Vec<DefPath>,
    ids: rustc_hash::FxHashMap<DefPath, u32>,
    nodes: Vec<Node>,
}

impl Graph {
    pub(crate) fn id(&self, path: &DefPath) -> Option<u32> {
        self.ids.get(path).copied()
    }

    /// Add `path`, which the graph does not hold, with `node`.
    pub fn add(&mut self, path: DefPath, node: Node) -> u32 {
        let id = self.paths.len() as u32;
        self.ids.insert(path.clone(), id);
        self.paths.push(path);
        self.nodes.push(node);
        id
    }

    /// Sort each node's children into definition order, the order a
    /// witness path is searched in.
    fn order_children(&mut self) {
        let mut order: Vec<u32> = (0..self.paths.len() as u32).collect();
        order.sort_unstable_by(|a, b| self.paths[*a as usize].cmp(&self.paths[*b as usize]));
        let mut rank = vec![0; order.len()];
        for (at, id) in order.into_iter().enumerate() {
            rank[id as usize] = at;
        }
        for node in &mut self.nodes {
            node.children
                .sort_unstable_by_key(|child| rank[*child as usize]);
            node.children.dedup();
        }
    }
}
pub type Facts = BTreeMap<PackageId, Result<BTreeMap<u8, String>, String>>;

/// The kinds `roots` reach, each with its least witness path in definition order. This is
/// the only place a witness path is built: the `authority exceeded` refusal and the card
/// both print what it returns.
fn reached(
    graph: &Graph,
    roots: &BTreeSet<DefPath>,
    mut detail: Option<&mut card::Reached>,
) -> Result<BTreeMap<u8, String>, String> {
    let mut witnesses = BTreeMap::new();
    let mut parent = rustc_hash::FxHashMap::<u32, Option<u32>>::default();
    let mut queue = VecDeque::new();
    for root in roots {
        let id = graph.id(root).ok_or_else(|| {
            format!(
                "what {} reaches cannot be resolved: missing checked declaration",
                root
            )
        })?;
        parent.insert(id, None);
        queue.push_back(id);
    }
    while let Some(id) = queue.pop_front() {
        let node = &graph.nodes[id as usize];
        if let Some(cause) = &node.unresolved {
            return Err(format!(
                "what {} reaches cannot be resolved: {cause}",
                graph.paths[id as usize]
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
                    path.push(graph.paths[id as usize].to_string());
                    at = parent[&id];
                }
                path.reverse();
                path.join(" -> ")
            });
        }
        for &child in &node.children {
            if let std::collections::hash_map::Entry::Vacant(entry) = parent.entry(child) {
                entry.insert(Some(id));
                queue.push_back(child);
            }
        }
    }
    Ok(witnesses)
}

/// One structured CAP-10 dependency authority violation with exact witness hop paths.
#[derive(Clone, Debug)]
pub struct AuthorityViolation {
    pub row: String,
    pub package: PackageId,
    pub denied: Vec<&'static str>,
    pub granted: Vec<&'static str>,
    pub witnesses: Vec<(&'static str, Vec<String>)>,
    pub unresolved: Option<String>,
}

impl AuthorityViolation {
    pub fn render_message(&self) -> String {
        let prefix = format!(
            "{}: {}@{}",
            self.row, self.package.name, self.package.version
        );
        if let Some(err) = &self.unresolved {
            return format!("{prefix}: {err}");
        }
        let granted_quoted: Vec<String> = self.granted.iter().map(|g| format!("{g:?}")).collect();
        let mut message = format!(
            "{prefix} reaches {}, which authority = [{}] does not grant",
            self.denied.join(", "),
            granted_quoted.join(", ")
        );
        for (kind, path) in &self.witnesses {
            message.push_str(&format!("\n  {kind}: {}", path.join(" -> ")));
        }
        message
    }

    pub fn to_diagnostic(&self) -> hirsel_envelope::Diagnostic {
        let package = format!("{}@{}", self.package.name, self.package.version);
        let message = self.render_message();
        let mut diag = hirsel_envelope::Diagnostic::error(
            hirsel_envelope::DiagnosticKind::Authority,
            hirsel_envelope::RefusalCode::AuthorityDenied,
            message.clone(),
        );
        diag.rule = Some("CAP-10".into());
        hirsel_core_diag::enrich(&mut diag, crate::installation::spec_url_or_main);
        if self.unresolved.is_none() {
            let denied: Vec<String> = self.denied.iter().map(|s| (*s).to_owned()).collect();
            let granted: Vec<String> = self.granted.iter().map(|s| (*s).to_owned()).collect();
            let mut allow_values = granted.clone();
            for d in &denied {
                if !allow_values.contains(d) {
                    allow_values.push(d.clone());
                }
            }
            diag.repair = Some(hirsel_envelope::RepairFact::AuthorityExceedsCeiling {
                package: package.clone(),
                denied,
                granted,
                allow_values,
            });
            for (kind, hops) in &self.witnesses {
                diag.cause_chain.push(hirsel_envelope::CauseLink {
                    kind: hirsel_envelope::CauseLinkKind::AuthorityHop,
                    code: Some(hirsel_envelope::RefusalCode::AuthorityDenied),
                    rule: Some("CAP-10".into()),
                    message: format!("{kind}: {}", hops.join(" -> ")),
                    site: None,
                    data: Some(serde_json::json!({
                        "row": self.row,
                        "package": package,
                        "capability": kind,
                        "hops": hops,
                    })),
                });
            }
        }
        diag.rendered = Some(message);
        diag
    }
}

/// Typed `io::Error` payload carrying one or more structured CAP-10 [`AuthorityViolation`]s.
#[derive(Clone, Debug)]
pub struct AuthorityViolations(pub Vec<AuthorityViolation>);

impl AuthorityViolations {
    pub fn to_diagnostics(&self) -> Vec<hirsel_envelope::Diagnostic> {
        self.0
            .iter()
            .map(AuthorityViolation::to_diagnostic)
            .collect()
    }
}

impl std::fmt::Display for AuthorityViolations {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        for (i, violation) in self.0.iter().enumerate() {
            if i > 0 {
                f.write_str("\nhirsel: ")?;
            }
            f.write_str(&violation.render_message())?;
        }
        Ok(())
    }
}

impl std::error::Error for AuthorityViolations {}

/// Check the current consumer rows against policy-independent facts. An older record
/// without a bound package's facts must fall through to the ordinary body walk.
pub fn enforce(facts: &Facts, inputs: &CorpusManifest) -> io::Result<bool> {
    let mut violations = Vec::new();
    for package in &inputs.packages {
        let Some(ns) = &package.namespace else {
            continue;
        };
        for (_, row, mask) in &ns.authority {
            let Some(found) = facts.get(&package.package) else {
                return Ok(false);
            };
            if let Err(violation) = check_row(found, &package.package, row, *mask) {
                violations.push(violation);
            }
        }
    }
    if violations.is_empty() {
        Ok(true)
    } else {
        Err(io::Error::other(AuthorityViolations(violations)))
    }
}

fn check_row(
    found: &Result<BTreeMap<u8, String>, String>,
    id: &PackageId,
    row: &str,
    mask: u32,
) -> Result<(), AuthorityViolation> {
    let witnesses = match found {
        Ok(witnesses) => witnesses,
        Err(err) => {
            return Err(AuthorityViolation {
                row: row.to_owned(),
                package: id.clone(),
                denied: Vec::new(),
                granted: Vec::new(),
                witnesses: Vec::new(),
                unresolved: Some(err.clone()),
            });
        }
    };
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
        .map(|(_, name)| *name)
        .collect::<Vec<_>>();
    let witness_paths = extra
        .into_iter()
        .zip(denied.iter().copied())
        .map(|((_, path), kind)| {
            (
                kind,
                path.split(" -> ").map(str::to_owned).collect::<Vec<_>>(),
            )
        })
        .collect();
    Err(AuthorityViolation {
        row: row.to_owned(),
        package: id.clone(),
        denied,
        granted,
        witnesses: witness_paths,
        unresolved: None,
    })
}

#[cfg(any(test, feature = "native-test-fixtures"))]
pub fn test_check(graph: &Graph, package: &PackageId, root: DefPath, mask: u32) -> io::Result<()> {
    let facts = reached(graph, &[root].into(), None);
    check_row(&facts, package, "row", mask)
        .map_err(|v| io::Error::other(AuthorityViolations(vec![v])))
}

pub(crate) fn collect(
    product: &CheckProduct,
    inputs: &CorpusManifest,
    cards: Option<&mut Cards>,
    tests: impl Iterator<Item = SourceId>,
    cache: Option<(&crate::Store, ContentHash)>,
) -> io::Result<Facts> {
    if cards.as_ref().is_none_or(|cards| cards.is_empty())
        && !inputs.packages.iter().any(|p| p.namespace.is_some())
    {
        return Ok(Facts::new());
    }
    let test_sources = test_sources(product, tests)?;
    let cache = cache
        .map(|(store, shape)| {
            let packages: Vec<_> = inputs
                .packages
                .iter()
                .map(|p| {
                    (
                        &p.package,
                        p.namespace.is_some(),
                        &p.dependencies,
                        p.sources.iter().map(|s| s.foreign).collect::<Vec<_>>(),
                    )
                })
                .collect();
            let image = product.image.as_ref().map(|image| image.identity);
            crate::native::key(
                "hirsel.authority-summary.v1",
                &(
                    product.compiler.checker().0,
                    shape,
                    &test_sources,
                    packages,
                    image,
                ),
            )
            .map(|key| (store, key))
        })
        .transpose()?;
    declared::collect(
        product,
        inputs,
        cards,
        &test_sources,
        cache,
        &declared::persisted,
    )
}

fn test_sources(
    product: &CheckProduct,
    tests: impl Iterator<Item = SourceId>,
) -> io::Result<BTreeSet<SourceId>> {
    let mut test_sources = product
        .image
        .as_ref()
        .map(|image| image.directory())
        .transpose()?
        .map(|directory| directory.test_sources.clone())
        .unwrap_or_default();
    test_sources.extend(tests);
    test_sources.extend(
        product
            .files
            .iter()
            .filter(|f| f.test_source)
            .map(|f| f.file),
    );
    Ok(test_sources)
}

/// Every bound package's facts from the links `links` gives each checked
/// body, with no cache and no image facts.
#[cfg(test)]
pub(crate) fn collect_with(
    product: &CheckProduct,
    inputs: &CorpusManifest,
    links: &dyn Fn(
        &DefPath,
        &DefinitionProduct,
    ) -> io::Result<
        std::sync::Arc<hirsel_core_front::authority_dependencies::Dependencies>,
    >,
) -> io::Result<Facts> {
    let test_sources = test_sources(product, std::iter::empty())?;
    declared::collect(product, inputs, None, &test_sources, None, links)
}
