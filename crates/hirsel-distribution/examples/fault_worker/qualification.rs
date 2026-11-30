// Test-only entry to the same launcher using the harness's release authority.
use super::{Hooks, io};
struct DirectoryCatalog(std::path::PathBuf);

impl hirsel_distribution::selection::Catalog for DirectoryCatalog {
    fn open(
        &self,
        key: hirsel_distribution::selection::Lookup<'_>,
    ) -> hirsel_distribution::Result<Option<Box<dyn std::io::Read + '_>>> {
        use hirsel_distribution::selection::Lookup;
        let relative = match key {
            Lookup::Authorization => "keys.json".into(),
            Lookup::Tag(tag) => format!("tags/{}.json", tag.canonical()),
            Lookup::Record(record) => format!("records/{record}.json"),
            Lookup::Pointer(name) => format!("pointers/{name}.json"),
        };
        match std::fs::File::open(self.0.join(relative)) {
            Ok(file) => Ok(Some(Box::new(file))),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(hirsel_distribution::Failure::new(
                hirsel_distribution::Code::Filesystem,
                e.to_string(),
            )),
        }
    }
}

pub(super) fn qualification(
    args: &[std::ffi::OsString],
    hooks: &dyn Hooks,
) -> hirsel_distribution::Result<i32> {
    use hirsel_distribution::{
        Failure, ReleaseSource,
        launcher::{Authority, run_with},
        statements::ENVELOPE_LIMIT,
    };
    use std::io::Read;
    let [root, keys, directory, assets, separator, argv @ ..] = args else {
        return Err(Failure::input(
            "qualification",
            "expected ROOT GRANTS CATALOG ASSETS -- ARGV",
        ));
    };
    if separator != "--" {
        return Err(Failure::input("qualification", "missing --"));
    }
    let read = |path: &std::ffi::OsStr, limit: usize| {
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
    let root = read(root, 32)?
        .try_into()
        .map_err(|_| Failure::input("qualification", "root must be 32 bytes"))?;
    let grants = read(keys, ENVELOPE_LIMIT)?;
    let catalog = DirectoryCatalog(directory.into());
    let assets = ReleaseSource::pinned_directory(std::path::Path::new(assets))?;
    let authority = Authority {
        root: &root,
        grants: &grants,
        catalog: &catalog,
        assets: &assets,
        hooks,
    };
    if let [command, prefix, tag] = argv
        && command == "install-signed"
    {
        let tag = tag
            .to_str()
            .ok_or_else(|| Failure::input("version", "expected a release tag"))?
            .parse()?;
        return hirsel_distribution::launcher::bootstrap(
            std::path::Path::new(prefix),
            tag,
            &authority,
        )
        .map(|()| 0);
    }
    // Exercise an installed image's ownership checks while keeping the
    // candidate root and this harness outside its installation.
    if let [flag, launcher, argv @ ..] = argv
        && flag == "--as-launcher"
    {
        return hirsel_distribution::launcher::run_at(
            &authority,
            std::path::Path::new(launcher),
            argv.to_vec(),
        );
    }
    run_with(&authority, argv.to_vec())
}
