// Test-only entry to the same launcher using the harness's release authority.
use super::Hooks;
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
        if let [command, prefix, tag] = self.argv.as_slice()
            && command == "install-signed"
        {
            let tag = tag
                .to_str()
                .ok_or_else(|| Failure::input("version", "expected a release tag"))?
                .parse()?;
            return hirsel_distribution::launcher::bootstrap(Path::new(prefix), tag, &authority)
                .map(|()| 0);
        }
        // Exercise an installed image's ownership checks while keeping the
        // candidate root and this harness outside its installation.
        if let [flag, launcher, argv @ ..] = self.argv.as_slice()
            && flag == "--as-launcher"
        {
            return run_at(&authority, Path::new(launcher), argv.to_vec());
        }
        run_with(&authority, self.argv.clone())
    }
}
