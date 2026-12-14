use super::{LawReport, RunCoverage};
use hirsel_core_driver::Store;
use hirsel_core_driver::remote::{
    Basis, Remote, trusts,
    verdict::{Blob, Domain, Evidence, Metrics, Outcome, Record},
};
use hirsel_core_ids::ContentHash;
use serde::{Deserialize, Serialize};
use std::io::Write;
use std::sync::Arc;
use std::{
    fs::{self, DirBuilder, File},
    io,
    os::unix::{
        fs::{DirBuilderExt, MetadataExt, OpenOptionsExt},
        process::ExitStatusExt,
    },
    path::{Path, PathBuf},
    process::{ExitStatus, Output},
    time::Duration,
};

const FAILURE_SCHEMA: u32 = 6;
const PROXY_SCHEMA: u32 = 1;
const EVIDENCE_LIMIT: u64 = 256 * 1024 * 1024;
const SNAPSHOT_LEVEL: i32 = 3;

type Observed = (Output, LawReport, RunCoverage);
pub(super) type Pass = (Output, LawReport, RunCoverage, Duration);

#[derive(Debug)]
pub(super) enum Miss {
    Cold,
    Damaged,
    MissingEvidence,
    Disputed,
}

impl Miss {
    pub(super) fn reason(&self) -> &'static str {
        match self {
            Self::Cold => "no pass record",
            Self::Damaged => "damaged or inaccessible pass evidence",
            Self::MissingEvidence => "missing pass evidence",
            Self::Disputed => "disputed pass",
        }
    }
}

#[derive(Debug, Deserialize, Serialize)]
pub struct Recorded {
    pub tester: Option<ContentHash>,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

#[derive(Clone, Debug)]
pub(super) struct Claim {
    pub config: ContentHash,
    pub domain: Domain,
    pub epoch: u64,
}

#[cfg(test)]
impl Claim {
    pub(super) fn of_law() -> Self {
        Self {
            config: ContentHash::of_bytes(b"a law's comparable inputs"),
            domain: Domain::Tool {
                name: "law".into(),
                version: 1,
            },
            epoch: 0,
        }
    }
}

#[derive(Deserialize, Serialize)]
struct Failures {
    schema: u32,
    scope: ContentHash,
    failed: Vec<(String, Option<u64>)>,
}

#[derive(Deserialize, Serialize)]
struct Proxy {
    schema: u32,
    inputs: ContentHash,
    portable: bool,
}

#[derive(Clone)]
pub struct TestCache {
    root: PathBuf,
    store: Store,
    pub(super) attempt: bool,
    pub(super) collection: Option<super::candidate::Collection>,
    remote: Option<Arc<Remote>>,
    portable: bool,
    read_only: bool,
    write: bool,
    local_store: bool,
}

impl TestCache {
    pub fn open(root: &Path) -> Option<Self> {
        let cache = Self::at(root)?;
        if !private_directory(&cache.root) {
            let parent = cache.root.parent()?;
            fs::create_dir_all(parent).ok()?;
            match DirBuilder::new().mode(0o700).create(&cache.root) {
                Ok(()) => {}
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                Err(_) => return None,
            }
        }
        private_directory(&cache.root).then_some(cache)
    }

    pub fn for_attempt(mut self, collection: Option<super::candidate::Collection>) -> Self {
        self.collection = collection;
        self.attempt = true;
        self
    }

    pub fn read_only(root: &Path) -> Option<Self> {
        let cache = Self::at(root)?;
        private_directory(&cache.root).then_some(Self {
            read_only: true,
            ..cache
        })
    }

    pub fn open_without_writes(root: &Path) -> Option<Self> {
        let mut cache = Self::at(root)?;
        cache.write = false;
        cache.local_store = private_directory(&cache.root);
        Some(cache)
    }

    fn at(root: &Path) -> Option<Self> {
        let root = std::path::absolute(root).ok()?;
        Some(Self {
            store: Store::flat_reader(&root),
            remote: None,
            portable: false,
            read_only: false,
            write: true,
            local_store: true,
            root,
            attempt: false,
            collection: None,
        })
    }

    pub fn without_writes(self) -> Self {
        Self {
            write: false,
            ..self
        }
    }

