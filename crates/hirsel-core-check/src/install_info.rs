//! What a check reads of the running toolchain's installation: its
//! version, the specification links it names and its package cache.
use hirsel_config_schema::install_layout;
use hirsel_core_ids::hirsel_version::HirselVersion;
use hirsel_host_tools::compiler_executable;
use hirsel_pkg::installed::registration::Registration;
use hirsel_pkg::installed::{InstalledPackages, running_version};
use std::io;

pub fn installed_packages() -> io::Result<Option<InstalledPackages>> {
    Ok(Registration::discover(&compiler_executable()?)?
        .map(|(root, _)| InstalledPackages(root.join(install_layout::PACKAGES))))
}

pub const DOCS_URL: &str = "https://hirsel.ai";
pub const REPOSITORY_URL: &str = "https://github.com/hirsel-lang/hirsel";

/// Full release or pre-release version of this toolchain (`running_version`).
pub fn version() -> io::Result<&'static str> {
    running_version().map(HirselVersion::as_str)
}

/// Canonical URL for a specification rule anchor matching this toolchain's release tag (or `main`).
pub fn spec_url(spec_file: &str, anchor: &str) -> io::Result<String> {
    Ok(spec_url_for(running_version()?, spec_file, anchor))
}

/// Canonical URL for a specification rule anchor, falling back to `main` when
/// invoked outside a named `hirsel` binary (for example, library unit tests).
pub fn spec_url_or_main(spec_file: &str, anchor: &str) -> String {
    match spec_url(spec_file, anchor) {
        Ok(url) => url,
        Err(_) => format!("{REPOSITORY_URL}/blob/main/{spec_file}#{anchor}"),
    }
}

pub(crate) fn spec_url_for(version: &HirselVersion, spec_file: &str, anchor: &str) -> String {
    let git_ref = if version.is_local() {
        "main".to_owned()
    } else {
        format!("v{version}")
    };
    format!("{REPOSITORY_URL}/blob/{git_ref}/{spec_file}#{anchor}")
}

#[cfg(test)]
#[test]
fn spec_url_names_the_release_tag_or_main() {
    let url = |release| {
        spec_url_for(
            &HirselVersion::from_release(release).unwrap(),
            "docs/spec/resolution.md",
            "lang-7",
        )
    };
    assert_eq!(
        url(None),
        "https://github.com/hirsel-lang/hirsel/blob/main/docs/spec/resolution.md#lang-7"
    );
    assert_eq!(
        url(Some("v0.0.0-local")),
        "https://github.com/hirsel-lang/hirsel/blob/main/docs/spec/resolution.md#lang-7"
    );
    assert_eq!(
        url(Some("v0.2.0-pre")),
        "https://github.com/hirsel-lang/hirsel/blob/v0.2.0-pre/docs/spec/resolution.md#lang-7"
    );
    assert_eq!(
        url(Some("0.2.0")),
        "https://github.com/hirsel-lang/hirsel/blob/v0.2.0/docs/spec/resolution.md#lang-7"
    );
}
