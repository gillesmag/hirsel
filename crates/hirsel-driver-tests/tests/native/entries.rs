use crate::support::{native_options, source_request};
use hirsel_core_driver::{Backend, Driver, Meter, NativeStop, PackageProduct, package};
use hirsel_core_ids::DefPath;
use hirsel_core_resolve::CorpusManifest;
use hirsel_driver_fixtures::{assert_not_started, run_clean};
use hirsel_pkg::grant::kind as grant_kind;
use std::process::Command;

fn capability_entry(backend: Backend, kind: &str, expected_kind: u8) {
    if expected_kind == 0 {
        hirsel_test_platform::openat2_required::require();
    }
    let dir = tempfile::tempdir().unwrap();
    let mut options = native_options(backend, dir.path());
    let source = format!("pub fn main(cap: {kind}) -> Result[(), Exit] {{ Ok(()) }}\n");
    let product = Driver::new(hirsel_compiler_id::IDENTITY)
        .check(source_request(&source, dir.path()), &mut Meter::new(false))
        .unwrap();
    assert!(
        product.accepted(),
        "{kind}: {}",
        serde_json::to_string(&(
            product.machine_diagnostics().unwrap(),
            product.machine_incomplete().unwrap()
        ))
        .unwrap()
    );
    let entry = DefPath::from_full("app@1/main/main").unwrap();
    if expected_kind != 10 {
        let refused = product.build(&entry, &options).unwrap();
        let hint = match kind {
            "Dir" => "pass --dir PATH".to_owned(),
            "Net" => "for example, pass --grant 'Net=Connect 127.0.0.1/32 8080-8080'".to_owned(),
            "Env" => "for example, pass --grant 'Env=APP_*'".to_owned(),
            _ => format!("pass --grant {kind}"),
        };
        assert_not_started(
            &Command::new(refused.executable).output().unwrap(),
            &format!(
                "not started: grant `{kind}` for parameter `cap` is not in the run's configuration; {hint}\n"
            ),
        );
    }
    // Numbers come from hirsel_core_rt_host.h, independently of grant_kind.
    match expected_kind {
        10 => {}
        0 => options.directories.push(dir.path().display().to_string()),
        _ => {
            options.grant_mask = 1 << expected_kind;
            if expected_kind == 7 {
                options.env_patterns = hirsel_core_net::EnvPatterns::parse("APPENV_FIXTURE_*");
            }
            if expected_kind == 1 {
                options.net_rules =
                    vec![hirsel_core_net::GrantRule::parse("Connect 0.0.0.0/0 0-65535").unwrap()];
            }
        }
    }
    let built = product.build(&entry, &options).unwrap();
    run_clean(&built.executable, 0);
}
macro_rules! capability_entries {
    ($(($kind:ident, $expected_kind:literal, $cranelift:ident, $llvm:ident)),+ $(,)?) => {$(
        #[test]
        #[ignore = "explicit native integration target"]
        fn $cranelift() { capability_entry(Backend::Cranelift, stringify!($kind), $expected_kind); }
        #[test]
        #[ignore = "explicit native integration target"]
        fn $llvm() { capability_entry(Backend::Llvm, stringify!($kind), $expected_kind); }
    )+};
}
capability_entries!(
    (Args, 10, args_cranelift_entry, args_llvm_entry),
    (Dir, 0, dir_cranelift_entry, dir_llvm_entry),
    (Net, 1, net_cranelift_entry, net_llvm_entry),
    (Clock, 2, clock_cranelift_entry, clock_llvm_entry),
    (Random, 3, random_cranelift_entry, random_llvm_entry),
    (Stdout, 4, stdout_cranelift_entry, stdout_llvm_entry),
    (Stderr, 5, stderr_cranelift_entry, stderr_llvm_entry),
    (Stdin, 6, stdin_cranelift_entry, stdin_llvm_entry),
    (Env, 7, env_cranelift_entry, env_llvm_entry),
    (Process, 8, process_cranelift_entry, process_llvm_entry),
    (Tasks, 9, tasks_cranelift_entry, tasks_llvm_entry),
);
fn product_entry(backend: Backend, optimize: bool) {
    let dir = tempfile::tempdir().unwrap();
    let mut options = native_options(backend, dir.path());
    options.codegen = hirsel_core_ids::CodegenProfile::native_default(optimize);
    let source = "pub fn main() -> Result[(), Exit] { Error(Exit(status: identity(answer()))) }\n";
    let mut request = source_request(source, dir.path());
    use std::io::Write;
    std::fs::OpenOptions::new()
        .append(true)
        .open(dir.path().join("core.hirsel"))
        .unwrap()
        .write_all(b"pub fn answer() -> u8 { 7u8 }\npub fn identity[T](take x: T) -> T { x }\n")
        .unwrap();
    let entry = DefPath::from_full("app@1/main/main").unwrap();
    let checked = Driver::new(hirsel_compiler_id::IDENTITY)
        .check(request.clone(), &mut Meter::new(false))
        .unwrap();
    let mut first = options.clone();
    first.cas = dir.path().join("first-cas"); // so the image build below lowers its std
    let native = checked.build(&entry, &first).unwrap();
    run_clean(&native.executable, 7);
    request.store = dir.path().join("image-request");
    let cache = dir.path().join("products");
    let core = request
        .inputs
        .packages
        .iter()
        .find(|p| p.package == package("core"))
        .unwrap()
        .clone();
    drop(
        PackageProduct::sources(
            hirsel_compiler_id::IDENTITY,
            CorpusManifest {
                core: package("core"),
                packages: vec![core],
            },
            &cache,
            &mut Meter::new(false),
        )
        .unwrap(),
    );
    let installed = Driver::new(hirsel_compiler_id::IDENTITY)
        .check_reachable_with_product(
            request,
            &dir.path().join("products"),
            &mut Meter::new(false),
        )
        .unwrap();
    let native = installed.build(&entry, &options).unwrap();
    run_clean(&native.executable, 7);
    assert_eq!(installed.rechecked.len(), 1);
    // Development and release both demand only `answer` and `identity`.
    // Without a prebuilt side, release selects std roots from reached units.
    assert_eq!(installed.image.as_ref().unwrap().decoded_bodies(), 2);
    // A second application's build: every object and part of
    // the same program is already in the user's content store, so it
    // compiles and generates none and links no library object.
    let mut other_options = native_options(backend, dir.path());
    other_options.codegen = hirsel_core_ids::CodegenProfile::native_default(optimize);
    if optimize {
        let built = installed.build(&entry, &other_options).unwrap();
        assert_eq!(built.identity, native.identity);
        assert_eq!(built.compiled, 0);
        run_clean(&built.executable, 7);
    } else {
        let objects = installed.emit_reachable(&entry, &other_options).unwrap();
        let core = objects
            .iter()
            .filter(|o| o.instance.definition.package_is("core", "1"))
            .collect::<Vec<_>>();
        assert_eq!(core.len(), 2);
        assert!(objects.iter().all(|o| !o.compiled));
    }
    // Bug: a library product published with a refused body built every program that
    // did not reach it. `main` never calls `unused_bad`, and the build is refused.
    let mut request = source_request("pub fn main()->Result[(),Exit] { Ok(()) }", dir.path());
    // source_request refreshes its small core fixture; restore the same package.
    std::fs::OpenOptions::new().append(true).open(dir.path().join("core.hirsel")).unwrap().write_all(b"pub fn answer() -> u8 { 7u8 }\npub fn identity[T](take x: T) -> T { x }\npub fn unused_bad() -> u64 { true }\n").unwrap();
    request.store = dir.path().join("reached-negative");
    let refused = Driver::new(hirsel_compiler_id::IDENTITY)
        .check_reachable_with_product(request, &cache, &mut Meter::new(false))
        .unwrap();
    assert!(
        matches!(refused.build(&entry,&options),Err(NativeStop::Check(message)) if message.contains("LANG-11"))
    );
}
#[test]
#[ignore = "explicit native integration target"]
fn published_core_entry_cranelift() {
    product_entry(Backend::Cranelift, false);
}
#[test]
#[ignore = "explicit native integration target"]
fn published_core_entry_llvm() {
    product_entry(Backend::Llvm, false);
}
#[test]
#[ignore = "explicit native integration target"]
fn release_builds_published_core_whole_program() {
    product_entry(Backend::Llvm, true);
}

