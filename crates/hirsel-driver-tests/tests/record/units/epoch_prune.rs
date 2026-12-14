use crate::command::request;
use crate::runtime::env_record_runtime;
use crate::support::{native_options, source_request};
use hirsel_core_driver::prelude::*;
use hirsel_core_driver::{Driver, Meter, native::Backend, package};
use hirsel_core_ids::DefPath;
use hirsel_core_resolve::PackageManifest;
use hirsel_driver_fixtures::recording::u4_replay;
use hirsel_tape_format::{Index, StreamState};
use std::collections::BTreeSet;
use std::os::unix::fs::FileExt;
use std::path::Path;
use std::process::Command;

const LAW_P6_EPOCH_PROGRAM: &str = r#"
fn make_bytes(seed: u64, n: u64) -> Bytes {
    let mut b: Bytes = list.with_capacity(n)
    for i in 0u64 .. n {
        let v: u8 = int.truncate((i * 19 + seed * 7 + 5) % 251)
        list.push(mut b, v)
    }
    b
}

fn sum_bytes(b: Bytes) -> u64 {
    let mut acc = 0u64
    for i in 0u64 .. list.len(b) {
        let w: u64 = int.narrow(b[i])
        acc = acc + w
    }
    acc
}

fn local_shared_roundtrip(seed: u64, n: u64) -> u64 waits {
    let (c, i): (Client[Shared[Bytes]], Inbox[Shared[Bytes]]) = result.unwrap(conn.new(1, bytes 0))
    let s: Shared[Bytes] = shared.new(make_bytes(seed, n))
    result.unwrap(conn.try_send(c, take s))
    let got = result.unwrap(conn.receive(i))
    sum_bytes(got)
}

fn epoch_zero(take to_root: Client[Shared[Bytes]]) -> Shared[Bytes] waits {
    let dead_sum = local_shared_roundtrip(100, 4096)
    let for_15: Shared[Bytes] = shared.new(make_bytes(17, 262144))
    let for_root: Shared[Bytes] = shared.new(make_bytes(29 + (dead_sum % 1), 32768))
    result.unwrap(conn.try_send(to_root, take for_15))
    for_root
}

fn middle_epoch(take epoch: u64) -> u64 waits {
    local_shared_roundtrip(100 + epoch, 4096)
}

fn last_epoch(take incoming: Shared[Bytes]) -> u64 waits {
    let from_zero = sum_bytes(incoming)
    let own = local_shared_roundtrip(215, 2048)
    from_zero + own
}

pub fn main(tasks: Tasks, out: Stdout) -> Result[(), Exit] waits {
    let (c0, i0): (Client[Shared[Bytes]], Inbox[Shared[Bytes]]) = result.unwrap(conn.new(2, bytes 0))
    let h0 = result.unwrap(task.spawn_unit(tasks, bytes 2097152, take c0, epoch_zero))
    let for_15 = result.unwrap(conn.receive(i0))
    let for_root = result.unwrap(task.join(take h0))

    let mut mid_sum = 0u64
    for epoch in 1u64 .. 15 {
        let hm = result.unwrap(task.spawn_unit(tasks, bytes 131072, epoch, middle_epoch))
        mid_sum = mid_sum + result.unwrap(task.join(take hm))
    }

    let h15 = result.unwrap(task.spawn_unit(tasks, bytes 524288, take for_15, last_epoch))
    let sum15 = result.unwrap(task.join(take h15))
    let sum_root = sum_bytes(for_root)
    {
        let _drop_root = take for_root
    }

    if mid_sum == 0 || sum15 == 0 || sum_root == 0 {
        return Error(Exit(status: 7))
    }
    result.unwrap(stdout.write(out, "p6-epoch-ok"))
    Ok(())
}
"#;