    pub fn for_request(
        mut self,
        options: &hirsel_core_driver::native::NativeOptions,
        debug: bool,
    ) -> Self {
        self.remote = options.remote.clone();
        self.portable = !debug
            && options.coverage.is_none()
            && options.test_sweep.is_none()
            && matches!(options.link, hirsel_core_driver::native::Link::Installed(_));
        self
    }

    pub(super) fn configured(&self, remote: Option<Arc<Remote>>, portable: bool) -> Self {
        Self {
            remote,
            portable: self.portable && portable,
            ..self.clone()
        }
    }

    pub(super) fn root(&self) -> &Path {
        &self.root
    }

    pub(super) fn save_snapshot(&self, digest: ContentHash, bytes: &[u8]) -> io::Result<()> {
        if !self.write || !self.local_store || bytes.len() as u64 > EVIDENCE_LIMIT {
            return Ok(());
        }
        let frame = hirsel_zstd::encode(bytes, SNAPSHOT_LEVEL)?;
        if frame.len() as u64 > EVIDENCE_LIMIT {
            return Ok(());
        }
        if self.snapshot(digest).as_deref() != Some(bytes) {
            self.store.put_keyed(digest, &frame)?;
        }
        Ok(())
    }

    pub(super) fn snapshot(&self, digest: ContentHash) -> Option<Vec<u8>> {
        if !self.local_store {
            return None;
        }
        let frame = self.store.get_bounded(digest, EVIDENCE_LIMIT).ok()??;
        hirsel_zstd::decode_bounded(&frame, EVIDENCE_LIMIT as usize).ok()
    }

    fn failures_key(scope: &Path) -> ContentHash {
        use std::os::unix::ffi::OsStrExt;
        ContentHash::of_parts("hirsel.test-failures.v1", [scope.as_os_str().as_bytes()])
    }

    pub fn failures(&self, scope: &Path) -> Vec<(String, Option<u64>)> {
        if !self.local_store {
            return Vec::new();
        }
        let key = Self::failures_key(scope);
        self.store
            .get_current_bounded(key, EVIDENCE_LIMIT)
            .ok()
            .flatten()
            .and_then(|bytes| hirsel_core_driver::decode::<Failures>(&bytes))
            .filter(|record| record.schema == FAILURE_SCHEMA && record.scope == key)
            .map_or_else(Vec::new, |record| record.failed)
    }

    pub fn record_result_rows(&self, scope: &Path, rows: &[serde_json::Value]) -> io::Result<()> {
        let ran = rows
            .iter()
            .filter(|row| {
                row["refusal"] != true && row["not_run"] != true && row["source"] != "cached"
            })
            .filter_map(|row| {
                Some((
                    row["definition"].as_str()?,
                    row["seed"].as_u64(),
                    row["passed"].as_bool()?,
                ))
            });
        let mut names = std::collections::BTreeSet::new();
        let mut failed = Vec::new();
        for (name, seed, passed) in ran {
            names.insert(name.to_owned());
            if !passed {
                failed.push((name.to_owned(), seed));
            }
        }
        self.record_failures(scope, &names, failed)
    }

    pub(super) fn record_failures(
        &self,
        scope: &Path,
        ran: &std::collections::BTreeSet<String>,
        failed: Vec<(String, Option<u64>)>,
    ) -> io::Result<()> {
        if !self.write || !self.local_store || self.read_only || ran.is_empty() {
            return Ok(());
        }
        let key = Self::failures_key(scope);
        let mut record = self.failures(scope);
        record.retain(|(test, _)| !ran.contains(test));
        record.extend(failed);
        let mut distinct = std::collections::BTreeSet::new();
        record.retain(|row| distinct.insert(row.clone()));
        self.store.put_mutable(
            key,
            &hirsel_core_driver::encode(&Failures {
                schema: FAILURE_SCHEMA,
                scope: key,
                failed: record,
            })?,
        )
    }

    pub(super) fn proxy(&self, key: ContentHash) -> Option<(ContentHash, bool)> {
        if !self.local_store {
            return None;
        }
        let bytes = self.store.get_current_bounded(key, 256).ok()??;
        let entry: Proxy = hirsel_core_driver::decode(&bytes)?;
        (entry.schema == PROXY_SCHEMA).then_some((entry.inputs, entry.portable))
    }

