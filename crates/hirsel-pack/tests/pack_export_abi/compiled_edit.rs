use super::*;
use std::fmt::Write as _;

pub(super) fn exercise() {
    let dir = tempfile::tempdir().unwrap();
    let prefix = super::super::mixed_place::install_toolchain(dir.path());
    let bot = dir.path().join("bot");
    fs::create_dir(&bot).unwrap();
    fs::write(bot.join("bot.hirsel"), "pub fn tick(m: u64) -> u64 { m }").unwrap();
    fs::write(bot.join("hirsel.hcfg"), r#"pkg_v1.Package(name: "foo.bar/bot", version: "1.0.0", min_hirsel: "0.4.4", charge: ChargeV1, sources: [("bot.hirsel", "bot")], dependencies: [])"#).unwrap();
    let pack = Command::new(prefix.join("hirsel"))
        .current_dir(dir.path())
        .env("XDG_CACHE_HOME", dir.path().join("cache"))
        .args([
            "pack",
            "bot",
            "--output",
            "bot.hpkg",
            "--package-store",
            "packages",
        ])
        .output()
        .unwrap();
    assert!(
        pack.status.success(),
        "{}",
        String::from_utf8_lossy(&pack.stderr)
    );
    let mut escaped = String::new();
    for byte in fs::read(dir.path().join("bot.hpkg")).unwrap() {
        write!(escaped, "\\x{byte:02x}").unwrap();
    }
    let fixture = dir.path().join("compiler_client");
    fs::create_dir(&fixture).unwrap();
    fs::write(
        fixture.join("main.hirsel"),
        include_str!("compiler_client/main.hirsel").replace("ARCHIVE_BYTES", &escaped),
    )
    .unwrap();
    for (name, contents) in [
        (
            "exports.hirsel",
            include_str!("compiler_client/exports.hirsel"),
        ),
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
