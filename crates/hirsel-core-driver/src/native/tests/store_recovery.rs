use super::{Backend, Link, PackageLaw, fixture_abi_section, native_options, process};
use sha2::{Digest, Sha256};
use std::{fs, path::Path, process::Command};

const SWEEP: &str = "store@1/store/test_directory_recovery_allocation_sweep";

#[test]
fn allocation_sweep() {
    let law = PackageLaw::new();
    let source = law.libraries.join("programs/store");
    let overlay = law.path("store");
    fs::create_dir(&overlay).unwrap();
    for item in fs::read_dir(&source).unwrap() {
        let item = item.unwrap();
        if item.path().extension().is_some_and(|ext| ext == "hirsel") {
            fs::copy(item.path(), overlay.join(item.file_name())).unwrap();
        }
    }
    law.write(
        "store/recovery_admission.hirsel",
        r#"
pub fn begin(f: Foreign[store.RecoveryAdmissions], ordinal: u64, persistent: u64) -> u64

pub fn end(f: Foreign[store.RecoveryAdmissions]) -> u64

pub fn room(f: Foreign[store.RecoveryAdmissions]) -> u64

pub fn handles(f: Foreign[store.RecoveryAdmissions]) -> u64
"#,
    );
    law.write(
        "store/recovery_sweep_entry.hirsel",
        r#"
@test
fn test_directory_recovery_allocation_sweep(tasks: Tasks, clock: Clock, rng: Random,
    out: Stdout, hooks: Foreign[RecoveryAdmissions]) -> Result[(), String] waits {
    recovery_allocation_sweep(tasks, clock, rng, out, hooks)
}
"#,
    );
    let options = native_options(Backend::Cranelift, law.dir.path());
    let Link::Driver(cc) = options.link else {
        unreachable!()
    };
    let bridge = r#"
#include <stdint.h>
extern uint64_t hirsel_core_test_sweep_begin(uint64_t ordinal, uint64_t persistent);
extern uint64_t hirsel_core_test_sweep_end(void);
extern uint64_t hirsel_core_test_sweep_room(void);
extern uint64_t hirsel_core_test_sweep_handles(void);

uint64_t hra_begin(uint64_t ordinal, uint64_t persistent) {
    return hirsel_core_test_sweep_begin(ordinal, persistent);
}
uint64_t hra_end(void) { return hirsel_core_test_sweep_end(); }
uint64_t hra_room(void) { return hirsel_core_test_sweep_room(); }
uint64_t hra_handles(void) { return hirsel_core_test_sweep_handles(); }

#define ABI "hra_begin stack (u64, u64) -> u64\n" \
            "hra_end stack () -> u64\n" \
            "hra_handles stack () -> u64\n" \
            "hra_room stack () -> u64\n"
__attribute__((used, section(".hirsel_abi")))
static const char abi[sizeof(ABI) - 1] = ABI;
"#;
    law.write(
        "store/controls.c",
        bridge.replace(".hirsel_abi", fixture_abi_section()),
    );
    let built = Command::new(&cc)
        .current_dir(&overlay)
        .args([
            "-std=c11",
            "-fPIC",
            "-fno-addrsig",
            "-c",
            "controls.c",
            "-o",
            "controls.o",
        ])
        .output()
        .unwrap();
    assert!(
        built.status.success(),
        "{}",
        String::from_utf8_lossy(&built.stderr)
    );
    let packed = Command::new(cc.with_file_name("llvm-ar"))
        .current_dir(&overlay)
        .args(["rcs", "controls.a", "controls.o"])
        .output()
        .unwrap();
    assert!(
        packed.status.success(),
        "{}",
        String::from_utf8_lossy(&packed.stderr)
    );
    let sha = Sha256::digest(fs::read(overlay.join("controls.a")).unwrap());
    let sha = hirsel_core_ids::ContentHash(sha.into());
    let manifest = fs::read_to_string(source.join("hirsel.hcfg"))
        .unwrap()
        .replacen("sources: [", "sources: [(\"recovery_admission.hirsel\", \"recovery_admission\"),", 1)
        .replacen("tests: Some(Tests(\n        sources: [", "tests: Some(Tests(\n        sources: [(\"store_recovery_alloc_sweep_laws.hirsel\", \"store\"), (\"recovery_sweep_entry.hirsel\", \"store\"),", 1)
        .replacen("grants: [", "grants: [Stdout, Foreign(\"store@1/store/RecoveryAdmissions\"),", 1)
        .replacen("runs: [", &format!("runs: [({SWEEP:?}, TestRun(root_limit: Some(536870912))),"), 1);
    let manifest = manifest.trim_end().strip_suffix(')').unwrap();
    law.write(
        "store/hirsel.hcfg",
        format!(
            r#"{manifest}
    foreign: Some([("recovery_admission", Native(symbols: "hra_", archives: [
        ArchiveFile(target: "{}", file: "controls.a", sha256: "{sha}"),
    ]))]),
)
"#,
            options.target,
        ),
    );

    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let runtime = root
        .join(std::env::var_os("HIRSEL_CORE_RT_SCRIPTED_ARCHIVE").expect("testing runtime archive"))
        .canonicalize()
        .unwrap();
    let args = [
        "test",
        overlay.to_str().unwrap(),
        "--libraries",
        law.libraries.to_str().unwrap(),
        "--runtime",
        runtime.to_str().unwrap(),
        "--cc",
        cc.to_str().unwrap(),
        "--store",
        law.path("compiler").to_str().unwrap(),
        "--exact",
        SWEEP,
        "--grant",
        "Foreign=store@1/store/RecoveryAdmissions",
        "--rerun",
        "--json",
    ]
    .map(str::to_owned);
    let mut command = hirsel_native_fixtures::process::tape_request_command(&args, law.dir.path());
    command.env("HIRSEL_TEST_ADMISSION_EMISSION", "1");
    let (status, stdout, stderr) = hirsel_native_fixtures::process::tape_request_output(command);
    assert_eq!(status, Some(0), "{stdout}\n{stderr}");
    let report: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    let tests = report["tests"].as_array().unwrap();
    assert_eq!(tests.len(), 1, "{stdout}");
    assert_eq!(tests[0]["definition"], SWEEP);
    print!("{}", tests[0]["stdout"].as_str().unwrap());
    if std::env::var_os("HIRSEL_TEST_ADMISSION_TRACE").is_some() {
        eprint!("{}", tests[0]["stderr"].as_str().unwrap());
    }
}