    pub(super) fn record_proxy(&self, key: ContentHash, inputs: ContentHash, portable: bool) {
        if !self.write || !self.local_store || self.read_only {
            return;
        }
        let Ok(bytes) = hirsel_core_driver::encode(&Proxy {
            schema: PROXY_SCHEMA,
            inputs,
            portable,
        }) else {
            return;
        };
        let _ = self.store.put_mutable(key, &bytes);
    }

    fn matches_claim(record: &Record, key: ContentHash, claim: &Claim) -> bool {
        record.key == key
            && record.outcome == Outcome::Passed
            && record.domain == claim.domain
            && record.epoch == claim.epoch
            && record.config == claim.config
    }

    fn inspect_candidates(
        &self,
        key: ContentHash,
        claim: &Claim,
    ) -> Result<
        (
            Vec<(
                Option<ContentHash>,
                Record,
                std::collections::BTreeMap<ContentHash, Vec<u8>>,
            )>,
            bool,
        ),
        Miss,
    > {
        if self.disputed(key) {
            return Err(Miss::Disputed);
        }
        let mut records = Vec::new();
        if self.local_store
            && let Some(record) = self
                .store
                .get_current_bounded(key, EVIDENCE_LIMIT)
                .map_err(|_| Miss::Damaged)?
                .as_deref()
                .and_then(Record::parse)
            && Self::matches_claim(&record, key, claim)
            && trusts(self.remote.as_deref(), &record.basis, record.tier)
        {
            records.push((None, record, std::collections::BTreeMap::new()));
        }
        let mut remote_damaged = false;
        if self.portable
            && let Some(remote) = &self.remote
        {
            let disputed = |tester| {
                self.local_store
                    && self
                        .remote_dispute(tester, key)
                        .try_exists()
                        .unwrap_or(true)
            };
            let local = self.local_store.then_some(&self.store);
            let persist = self.write && self.local_store;
            match remote.verdicts(local, key, !self.read_only, persist, disputed) {
                Ok(received) => {
                    records.extend(
                        received
                            .into_iter()
                            .filter(|item| Self::matches_claim(&item.record, key, claim))
                            .map(|item| (Some(item.origin), item.record, item.blobs)),
                    );
                }
                Err(_) => remote_damaged = true,
            }
        }
        Ok((records, remote_damaged))
    }

    fn load_blob(
        &self,
        blob: Blob,
        mem: &std::collections::BTreeMap<ContentHash, Vec<u8>>,
    ) -> Result<Vec<u8>, Miss> {
        if blob.len > EVIDENCE_LIMIT {
            return Err(Miss::Damaged);
        }
        if blob.len == 0 {
            return Ok(Vec::new());
        }
        if let Some(bytes) = mem.get(&blob.hash) {
            return (Blob::of(bytes) == blob)
                .then(|| bytes.clone())
                .ok_or(Miss::Damaged);
        }
        if !self.local_store {
            return Err(Miss::MissingEvidence);
        }
        blob.load(&self.store)
            .map_err(|_| Miss::Damaged)?
            .ok_or(Miss::MissingEvidence)
    }

    fn pass(
        &self,
        evidence: Evidence,
        mem: &std::collections::BTreeMap<ContentHash, Vec<u8>>,
        observe: bool,
        coverage: bool,
    ) -> Result<Observed, Miss> {
        let laws = hirsel_core_driver::decode(&self.load_blob(evidence.laws, mem)?)
            .ok_or(Miss::Damaged)?;
        let profile = hirsel_core_driver::decode(&self.load_blob(evidence.coverage, mem)?)
            .ok_or(Miss::Damaged)?;
        if !matches!(
            (&laws, observe),
            (LawReport::Off, false) | (LawReport::Observed(_), true)
        ) || !matches!(
            (&profile, coverage),
            (RunCoverage::Off, false) | (RunCoverage::Observed(_), true)
        ) {
            return Err(Miss::MissingEvidence);
        }
        Ok((
            Output {
                status: ExitStatus::from_raw(0),
                stdout: self.load_blob(evidence.stdout, mem)?,
                stderr: self.load_blob(evidence.stderr, mem)?,
            },
            laws,
            profile,
        ))
    }

    fn dispute_path(&self, key: ContentHash) -> PathBuf {
        self.root.join("disputes").join(key.to_string())
    }

