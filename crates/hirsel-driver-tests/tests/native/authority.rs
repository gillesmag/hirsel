//! Grant authority that would expose a Secret's source to the program.
use crate::support::{native_options, source_request};
use hirsel_core_driver::{Backend, Driver, Meter, package};
use hirsel_core_ids::DefPath;
use hirsel_core_resolve::PackageManifest;
use hirsel_driver_fixtures::assert_not_started;
use hirsel_pkg::grant::kind as grant_kind;
use std::path::Path;
use std::process::Command;

/// CAP-1 and CAP-7. A wildcard grants only its own names, narrowing preserves
/// the intersection, and a Secret's source cannot also become public input.
#[test]
fn env_authority_bounds_the_snapshot_and_refuses_secret_overlap() {
    use hirsel_core_net::{EnvPatterns, EnvSnapshot, SecretGrant};

    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let dir = tempfile::tempdir().unwrap();
    let source = r#"
pub fn access(e: Env) -> u8 {
    match env.get(e, "PRIVATE_VALUE") {
        Error(Denied) => {},
        _ => return 11,
    }
    let n = result.unwrap(env.narrow(e, "APP_A,PRIVATE_VALUE"))
    match (env.get(n, "PRIVATE_VALUE"), env.get(n, "APP_B")) {
        (Error(Denied), Error(Denied)) => {},
        _ => return 12,
    }
    match (env.name(n, 0), env.get(n, "APP_A")) {
        (Some(name), Ok(Some(value))) if env.len(n) == 1 && name == "APP_A" && value == "a" => {},
        _ => return 13,
    }
    0
}

pub fn main(e: Env, secret: Secret) -> Result[(), Exit] {
    let status = access(e)
    if status == 0 { Ok(()) } else { Error(Exit(status: status)) }
}
"#;
    let mut request = source_request(source, dir.path());
    request.inputs.packages[1] =
        PackageManifest::directory(&root.join("core/core"), package("core"), true).unwrap();
    let product = Driver::new(hirsel_compiler_id::IDENTITY)
        .check(request, &mut Meter::new(false))
        .unwrap();
    assert!(
        product.accepted(),
        "{:?} {:?}",
        product.diagnostics,
        product.incomplete
    );
    let access = hirsel_core_ir::Identity::plain(DefPath::from_full("app@1/main/access").unwrap());
    let checked = product.units([access.clone()], 65536).unwrap();
    let modules = checked.modules().unwrap();
    let (module, function) = hirsel_core_materialize::join(&modules, &access).unwrap();
    let env = EnvSnapshot {
        patterns: EnvPatterns::parse("APP_*").unwrap(),
        entries: vec![
            ("APP_A".into(), b"a".to_vec()),
            ("APP_B".into(), b"b".to_vec()),
        ],
    };
    assert_eq!(
        hirsel_core_eval::run_stdio(&module, function, &[0], 1 << 20, &[], Some(env)).outcome,
        hirsel_core_eval::Outcome::Returned(vec![0]),
        "11 means an ungranted value escaped, 12 means narrowing widened or failed to remove a name, 13 means the intersection lost a covered value",
    );

    let entry = DefPath::from_full("app@1/main/main").unwrap();
    let mut options = native_options(Backend::Cranelift, dir.path());
    options.grant_mask = 1 << grant_kind("Env").unwrap();
    options
        .secret_grants
        .push(SecretGrant::new("secret", "env:PRIVATE_VALUE", "tls_send(test.example)").unwrap());
    let launch = |patterns| {
        let mut options = options.clone();
        options.env_patterns = EnvPatterns::parse(patterns);
        let built = product.build(&entry, &options).unwrap();
        Command::new(&built.executable)
            .env_clear()
            .env("APP_A", "a")
            .env("APP_B", "b")
            .env("PRIVATE_VALUE", "fixture")
            .output()
            .unwrap()
    };
    let accepted = launch("APP_*");
    assert_eq!(
        accepted.status.code(),
        Some(0),
        "11 means an ungranted value escaped, 12 means narrowing widened or failed to remove a name, 13 means the intersection lost a covered value: {:?}",
        accepted.stderr
    );
    assert_not_started(
        &launch("APP_*,PRIVATE_*"),
        "not started: Env grant covers Secret source variable \"PRIVATE_VALUE\"\n",
    );
}

/// TLS-5. A Dir grant whose root holds a Secret's source file would hand the
/// program the Secret's bytes through `file.read`, so startup refuses it.
#[test]
fn dir_authority_refuses_secret_source_overlap() {
    use hirsel_core_net::SecretGrant;

    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let dir = tempfile::tempdir().unwrap();
    let secrets = dir.path().join("s");
    let other = dir.path().join("other");
    std::fs::create_dir(&secrets).unwrap();
    std::fs::create_dir(&other).unwrap();
    std::fs::write(secrets.join("key"), "fixture").unwrap();
    let source = "pub fn main(files: Dir, key: Secret) -> Result[(), Exit] { Ok(()) }";
    let mut request = source_request(source, dir.path());
    request.inputs.packages[1] =
        PackageManifest::directory(&root.join("core/core"), package("core"), true).unwrap();
    let product = Driver::new(hirsel_compiler_id::IDENTITY)
        .check(request, &mut Meter::new(false))
        .unwrap();
    assert!(product.accepted(), "{:?}", product.diagnostics);

    let entry = DefPath::from_full("app@1/main/main").unwrap();
    let mut options = native_options(Backend::Cranelift, dir.path());
    let key = format!("file:{}", secrets.join("key").display());
    options
        .secret_grants
        .push(SecretGrant::new("key", &key, "tls_send(test.example)").unwrap());
    let launch = |granted: &Path| {
        let mut options = options.clone();
        options.directories = vec![granted.display().to_string()];
        let built = product.build(&entry, &options).unwrap();
        Command::new(&built.executable).output().unwrap()
    };
    let apart = launch(&other);
    assert_eq!(apart.status.code(), Some(0), "{:?}", apart.stderr);
    assert_not_started(
        &launch(&secrets),
        &format!(
            "not started: Dir grant {:?} exposes Secret source file {:?}\n",
            secrets.display().to_string(),
            secrets.join("key").display().to_string()
        ),
    );
}