const KEEP_EPOCHS_INVISIBLE_PROGRAM: &str = r#"
pub fn main(e: Env, out: Stdout) -> Result[(), Exit] {
    match env.get(e, "APPENV_CAP9_VISIBLE") {
        Ok(Some(_)) => {}
        _ => return Error(Exit(status: 8)),
    }
    match env.get(e, "HIRSEL_RECORD_KEEP_EPOCHS") {
        Ok(Some(_)) => return Error(Exit(status: 9)),
        Ok(None) => {}
        Error(_) => {}
    }
    result.unwrap(stdout.write(out, "cap9-ok"))
    Ok(())
}
"#;

fn build_recording_exe(
    src: &str,
    dir: &Path,
    name: &str,
    backend: Backend,
    grants: &[&str],
    env_patterns: Option<&str>,
) -> std::path::PathBuf {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut req = source_request(src, dir);
    req.inputs.packages[1] =
        PackageManifest::directory(&root.join("core/core"), package("core"), true).unwrap();
    let product = Driver::new(hirsel_compiler_id::IDENTITY)
        .check(req, &mut Meter::new(false))
        .unwrap();
    assert!(product.accepted(), "{:?}", product.diagnostics);
    let entry = DefPath::from_full("app@1/main/main").unwrap();
    let mut options = native_options(backend, dir);
    options.root_limit = 8 * 1024 * 1024;
    options.runtime = env_record_runtime();
    options.recording = true;
    options.grant_mask = grants.iter().fold(0, |m, g| {
        m | 1 << hirsel_pkg::grant::kind(g).expect("grant kind")
    });
    options.env_patterns = env_patterns.and_then(hirsel_core_net::EnvPatterns::parse);
    options.cas = dir.join(format!("{name}-store-{backend:?}"));
    options.output = dir.join(format!("{name}-{backend:?}"));
    product.build(&entry, &options).unwrap().executable
}

fn check_bounded_tape(
    label: &str,
    program: &Path,
    tape_path: &Path,
    expected_live_blobs: &BTreeSet<[u8; 32]>,
    dead_blobs: &BTreeSet<[u8; 32]>,
    work_dir: &Path,
) {
    let (v_code, v_out, v_err) = request(
        &[
            "tape".into(),
            "verify".into(),
            tape_path.display().to_string(),
        ],
        work_dir,
    );
    assert_eq!(
        v_code,
        Some(0),
        "{label}: tape verify human failed:\n{v_out}\n{v_err}"
    );
    assert_eq!(
        v_out.trim(),
        "verify: consistent (sealed: 3, opaque: 0, pruned: 14, blobs: 4)",
        "{label}: unexpected verify line: {v_out}"
    );
    assert!(v_err.is_empty(), "{label}: verify stderr: {v_err}");

    let (vj_code, vj_out, vj_err) = request(
        &[
            "tape".into(),
            "verify".into(),
            tape_path.display().to_string(),
            "--json".into(),
        ],
        work_dir,
    );
    assert_eq!(
        vj_code,
        Some(0),
        "{label}: tape verify json failed:\n{vj_out}\n{vj_err}"
    );
    let vj_env: serde_json::Value = serde_json::from_str(&vj_out).unwrap();
    assert_eq!(vj_env["outcome"]["kind"], "Consistent", "{label}: {vj_env}");
    assert_eq!(vj_env["result"]["consistent"], true, "{label}: {vj_env}");
    assert_eq!(vj_env["result"]["sealed"], 3, "{label}: {vj_env}");
    assert_eq!(vj_env["result"]["opaque"], 0, "{label}: {vj_env}");
    assert_eq!(vj_env["result"]["pruned"], 14, "{label}: {vj_env}");
    assert_eq!(vj_env["result"]["blobs"], 4, "{label}: {vj_env}");

    let f = std::fs::File::open(tape_path).unwrap();
    let read_at = |at: u64, buf: &mut [u8]| f.read_at(buf, at);
    let (index, _) = Index::open(read_at).unwrap();
    assert!(index.is_complete(), "{label}: tape must be complete");
    let got_blobs: BTreeSet<[u8; 32]> = index.blobs().keys().copied().collect();
    assert_eq!(
        &got_blobs, expected_live_blobs,
        "{label}: retained blob set mismatch"
    );
    for d in dead_blobs {
        assert!(
            !got_blobs.contains(d),
            "{label}: dead blob {} leaked into BLOB_STREAM",
            hirsel_core_ids::hex::encode(d)
        );
    }
    assert!(
        index.blobs().values().any(|e| e.total_len >= 262_144),
        "{label}: 256 KiB Shared[Bytes] blob missing"
    );
    assert!(
        index
            .blobs()
            .values()
            .any(|e| e.total_len >= 32_768 && e.total_len < 262_144),
        "{label}: 32 KiB Shared[Bytes] blob missing"
    );

    let mut recorded = Vec::new();
    let mut pruned = Vec::new();
    for (id, path) in index.paths() {
        match index.stream_state(id) {
            Some(StreamState::Recorded { ended: true, .. }) => recorded.push(path),
            Some(StreamState::Pruned { .. }) => pruned.push(path),
            other => panic!("{label}: unexpected state for {path}: {other:?}"),
        }
    }
    assert_eq!(recorded, vec!["root", "root.14", "root.15"], "{label}");
    let expected_pruned: Vec<String> = (0..14).map(|i| format!("root.{i}")).collect();
    assert_eq!(pruned, expected_pruned, "{label}");

    let (code, out, err) = u4_replay(program, tape_path, None);
    assert_eq!(code, Some(0), "{label}: full replay failed:\n{out}\n{err}");
    assert_eq!(out, "", "{label}: full replay stdout");
    assert_eq!(
        err.trim(),
        "replay: sealed: 3 of 17 units; opaque: 0; pruned: 14",
        "{label}: full replay stderr"
    );

    for unit in ["root.15", "root.14", "root"] {
        let (code, out, err) = u4_replay(program, tape_path, Some(unit));
        assert_eq!(
            (code, out.as_str(), err.as_str()),
            (Some(0), "", ""),
            "{label}: standalone --unit {unit}"
        );
    }
    let (code, _, err) = u4_replay(program, tape_path, Some("root.0"));
    assert_ne!(code, Some(0), "{label}: pruned --unit root.0 must refuse");
    assert!(
        err.contains("replay: refused: --unit names a pruned unit (not recorded)"),
        "{label}: unexpected pruned --unit stderr: {err}"
    );
}

