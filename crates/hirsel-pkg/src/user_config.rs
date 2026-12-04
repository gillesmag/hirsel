//! Shared discovery and bounded decoding of Hirsel's private configuration.
use hirsel_config_schema::{Config, Limits, user_v1};
use std::fs::File;
use std::io;
use std::path::PathBuf;

fn absolute(var: &str) -> Option<PathBuf> {
    std::env::var_os(var)
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
}

pub fn path() -> Option<PathBuf> {
    absolute("XDG_CONFIG_HOME")
        .or_else(|| absolute("HOME").map(|home| home.join(".config")))
        .map(|base| base.join("hirsel/config.hcfg"))
}

pub fn decode(input: impl io::Read) -> Result<user_v1::Config, String> {
    decode_with_path(input, None)
}

fn decode_with_path(
    input: impl io::Read,
    path: Option<&std::path::Path>,
) -> Result<user_v1::Config, String> {
    let bytes = hirsel_config_schema::read_bounded(input).map_err(|e| match path {
        Some(path) => format!("{}: {e}", path.display()),
        None => e.to_string(),
    })?;
    user_v1::Config::read(&bytes, Limits::default()).map_err(|report| report.render(path, &bytes))
}

pub fn load() -> Result<Option<user_v1::Config>, String> {
    let Some(path) = path() else { return Ok(None) };
    match File::open(&path) {
        Ok(file) => decode_with_path(file, Some(&path)).map(Some),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

pub fn cache_root() -> io::Result<PathBuf> {
    absolute("XDG_CACHE_HOME")
        .or_else(|| absolute("HOME").map(|home| home.join(".cache")))
        .map(|base| base.join("hirsel"))
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "Hirsel's user cache needs an absolute XDG_CACHE_HOME or HOME",
            )
        })
}

/// The compiler's store. A package store has its own verification and lifecycle.
pub fn compiler_store() -> io::Result<PathBuf> {
    match std::env::var_os("HIRSEL_CACHE_DIR") {
        Some(path) if PathBuf::from(&path).is_absolute() => Ok(path.into()),
        Some(_) => Err(io::Error::other("HIRSEL_CACHE_DIR must be absolute")),
        None => Ok(cache_root()?.join("store")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn user_config_errors_show_line_column_and_migration_hint() {
        let legacy = br#"user_v1.Config(
    contexts: [],
    routes: [],
)
"#;
        let err = decode_with_path(
            &legacy[..],
            Some(std::path::Path::new(
                "/home/alice/.config/hirsel/config.hcfg",
            )),
        )
        .unwrap_err();
        assert!(
            err.contains("/home/alice/.config/hirsel/config.hcfg:2:5: unknown field `contexts`"),
            "{err}"
        );
        assert!(
            err.contains("operator contexts were removed from user_v1.Config"),
            "{err}"
        );
        assert!(err.contains("legal fields:"), "{err}");
        assert!(!err.contains("Invalid("), "{err}");
    }

    #[test]
    fn manifest_parse_errors_show_path_line_column_and_suggestion() {
        let bad = br#"pkg_v1.Package(
    name: "local/demo",
    version: "0.1.0",
    min_hirsel: "0.4.4",
    charge: ChargeV1,
    sources: [("main.hirsel", "main")],
    depndencies: [],
)
"#;
        let err =
            crate::package_manifest::Manifest::parse(bad, std::path::Path::new("demo/hirsel.hcfg"))
                .err()
                .unwrap();
        assert!(
            err.contains("demo/hirsel.hcfg:7:5: unknown field `depndencies`"),
            "{err}"
        );
        assert!(err.contains("did you mean `dependencies`?"), "{err}");
        assert!(err.contains("legal fields:"), "{err}");
        assert!(!err.contains("Invalid("), "{err}");
    }
}
