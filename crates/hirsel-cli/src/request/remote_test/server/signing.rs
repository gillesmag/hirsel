use super::super::{Error, Opt, PAGE_BYTES, RESULTS_BYTES, ROWS, Row, Terminal};
use hirsel_cli_args::{Action, Invocation};
use hirsel_core_driver::host::HOST_TARGET;
use hirsel_core_driver::remote;
use hirsel_core_ids::{CompilerIdentity, ContentHash};
use hirsel_pkg::package_files::{open_directory, walk};
use hirsel_pkg::package_store::Transport;
use hirsel_store::Store;
use hirsel_test_runner::test_run::candidate;
use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::io::Read;
use std::path::Path;
use std::sync::mpsc::{self, SyncSender};

pub(super) struct Signer {
    compiler: CompilerIdentity,
    publisher: SyncSender<(tempfile::TempDir, Store, BTreeSet<ContentHash>)>,
}

pub(super) struct Submission {
    snapshot: ContentHash,
    laws: bool,
    collected: File,
}

fn parse_laws(options: &[String]) -> Result<bool, Error> {
    let mut args = Vec::with_capacity(options.len() + 2);
    args.push("test".to_owned());
    args.push(".".to_owned());
    args.extend(options.iter().cloned());
    let Action::Invoke(Invocation::Compiler(invocation)) = hirsel_cli_args::parse(args)? else {
        return Err("invalid target test options".into());
    };
    Ok(invocation
        .options
        .iter()
        .any(|option| matches!(option, Opt::Laws)))
}

/// The supervisor's cache directory (`CacheDirectory=`, group-readable by the
/// attempt account): its signed verdict mirror, which attempts read.
const MIRROR_ROOT: &str = "/var/cache/hirsel-runner";

/// The signer's session for the mirror under `root`: its key and trust, on
/// the `file://` Depot an attempt reads, which takes no Bearer credential.
fn mirror(
    config: &hirsel_config_schema::user_v1::Remote,
    root: &Path,
) -> Result<hirsel_config_schema::user_v1::Remote, Error> {
    let mut mirror = super::super::worker::reader(config.clone(), root)?;
    mirror.signing_key = config.signing_key.clone();
    Ok(mirror)
}

/// Give attempts the trust the supervisor signs under: `verdict.hcfg` names
/// only public keys, epochs and credential file names. The worker drops those
/// names and reads the mirror.
fn publish_trust(verdict: &Path, root: &Path) -> Result<(), Error> {
    use std::io::Write;
    use std::os::unix::fs::PermissionsExt;
    let mut staged = tempfile::Builder::new()
        .permissions(std::fs::Permissions::from_mode(0o640))
        .tempfile_in(root)?;
    staged.write_all(&std::fs::read(verdict)?)?;
    let (_, staged) = staged.into_parts();
    hirsel_durable_publish::durable_publish(&staged, &root.join(super::super::worker::TRUST))?;
    staged.keep()?;
    Ok(())
}

fn bind_credential_auth(
    auth: &mut Option<hirsel_config_schema::user_v1::DepotAuth>,
    credentials: &Path,
) -> Result<(), Error> {
    use hirsel_config_schema::user_v1::{Binding, DepotAuth};
    if let Some(auth) = auth {
        if !matches!(auth, DepotAuth::Bearer(Binding::File(name)) if name == "depot-token") {
            return Err(
                "verdict.hcfg depot auth requires the operator depot-token file credential".into(),
            );
        }
        *auth = DepotAuth::Bearer(Binding::File(
            credentials
                .join("depot-token")
                .to_str()
                .ok_or("invalid credential path")?
                .to_owned(),
        ));
    }
    Ok(())
}

impl Submission {
    pub(super) fn read(file: &File) -> Result<Self, Error> {
        use std::os::unix::fs::FileExt;
        let mut size = [0; 4];
        file.read_exact_at(&mut size, 0)?;
        let size = u32::from_be_bytes(size) as usize;
        if size > super::super::snapshot::HEADER {
            return Err("snapshot metadata exceeds its limit".into());
        }
        let mut header = vec![0; size];
        file.read_exact_at(&mut header, 4)?;
        let input: super::super::snapshot::Input = serde_json::from_slice(&header)?;
        let laws = parse_laws(&input.options)?;
        #[expect(
            clippy::disallowed_methods,
            reason = "empty collection file filled and read within the attempt; publishes nothing a reader trusts after a crash"
        )]
        let collected = tempfile::NamedTempFile::new_in("/var/lib/hirsel-runner")?
            .persist("/var/lib/hirsel-runner/collected")?;
        Ok(Self {
            collected,
            snapshot: ContentHash::of_bytes(&header),
            laws,
        })
    }
}

