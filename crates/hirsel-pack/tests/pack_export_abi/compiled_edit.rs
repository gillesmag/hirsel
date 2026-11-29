use super::*;

pub(super) fn exercise() {
    let dir = tempfile::tempdir().unwrap();
    let prefix = super::super::mixed_place::install_toolchain(dir.path());
    let fixture = dir.path().join("compiler_client");
    fs::create_dir(&fixture).unwrap();
    for (name, contents) in [
        (
            "exports.hirsel",
            include_str!("compiler_client/exports.hirsel"),
        ),
        ("main.hirsel", include_str!("compiler_client/main.hirsel")),
        ("hirsel.hcfg", include_str!("compiler_client/hirsel.hcfg")),
    ] {
        fs::write(fixture.join(name), contents).unwrap();
    }
    let result = Command::new(prefix.join("hirsel"))
        .arg("test")
        .arg(&fixture)
        .args(["--exact", "local/compiler_client@1/main/compiled_edit"])
        .env("XDG_CACHE_HOME", dir.path().join("cache"))
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&result.stdout);
    assert!(
        result.status.success() && stdout.contains("1 passed"),
        "{stdout}{}",
        String::from_utf8_lossy(&result.stderr)
    );
}