    fn remote_dispute(&self, tester: ContentHash, key: ContentHash) -> PathBuf {
        let remote = self.root.join("disputes").join("remote");
        remote.join(tester.to_string()).join(key.to_string())
    }

    pub(super) fn disputed(&self, key: ContentHash) -> bool {
        self.local_store && self.dispute_path(key).try_exists().unwrap_or(true)
    }

    pub(super) fn get(
        &self,
        key: ContentHash,
        claim: &Claim,
        observe: bool,
        coverage: bool,
    ) -> Option<Pass> {
        self.lookup(key, claim, observe, coverage).ok()
    }

    pub(super) fn lookup(
        &self,
        key: ContentHash,
        claim: &Claim,
        observe: bool,
        coverage: bool,
    ) -> Result<Pass, Miss> {
        let _timing = hirsel_meter::law_report::span("pass_cache");
        let (candidates, remote_damaged) = self.inspect_candidates(key, claim)?;
        if remote_damaged {
            return Err(Miss::Damaged);
        }
        let mut found: Option<(Outcome, Evidence, Pass)> = None;
        let mut miss = Miss::Cold;
        for (_, record, mem) in candidates {
            if record.outcome != Outcome::Passed {
                continue;
            }
            if found.as_ref().is_some_and(|(outcome, evidence, _)| {
                *outcome == record.outcome && *evidence == record.evidence
            }) {
                continue;
            }
            match self.pass(record.evidence, &mem, observe, coverage) {
                Ok((output, laws, profile)) if found.is_none() => {
                    let wall = Duration::from_millis(record.metrics.original_wall_ms);
                    found = Some((
                        record.outcome,
                        record.evidence,
                        (output, laws, profile, wall),
                    ));
                }
                Ok(_) => return Err(Miss::Disputed),
                Err(reason) => miss = reason,
            }
        }
        found.map(|(_, _, pass)| pass).ok_or(miss)
    }

    pub(super) fn serve(
        &self,
        key: ContentHash,
        claim: Claim,
        rerun: bool,
        observe: bool,
        coverage: bool,
    ) -> Result<Pass, Option<Execution>> {
        let lookup = || {
            (!rerun)
                .then(|| self.get(key, &claim, observe, coverage))
                .flatten()
        };
        if let Some(pass) = lookup() {
            return Ok(pass);
        }
        let execution = self.begin(key, claim.clone()).ok();
        execution.is_some().then(lookup).flatten().ok_or(execution)
    }

    pub(super) fn begin(&self, key: ContentHash, claim: Claim) -> io::Result<Execution> {
        let lock = match self.write {
            true => {
                let locks = self.root.join("locks");
                fs::create_dir_all(&locks)?;
                let path = locks.join(key.to_string());
                loop {
                    let lock = File::options()
                        .write(true)
                        .create(true)
                        .truncate(false)
                        .mode(0o600)
                        .open(&path)?;
                    lock.lock()?;
                    let held = lock.metadata()?;
                    match fs::symlink_metadata(&path) {
                        Ok(named) if (named.dev(), named.ino()) == (held.dev(), held.ino()) => {
                            lock.set_modified(std::time::SystemTime::now())?;
                            break Some(lock);
                        }
                        Ok(_) => {}
                        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                        Err(error) => return Err(error),
                    }
                }
            }
            false => None,
        };
        Ok(Execution {
            cache: self.clone(),
            key,
            claim,
            basis: Basis::default(),
            candidate: None,
            _lock: lock,
        })
    }
}

fn private_directory(path: &Path) -> bool {
    // SAFETY: geteuid has no arguments or preconditions.
    let uid = unsafe { libc::geteuid() };
    fs::symlink_metadata(path)
        .is_ok_and(|meta| meta.is_dir() && meta.uid() == uid && meta.mode() & 0o077 == 0)
}

pub(super) struct Execution {
    cache: TestCache,
    key: ContentHash,
    claim: Claim,
    pub(super) basis: Basis,
    candidate: Option<ContentHash>,
    _lock: Option<File>,
}

impl Execution {
    pub(super) fn collect_candidate(&mut self, test: &hirsel_core_ids::DefPath, seed: Option<u64>) {
        if self.cache.attempt && self.cache.portable && self.cache.collection.is_some() {
            self.candidate = Some(super::candidate::name(&test.to_string(), seed));
        }
    }

