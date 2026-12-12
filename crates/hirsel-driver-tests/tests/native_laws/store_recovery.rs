use super::{Backend, Link, PackageLaw, fixture_abi_section, native_options};
use sha2::{Digest, Sha256};
use std::{fs, path::Path, process::Command};

const SWEEP: &str = "store@1/store/test_directory_recovery_allocation_sweep";

fn store_overlay(law: &PackageLaw) -> std::path::PathBuf {
    let source = law.libraries.join("programs/store");
    let overlay = law.path("store");
    // Include nested refusal fixtures and keep the overlay writable under RE.
    super::copy_tree(&source, &overlay);
    super::copy_tree(
        &law.libraries.join("programs/claim_rule"),
        &law.path("claim_rule"),
    );
    law.write(
        "hirsel.hcfg",
        "pkg_v1.Workspace(members: [\"claim_rule\", \"store\"])\n",
    );
    overlay
}

fn executed(stdout: &str, exact: &str) -> serde_json::Value {
    let report = serde_json::from_str::<serde_json::Value>(stdout).unwrap();
    let tests = report["result"]["tests"].as_array().unwrap();
    // Package refusals run even with --exact. Check them separately from the native law.
    let mut executed = tests.iter().filter(|row| row["refusal"] != true);
    for row in tests.iter().filter(|row| row["refusal"] == true) {
        assert_eq!(row["passed"], true, "{row}");
    }
    let test = executed.next().expect("missing native law");
    assert!(executed.next().is_none(), "{stdout}");
    assert_eq!(test["definition"], exact, "{stdout}");
    assert_eq!(test["source"], "executed", "{stdout}");
    assert_eq!(test["status"], 0, "{stdout}");
    test.clone()
}

#[test]
fn allocation_sweep() {
    let law = PackageLaw::new();
    let overlay = store_overlay(&law);
    let source = law.libraries.join("programs/store");
    // Refusal checks compile the foreign module without the test sources.
    // Its opaque parameter must be visible in the ordinary overlay too.
    let sweep = overlay.join("store_recovery_alloc_sweep_laws.hirsel");
    let body = fs::read_to_string(&sweep).unwrap();
    let (declaration, laws) = body.split_once("type RecoveryAttempt: send").unwrap();
    law.write("store/recovery_admission_type.hirsel", declaration);
    fs::write(sweep, format!("type RecoveryAttempt: send{laws}")).unwrap();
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
        .replacen("sources: [", "sources: [(\"recovery_admission_type.hirsel\", \"store\"), (\"recovery_admission.hirsel\", \"recovery_admission\"),", 1)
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
    print!("{}", executed(&stdout, SWEEP)["stdout"].as_str().unwrap());
}