fn exercise(backend: Backend) {
    let dir = tempfile::tempdir().unwrap();
    let mut options = native_options(backend, dir.path());
    let entry = DefPath::from_full("app@1/main/main").unwrap();
    let literal = "pub fn main() -> Result[(), Exit] { Error(Exit(status: 7u8)) }\n";
    let mut driver = Driver::new(hirsel_compiler_id::IDENTITY);
    let product = driver
        .check(source_request(literal, dir.path()), &mut Meter::new(false))
        .unwrap();
    assert!(
        product.accepted(),
        "{}",
        serde_json::to_string(&(
            product.machine_diagnostics().unwrap(),
            product.machine_incomplete().unwrap()
        ))
        .unwrap()
    );
    let built = product.build(&entry, &options).unwrap();
    assert_eq!(built.compiled, 1);
    assert!(built.linked);
    run_clean(&built.executable, 7);
    let cached = Driver::new(hirsel_compiler_id::IDENTITY)
        .check(source_request(literal, dir.path()), &mut Meter::new(false))
        .unwrap();
    assert!(cached.rechecked.is_empty());
    let warm = cached.build(&entry, &options).unwrap();
    assert_eq!(warm.compiled, 0);
    assert!(!warm.linked);
    std::fs::write(&warm.executable, b"damaged executable").unwrap();
    let restored = cached.build(&entry, &options).unwrap();
    assert_eq!(restored.compiled, 0);
    assert!(!restored.linked);
    run_clean(&restored.executable, 7);
    std::fs::remove_file(&restored.executable).unwrap();
    let missing = cached.build(&entry, &options).unwrap();
    assert_eq!(missing.compiled, 0);
    assert!(!missing.linked);
    run_clean(&missing.executable, 7);

    let source = "pub fn main() -> Result[(), Exit] { Error(Exit(status: answer())) }\nfn answer() -> u8 { add(3u8, 4u8) }\nfn add(a: u8, b: u8) -> u8 { a + b }\nfn unused[T](take x: T) -> T { x }\n";
    let product = driver
        .check(source_request(source, dir.path()), &mut Meter::new(false))
        .unwrap();
    let built = product.build(&entry, &options).unwrap();
    assert_eq!(built.compiled, 3);
    run_clean(&built.executable, 7);
    let warm = product.build(&entry, &options).unwrap();
    assert_eq!(warm.compiled, 0);
    assert!(!warm.linked);
    let edited = source.replace("a + b", "a + b + 1u8");
    let product = driver
        .check(source_request(&edited, dir.path()), &mut Meter::new(false))
        .unwrap();
    let changed = product.build(&entry, &options).unwrap();
    assert_eq!(changed.compiled, 1);
    assert!(changed.linked);
    run_clean(&changed.executable, 8);
    let objects = product.emit_reachable(&entry, &options).unwrap();
    let callee = objects
        .iter()
        .find(|o| o.instance.definition.0.name == "add")
        .unwrap();
    callee.put_stored(b"bad object").unwrap();
    // The executable's key names the object by identity. A Cranelift
    // build reads a stored object only to link it, so the executable's
    // hit reads none and the next link checks each stored object it did
    // not write: the damaged one is rebuilt, beside the edited caller. An
    // LLVM development build reads every object it emits, so the damaged
    // one is rebuilt at once, under the same identity, and the executable
    // still hits.
    let (rebuilt, repaired_work) = match backend {
        Backend::Cranelift => (0, (2, 1)),
        Backend::Llvm => (1, (1, 0)),
    };
    let warm = product.build(&entry, &options).unwrap();
    assert_eq!((warm.compiled, warm.linked), (rebuilt, false));
    run_clean(&warm.executable, 8);
    let caller = edited.replace("add(3u8, 4u8)", "add(3u8, 5u8)");
    let product = driver
        .check(source_request(&caller, dir.path()), &mut Meter::new(false))
        .unwrap();
    let repaired = product.build(&entry, &options).unwrap();
    assert_eq!(
        (repaired.compiled, repaired.reach.objects_refused),
        repaired_work
    );
    run_clean(&repaired.executable, 9);

    let overflowing = source.replace("add(3u8, 4u8)", "add(255u8, 1u8)");
    let product = driver
        .check(
            source_request(&overflowing, dir.path()),
            &mut Meter::new(false),
        )
        .unwrap();
    let built = product.build(&entry, &options).unwrap();
    let result = Command::new(built.executable).output().unwrap();
    assert_eq!(result.status.code(), Some(101));
    assert!(result.stdout.is_empty());
    assert!(
        String::from_utf8(result.stderr)
            .unwrap()
            .starts_with("Overflow at ")
    );

    let source =
        "pub fn main(a: Args, out: Stdout) -> Result[(), Exit] { Error(Exit(status: 7u8)) }\n";
    let product = driver
        .check(source_request(source, dir.path()), &mut Meter::new(false))
        .unwrap();
    let refused = product.build(&entry, &options).unwrap();
    assert_not_started(
        &Command::new(refused.executable).output().unwrap(),
        "not started: grant `Stdout` for parameter `out` is not in the run's configuration; pass --grant Stdout\n",
    );
    options.grant_mask = 1 << grant_kind("Stdout").unwrap();
    let granted = product.build(&entry, &options).unwrap();
    run_clean(&granted.executable, 7);
    let source = "pub fn main(out: Stdout, d: Dir, a: Args, other: Dir, net: Net, clock: Clock, random: Random, err: Stderr, input: Stdin, env: Env, process: Process, tasks: Tasks) -> Result[(), Exit] { Error(Exit(status: 7u8)) }\n";
    let product = driver
        .check(source_request(source, dir.path()), &mut Meter::new(false))
        .unwrap();
    options.grant_mask = (1 << 10) - 2;
    options.env_patterns = hirsel_core_net::EnvPatterns::parse("APPENV_FIXTURE_*");
    options.net_rules =
        vec![hirsel_core_net::GrantRule::parse("Connect 0.0.0.0/0 0-65535").unwrap()];
    let escaped = dir.path().join("directory \"é");
    std::fs::create_dir(&escaped).unwrap();
    options.directories = vec![
        dir.path().display().to_string(),
        escaped.display().to_string(),
    ];
    let built = product.build(&entry, &options).unwrap();
    run_clean(&built.executable, 7);
    options.directories.swap(0, 1);
    let changed_grants = product.build(&entry, &options).unwrap();
    assert_eq!(changed_grants.compiled, 0);
    assert!(
        changed_grants.linked,
        "grant configuration is part of the executable key"
    );
    run_clean(&changed_grants.executable, 7);
    options.directories.swap(0, 1);
    // Two Dir parameters require two explicit directories, in ordinal order.
    options.directories.pop();
    let refused = product.build(&entry, &options).unwrap();
    assert_not_started(
        &Command::new(refused.executable).output().unwrap(),
        "not started: grant `Dir` for parameter `other` is not in the run's configuration; pass --dir PATH\n",
    );
    // The entries below take no parameters, and a grant without a
    // matching parameter is refused, so they run with no grants.
    options.grant_mask = 0;
    options.env_patterns = None;
    options.net_rules.clear();
    options.directories.clear();
    // A declared record crosses result and view-argument ABIs between units.
    // Its u64 field has padding before it, so reading it at byte 1 is wrong.
    options.codegen =
        hirsel_core_ids::CodegenProfile::native_default(matches!(backend, Backend::Llvm));
    let record = "type Pair { a: u8, b: u64 }\nfn make() -> Pair { Pair(a: 7u8, b: 300u64) }\nfn read(p: Pair) -> u8 { if p.b == 300u64 { p.a } else { 1u8 } }\npub fn main() -> Result[(), Exit] { let p = make(); Error(Exit(status: read(p))) }\n";
    let product = driver
        .check(source_request(record, dir.path()), &mut Meter::new(false))
        .unwrap();
    assert!(
        product.accepted(),
        "{}",
        serde_json::to_string(&(
            product.machine_diagnostics().unwrap(),
            product.machine_incomplete().unwrap()
        ))
        .unwrap()
    );
    let built = product.build(&entry, &options).unwrap();
    // A development build compiles one unit per reached instance.
    if !options.codegen.optimized() {
        assert_eq!(built.compiled, 3);
    }
    run_clean(&built.executable, 7);
    let edited = record.replace("b: 300u64", "b: 301u64");
    let product = driver
        .check(source_request(&edited, dir.path()), &mut Meter::new(false))
        .unwrap();
    let built = product.build(&entry, &options).unwrap();
    run_clean(&built.executable, 1);
    if options.codegen.optimized() {
        // Release counts the definitions left out of line after optimization.
        assert!(
            built.compiled > 0,
            "the edited record needs new release code"
        );

        // Another output takes the stored executable: where it is written
        // is not in the link key.
        let output = std::mem::replace(
            &mut options.output,
            dir.path().join("another-record-program"),
        );
        let reused = product.build(&entry, &options).unwrap();
        options.output = output;
        assert_eq!((reused.compiled, reused.linked), (0, false));
        run_clean(&reused.executable, 1);
    } else {
        assert_eq!(built.compiled, 1);
    }
    let source = "pub fn main() -> Result[(), Exit] { Ok(()) }\n";
    let product = driver
        .check(source_request(source, dir.path()), &mut Meter::new(false))
        .unwrap();
    let built = product.build(&entry, &options).unwrap();
    run_clean(&built.executable, 0);
}
#[test]
#[ignore = "explicit native integration target"]
fn prog3_prog6_cranelift_source_entries_link_run_and_reuse() {
    exercise(Backend::Cranelift)
}
#[test]
#[ignore = "explicit native integration target"]
fn prog3_prog6_llvm_source_entries_link_run_and_reuse() {
    exercise(Backend::Llvm)
}