    pub(super) fn publish(self, outcome: &mut super::TestOutcome, laws: bool) -> io::Result<()> {
        let complete = !outcome.incomplete()
            && matches!(
                (&outcome.laws, laws),
                (LawReport::Off, false) | (LawReport::Observed(_), true)
            )
            && !matches!(outcome.coverage, RunCoverage::Unobserved(_));
        outcome.recorded = self.finish(
            &outcome.output,
            outcome.timed_out,
            &outcome.laws,
            &outcome.coverage,
            complete,
            outcome.wall_time,
        )?;
        Ok(())
    }

    pub(super) fn finish(
        &self,
        output: &Output,
        timed_out: bool,
        laws: &LawReport,
        profile: &RunCoverage,
        complete: bool,
        wall: Duration,
    ) -> io::Result<Option<Recorded>> {
        if timed_out || !complete || self.cache.disputed(self.key) {
            return Ok(None);
        }
        let encoded_laws = hirsel_core_driver::encode(laws)?;
        let encoded_profile = hirsel_core_driver::encode(profile)?;
        let observations = [
            &output.stdout,
            &output.stderr,
            &encoded_laws,
            &encoded_profile,
        ];
        let [stdout, stderr, law_blob, coverage] = observations.map(|bytes| Blob::of(bytes));
        let evidence = Evidence {
            stdout,
            stderr,
            laws: law_blob,
            coverage,
        };
        let observed = matches!(laws, LawReport::Observed(_));
        let covered = matches!(profile, RunCoverage::Observed(_));
        let (candidates, inspect_failed) =
            match self.cache.inspect_candidates(self.key, &self.claim) {
                Ok(pair) => pair,
                Err(Miss::Disputed) => return Ok(None),
                Err(_) => (Vec::new(), true),
            };
        for (origin, record, mem) in candidates {
            if output.status.success()
                && record.outcome == Outcome::Passed
                && record.evidence == evidence
            {
                continue;
            }
            let Ok((old, old_laws, old_profile)) =
                self.cache.pass(record.evidence, &mem, observed, covered)
            else {
                continue;
            };
            let recorded = Recorded {
                tester: origin,
                stdout: old.stdout.clone(),
                stderr: old.stderr.clone(),
            };
            if !self.cache.write {
                return Ok(Some(recorded));
            }
            let path = match origin {
                Some(tester) => self.cache.remote_dispute(tester, self.key),
                None => self.cache.dispute_path(self.key),
            };
            let dir = path.parent().unwrap();
            fs::create_dir_all(dir)?;
            // Retain both complete observations outside pack collection. An
            // atomic rename makes the evidence and the local veto visible together.
            let bytes = hirsel_core_driver::encode(&(
                origin,
                record,
                &old.stdout,
                &old.stderr,
                old_laws,
                old_profile,
                &self.basis,
                output.status.into_raw(),
                observations,
            ))?;
            let mut file = tempfile::NamedTempFile::new_in(dir)?;
            file.write_all(&bytes)?;
            file.as_file().sync_all()?;
            #[expect(
                clippy::disallowed_methods,
                reason = "durable publish by hand: the record is synced above and its directory below"
            )]
            file.persist(&path)?;
            File::open(dir)?.sync_all()?;
            return Ok(Some(recorded));
        }
        if inspect_failed
            || !output.status.success()
            || observations.iter().any(|b| b.len() as u64 > EVIDENCE_LIMIT)
        {
            return Ok(None);
        }
        let metrics = Metrics {
            original_wall_ms: u64::try_from(wall.as_millis()).unwrap_or(u64::MAX),
        };
        let Claim {
            config,
            domain,
            epoch,
        } = self.claim.clone();
        let record = Record::new(
            self.key,
            config,
            domain,
            epoch,
            self.basis.clone(),
            Outcome::Passed,
            metrics,
            evidence,
        );
        // `--test-outputs` still collects the pass; only the cache and the
        // remote are left untouched under `--no-cache-write`.
        if self.cache.write {
            for bytes in observations {
                Blob::save(bytes, &self.cache.store)?;
            }
            self.cache
                .store
                .put_mutable(self.key, &hirsel_core_driver::encode(&record)?)?;
            self.cache.store.commit()?;
        }
        if let (Some(name), Some(collection)) = (self.candidate, &self.cache.collection) {
            collection.write(name, &record, observations)?;
        }
        if self.cache.write
            && self.cache.portable
            && let Some(remote) = &self.cache.remote
        {
            remote.offer_verdict(&self.cache.store, self.key);
        }
        Ok(None)
    }
}

