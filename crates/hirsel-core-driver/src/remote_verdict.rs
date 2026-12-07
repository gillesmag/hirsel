//! A verdict: a determined positive outcome under its key, in one verify
//! domain (`host:<triple>:<compiler>` for a native test, `tool:<name>-v<N>`
//! for an external tool) and verdict epoch. The record is small and travels
//! in a tester's signed `.hpack` pack, outcome included, so no depot can
//! substitute one outcome for another. Its evidence is content-addressed
//! blobs, never signed. A record names the trust tier its sealer claimed:
//! a local pass `Local`, an uploaded one the tier of the namespace it was
//! written to, and a reader serves it only while every tester it rests on is
//! still listed at that tier or above ([`super::trusts`]).
use super::{Basis, Kind, Remote, trusts};
use crate::store::{Bare, Store, kind};
use hirsel_core_ids::{CompilerIdentity, ContentHash};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::{fmt, io};

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Blob {
    pub hash: ContentHash,
    pub len: u64,
}

impl Blob {
    pub fn of(bytes: &[u8]) -> Self {
        Self {
            hash: Bare::of(bytes).address,
            len: bytes.len() as u64,
        }
    }

    pub fn load(self, store: &Store) -> io::Result<Option<Vec<u8>>> {
        Ok(store
            .entry(kind::BLOB, self.hash)?
            .filter(|bytes| bytes.len() as u64 == self.len && Bare::of(bytes).address == self.hash)
            .map(|bytes| bytes.to_vec()))
    }

    pub fn save(bytes: &[u8], store: &Store) -> io::Result<Self> {
        let bare = store.put_blob(bytes)?;
        Ok(Self {
            hash: bare.address,
            len: bytes.len() as u64,
        })
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Evidence {
    pub stdout: Blob,
    pub stderr: Blob,
    pub laws: Blob,
    pub coverage: Blob,
}

impl Evidence {
    pub(super) fn names(self) -> Vec<ContentHash> {
        vec![
            self.stdout.hash,
            self.stderr.hash,
            self.laws.hash,
            self.coverage.hash,
        ]
    }
}

/// What the recorded execution cost, served on a hit in place of the
/// hit's own (near-zero) time. Never on stdout.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub struct Metrics {
    pub original_wall_ms: u64,
}

/// The trust a record's sealer claims, lowest first (plan §2.4): `Local` a
/// single user's own store (T0), `Ephemeral` a pull request's namespace
/// `e/` (T1), `Sentinel` the main namespace `m/` (T2), `Release` the offline
/// release root (T3).
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize)]
pub enum Tier {
    Local,
    Ephemeral,
    Sentinel,
    Release,
}

impl Tier {
    pub fn name(self) -> &'static str {
        match self {
            Self::Local => "local",
            Self::Ephemeral => "ephemeral",
            Self::Sentinel => "sentinel",
            Self::Release => "release",
        }
    }
}

impl std::str::FromStr for Tier {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, String> {
        match text {
            "local" => Ok(Self::Local),
            "ephemeral" => Ok(Self::Ephemeral),
            "sentinel" => Ok(Self::Sentinel),
            "release" => Ok(Self::Release),
            _ => Err(format!(
                "`{text}` is no trust tier: local, ephemeral, sentinel or release"
            )),
        }
    }
}

/// A verify domain: a native test's host and compiler, or an external
/// tool's name and version. Any tool name is accepted; a new prover needs
/// no compiler change.
#[derive(Clone, Debug, Deserialize, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize)]
pub enum Domain {
    Host {
        triple: String,
        compiler: ContentHash,
    },
    Tool {
        name: String,
        version: u32,
    },
}

impl Domain {
    /// The domain of a native test built by `compiler` on this host.
    pub fn host(compiler: CompilerIdentity) -> Self {
        Self::Host {
            triple: crate::host::HOST_TARGET.triple().to_owned(),
            compiler: compiler.0,
        }
    }

    /// The name a `verdict_epochs` entry gives the domain's epoch under:
    /// `host` for every host domain, else the tool's tag.
    pub fn epoch_name(&self) -> String {
        match self {
            Self::Host { .. } => "host".to_owned(),
            Self::Tool { .. } => self.to_string(),
        }
    }

