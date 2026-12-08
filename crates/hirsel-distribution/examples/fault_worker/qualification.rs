// Test-only entry to the same launcher using the harness's release authority.
use super::{Hooks, io};
use hirsel_distribution::{
    Code, Failure, ReleaseSource, Result,
    launcher::{Authority, Mirror, Provenance, run_at, run_with},
    selection::Release,
    statements::ENVELOPE_LIMIT,
};
use std::{
    ffi::OsString,
    io::Read,
    path::{Path, PathBuf},
};

/// A harness statement beside the archive stands in for the public
/// attestation service: `ASSETS/<archive name>.attestation.json`.
struct Attestations(PathBuf);

impl Provenance for Attestations {
    fn verify(&self, _archive: &Path, release: &Release, _token: Option<&str>) -> Result<()> {
        #[derive(serde::Deserialize)]
        struct Statement {
            sha256: hirsel_distribution::Digest,
            commit: String,
        }
        let name = release.tag.asset(&release.host);
        let accepted = std::fs::read(self.0.join(format!("{name}.attestation.json")))
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Statement>(&bytes).ok())
            .is_some_and(|s| s.sha256 == release.archive && s.commit == release.commit);
        if accepted {
            return Ok(());
        }
        Err(Failure {
            field: Some("verify"),
            ..Failure::new(
                Code::IntegrityFailure,
                format!("{name} has no accepted build attestation"),
            )
        })
    }
}

/// Where one qualification run reads its release authority.
pub(super) struct Fixture {
    root: PathBuf,
    grants: PathBuf,
    catalog: PathBuf,
    assets: PathBuf,
    argv: Vec<OsString>,
}

impl Fixture {
    /// `qualify ROOT GRANTS CATALOG ASSETS -- ARGV`
    pub(super) fn explicit(args: &[OsString]) -> Result<Self> {
        let [root, grants, catalog, assets, separator, argv @ ..] = args else {
            return Err(Failure::input(
                "qualification",
                "expected ROOT GRANTS CATALOG ASSETS -- ARGV",
            ));
        };
        if separator != "--" {
            return Err(Failure::input("qualification", "missing --"));
        }
        Ok(Self {
            root: root.into(),
            grants: grants.into(),
            catalog: catalog.into(),
            assets: assets.into(),
            argv: argv.to_vec(),
        })
    }

    /// `HIRSEL_QUALIFICATION_DIR` holds `root.pub`, `catalog/` and `assets/`.
    /// The arguments are then exactly the launcher's.
    pub(super) fn directory(directory: &Path, argv: Vec<OsString>) -> Self {
        Self {
            root: directory.join("root.pub"),
            grants: directory.join("catalog/keys.json"),
            catalog: directory.join("catalog"),
            assets: directory.join("assets"),
            argv,
        }
    }