#[test]
fn rotation_refusal() {
    const EXACT: &str = "store@1/store/test_directory_rotation_refusal";
    let law = PackageLaw::new();
    let overlay = store_overlay(&law);
    let worker_path = overlay.join("store-dir-journal-worker.hirsel");
    let worker = fs::read_to_string(&worker_path).unwrap();
    // Only the copied worker consumes the one-shot marker. Increase the real
    // successor END payload reservation beyond its grant inside disk_allocation.
    let alloc_target = "    let (\n        take path,\n        take end_path,\n        take journal,\n        take end_bytes,\n    ) =";
    assert!(
        worker.contains(alloc_target),
        "disk_new_segment allocation binding drifted"
    );
    let worker = worker.replacen(
        alloc_target,
        &format!(
            "    let payload_room = if disk_exists(d, \"REFUSE-END\")? {{\n\
             \x20       manifest.disk_io(host.remove(d, \"REFUSE-END\"))?\n\
             \x20       1073741824u64\n\
             \x20   }} else {{\n\
             \x20       8u64\n\
             \x20   }}\n{alloc_target}"
        ),
        1,
    );
    let cap_target = "let mut payload: Bytes = list.with_capacity(8)";
    assert!(
        worker.contains(cap_target),
        "END payload reservation drifted"
    );
    fs::write(
        worker_path,
        worker.replacen(
            cap_target,
            "let mut payload: Bytes = list.with_capacity(payload_room)",
            1,
        ),
    )
    .unwrap();
    law.write(
        "store/rotation_refusal_entry.hirsel",
        r#"
// The native fixture gives only the copied Log Unit a one-shot fault at
// the successor END buffer reservation. Both MANIFEST slots exist at genesis.
fn rotation_manifests(d: Dir) -> Result[(Bytes, Bytes), Error] waits {
    Ok((
        failure_result_from_rep(manifest.disk_read_file(
            d,
            manifest.MANIFEST_A,
            manifest.PAGE_MANIFEST_FILE_LIMIT,
        ))?,
        failure_result_from_rep(manifest.disk_read_file(
            d,
            manifest.MANIFEST_B,
            manifest.PAGE_MANIFEST_FILE_LIMIT,
        ))?,
    ))
}

@test
fn test_directory_rotation_refusal(tasks: Tasks, c: Clock, r: Random) -> Result[(), Error] waits {
    let (
        root,
        server,
    ) = sim_disk_mount(tasks, c, std.sim.fs.new(), std.sim.world.plan(30282), CSIM_ROOM)
    let dir = csim_publication_set_up(root, "store")?
    let mut options = csim_publication_options()
    let mut db = open_funded(tasks, dir, c, r, options)?
    let rows = csim_schema(mut db)?
    recovery_commit(mut db, rows, 1, 11)?
    recovery_commit(mut db, rows, 2, 12)?
    let acknowledged = version(snapshot(db))
    let before = rotation_manifests(dir)?
    let marker = host.open(dir, "REFUSE-END", Durable) ?=> Io
    host.close(take marker) ?=> Io
    let Error(Poisoned(Closed)) = checkpoint(mut db) else {
        return Error(Missing("checkpoint lost the terminal rotation cause"))
    }
    if failure_result_from_rep(journal.disk_exists(dir, "REFUSE-END"))? {
        return Error(Missing("the Log Unit never attempted the successor END allocation"))
    }
    if rotation_manifests(dir)? != before {
        return Error(Missing("failed rotation published a MANIFEST"))
    }
    let Error(Poisoned(Closed)) = checkpoint(mut db) else {
        return Error(Missing("the next checkpoint lost the first cause"))
    }
    // The test teardown expects a healthy queue. Only this verified poison is intentional.
    trust_opt_out("journal/poison", mut db)
    let Error(Poisoned(Closed)) = close(take db) else {
        return Error(Missing("close lost the first cause"))
    }
    if rotation_manifests(dir)? != before {
        return Error(Missing("closing the poisoned Store published a MANIFEST"))
    }
    options.create = false
    options.lock_wait_ms = 0
    let reopened = open_funded(tasks, dir, c, r, options)?
    let head = snapshot(reopened)
    let rd = reader(reopened)?
    if version(head) != acknowledged
        || get(rd, head, rows, 1)? != Some(csim_value(1, 11))
        || get(rd, head, rows, 2)? != Some(csim_value(2, 12)) {
        return Error(Missing("recovery lost an acknowledged frame"))
    }
    drop(take rd)
    close(take reopened)?
    let _ = sim_disk_unmount(take root, take server)
    Ok(())
}
"#,
    );
    let manifest = fs::read_to_string(law.libraries.join("programs/store/hirsel.hcfg"))
        .unwrap()
        .replacen(
            "tests: Some(Tests(\n        sources: [",
            "tests: Some(Tests(\n        sources: [(\"rotation_refusal_entry.hirsel\", \"store\"),",
            1,
        )
        .replacen(
            "runs: [",
            &format!("runs: [({EXACT:?}, TestRun(root_limit: Some(536870912))),"),
            1,
        );
    fs::write(overlay.join("hirsel.hcfg"), manifest).unwrap();
    let options = native_options(Backend::Cranelift, law.dir.path());
    let Link::Driver(cc) = options.link else {
        unreachable!()
    };
    let stdout = PackageLaw::pass(law.run(&[
        "test",
        overlay.to_str().unwrap(),
        "--cc",
        cc.to_str().unwrap(),
        "--exact",
        EXACT,
        "--test-timeout",
        "300",
        "--rerun",
        "--json",
    ]));
    executed(&stdout, EXACT);
}
