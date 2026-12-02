//! Admission of releases the `hirsel build` command publishes, oracled by their source.
use super::*;
use hirsel_core_ir::release_recipe::GrantKind;
use hirsel_native_fixtures::process::{harness, request_command_at, tape_request_output};

/// Publishes the package in `dir` to `dir/code` with `extra` build flags.
fn publish(dir: &Path, extra: &[&str]) -> (Option<i32>, String, String) {
    let libraries = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../core")
        .canonicalize()
        .unwrap();
    let args = [
        "build",
        "--emit",
        "recipe",
        ".",
        "--libraries",
        libraries.to_str().unwrap(),
        "--code-store",
        "code",
        "--store",
        "store",
    ]
    .into_iter()
    .chain(extra.iter().copied())
    .map(str::to_owned)
    .collect::<Vec<_>>();
    let mut request = request_command_at(&harness(), &args, dir);
    request.env("XDG_CACHE_HOME", dir.join("cache"));
    tape_request_output(request)
}

/// Publishes the package in `dir`, admits its release and reads its recipe.
fn admitted<T>(dir: &Path, extra: &[&str], read: impl FnOnce(&Recipe) -> T) -> T {
    let (status, stdout, stderr) = publish(dir, extra);
    assert_eq!(status, Some(0), "{stdout}\n{stderr}");
    let root = crate::native::recipe_build::parse_root(stdout.trim()).unwrap();
    let store = CodeStore::new(dir.join("code"));
    read(
        admit_local(COMPILER, &store, root, &limits(), &NativeSemantics)
            .unwrap()
            .recipe(),
    )
}

#[test]
fn release_requires_a_root_limit_and_development_defaults() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("main.hirsel"),
        "pub fn main() -> Result[(), ()] { Ok(()) }\n",
    )
    .unwrap();
    let (status, stdout, stderr) = publish(dir.path(), &["--release"]);
    assert_eq!(status, Some(2), "{stdout}\n{stderr}");
    // Oracle: launch-settings.md `build.root_limit` (required for release, development default
    // 67108864) and hcfg.md's `Build.root_limit`, the two spellings admitted below.
    assert_eq!(
        stderr,
        "hirsel: build.root_limit is required for release builds\n  \
         pass --set build.root_limit=67108864 or write build: Some(Build(root_limit: Some(67108864))) in hirsel.hcfg\n  \
         (a development build defaults to 67108864 bytes)\n"
    );
    assert!(stdout.is_empty(), "{stdout}");

    let root_limit =
        |extra: &[&str]| admitted(dir.path(), extra, |recipe| recipe.launch.root_limit);
    assert_eq!(root_limit(&[]), 67_108_864);
    assert_eq!(
        root_limit(&["--release", "--set", "build.root_limit=1048576"]),
        1_048_576
    );
    fs::write(dir.path().join("hirsel.hcfg"), "pkg_v1.Package(name: \"local/app\", version: \"1.0.0\", min_hirsel: \"0.4.4\", charge: ChargeV1, sources: [(\"main.hirsel\", \"main\")], dependencies: [], build: Some(Build(root_limit: Some(2097152))), program: Some(Program()))\n").unwrap();
    assert_eq!(root_limit(&["--release"]), 2_097_152);
}

// CAP-4: every grant kind admits when the entry parameter is its type, whatever
// that type's carriage: `Secret` is a resource, passed by address, beside the
// capability words. Oracle: the entry signature.
#[test]
fn launch_grants_admit_every_entry_parameter_carriage() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("main.hirsel"),
        "pub fn main(c: Clock, s: Secret) -> Result[(), ()] { Ok(()) }\n",
    )
    .unwrap();
    let kinds = admitted(dir.path(), &[], |recipe| {
        recipe
            .launch
            .grants
            .iter()
            .map(|grant| grant.kind)
            .collect::<Vec<_>>()
    });
    assert_eq!(kinds, [GrantKind::Clock, GrantKind::Secret]);
}
