use super::*;
use hirsel_core_driver::{
    code_admission::{AdmissionLimits, NativeSemantics, VerifiedRelease, admit_local},
    code_store::CodeStore,
};
use std::{fs, process::Command};

fn driver(dir: &Path) -> Command {
    let binary = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(std::env::var_os("HIRSEL_COMPILER_WORKER").unwrap())
        .canonicalize()
        .unwrap();
    let mut call = Command::new(binary);
    call.current_dir(dir)
        .env("XDG_CACHE_HOME", dir.join("cache"));
    call
}

fn publish(dir: &Path, parameters: &str, grants: &str) -> Result<VerifiedRelease, String> {
    fs::write(
        dir.join("hirsel.hcfg"),
        format!(
            r#"pkg_v1.Package(name: "local/workshop", version: "1.0.0", charge: ChargeV1,
            sources: [("main.hirsel", "main")], dependencies: [],
            program: Some(Program(grants: Some([{grants}]))))"#
        ),
    )
    .unwrap();
    fs::write(
        dir.join("main.hirsel"),
        format!("pub fn main({parameters}) -> Result[(), Exit] {{ Ok(()) }}\n"),
    )
    .unwrap();
    let code = dir.join("code");
    let result = driver(dir)
        .arg("build")
        .arg(dir)
        .args(["--emit", "recipe", "--source-core"])
        .arg("--code-store")
        .arg(&code)
        .arg("--store")
        .arg(dir.join("cache"))
        .output()
        .unwrap();
    if !result.status.success() {
        return Err(String::from_utf8(result.stderr).unwrap());
    }
    let root = hirsel_core_ids::hex::decode(std::str::from_utf8(&result.stdout).unwrap().trim())
        .expect("recipe digest");
    let limits = AdmissionLimits {
        recipe_bytes: 1 << 20,
        closure_objects: 1024,
        object_bytes: 16 << 20,
        decoded_bytes: 64 << 20,
        members: 1024,
        edges: 4096,
        nesting: 128,
        outstanding: 1024,
        timeout: None,
    };
    Ok(admit_local(
        &CodeStore::new(code),
        ContentHash(root.try_into().unwrap()),
        &limits,
        &NativeSemantics,
    )
    .unwrap())
}

#[test]
fn loader_resolution_requires_the_package_grant() {
    let dir = tempfile::tempdir().unwrap();
    let release = publish(dir.path(), "_compiler: Compiler", "Compiler").unwrap();
    assert_eq!(
        release
            .resolve_loader(0, |_| panic!("ungranted pool lookup"))
            .unwrap_err()
            .kind(),
        std::io::ErrorKind::PermissionDenied
    );
    let Err(error) = publish(dir.path(), "pool: Loader", "") else {
        panic!("ungranted workshop built")
    };
    assert!(
        error.contains("not granted: Loader parameter pool"),
        "{error}"
    );
    let release = publish(dir.path(), "pool: Loader", r#"Loader("players")"#).unwrap();
    assert!(release.resolve_loader(0, |_| None).is_err());
    let (_, expected) = secondary_loader();
    let handle = release
        .resolve_loader(0, |name| (name == "players").then(|| secondary_loader().1))
        .unwrap();
    assert_eq!(handle, expected);

    // An out-of-band grant cannot designate a pool for an old package.
    fs::write(
        dir.path().join("hirsel.hcfg"),
        r#"pkg_v1.Package(name: "local/workshop",
        version: "1.0.0", charge: ChargeV1, sources: [("main.hirsel", "main")], dependencies: [])"#,
    )
    .unwrap();
    let output = driver(dir.path())
        .args([
            "build",
            ".",
            "--source-core",
            "--emit",
            "recipe",
            "--grant",
            "Loader=players",
            "--code-store",
            "code",
        ])
        .output()
        .unwrap();
    assert!(!output.status.success());
    let diagnostic = String::from_utf8_lossy(&output.stderr);
    assert!(
        diagnostic.contains("declare the package's Loader pool"),
        "{diagnostic}"
    );
}
