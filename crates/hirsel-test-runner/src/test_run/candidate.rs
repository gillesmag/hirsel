//! Unsigned evidence written by the approved compiler to the supervisor-owned descriptor.
//! Only the supervisor can offer a record to the tester's Depot catalog.
use super::{LawReport, RunCoverage};
use hirsel_core_driver::store::{
    Store,
    remote::verdict::{Blob, Domain, Outcome, Record, Tier},
};
use hirsel_core_ids::{CompilerIdentity, ContentHash};
use std::io::{self, Read, Write};

pub fn name(definition: &str, seed: Option<u64>) -> ContentHash {
    let seed = seed.map(u64::to_le_bytes);
    ContentHash::of_parts(
        "hirsel.test-attempt-row.v1",
        [
            definition.as_bytes(),
            seed.as_ref().map_or(&[][..], |v| v.as_slice()),
        ],
    )
}

/// The manager opens this private supervisor file before applying the worker mount namespace.
#[derive(Debug, Clone)]
pub struct Collection(std::sync::Arc<std::sync::Mutex<std::fs::File>>);

pub const LIMIT: usize = 40 << 20;
impl Collection {
    pub fn new(file: std::fs::File) -> Self {
        Self(std::sync::Arc::new(std::sync::Mutex::new(file)))
    }

