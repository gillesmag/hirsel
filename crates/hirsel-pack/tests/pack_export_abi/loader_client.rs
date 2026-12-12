#[path = "compiled_edit.rs"]
mod compiled;
use super::*;
use hirsel_core_driver::{
    code_admission::{AdmissionLimits, NativeSemantics, VerifiedRelease, admit_local},
    code_store::CodeStore,
};
use hirsel_core_ids::launch::GrantKind;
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
    let source = format!("pub fn main({parameters}) -> Result[(), Exit] {{ Ok(()) }}\n");
    publish_source(dir, &source, grants, "cranelift")
}

fn write_package(dir: &Path, package: &str, source: &str, grants: &str) {
    fs::write(
        dir.join("hirsel.hcfg"),
        format!(
            r#"pkg_v1.Package(name: "{package}", version: "1.0.0", min_hirsel: "0.4.4", charge: ChargeV1,
            sources: [("main.hirsel", "main")], dependencies: [],
            program: Some(Program(grants: Some([{grants}]))))"#
        ),
    )
    .unwrap();
    fs::write(dir.join("main.hirsel"), source).unwrap();
}

fn publish_source(
    dir: &Path,
    source: &str,
    grants: &str,
    backend: &str,
) -> Result<VerifiedRelease, String> {
    write_package(dir, "local/loader_client", source, grants);
    let code = dir.join("code");
    let result = driver(dir)
        .arg("build")
        .arg(dir)
        .args(["--emit", "recipe", "--source-core", "--backend", backend])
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
        hirsel_compiler_id::IDENTITY,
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
        panic!("built a program with an ungranted Loader")
    };
    assert!(
        error.contains("CAP-4")
            && error
                .contains("grant `Loader` for parameter `pool` is not in the run's configuration"),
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
        r#"pkg_v1.Package(name: "local/loader_client",
        version: "1.0.0", min_hirsel: "0.4.4", charge: ChargeV1, sources: [("main.hirsel", "main")], dependencies: [])"#,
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

const LOADER_CLIENT: &str = include_str!("loader_client.hirsel");
const STEP: &str = include_str!("step.hirsel");

fn module_image(dir: &Path, package: &str, export: &str, engine: &str) -> Vec<u8> {
    let selection = hirsel_core_driver::ExportSelection::plain(
        DefPath::from_full(&format!("{package}@1/main/{export}")).unwrap(),
    );
    let request = dir.join("selection");
    hirsel_compiler::write_export_selection(fs::File::create(&request).unwrap(), &selection)
        .unwrap();
    let path = dir.join("out.mod");
    let built = driver(dir)
        .args([
            hirsel_core_ids::module_build::WORKER,
            ".",
            "--source-core",
            "--backend",
            engine,
            "--emit",
            "module",
            "-o",
        ])
        .arg(&path)
        .stdin(fs::File::open(request).unwrap())
        .output()
        .unwrap();
    assert!(
        built.status.success(),
        "{package} {engine}: {} {}",
        String::from_utf8_lossy(&built.stdout),
        String::from_utf8_lossy(&built.stderr)
    );
    fs::read(path).unwrap()
}

fn admit_brain(
    pool: &Loader,
    dir: &Path,
    owner: &str,
    source: &str,
    engine: &str,
) -> ([u8; 32], [u8; 32]) {
    let package = format!("{owner}/brain");
    let dir = dir.join(owner);
    fs::create_dir_all(&dir).unwrap();
    write_package(&dir, &package, source, "");
    let bytes = module_image(&dir, &package, "step", engine);
    let module = Module::parse(&bytes).unwrap();
    let entry = module.entries().next().unwrap();
    pool.admit_module(&bytes).unwrap();
    (module.header.key().0, entry.identity.0)
}