    pub(super) fn run(&self, hooks: &dyn Hooks) -> Result<i32> {
        let read = |path: &Path, limit: usize| {
            let mut bytes = Vec::new();
            std::fs::File::open(path)
                .and_then(|file| file.take(limit as u64 + 1).read_to_end(&mut bytes))
                .map_err(|e| Failure::input("qualification", e.to_string()))?;
            if bytes.len() > limit {
                return Err(Failure::input(
                    "qualification",
                    "oversize qualification input",
                ));
            }
            Ok(bytes)
        };
        let root = read(&self.root, 32)?
            .try_into()
            .map_err(|_| Failure::input("qualification", "root must be 32 bytes"))?;
        let grants = read(&self.grants, ENVELOPE_LIMIT)?;
        let catalog = Mirror::new(&self.catalog)?;
        let assets = ReleaseSource::pinned_directory(&self.assets)?;
        let provenance = Attestations(self.assets.clone());
        let authority = Authority {
            root: &root,
            grants: &grants,
            catalog: &catalog,
            assets: &assets,
            hooks,
            provenance: &provenance,
        };
        if let [flag, argv @ ..] = self.argv.as_slice()
            && flag == "--as-worker"
        {
            return hirsel_distribution::worker::run(argv.to_vec(), &authority);
        }
        // Exercise an installed image's ownership checks while keeping the
        // candidate root and this harness outside its installation.
        if let [flag, launcher, argv @ ..] = self.argv.as_slice()
            && flag == "--as-launcher"
        {
            return run_at(&authority, Path::new(launcher), argv.to_vec());
        }
        if let [flag, core, refs, argv @ ..] = self.argv.as_slice()
            && flag == "--use-tagged-compiler"
        {
            let version: hirsel_distribution::Tag = core.to_string_lossy().parse()?;
            let version = version.version();
            let core = (
                version.major as u32,
                version.minor as u32,
                version.patch as u32,
            );
            let refs = read(Path::new(refs), 1 << 20)?;
            let caller = std::env::current_exe()
                .map_err(|error| Failure::new(Code::Filesystem, error.to_string()))?;
            return hirsel_distribution::launcher::with_tagged_compiler_at(
                &authority,
                &caller,
                core,
                &refs,
                |_, compiler, record| {
                    #[expect(
                        clippy::disallowed_methods,
                        reason = "test the leased compiler in the qualification session"
                    )]
                    let status = std::process::Command::new(compiler)
                        .env("HIRSEL_TOOLCHAIN", format!("record:{record}"))
                        .args(argv)
                        .status()
                        .map_err(|error| Failure::new(Code::Filesystem, error.to_string()))?;
                    Ok(status.code().unwrap_or(1))
                },
            );
        }
        run_with(&authority, self.argv.clone())
    }
}

/// `candidate DIR TAG PAYLOAD` signs `PAYLOAD` as the record for `TAG` under
/// a root generated here and never written, and lays out the catalog a
/// `qualify` run reads. It prints the payload digest.
pub(super) fn candidate(args: &[std::ffi::OsString]) -> hirsel_distribution::Result<i32> {
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    use hirsel_distribution::{
        Code, Digest, Failure, Tag,
        statements::{self, Trust},
    };
    use ring::{
        rand::SystemRandom,
        signature::{Ed25519KeyPair, KeyPair as _},
    };
    let [directory, tag, payload] = args else {
        return Err(Failure::input("candidate", "expected DIR TAG PAYLOAD"));
    };
    let fs = |e: io::Error| Failure::new(Code::Filesystem, e.to_string());
    let key = || {
        Ed25519KeyPair::generate_pkcs8(&SystemRandom::new())
            .ok()
            .and_then(|document| Ed25519KeyPair::from_pkcs8(document.as_ref()).ok())
            .ok_or_else(|| Failure::new(Code::IntegrityFailure, "cannot generate a candidate key"))
    };
    let (root, signer) = (key()?, key()?);
    let grants = serde_json::json!({"schema": 2, "sequence": 1, "keys": [{
        "role": "record", "scope": "*", "public_key": STANDARD.encode(signer.public_key()),
    }]});
    let grants = statements::authorize(&root, grants.to_string().as_bytes())?;
    let public: [u8; 32] = root
        .public_key()
        .as_ref()
        .try_into()
        .expect("Ed25519 public keys are 32 bytes");
    let tag = tag
        .to_str()
        .ok_or_else(|| Failure::input("candidate", "TAG must be UTF-8"))?;
    let tag = Tag::try_from(tag.to_owned())?;
    let payload = std::fs::read(payload).map_err(fs)?;
    let record = statements::sign_record(
        &Trust::update(&public, &grants, 0)?,
        &signer,
        &payload,
        &tag,
    )?;
    let digest = Digest::of(&payload);
    let directory = std::path::Path::new(directory);
    let catalog = directory.join("catalog");
    for part in ["tags", "records"] {
        std::fs::create_dir_all(catalog.join(part)).map_err(fs)?;
    }
    let tagged = format!("tags/{}.json", tag.canonical());
    for (path, bytes) in [
        (directory.join("root.pub"), &public[..]),
        (directory.join("grants.json"), &grants[..]),
        (catalog.join("keys.json"), &grants[..]),
        (catalog.join(tagged), &record[..]),
        (catalog.join(format!("records/{digest}.json")), &record[..]),
    ] {
        std::fs::write(path, bytes).map_err(fs)?;
    }
    println!("{digest}");
    Ok(0)
}