    pub(super) fn omit_from_guest(&self, command: &mut std::process::Command) {
        use std::os::{fd::AsRawFd, unix::process::CommandExt};
        for name in [
            "HIRSEL_TEST_COLLECT_VERDICTS",
            "LISTEN_FDS",
            "LISTEN_FDNAMES",
            "LISTEN_PID",
        ] {
            command.env_remove(name);
        }
        // The launch owns Collection until spawn completes. Close its descriptor
        // before installing any guest service or inherited directory slots.
        let fd = self.0.lock().unwrap().as_raw_fd();
        // SAFETY: the child performs only async-signal-safe close after fork.
        unsafe {
            command.pre_exec(move || {
                if libc::close(fd) < 0 {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }
    }
    pub(super) fn write(
        &self,
        name: ContentHash,
        record: &Record,
        observations: [&Vec<u8>; 4],
    ) -> io::Result<()> {
        let raw = hirsel_core_driver::encode(record)?;
        let size = observations
            .iter()
            .try_fold(4usize + raw.len(), |n, b| n.checked_add(b.len()))
            .filter(|&n| n <= 8 << 20)
            .ok_or_else(|| io::Error::other("test evidence exceeds row budget"))?;
        let mut channel = self.0.lock().unwrap();
        if channel.metadata()?.len() > (LIMIT - size - 36) as u64 {
            return Err(io::Error::other(
                "attempt verdict collection budget exhausted",
            ));
        }
        channel.write_all(&name.0)?;
        channel.write_all(&(size as u32).to_be_bytes())?;
        channel.write_all(&(raw.len() as u32).to_be_bytes())?;
        channel.write_all(&raw)?;
        for bytes in observations {
            channel.write_all(bytes)?;
        }
        Ok(())
    }
}

/// Verify and stage one executed row. No bytes reach a signer through this call.
pub fn stage(
    mut source: &[u8],
    stdout: &str,
    laws: bool,
    compiler: CompilerIdentity,
    store: &Store,
) -> io::Result<ContentHash> {
    let invalid = || io::Error::other("invalid completed test evidence");
    let mut size = [0; 4];
    source.read_exact(&mut size)?;
    let (meta, payload) = source
        .split_at_checked(u32::from_be_bytes(size) as usize)
        .ok_or_else(invalid)?;
    let record = Record::parse(meta).ok_or_else(invalid)?;
    // The test service's isolated compiler has no read credentials and admits
    // only its installed inputs. It cannot certify third-party contributions,
    // non-Passed outcomes, non-host domains, or pre-elevated tiers.
    if !record.basis.is_empty()
        || record.outcome != Outcome::Passed
        || record.domain != Domain::host(compiler)
        || record.tier != Tier::Local
    {
        return Err(invalid());
    }
    let mut rest = payload;
    let mut blob = |expected: Blob| -> io::Result<&[u8]> {
        let (bytes, tail) = rest
            .split_at_checked(usize::try_from(expected.len).map_err(io::Error::other)?)
            .ok_or_else(invalid)?;
        rest = tail;
        if Blob::of(bytes) != expected {
            return Err(invalid());
        }
        Blob::save(bytes, store)?;
        Ok(bytes)
    };
    let out = blob(record.evidence.stdout)?;
    let _stderr = blob(record.evidence.stderr)?;
    let law: LawReport =
        hirsel_core_driver::decode(blob(record.evidence.laws)?).ok_or_else(invalid)?;
    let coverage: RunCoverage =
        hirsel_core_driver::decode(blob(record.evidence.coverage)?).ok_or_else(invalid)?;
    if !rest.is_empty()
        || String::from_utf8_lossy(out) != stdout
        || !matches!(coverage, RunCoverage::Off)
        || !matches!(
            (law, laws),
            (LawReport::Observed(_), true) | (LawReport::Off, false)
        )
    {
        return Err(invalid());
    }
    store.put_keyed(record.key, meta)?;
    Ok(record.key)
}

#[cfg(test)]
mod tests {
    use super::*;
    use hirsel_core_driver::store::remote::{
        Basis,
        verdict::{Evidence, Metrics},
    };
    use std::os::fd::AsRawFd;

    #[test]
    fn omit_from_guest_closes_descriptor_and_strips_activation_env() {
        let temp = tempfile::NamedTempFile::new().unwrap();
        let file = temp.reopen().unwrap();
        let fd = file.as_raw_fd();
        let collection = Collection::new(file);
        let mut command = std::process::Command::new("/bin/sh");
        command
            .args([
                "-c",
                "test -z \"$HIRSEL_TEST_COLLECT_VERDICTS$LISTEN_FDS$LISTEN_FDNAMES$LISTEN_PID\" && ! (printf forged >&\"$1\") 2>/dev/null",
                "guest",
                &fd.to_string(),
            ])
            .env("HIRSEL_TEST_COLLECT_VERDICTS", "1")
            .env("LISTEN_FDS", "1")
            .env("LISTEN_FDNAMES", "test-collection")
            .env("LISTEN_PID", std::process::id().to_string());
        collection.omit_from_guest(&mut command);
        let status = command.status().unwrap();
        assert!(status.success(), "guest saw collection fd or env: {status}");
        assert_eq!(temp.as_file().metadata().unwrap().len(), 0);
    }

    #[test]
    fn stage_verifies_evidence_and_rejects_forgeries() {
        let pack = |record: &Record, blobs: [&[u8]; 4]| -> Vec<u8> {
            let meta = hirsel_core_driver::encode(record).unwrap();
            let mut out = (meta.len() as u32).to_be_bytes().to_vec();
            out.extend_from_slice(&meta);
            for b in blobs {
                out.extend_from_slice(b);
            }
            out
        };
        let compiler = CompilerIdentity::new(ContentHash::of_bytes(b"test-compiler"));
        let make = |basis: Basis, stdout: &[u8], laws: LawReport, coverage: RunCoverage| {
            let stderr = b"".as_slice();
            let laws_bytes = hirsel_core_driver::encode(&laws).unwrap();
            let cov_bytes = hirsel_core_driver::encode(&coverage).unwrap();
            let evidence = Evidence {
                stdout: Blob::of(stdout),
                stderr: Blob::of(stderr),
                laws: Blob::of(&laws_bytes),
                coverage: Blob::of(&cov_bytes),
            };
            let key = ContentHash::of_bytes(b"test-execution-key");
            let domain = Domain::host(compiler);
            let config = ContentHash::of_bytes(b"test-config");
            let (outcome, metrics) = (Outcome::Passed, Metrics::default());
            let record = Record::new(key, config, domain, 0, basis, outcome, metrics, evidence);
            let frame = pack(&record, [stdout, stderr, &laws_bytes, &cov_bytes]);
            (key, frame)
        };

        let dir = tempfile::tempdir().unwrap();
        let store = Store::flat_reader(dir.path());

        let (key, valid) = make(Basis::default(), b"ok\n", LawReport::Off, RunCoverage::Off);
        assert_eq!(stage(&valid, "ok\n", false, compiler, &store).unwrap(), key);

        let (key_laws, valid_laws) = make(
            Basis::default(),
            b"ok\n",
            LawReport::Observed(Default::default()),
            RunCoverage::Off,
        );
        assert_eq!(
            stage(&valid_laws, "ok\n", true, compiler, &store).unwrap(),
            key_laws
        );

        // Mismatched stdout, wrong laws flag, unobserved/foreign laws, trailing bytes, non-empty basis.
        assert!(stage(&valid, "other\n", false, compiler, &store).is_err());
        assert!(stage(&valid, "ok\n", true, compiler, &store).is_err());
        assert!(stage(&valid_laws, "ok\n", false, compiler, &store).is_err());
        let mut trailing = valid.clone();
        trailing.push(0);
        assert!(stage(&trailing, "ok\n", false, compiler, &store).is_err());
        let mut flipped = valid.clone();
        let last = flipped.len() - 1;
        flipped[last] ^= 1;
        assert!(stage(&flipped, "ok\n", false, compiler, &store).is_err());
        let (_, foreign) = make(Basis::default(), b"", LawReport::Foreign, RunCoverage::Off);
        assert!(stage(&foreign, "", true, compiler, &store).is_err());
        let (_, cov) = make(
            Basis::default(),
            b"",
            LawReport::Off,
            RunCoverage::Unobserved("cov".into()),
        );
        assert!(stage(&cov, "", false, compiler, &store).is_err());
        let non_empty_basis: Basis = serde_json::from_value(serde_json::json!({
            "builders": [ContentHash::of_bytes(b"external-builder")],
            "checkers": [],
            "testers": []
        }))
        .unwrap();
        let (_, third_party) = make(non_empty_basis, b"", LawReport::Off, RunCoverage::Off);
        assert!(stage(&third_party, "", false, compiler, &store).is_err());

        // B1: non-Passed outcomes, foreign domains, wrong compilers, and pre-elevated tiers are refused.
        let laws_bytes = hirsel_core_driver::encode(&LawReport::Off).unwrap();
        let cov_bytes = hirsel_core_driver::encode(&RunCoverage::Off).unwrap();
        let evidence = Evidence {
            stdout: Blob::of(b"ok\n"),
            stderr: Blob::of(b""),
            laws: Blob::of(&laws_bytes),
            coverage: Blob::of(&cov_bytes),
        };
        let other_compiler = CompilerIdentity::new(ContentHash::of_bytes(b"other-compiler"));
        let forged = [
            Record::new(
                ContentHash::of_bytes(b"proved-key"),
                ContentHash::of_bytes(b"test-config"),
                Domain::host(compiler),
                0,
                Basis::default(),
                Outcome::Proved {
                    axioms: Default::default(),
                },
                Metrics::default(),
                evidence,
            ),
            Record::new(
                ContentHash::of_bytes(b"sampled-key"),
                ContentHash::of_bytes(b"test-config"),
                Domain::host(compiler),
                0,
                Basis::default(),
                Outcome::Sampled {
                    seeds_lo: 0,
                    seeds_hi: 1,
                    law: ContentHash::default(),
                },
                Metrics::default(),
                evidence,
            ),
            Record::new(
                ContentHash::of_bytes(b"tool-domain-key"),
                ContentHash::of_bytes(b"test-config"),
                Domain::Tool {
                    name: "lean".into(),
                    version: 1,
                },
                0,
                Basis::default(),
                Outcome::Passed,
                Metrics::default(),
                evidence,
            ),
            Record::new(
                ContentHash::of_bytes(b"other-compiler-key"),
                ContentHash::of_bytes(b"test-config"),
                Domain::host(other_compiler),
                0,
                Basis::default(),
                Outcome::Passed,
                Metrics::default(),
                evidence,
            ),
            {
                let mut elevated = Record::new(
                    ContentHash::of_bytes(b"elevated-tier-key"),
                    ContentHash::of_bytes(b"test-config"),
                    Domain::host(compiler),
                    0,
                    Basis::default(),
                    Outcome::Passed,
                    Metrics::default(),
                    evidence,
                );
                elevated.tier = Tier::Sentinel;
                elevated
            },
        ];
        for record in forged {
            let frame = pack(&record, [b"ok\n", b"", &laws_bytes, &cov_bytes]);
            assert!(
                stage(&frame, "ok\n", false, compiler, &store).is_err(),
                "{record:?}"
            );
        }
    }
}