    fn word(text: &str) -> bool {
        !text.is_empty()
            && text
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"._-".contains(&b))
    }

    pub fn valid(&self) -> bool {
        match self {
            Self::Host { triple, .. } => Self::word(triple),
            Self::Tool { name, .. } => Self::word(name),
        }
    }
}

impl fmt::Display for Domain {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Host { triple, compiler } => write!(f, "host:{triple}:{compiler}"),
            Self::Tool { name, version } => write!(f, "tool:{name}-v{version}"),
        }
    }
}

impl std::str::FromStr for Domain {
    type Err = String;

    /// `host:<triple>:<compiler>` or `tool:<name>-v<N>`, the name and
    /// triple lowercase letters, digits, `.`, `_` and `-`.
    fn from_str(text: &str) -> Result<Self, String> {
        let bad = || {
            format!("`{text}` is no verify domain: host:<triple>:<compiler> or tool:<name>-v<N>")
        };
        if let Some(rest) = text.strip_prefix("tool:") {
            let (name, version) = rest.rsplit_once("-v").ok_or_else(bad)?;
            let digits = !version.is_empty()
                && version.bytes().all(|b| b.is_ascii_digit())
                && !(version.len() > 1 && version.starts_with('0'));
            let version = version.parse().ok().filter(|_| digits).ok_or_else(bad)?;
            return Self::word(name)
                .then(|| Self::Tool {
                    name: name.to_owned(),
                    version,
                })
                .ok_or_else(bad);
        }
        let rest = text.strip_prefix("host:").ok_or_else(bad)?;
        let (triple, compiler) = rest.rsplit_once(':').ok_or_else(bad)?;
        let compiler = super::public_key(compiler).map_err(|_| bad())?;
        Self::word(triple)
            .then(|| Self::Host {
                triple: triple.to_owned(),
                compiler: ContentHash(compiler),
            })
            .ok_or_else(bad)
    }
}

/// What a verdict certifies. Strictly positive: an unexpected failure, a
/// timeout, an infrastructure fault, a flaky or incomplete run and a search
/// that did not close have no outcome, so they never yield a record. No
/// outcome names a tool.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub enum Outcome {
    /// A test exited 0 with complete observations.
    Passed,
    /// A search closed over its whole state space.
    Exhaustive {
        states: u64,
        edges: u64,
        depth: u32,
        witnesses: BTreeMap<String, u64>,
    },
    /// A proof checked, resting on exactly these axioms.
    Proved { axioms: BTreeSet<String> },
    /// A check expected to fail failed with this label.
    RefutedExpected { label: String, depth: Option<u32> },
    /// A seed range passed: evidence, never a proof.
    Sampled {
        seeds_lo: u64,
        seeds_hi: u64,
        law: ContentHash,
    },
}