#[cfg(test)]
mod snapshot_laws {
    use super::*;

    #[test]
    fn a_snapshot_frame_recording_past_the_evidence_limit_is_a_miss() {
        let dir = tempfile::tempdir().unwrap();
        let cache = TestCache::open(&dir.path().join("passes")).unwrap();
        let digest = ContentHash([3; 32]);
        cache
            .store
            .put_keyed(digest, &hirsel_zstd::forged_frame(1 << 40))
            .unwrap();
        assert_eq!(cache.snapshot(digest), None);
        cache.save_snapshot(digest, b"snapshot").unwrap();
        assert_eq!(cache.snapshot(digest).as_deref(), Some(&b"snapshot"[..]));
    }

    #[test]
    fn lookup_rejects_non_passed_and_mismatched_claim_verdicts() {
        let dir = tempfile::tempdir().unwrap();
        let cache = TestCache::open(&dir.path().join("passes")).unwrap();
        let stdout = Blob::save(b"ok\n", &cache.store).unwrap();
        let stderr = Blob::save(b"", &cache.store).unwrap();
        let laws = Blob::save(
            &hirsel_core_driver::encode(&LawReport::Off).unwrap(),
            &cache.store,
        )
        .unwrap();
        let coverage = Blob::save(
            &hirsel_core_driver::encode(&RunCoverage::Off).unwrap(),
            &cache.store,
        )
        .unwrap();
        let evidence = Evidence {
            stdout,
            stderr,
            laws,
            coverage,
        };
        let expected = Claim::of_law();
        let cases = [
            (
                "sampled",
                expected.clone(),
                Outcome::Sampled {
                    seeds_lo: 0,
                    seeds_hi: 1,
                    law: ContentHash::of_bytes(b"law"),
                },
            ),
            (
                "refuted",
                expected.clone(),
                Outcome::RefutedExpected {
                    label: "mutant-1".into(),
                    depth: None,
                },
            ),
            (
                "proved",
                expected.clone(),
                Outcome::Proved {
                    axioms: Default::default(),
                },
            ),
            (
                "wrong-domain",
                Claim {
                    domain: Domain::Tool {
                        name: "other".into(),
                        version: 1,
                    },
                    ..expected.clone()
                },
                Outcome::Passed,
            ),
            (
                "wrong-epoch",
                Claim {
                    epoch: 7,
                    ..expected.clone()
                },
                Outcome::Passed,
            ),
            (
                "wrong-config",
                Claim {
                    config: ContentHash::of_bytes(b"different comparable inputs"),
                    ..expected.clone()
                },
                Outcome::Passed,
            ),
        ];
        for (tag, claim, outcome) in cases {
            let key = ContentHash::of_bytes(tag.as_bytes());
            let record = Record::new(
                key,
                claim.config,
                claim.domain,
                claim.epoch,
                Basis::default(),
                outcome,
                Metrics::default(),
                evidence,
            );
            cache
                .store
                .put_mutable(key, &hirsel_core_driver::encode(&record).unwrap())
                .unwrap();
            cache.store.commit().unwrap();
            assert!(
                cache.lookup(key, &expected, false, false).is_err(),
                "{tag} verdict was served as a native test pass"
            );
        }
        let key = ContentHash::of_bytes(b"matching-pass");
        let valid = Record::new(
            key,
            expected.config,
            expected.domain.clone(),
            expected.epoch,
            Basis::default(),
            Outcome::Passed,
            Metrics::default(),
            evidence,
        );
        cache
            .store
            .put_mutable(key, &hirsel_core_driver::encode(&valid).unwrap())
            .unwrap();
        cache.store.commit().unwrap();
        let (out, ..) = cache.lookup(key, &expected, false, false).unwrap();
        assert_eq!(out.stdout, b"ok\n");
    }
}
