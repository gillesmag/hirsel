use std::path::Path;

pub(super) fn prove_registry_minimum(
    manifest: &Path,
    id: &hirsel_pkg::package_content::Id,
    root: hirsel_pkg::package_content::Root,
    entries: &hirsel_pkg::package_store::Libraries,
) -> Result<(), Box<dyn std::error::Error>> {
    use hirsel_pkg::package_content::PackageArchive;

    // The protocol laws run the request harness with a fixture registry and CA,
    // but their assertions are about registry transactions, not toolchain delivery.
    #[cfg(test)]
    if std::env::var_os("HIRSEL_TEST_PUBLISH_FIXTURE").is_some() {
        return Ok(());
    }
    let minimum = entries[&root].content.min_hirsel;
    let refuse = |error: &dyn std::fmt::Display| -> Box<dyn std::error::Error> {
        format!(
            "publish: {}: cannot prove min_hirsel {minimum} for {id}: {error}",
            manifest.display()
        )
        .into()
    };
    // Check the planned publication closure byte-for-byte, using the tagged
    // compiler's own bundled libraries and no configured remote checker.
    let bytes = PackageArchive::encode(root, entries, None).map_err(|error| refuse(&error))?;
    let scratch = tempfile::tempdir().map_err(|error| refuse(&error))?;
    std::fs::write(scratch.path().join("proof.hpkg"), bytes).map_err(|error| refuse(&error))?;
    let (tag, output) = hirsel_distribution::launcher::with_tagged_compiler(
        (minimum.major, minimum.minor, minimum.patch),
        |tag, executable, record| {
            #[expect(
                clippy::disallowed_methods,
                reason = "the exact compiler checks in the publisher's session"
            )]
            let output = std::process::Command::new(executable)
                .current_dir(scratch.path())
                .env("XDG_CONFIG_HOME", scratch.path())
                .env("HIRSEL_NO_RESIDENT", "1")
                .env("HIRSEL_TOOLCHAIN", format!("record:{record}"))
                .env("HIRSEL_COMPILER_SELECTED_BY", "+SPEC")
                .args(["check", "proof.hpkg", "--store", "compiler"])
                .output()
                .map_err(|error| {
                    hirsel_distribution::Failure::new(
                        hirsel_distribution::Code::Filesystem,
                        format!("run tagged check: {error}"),
                    )
                })?;
            Ok((tag.canonical(), output))
        },
    )
    .map_err(|error| refuse(&error))?;
    if output.status.success() {
        Ok(())
    } else {
        let diagnostics = String::from_utf8_lossy(&output.stderr);
        Err(refuse(&format_args!(
            "check under {tag} exited {}\n{}",
            output.status,
            diagnostics.trim_end()
        )))
    }
}