impl Signer {
    pub(super) fn open(
        compiler: CompilerIdentity,
        credentials: &Path,
    ) -> Result<Option<Self>, Error> {
        let path = credentials.join("verdict.hcfg");
        if !path.try_exists()? {
            return Ok(None);
        }
        let mut config = hirsel_config_schema::user_config::decode(File::open(&path)?)?
            .cache
            .ok_or("verdict.hcfg requires a tester Depot configuration")?;
        bind_credential_auth(&mut config.read_auth, credentials)?;
        bind_credential_auth(&mut config.write_auth, credentials)?;
        let key = credentials.join("signing_key");
        let pubkey = hirsel_core_net::key_wrap::ed25519_public(&std::fs::read(&key)?)
            .map_err(|_| "invalid runner tester key")?;
        let hex = hirsel_core_ids::hex::encode(&pubkey);
        let listed = config
            .trusted_testers
            .iter()
            .find(|trusted| trusted.key.eq_ignore_ascii_case(&hex))
            .ok_or("runner signing_key must belong to trusted_testers")?;
        if config.namespace.is_none()
            && matches!(listed.tier, hirsel_config_schema::user_v1::Tier::Ephemeral)
        {
            return Err(
                "runner signing_key is listed at Ephemeral tier and requires a namespace".into(),
            );
        }
        config.signing_key = Some(key.to_str().ok_or("invalid credential path")?.to_owned());
        let mirror = mirror(&config, Path::new(MIRROR_ROOT))?;
        for config in [&config, &mirror] {
            remote::for_request(
                &Transport::online(),
                Some(config.clone()),
                Default::default(),
                compiler,
                Some(Path::new("/var/lib/hirsel-runner")),
            )?
            .ok_or("tester Depot unavailable")?;
        }
        publish_trust(&path, Path::new(MIRROR_ROOT))?;
        let (publisher, jobs) =
            mpsc::sync_channel::<(tempfile::TempDir, Store, BTreeSet<ContentHash>)>(0);
        std::thread::Builder::new()
            .name("test-verdict-publisher".into())
            .spawn(move || {
                for (scratch, store, keys) in jobs {
                    // The mirror first: the next attempt reads it.
                    for (name, config) in [("mirror", &mirror), ("depot", &config)] {
                        match remote::for_request(
                            &Transport::online(),
                            Some(config.clone()),
                            Default::default(),
                            compiler,
                            Some(&scratch.path().join(name)),
                        ) {
                            Ok(Some(remote)) => {
                                remote.publish_test_verdicts(&store, keys.iter().copied())
                            }
                            _ => eprintln!("test verdict {name} unavailable"),
                        }
                    }
                }
            })?;
        Ok(Some(Self {
            compiler,
            publisher,
        }))
    }

