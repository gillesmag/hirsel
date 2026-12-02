use super::{LawReport, RunCoverage};
use hirsel_core_driver::Store;
use hirsel_core_ids::ContentHash;
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, DirBuilder, File},
    io,
    os::unix::{
        fs::{DirBuilderExt, MetadataExt, OpenOptionsExt},
        process::ExitStatusExt,
    },
    path::{Path, PathBuf},
    process::{ExitStatus, Output},
};

const SCHEMA: u32 = 6;
const RECORD_LIMIT: u64 = 4096;
const EVIDENCE_LIMIT: u64 = 256 * 1024 * 1024;
/// The Zstandard level a test snapshot is stored at.
const SNAPSHOT_LEVEL: i32 = 3;

type Pass = (Output, LawReport, RunCoverage);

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

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
struct Blob {
    hash: ContentHash,
    len: u64,
}

impl Blob {
    fn of(bytes: &[u8]) -> Self {
        Self {
            hash: ContentHash::of_parts("hirsel.test-evidence.v1", [bytes]),
            len: bytes.len() as u64,
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub(super) struct Evidence {
    stdout: Blob,
    stderr: Blob,
    laws: Blob,
    coverage: Blob,
}

#[derive(Debug, Deserialize, Serialize)]
enum Verdict {
    Pass(Evidence),
    Disputed,
}

/// The outputs of the recorded pass a run contradicted (cli.md, "Test failures").
#[derive(Debug, Deserialize, Serialize)]
pub struct Recorded {
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

/// The test instances whose last run in one package directory failed.
#[derive(Deserialize, Serialize)]
struct Failures {
    schema: u32,
    scope: ContentHash,
    failed: Vec<(String, Option<u64>)>,
}

#[derive(Deserialize, Serialize)]
struct Record {
    schema: u32,
    key: ContentHash,
    verdict: Verdict,
}

/// Passes of determined tests in a single account's execution domain (PROG-4).
pub struct TestCache {
    root: PathBuf,
    store: Store,
    pub(super) attempt: bool,
}

impl TestCache {
    /// A cache that cannot be opened leaves every test to execute.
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

    /// Keep all tapes until the owner of the private cache transfers them.
    pub fn for_attempt(mut self) -> Self {
        self.attempt = true;
        self
    }

    /// Explanation may consult an existing store without creating one.
    pub fn read_only(root: &Path) -> Option<Self> {
        let cache = Self::at(root)?;
        private_directory(&cache.root).then_some(cache)
    }

    fn at(root: &Path) -> Option<Self> {
        let root = std::path::absolute(root).ok()?;
        Some(Self {
            store: Store::flat_reader(&root),
            root,
            attempt: false,
        })
    }

    pub(super) fn root(&self) -> &Path {
        &self.root
    }

    /// Store a snapshot's canonical `bytes` under `digest`, as one
    /// Zstandard frame that records its content size.
    pub(super) fn save_snapshot(&self, digest: ContentHash, bytes: &[u8]) -> io::Result<()> {
        let mut frame = Vec::with_capacity(zstd_safe::compress_bound(bytes.len()));
        zstd_safe::compress(&mut frame, bytes, SNAPSHOT_LEVEL)
            .map_err(|code| io::Error::other(zstd_safe::get_error_name(code)))?;
        if frame.len() as u64 > EVIDENCE_LIMIT {
            return Ok(());
        }
        if self.snapshot(digest).as_deref() != Some(bytes) {
            self.store.put_keyed(digest, &frame)?;
        }
        Ok(())
    }

    /// The canonical bytes of the snapshot stored under `digest`.
    pub(super) fn snapshot(&self, digest: ContentHash) -> Option<Vec<u8>> {
        let frame = self.store.get_bounded(digest, EVIDENCE_LIMIT).ok()??;
        let size = zstd_safe::get_frame_content_size(&frame).ok()??;
        let mut bytes = Vec::with_capacity(usize::try_from(size).ok()?);
        zstd_safe::decompress(&mut bytes, &frame).ok()?;
        (bytes.len() as u64 == size).then_some(bytes)
    }

    fn failures_key(scope: &Path) -> ContentHash {
        use std::os::unix::ffi::OsStrExt;
        ContentHash::of_parts("hirsel.test-failures.v1", [scope.as_os_str().as_bytes()])
    }

    /// The test instances (definition and seed) whose last run under the
    /// package directory `scope` failed, in the order they were reported.
    pub fn failures(&self, scope: &Path) -> Vec<(String, Option<u64>)> {
        let key = Self::failures_key(scope);
        self.store
            .get_bounded(key, EVIDENCE_LIMIT)
            .ok()
            .flatten()
            .and_then(|bytes| hirsel_core_driver::decode::<Failures>(&bytes))
            .filter(|record| record.schema == SCHEMA && record.scope == key)
            .map_or_else(Vec::new, |record| record.failed)
    }

    /// Update a package's failed selection from a complete test report.
    pub fn record_result_rows(&self, scope: &Path, rows: &[serde_json::Value]) -> io::Result<()> {
        let ran = rows
            .iter()
            .filter(|row| row["refusal"] != true && row["not_run"] != true)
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

    /// Replace the record of every test that `ran` under `scope` with the
    /// instances of them that `failed`; other tests keep their record.
    pub(super) fn record_failures(
        &self,
        scope: &Path,
        ran: &std::collections::BTreeSet<String>,
        failed: Vec<(String, Option<u64>)>,
    ) -> io::Result<()> {
        let key = Self::failures_key(scope);
        let mut record = self.failures(scope);
        record.retain(|(test, _)| !ran.contains(test));
        record.extend(failed);
        self.store.put_keyed(
            key,
            &hirsel_core_driver::encode(&Failures {
                schema: SCHEMA,
                scope: key,
                failed: record,
            })?,
        )
    }

    fn record(&self, key: ContentHash) -> Result<Verdict, Miss> {
        let bytes = self
            .store
            .get_current_bounded(key, RECORD_LIMIT)
            .map_err(|_| Miss::Damaged)?
            .ok_or(Miss::Cold)?;
        let record: Record = hirsel_core_driver::decode(&bytes).ok_or(Miss::Damaged)?;
        if record.schema != SCHEMA || record.key != key {
            return Err(Miss::Damaged);
        }
        Ok(record.verdict)
    }

    fn put_record(&self, key: ContentHash, verdict: Verdict) -> io::Result<()> {
        self.store.put_keyed(
            key,
            &hirsel_core_driver::encode(&Record {
                schema: SCHEMA,
                key,
                verdict,
            })?,
        )?;
        self.store.commit()
    }

    fn blob(&self, blob: Blob) -> Option<Vec<u8>> {
        self.load_blob(blob).ok()
    }

    fn load_blob(&self, blob: Blob) -> Result<Vec<u8>, Miss> {
        if blob.len > EVIDENCE_LIMIT {
            return Err(Miss::Damaged);
        }
        let bytes = self
            .store
            .get_bounded(blob.hash, blob.len)
            .map_err(|_| Miss::Damaged)?
            .ok_or(Miss::MissingEvidence)?;
        if Blob::of(&bytes) != blob {
            return Err(Miss::Damaged);
        }
        Ok(bytes)
    }

    /// The outputs of a recorded pass, when its evidence is intact.
    pub(super) fn recorded(&self, evidence: Evidence) -> Option<Recorded> {
        Some(Recorded {
            stdout: self.blob(evidence.stdout)?,
            stderr: self.blob(evidence.stderr)?,
        })
    }

    pub(super) fn disputed(&self, key: ContentHash) -> bool {
        matches!(self.record(key), Ok(Verdict::Disputed))
    }

    pub(super) fn get(&self, key: ContentHash, observe: bool, coverage: bool) -> Option<Pass> {
        let _timing = hirsel_core_driver::meter::law_report::span("pass_cache");
        self.lookup(key, observe, coverage).ok()
    }

    pub(super) fn lookup(
        &self,
        key: ContentHash,
        observe: bool,
        coverage: bool,
    ) -> Result<Pass, Miss> {
        let Verdict::Pass(evidence) = self.record(key)? else {
            return Err(Miss::Disputed);
        };
        let laws =
            hirsel_core_driver::decode(&self.load_blob(evidence.laws)?).ok_or(Miss::Damaged)?;
        let profile =
            hirsel_core_driver::decode(&self.load_blob(evidence.coverage)?).ok_or(Miss::Damaged)?;
        if observe && !matches!(laws, LawReport::Observed(_))
            || coverage && !matches!(profile, RunCoverage::Observed(_))
        {
            return Err(Miss::MissingEvidence);
        }
        Ok((
            Output {
                status: ExitStatus::from_raw(0),
                stdout: self.load_blob(evidence.stdout)?,
                stderr: self.load_blob(evidence.stderr)?,
            },
            laws,
            profile,
        ))
    }

    /// Hold the same key from before child startup through the verdict. Even
    /// two callers that both planned a miss cannot execute the key concurrently.
    pub(super) fn begin(&self, key: ContentHash) -> io::Result<Execution<'_>> {
        let locks = self.root.join("locks");
        fs::create_dir_all(&locks)?;
        let lock = File::options()
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .open(locks.join(key.to_string()))?;
        lock.lock()?;
        Ok(Execution {
            cache: self,
            key,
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

pub(super) struct Execution<'a> {
    cache: &'a TestCache,
    key: ContentHash,
    _lock: File,
}

impl Execution<'_> {
    /// A contradictory execution removes the pass even if new evidence is too
    /// large to store, and returns the evidence of the pass it contradicted.
    /// An incomplete observation supplies no contrary evidence.
    pub(super) fn finish(
        &self,
        output: &Output,
        timed_out: bool,
        laws: &LawReport,
        profile: &RunCoverage,
        complete: bool,
    ) -> io::Result<Option<Evidence>> {
        let prior = match self.cache.record(self.key) {
            Ok(Verdict::Disputed) => return Ok(None),
            Ok(Verdict::Pass(evidence)) => Some(evidence),
            Err(_) => None,
        };
        if timed_out || !output.status.success() {
            if prior.is_some() {
                self.cache.put_record(self.key, Verdict::Disputed)?;
            }
            return Ok(prior);
        }
        if !complete {
            return Ok(None);
        }
        let (laws, coverage) = (
            hirsel_core_driver::encode(laws)?,
            hirsel_core_driver::encode(profile)?,
        );
        let evidence = Evidence {
            stdout: Blob::of(&output.stdout),
            stderr: Blob::of(&output.stderr),
            laws: Blob::of(&laws),
            coverage: Blob::of(&coverage),
        };
        if let Some(prior) = prior.filter(|prior| *prior != evidence) {
            self.cache.put_record(self.key, Verdict::Disputed)?;
            return Ok(Some(prior));
        }
        for (blob, bytes) in [
            (evidence.stdout, output.stdout.as_slice()),
            (evidence.stderr, output.stderr.as_slice()),
            (evidence.laws, &laws),
            (evidence.coverage, &coverage),
        ] {
            if blob.len > EVIDENCE_LIMIT {
                return Ok(None);
            }
            if self.cache.blob(blob).is_none() {
                self.cache.store.put_keyed(blob.hash, bytes)?;
            }
        }
        self.cache.put_record(self.key, Verdict::Pass(evidence))?;
        Ok(None)
    }
}
