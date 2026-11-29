hirsel_guard::install!();

use std::process::Command;

/// The compiler identity `hirsel --version` prints for the executable at `path`.
fn printed(path: &std::path::Path) -> String {
    let out = Command::new(path).arg("--version").output().unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let text = String::from_utf8(out.stdout).unwrap();
    text.lines()
        .find_map(|line| line.strip_prefix("compiler "))
        .unwrap()
        .to_owned()
}

/// Two builds of one source whose links differ, here only in their build
/// ID or Mach-O UUID, are one compiler: products are keyed by what the compiler is, not
/// by its link (docs/building.md, "Compiler identity").
#[test]
fn a_link_id_is_not_the_compiler() {
    let driver = std::env::var_os("HIRSEL_DEV_TEST_DRIVER")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| env!("CARGO_BIN_EXE_hirsel").into());
    let dir = tempfile::tempdir().unwrap();
    let (a, b) = (dir.path().join("a"), dir.path().join("b"));
    let mut bytes = std::fs::read(driver).unwrap();
    std::fs::write(&a, &bytes).unwrap();
    let (id, sign) = {
        use object::Object as _;
        let file = object::File::parse(&*bytes).unwrap();
        if let Some(id) = file.build_id().unwrap() {
            (id.to_vec(), false)
        } else {
            (file.mach_uuid().unwrap().unwrap().to_vec(), true)
        }
    };
    let at = bytes.windows(id.len()).position(|w| w == id).unwrap();
    bytes[at] ^= 0xff;
    std::fs::write(&b, &bytes).unwrap();
    for path in [&a, &b] {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    if sign {
        let out = Command::new("/usr/bin/codesign")
            .args(["--force", "--sign", "-"])
            .arg(&b)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
    let link = |path| {
        hirsel_core_driver::installation::link_identity::read(
            &mut std::fs::File::open(path).unwrap(),
        )
        .unwrap()
    };
    assert_ne!(link(&a), link(&b));
    assert_eq!(printed(&a), printed(&b));
}