    pub(super) fn completed(&self, submission: Submission) -> Result<(), Error> {
        let spool = open_directory(Path::new("/run/hirselwork/attempt"))?;
        let read = |name: &str, limit| {
            walk(&spool, Path::new(name))
                .and_then(|p| p.read_vec(limit))
                .map(|(data, _)| data)
                .map_err(|e| e.explain("completed test", name))
        };
        let terminal: Terminal = serde_json::from_slice(&read("terminal.json", PAGE_BYTES)?)?;
        if terminal.status != 0 {
            return Ok(());
        }
        if terminal.compiler != self.compiler.0.to_string()
            || terminal.checker != self.compiler.checker().0.to_string()
            || terminal.target != HOST_TARGET.triple()
            || terminal.snapshot != submission.snapshot.to_string()
            || terminal.rows == 0
            || terminal.rows > ROWS
            || terminal.diagnostic.is_some()
        {
            return Err("unaccounted completed attempt".into());
        }
        let scratch = tempfile::tempdir_in("/run/hirsel-runner")?;
        let staged = scratch.path().join("staged");
        std::fs::create_dir(&staged)?;
        let store = Store::flat_reader(&staged);
        let mut collected = Vec::new();
        (&submission.collected)
            .take(candidate::LIMIT as u64 + 1)
            .read_to_end(&mut collected)?;
        if collected.len() > candidate::LIMIT {
            return Err("attempt verdict collection budget exhausted".into());
        }
        let mut candidates = BTreeMap::new();
        let mut frames = &collected[..];
        while !frames.is_empty() {
            let mut name = [0u8; 32];
            frames.read_exact(&mut name)?;
            let mut len = [0u8; 4];
            frames.read_exact(&mut len)?;
            let (bytes, rest) = frames
                .split_at_checked(u32::from_be_bytes(len) as usize)
                .ok_or("short test evidence")?;
            if candidates.len() == ROWS || candidates.insert(ContentHash(name), bytes).is_some() {
                return Err("duplicate or excess execution evidence".into());
            }
            frames = rest;
        }
        let mut keys = BTreeSet::new();
        let mut left = RESULTS_BYTES;
        for i in 0..terminal.rows {
            let raw = read(&format!("rows/{i}.json"), PAGE_BYTES / 2)?;
            left = left
                .checked_sub(raw.len())
                .ok_or("runner verification budget exhausted")?;
            let row: Row = serde_json::from_slice(&raw)?;
            if row.sequence != i || row.result["passed"] != true || row.tape.is_some() {
                return Err("inconsistent completed test row".into());
            }
            if row.result["source"] != "executed" || row.result["refusal"] == true {
                continue;
            }
            if row.result["status"] != 0 || row.result["timed_out"] != false {
                return Err("incomplete executed pass".into());
            }
            let def = row.result["definition"]
                .as_str()
                .ok_or("missing test definition")?;
            let seed = serde_json::from_value(row.result["seed"].clone())?;
            let Some(bytes) = candidates.remove(&candidate::name(def, seed)) else {
                continue;
            };
            let stdout = row.result["stdout"]
                .as_str()
                .ok_or("missing captured stdout")?;
            if !keys.insert(candidate::stage(
                bytes,
                stdout,
                submission.laws,
                self.compiler,
                &store,
            )?) {
                return Err("duplicate execution key".into());
            }
        }
        if !candidates.is_empty() {
            return Err("unaccounted test evidence".into());
        }
        if keys.is_empty() {
            return Ok(());
        }
        store.commit()?;
        self.publisher
            .try_send((scratch, store, keys))
            .map_err(|_| "test verdict publisher is busy or unavailable")?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_laws_follows_cli_grammar_not_argument_values() {
        let opts = |args: &[&str]| args.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        assert!(!parse_laws(&opts(&[])).unwrap());
        assert!(!parse_laws(&opts(&["--filter", "laws"])).unwrap());
        assert!(parse_laws(&opts(&["--filter", "--laws"])).is_err());
        assert!(parse_laws(&opts(&["--laws"])).unwrap());
        assert!(parse_laws(&opts(&["--filter", "smoke", "--laws"])).unwrap());
        assert!(parse_laws(&opts(&["--not-a-real-flag"])).is_err());
    }

    /// The attempt reads the mirror under the supervisor's trust and holds
    /// no credential; the supervisor writes the same mirror with its key and
    /// no Bearer token.
    #[test]
    fn attempts_read_the_signed_mirror_without_a_credential() {
        use hirsel_config_schema::user_v1::{Binding, DepotAuth};
        let config = hirsel_config_schema::user_config::decode(
            format!(r#"user_v1.Config(routes: [], cache: Some(Remote(url: "https://depot.example", namespace: Some("pr-7"), trusted: [], trusted_checkers: [], trusted_testers: [Tester(key: {:?}, tier: Ephemeral)], verdict_epochs: [VerdictEpoch(domain: "host", epoch: 3)], signing_key: Some("/run/credentials/hirsel-runner.service/signing_key"), read_auth: Some(Bearer(File("depot-token"))), write_auth: Some(Bearer(File("depot-token"))), settings: None)))"#, "5a".repeat(32)).as_bytes(),
        )
        .unwrap()
        .cache
        .unwrap();
        let root = Path::new("/var/cache/hirsel-runner");
        let reader = super::super::super::worker::reader(config.clone(), root).unwrap();
        assert_eq!(reader.url, "file:///var/cache/hirsel-runner/depot");
        assert_eq!(
            (&reader.signing_key, &reader.read_auth, &reader.write_auth),
            (&None, &None, &None)
        );
        assert_eq!(
            (
                &reader.namespace,
                &reader.trusted_testers,
                &reader.verdict_epochs
            ),
            (
                &config.namespace,
                &config.trusted_testers,
                &config.verdict_epochs
            )
        );
        let writer = mirror(&config, root).unwrap();
        assert_eq!(writer.url, reader.url);
        assert_eq!(writer.signing_key, config.signing_key);
        assert_eq!((&writer.read_auth, &writer.write_auth), (&None, &None));
        assert_eq!(
            config.write_auth,
            Some(DepotAuth::Bearer(Binding::File("depot-token".into())))
        );
    }

    #[test]
    fn bind_credential_auth_confines_file_to_depot_token() {
        use hirsel_config_schema::user_v1::{Binding, DepotAuth};
        let creds = Path::new("/run/credentials/hirsel-runner.service");
        let mut ok = Some(DepotAuth::Bearer(Binding::File("depot-token".into())));
        bind_credential_auth(&mut ok, creds).unwrap();
        assert_eq!(
            ok,
            Some(DepotAuth::Bearer(Binding::File(
                "/run/credentials/hirsel-runner.service/depot-token".into()
            )))
        );
        for bad in [
            DepotAuth::Bearer(Binding::File("/etc/hirsel-runner/depot-token".into())),
            DepotAuth::Bearer(Binding::File("../tls.key".into())),
            DepotAuth::Bearer(Binding::Environment("HIRSEL_DEPOT_TOKEN".into())),
        ] {
            let mut auth = Some(bad);
            assert!(bind_credential_auth(&mut auth, creds).is_err());
        }
    }
}
