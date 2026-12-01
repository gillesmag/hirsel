use std::{fs, path::Path, process::Command};

use super::hirsel;

#[test]
fn panic_return_pc_resolves_the_inlined_call_site() {
    let dir = tempfile::tempdir().unwrap();
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(std::env::var_os("HIRSEL_PANIC_FIXTURE").unwrap());
    let fixture = fixture.canonicalize().unwrap();
    let panic = Command::new(&fixture)
        .current_dir(dir.path())
        .env("RUST_BACKTRACE", "full")
        .output()
        .unwrap();
    assert!(!panic.status.success());
    fs::write(dir.path().join("panic.txt"), panic.stderr).unwrap();

    let symbolize = |image: &Path| {
        hirsel_native_fixtures::process::tape_request(
            &[
                "prof".into(),
                "symbolize".into(),
                "panic.txt".into(),
                image.to_str().unwrap().into(),
            ],
            dir.path(),
        )
    };
    let (code, stdout, stderr) = symbolize(&fixture);
    assert_eq!(code, Some(0), "{stderr}");
    let sites: Vec<_> = stdout
        .lines()
        .filter_map(|row| {
            let (frame, location) = row.split_once(" at ")?;
            let name = frame.split_whitespace().last()?.rsplit("::").next()?;
            let (path, line) = location.rsplit_once(':')?;
            (Path::new(path).file_name()?.to_str()? == "panic_fixture.rs")
                .then(|| (name, line.parse::<u32>().unwrap()))
        })
        .collect();
    // The return PC itself can point past the call's DWARF range. Line 4 is
    // the panic inside the inline, and line 9 is where main calls it.
    assert_eq!(sites, [("panic_inline", 4), ("main", 9)], "{stdout}");

    // A different executable has unrelated source locations for those PCs.
    let cli = hirsel(&[], dir.path());
    let (code, _, stderr) = symbolize(Path::new(cli.get_program()));
    assert_eq!(code, Some(2), "{stderr}");
    assert!(stderr.contains("build ID does not match"), "{stderr}");
}