impl Outcome {
    pub fn valid(&self) -> bool {
        match self {
            Self::Passed | Self::Exhaustive { .. } | Self::Proved { .. } => true,
            Self::RefutedExpected { label, .. } => !label.is_empty(),
            Self::Sampled {
                seeds_lo, seeds_hi, ..
            } => seeds_lo <= seeds_hi,
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Record {
    schema: u32,
    pub key: ContentHash,
    /// The digest of the comparable inputs the key was derived from,
    /// before the seed and the epoch.
    pub config: ContentHash,
    pub domain: Domain,
    pub tier: Tier,
    pub epoch: u64,
    pub basis: Basis,
    pub outcome: Outcome,
    pub metrics: Metrics,
    pub evidence: Evidence,
}

const SCHEMA: u32 = 3;

impl Record {
    /// A pass this host recorded: tier `Local`, resting on `basis`.
    #[expect(clippy::too_many_arguments, reason = "one per signed field")]
    pub fn new(
        key: ContentHash,
        config: ContentHash,
        domain: Domain,
        epoch: u64,
        basis: Basis,
        outcome: Outcome,
        metrics: Metrics,
        evidence: Evidence,
    ) -> Self {
        Self {
            schema: SCHEMA,
            key,
            config,
            domain,
            tier: Tier::Local,
            epoch,
            basis,
            outcome,
            metrics,
            evidence,
        }
    }

    pub fn parse(bytes: &[u8]) -> Option<Self> {
        let record = crate::decode::<Self>(bytes)?;
        if record.schema != SCHEMA || !record.domain.valid() || !record.outcome.valid() {
            return None;
        }
        (crate::encode(&record).ok().as_deref() == Some(bytes)).then_some(record)
    }

    /// The record as `tester` uploads it at `tier`: it rests on that
    /// tester, and on no tester it does not seal for.
    pub(super) fn sealed_by(mut self, tester: ContentHash, tier: Tier) -> Self {
        self.tier = tier;
        self.basis.testers = BTreeSet::from([tester]);
        self
    }
}

/// The key a verdict of `domain` is kept under: the tool's own `key`
/// folded with the domain and its epoch, so a bumped epoch misses every
/// record of the domain at once.
pub fn key(domain: &Domain, key: ContentHash, epoch: u64) -> ContentHash {
    ContentHash::of_parts(
        "hirsel.verdict-key.v1",
        [
            domain.to_string().as_bytes(),
            &key.0[..],
            &epoch.to_le_bytes()[..],
        ],
    )
}

pub(super) fn origin(tester: ContentHash) -> ContentHash {
    ContentHash::of_parts("hirsel.depot-tester-origin.v1", [tester.0.as_slice()])
}

/// Whether `record` found under `tester`'s namespace for `key` meets `remote`'s
/// tier and trust policy. Checked before fetching blobs or persisting so an
/// untrusted or lower-tier verdict never pollutes the local store.
pub(super) fn admitted(
    remote: &Remote,
    tester: &super::Builder,
    key: ContentHash,
    record: &Record,
) -> bool {
    record.key == key
        && record.basis.testers.contains(&tester.id)
        && record.tier > Tier::Local
        && record.tier >= remote.tier
        && trusts(Some(remote), &record.basis, record.tier)
}

/// One admitted remote verdict: its signing tester, the verified record, and
/// any evidence blobs fetched in memory without writing to disk.
#[derive(Clone, Debug)]
pub struct ReceivedVerdict {
    pub origin: ContentHash,
    pub record: Record,
    pub blobs: BTreeMap<ContentHash, Vec<u8>>,
}

impl Remote {
    /// The listed testers' records under `key` this session may count:
    /// each sealed by the tester it was found under, at a tier the tester is
    /// still listed at and that is at least this session's own, and not in
    /// remote dispute for that tester (`disputed`).
    pub fn verdicts(
        &self,
        store: Option<&Store>,
        key: ContentHash,
        fetch: bool,
        persist: bool,
        disputed: impl Fn(ContentHash) -> bool,
    ) -> io::Result<Vec<ReceivedVerdict>> {
        let mut records = Vec::new();
        for tester in &self.testers {
            if disputed(tester.id) {
                continue;
            }
            let cached = match store {
                Some(store) => {
                    let origin = store.clone().origin(origin(tester.id));
                    origin
                        .get_current_bounded(key, self.policy.record_bytes)?
                        .as_deref()
                        .and_then(Record::parse)
                        .filter(|record| admitted(self, tester, key, record))
                        .filter(|record| {
                            record
                                .evidence
                                .names()
                                .into_iter()
                                .all(|name| store.has_blob(name).unwrap_or(false))
                        })
                }
                None => None,
            };
            if let Some(record) = cached {
                records.push(ReceivedVerdict {
                    origin: tester.id,
                    record,
                    blobs: BTreeMap::new(),
                });
                continue;
            }
            if fetch
                && let Some((record, blobs)) = self.depot()?.verdict(
                    self,
                    store,
                    tester,
                    key,
                    persist && self.persist_cache,
                )?
            {
                records.push(ReceivedVerdict {
                    origin: tester.id,
                    record,
                    blobs,
                });
            }
        }
        Ok(records)
    }

    pub fn offer_verdict(&self, store: &Store, key: ContentHash) {
        self.offer(Kind::TestVerdict, store, key);
    }

    /// The epoch this session's `verdict_epochs` gives `domain`, else 0.
    pub fn epoch(&self, domain: &Domain) -> u64 {
        let name = domain.epoch_name();
        self.epochs.get(&name).copied().unwrap_or(0)
    }
}