#[test]
#[ignore = "explicit native integration target"]
fn p6_s4_law_p6_epoch_offline_prune_and_live_flight_recorder() {
    hirsel_test_platform::openat2_required::require();
    let dir = tempfile::tempdir().unwrap();

    for backend in [Backend::Cranelift, Backend::Llvm] {
        let exe = build_recording_exe(
            LAW_P6_EPOCH_PROGRAM,
            dir.path(),
            "p6-epoch",
            backend,
            &["Tasks", "Stdout"],
            None,
        );

        let full_tape = dir.path().join(format!("full-{backend:?}.tape"));
        let full_out = Command::new(&exe)
            .env_remove("HIRSEL_RECORD_KEEP_EPOCHS")
            .env("HIRSEL_RECORD", &full_tape)
            .output()
            .unwrap();
        assert_eq!(
            full_out.status.code(),
            Some(0),
            "{backend:?} full live failed: {}",
            String::from_utf8_lossy(&full_out.stderr)
        );
        assert_eq!(String::from_utf8_lossy(&full_out.stdout), "p6-epoch-ok");
        assert!(
            !String::from_utf8_lossy(&full_out.stderr).contains("truncated"),
            "{backend:?} full live stderr: {}",
            String::from_utf8_lossy(&full_out.stderr)
        );

        let full_file = std::fs::File::open(&full_tape).unwrap();
        let (full_idx, _) = Index::open(|at, buf| full_file.read_at(buf, at)).unwrap();
        assert_eq!(
            full_idx.blobs().len(),
            18,
            "{backend:?}: expected 18 total blobs (14 dead + 4 live) in full tape"
        );
        let all_blobs: BTreeSet<[u8; 32]> = full_idx.blobs().keys().copied().collect();

        let pruned_tape = dir.path().join(format!("pruned-{backend:?}.tape"));
        let (p_code, p_out, p_err) = request(
            &[
                "tape".into(),
                "prune".into(),
                full_tape.display().to_string(),
                "--out".into(),
                pruned_tape.display().to_string(),
                "--keep-last-epochs".into(),
                "2".into(),
                "--json".into(),
            ],
            dir.path(),
        );
        assert_eq!(
            p_code,
            Some(0),
            "{backend:?} tape prune failed:\n{p_out}\n{p_err}"
        );
        let p_env: serde_json::Value = serde_json::from_str(&p_out).unwrap();
        assert_eq!(p_env["outcome"]["kind"], "Pruned", "{p_env}");
        assert_eq!(p_env["result"]["kept_recorded"], 3, "{p_env}");
        assert_eq!(p_env["result"]["pruned_now"], 14, "{p_env}");
        assert_eq!(p_env["result"]["pruned_total"], 14, "{p_env}");
        assert_eq!(p_env["result"]["blobs_before"], 18, "{p_env}");
        assert_eq!(p_env["result"]["blobs_kept"], 4, "{p_env}");
        assert_eq!(p_env["result"]["blobs_dropped"], 14, "{p_env}");

        let pruned_file = std::fs::File::open(&pruned_tape).unwrap();
        let (pruned_idx, _) = Index::open(|at, buf| pruned_file.read_at(buf, at)).unwrap();
        let live_blobs: BTreeSet<[u8; 32]> = pruned_idx.blobs().keys().copied().collect();
        let dead_blobs: BTreeSet<[u8; 32]> = all_blobs.difference(&live_blobs).copied().collect();
        assert_eq!(live_blobs.len(), 4);
        assert_eq!(dead_blobs.len(), 14);

        check_bounded_tape(
            &format!("{backend:?}/offline-prune"),
            &exe,
            &pruned_tape,
            &live_blobs,
            &dead_blobs,
            dir.path(),
        );

        let live_dir = dir.path().join(format!("live-{backend:?}"));
        std::fs::create_dir(&live_dir).unwrap();
        let live_tape = live_dir.join("flight.tape");
        let live_out = Command::new(&exe)
            .env("HIRSEL_RECORD", &live_tape)
            .env("HIRSEL_RECORD_KEEP_EPOCHS", "2")
            .output()
            .unwrap();
        assert_eq!(
            live_out.status.code(),
            Some(0),
            "{backend:?} live bounded failed: {}",
            String::from_utf8_lossy(&live_out.stderr)
        );
        assert_eq!(String::from_utf8_lossy(&live_out.stdout), "p6-epoch-ok");
        assert!(
            !String::from_utf8_lossy(&live_out.stderr).contains("truncated"),
            "{backend:?} live bounded stderr: {}",
            String::from_utf8_lossy(&live_out.stderr)
        );
        let remaining: Vec<_> = std::fs::read_dir(&live_dir)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(
            remaining,
            vec![std::ffi::OsStr::new("flight.tape")],
            "{backend:?}: leftover staging entries in live_dir: {remaining:?}"
        );

        check_bounded_tape(
            &format!("{backend:?}/live-keep-epochs"),
            &exe,
            &live_tape,
            &live_blobs,
            &dead_blobs,
            dir.path(),
        );
    }

    let pkg = dir.path().join("pkg");
    let store = dir.path().join("cli-store");
    std::fs::create_dir_all(&pkg).unwrap();
    std::fs::create_dir_all(&store).unwrap();
    std::fs::write(
        pkg.join("hirsel.hcfg"),
        r#"pkg_v1.Package(
    name: "local/p6epoch",
    version: "1.0.0",
    min_hirsel: "0.4.4",
    charge: ChargeV1,
    sources: [("main.hirsel", "main")],
    dependencies: [],
)
"#,
    )
    .unwrap();
    std::fs::write(pkg.join("main.hirsel"), LAW_P6_EPOCH_PROGRAM).unwrap();
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap();
    let runtime = env_record_runtime();
    let cc = std::path::PathBuf::from(
        std::env::var_os("LLVM_SYS_231_PREFIX").expect("LLVM_SYS_231_PREFIX"),
    )
    .join("bin/clang");
    let cli_run = |command: &str, extra: &[&str]| {
        let mut argv: Vec<String> = command
            .split_ascii_whitespace()
            .map(str::to_owned)
            .collect();
        argv.push(pkg.display().to_string());
        argv.extend([
            "--runtime".into(),
            runtime.display().to_string(),
            "--cc".into(),
            cc.display().to_string(),
            "--libraries".into(),
            root.join("core").display().to_string(),
            "--source-core".into(),
            "--source-std".into(),
            "--store".into(),
            store.display().to_string(),
        ]);
        argv.extend(extra.iter().map(|s| (*s).to_owned()));
        request(&argv, &pkg)
    };
    let cli_full = dir.path().join("cli-full.tape");
    let (run_code, run_out, run_err) = cli_run(
        "run",
        &[
            "--record",
            cli_full.to_str().unwrap(),
            "--grant",
            "Tasks",
            "--grant",
            "Stdout",
        ],
    );
    assert_eq!(
        run_code,
        Some(0),
        "cli run --record failed:\n{run_out}\n{run_err}"
    );
    assert_eq!(run_out, "p6-epoch-ok");

    let cli_pruned = dir.path().join("cli-pruned.tape");
    let (p_code, p_out, p_err) = request(
        &[
            "tape".into(),
            "prune".into(),
            cli_full.display().to_string(),
            "--out".into(),
            cli_pruned.display().to_string(),
            "--keep-last-epochs".into(),
            "2".into(),
        ],
        &pkg,
    );
    assert_eq!(
        p_code,
        Some(0),
        "cli tape prune human failed:\n{p_out}\n{p_err}"
    );
    assert!(
        p_out.contains("(kept: 3, opaque: 0, pruned: 14, blobs: 4/18)"),
        "unexpected human prune output: {p_out}"
    );

    let (r_code, r_out, r_err) = cli_run(
        "tape replay",
        &["--tape", cli_pruned.to_str().unwrap(), "--json"],
    );
    assert_eq!(
        r_code,
        Some(0),
        "cli tape replay --json failed:\n{r_out}\n{r_err}"
    );
    assert!(
        r_err
            .lines()
            .any(|l| l == "replay: sealed: 3 of 17 units; opaque: 0; pruned: 14"),
        "expected partial verdict line in stderr:\n{r_err}"
    );
    let json_env: serde_json::Value = serde_json::from_str(&r_out).unwrap();
    assert_eq!(json_env["outcome"]["kind"], "Sealed", "{json_env}");
    assert_eq!(
        json_env["result"]["verdict"],
        serde_json::json!({
            "kind": "Sealed",
            "sealed": 3,
            "total": 17,
            "opaque": 0,
            "pruned": 14,
        }),
        "{json_env}"
    );
    let expected_pruned: Vec<String> = (0..14).map(|i| format!("root.{i}")).collect();
    assert_eq!(
        json_env["result"]["pruned_units"],
        serde_json::json!(expected_pruned),
        "{json_env}"
    );
}

#[test]
#[ignore = "explicit native integration target"]
fn p6_s4_keep_epochs_env_is_invisible_to_guest() {
    hirsel_test_platform::openat2_required::require();
    let dir = tempfile::tempdir().unwrap();
    let exe = build_recording_exe(
        KEEP_EPOCHS_INVISIBLE_PROGRAM,
        dir.path(),
        "p6-cap9",
        Backend::Cranelift,
        &["Env", "Stdout"],
        Some("*"),
    );
    let tape = dir.path().join("cap9.tape");
    let out = Command::new(&exe)
        .env("APPENV_CAP9_VISIBLE", "1")
        .env("HIRSEL_RECORD", &tape)
        .env("HIRSEL_RECORD_KEEP_EPOCHS", "2")
        .output()
        .unwrap();
    assert_eq!(
        out.status.code(),
        Some(0),
        "HIRSEL_RECORD_KEEP_EPOCHS leaked to guest: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&out.stdout), "cap9-ok");
}
