//! Package authority follows checked declarations and the bound uses their calls supply.
use super::*;
use hirsel_core_ir::{HostOp, RtOp, release_recipe::GrantKind};

pub mod card;
mod declared;
pub(crate) use card::{
    Card, Cards, Verdict, carried, carried_names, held_capabilities, holds_function, names,
};
pub(crate) use declared::{Declaration, Summary};
use std::collections::VecDeque;

#[derive(Clone, Default, Eq, PartialEq)]
pub(crate) struct Node {
    pub(crate) children: BTreeSet<DefPath>,
    operations: BTreeMap<u8, String>,
    resolver_operations: BTreeSet<String>,
    unresolved: Option<String>,
    provided: u32,
    contained: Option<String>,
}

impl Node {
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
            RtOp::Spawn { .. }
            | RtOp::SpawnUnit { .. }
            | RtOp::Join { .. }
            | RtOp::TryJoin { .. }
            | RtOp::Cancel => &[GrantKind::Tasks],
            RtOp::CodeLoad | RtOp::CodeSlotNew => &[GrantKind::Loader],
            RtOp::SecretShare => &[GrantKind::Secret],
            RtOp::TelemetryEmit
            | RtOp::TelemetryOpen
            | RtOp::TelemetryClose
            | RtOp::TelemetryAdd => &[GrantKind::Telemetry],
            RtOp::TelemetryAttach | RtOp::TelemetryDrain | RtOp::TelemetryCell => {
                &[GrantKind::TelemetrySource]
            }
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
            | RtOp::StepRoom
            | RtOp::StepPaid
            | RtOp::StepEnter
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
            | RtOp::ServingFields { .. }
            | RtOp::DescribeEmit
            | RtOp::Flow(_)
            | RtOp::Sha1Blocks
            | RtOp::ZeroBytes
            | RtOp::Xxh3Short
            | RtOp::Xxh3Stripes
            | RtOp::FrontSession
            | RtOp::IngressRight
            | RtOp::LifecycleSession
            | RtOp::StartupScratch
            | RtOp::Crc32c
            | RtOp::Crc64Nvme
            | RtOp::Crc32cCombine
            | RtOp::Crc64NvmeCombine
            | RtOp::Ed25519Verify
            | RtOp::P256Verify
            | RtOp::P256VerifyDer
            | RtOp::P384Verify
            | RtOp::P384VerifyDer
            | RtOp::Mldsa65Verify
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

pub(crate) type Graph = BTreeMap<DefPath, Node>;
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
    let mut parent = BTreeMap::new();
    let mut queue = VecDeque::new();
    for root in roots {
        parent.insert(root, None);
        queue.push_back(root);
    }
    while let Some(id) = queue.pop_front() {
        let node = graph.get(id).ok_or_else(|| {
            format!(
                "what {} reaches cannot be resolved: missing checked declaration",
                id
            )
        })?;
        if let Some(cause) = &node.unresolved {
            return Err(format!("what {} reaches cannot be resolved: {cause}", id));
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
                    path.push(id.to_string());
                    at = parent[id];
                }
                path.reverse();
                path.join(" -> ")
            });
        }
        for child in &node.children {
            if !parent.contains_key(child) {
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
    root: DefPath,
    mask: u32,
) -> io::Result<()> {
    let facts = reached(graph, &[root].into(), None);
    check_row(&facts, package, "row", mask)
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
    let cache = cache
        .map(|(prior, shape)| {
            let foreign: Vec<_> = inputs
                .packages
                .iter()
                .map(|p| {
                    (
                        &p.package,
                        p.sources.iter().map(|s| s.foreign).collect::<Vec<_>>(),
                    )
                })
                .collect();
            let image = product.image.as_ref().map(|image| image.identity);
            crate::native::key(
                "hirsel.dev-authority-context.v2",
                &(shape, &test_sources, foreign, image),
            )
            .map(|key| (prior, key))
        })
        .transpose()?;
    declared::collect(product, inputs, cards, &test_sources, cache)
}