fn loader_case(export: &str, expected: u64) {
    let _alone = alone();
    let dir = tempfile::tempdir().unwrap();
    let client = dir.path().join("loader_client");
    fs::create_dir(&client).unwrap();
    primary_loader();
    let (pool, issued) = secondary_loader();
    for engine in ["cranelift", "llvm"] {
        let (peer_key, peer_id) = admit_brain(
            pool,
            dir.path(),
            "blair.example",
            "pub fn step(m: u64, i: u64) -> (u64, u64) { (m + 1, m + i + 100) }",
            engine,
        );
        let guest = if export == "bounds" {
            STEP
        } else {
            "pub fn step(m: u64, i: u64) -> (u64, u64) { (m + 7, m + i) }"
        };
        let (key, id) = admit_brain(pool, dir.path(), "alice.example", guest, engine);
        assert_ne!(peer_id, id);
        let mut operands = vec![key, id];
        if export == "edits" {
            let (new_key, new_id) = admit_brain(
                pool,
                dir.path(),
                "alice.example",
                "pub fn step(m: u64, i: u64) -> (u64, u64) { (m + 13, m + i + 20) }",
                engine,
            );
            assert_ne!(key, new_key);
            operands.extend([new_key, new_id, [0xff; 32]]);
        }
        let operands = operands
            .iter()
            .map(|v| format!("{v:?}"))
            .collect::<Vec<_>>()
            .join(", ");
        let source = format!(
            r#"{LOADER_CLIENT}
pub fn exercise(pool: Loader) -> u64 {{
    let mut peer: CodeSlot[fn(u64, u64) -> (u64, u64)] = code.slot(pool)
    if !install(pool, mut peer, 0, {peer_key:?}, {peer_id:?}, 100) {{ fail("sibling install") }}
    let mut peer_memory = 40u64
    peer_call(peer, mut peer_memory, 40)
    let answer = {export}(pool, peer, mut peer_memory, {operands})
    if !install(pool, mut peer, 1, {peer_key:?}, {peer_id:?}, 100) {{ fail("sibling generation changed") }}
    answer
}}
pub fn main(pool: Loader) -> Result[(), Exit] {{
    if exercise(pool) != {expected}u64 {{ fail("unexpected Loader client result") }}
    Ok(())
}}
"#
        );
        let release = publish_source(&client, &source, r#"Loader("bots")"#, engine).unwrap();
        let handle = release
            .resolve_loader(0, |name| (name == "bots").then_some(issued))
            .unwrap();
        let bytes = module_image(&client, "local/loader_client", "exercise", engine);
        pool.admit_module(&bytes).unwrap();
        let module = Module::parse(&bytes).unwrap();
        let entry = module.entries().next().unwrap();
        let code = pool
            .load_entry_raw(&bytes, &entry.identity, &entry.signature, entry.waits, true)
            .unwrap();
        // SAFETY: the checked exercise adapter takes a Loader and writes one u64.
        let call: unsafe extern "C" fn(*mut Context, *mut u64, u64) -> u8 =
            unsafe { std::mem::transmute(code.entry()) };
        let mut result = 0;
        let grant = hirsel_rt_kernel::entry::Grant {
            kind: GrantKind::Loader as u8,
            provider: std::ptr::null(),
            handle,
            terminal: false,
        };
        let status = run_with_grants(1 << 20, &[grant], |ctx| {
            // SAFETY: this contained run pins the granted pool and its entry metadata.
            unsafe {
                let operand = hirsel_rt_host::entry::hirsel_core_entry_grant(
                    (*ctx).run,
                    GrantKind::Loader as u8,
                    0,
                );
                call(ctx, &mut result, operand)
            }
        });
        assert_eq!((status, result), (Ok(0), expected), "{engine}");
        drop(code);
        pool.reclaim().unwrap();
    }
}

#[test]
fn rejected_edit_keeps_the_live_generation() {
    loader_case("edits", 32);
    compiled::exercise();
}

#[test]
fn bounded_call_faults_preserve_committed_memory() {
    loader_case("bounds", 12);
}
