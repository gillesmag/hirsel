use crate::command::request;
use crate::runtime::env_record_runtime;
use hirsel_core_ids::ContentHash;
use hirsel_tape_format::{BlobKind, Index, StreamState};
use sha2::{Digest, Sha256};
use std::os::unix::fs::FileExt;
use std::path::{Path, PathBuf};
use std::process::Command;

fn abi_section() -> &'static str {
    match hirsel_core_driver::host::HOST_TARGET.object_format() {
        hirsel_core_layout::ObjectFormat::Elf => ".hirsel_abi",
        hirsel_core_layout::ObjectFormat::MachO => "__TEXT,__hirsel_abi",
    }
}

fn llvm_prefix() -> PathBuf {
    PathBuf::from(std::env::var_os("LLVM_SYS_231_PREFIX").expect("LLVM_SYS_231_PREFIX"))
}

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap()
}

fn build_touch_archive(dir: &Path) -> String {
    let cc = llvm_prefix().join("bin/clang");
    let ar = llvm_prefix().join("bin/llvm-ar");
    let c_src = r#"
#define _GNU_SOURCE
#include <fcntl.h>
#include <stdint.h>
#include <sys/syscall.h>
#include <unistd.h>

uint64_t hfl_touch(const uint8_t *path, uint64_t len) {
    int fd = (int)syscall(SYS_openat, AT_FDCWD, (const char *)path, O_WRONLY | O_CREAT | O_APPEND, 0644);
    if (fd >= 0) {
        const char ch = 'X';
        (void)write(fd, &ch, 1);
        close(fd);
    }
    return 42ULL + len;
}

#define ABI "hfl_touch stack (list u8) -> u64\n"
__attribute__((used, section(".hirsel_abi")))
static const char abi[sizeof(ABI) - 1] = ABI;
"#
    .replace(".hirsel_abi", abi_section());
    std::fs::write(dir.join("native.c"), c_src).unwrap();
    let compile = Command::new(&cc)
        .current_dir(dir)
        .args(["-std=c11", "-fPIC", "-c", "native.c", "-o", "native.o"])
        .output()
        .unwrap();
    assert!(
        compile.status.success(),
        "clang failed: {}",
        String::from_utf8_lossy(&compile.stderr)
    );
    let archive = Command::new(&ar)
        .current_dir(dir)
        .args(["rcs", "native.a", "native.o"])
        .output()
        .unwrap();
    assert!(
        archive.status.success(),
        "llvm-ar failed: {}",
        String::from_utf8_lossy(&archive.stderr)
    );
    let bytes = std::fs::read(dir.join("native.a")).unwrap();
    ContentHash(Sha256::digest(&bytes).into()).to_string()
}

fn cli_run(
    dir: &Path,
    store: &Path,
    runtime: &Path,
    command: &str,
    extra: &[&str],
) -> (Option<i32>, String, String) {
    let mut argv: Vec<String> = command
        .split_ascii_whitespace()
        .map(str::to_owned)
        .collect();
    argv.push(dir.display().to_string());
    argv.extend([
        "--runtime".into(),
        runtime.display().to_string(),
        "--cc".into(),
        llvm_prefix().join("bin/clang").display().to_string(),
        "--libraries".into(),
        repo_root().join("core").display().to_string(),
        "--source-core".into(),
        "--source-std".into(),
        "--store".into(),
        store.display().to_string(),
    ]);
    argv.extend(extra.iter().map(|s| (*s).to_owned()));
    request(&argv, dir)
}

fn manifest_text(target: &str, pin: &str, tests_section: &str) -> String {
    format!(
        r#"pkg_v1.Package(
    name: "local/app",
    version: "1.0.0",
    min_hirsel: "0.4.4",
    charge: ChargeV1,
    sources: [("main.hirsel", "main"), ("native.hirsel", "native")],
    dependencies: [],
    {tests_section}
    foreign: Some([
        ("native", Native(
            symbols: "hfl_",
            archives: [ArchiveFile(target: "{target}", file: "native.a", sha256: "{pin}")],
        )),
    ]),
)
"#
    )
}

#[test]
fn p6_s2_opaque_native_helper_records_replays_and_seals_partially() {
    hirsel_test_platform::openat2_required::require();
    let dir = tempfile::tempdir().unwrap();
    let pkg = dir.path().join("app");
    let store = dir.path().join("store");
    std::fs::create_dir(&pkg).unwrap();
    let pin = build_touch_archive(&pkg);
    let target = hirsel_core_driver::host::HOST_TARGET.triple();
    let marker = dir.path().join("marker.txt");
    let marker_str = marker.display().to_string();

    std::fs::write(pkg.join("hirsel.hcfg"), manifest_text(target, &pin, "")).unwrap();
    std::fs::write(
        pkg.join("native.hirsel"),
        "pub fn touch(f: Foreign[main.NativeI], path: Bytes) -> u64\n",
    )
    .unwrap();
    std::fs::write(
        pkg.join("main.hirsel"),
        format!(
            r#"
pub opaque type NativeI {{}}

fn c_path() -> Bytes {{
    let mut b: Bytes = list.with_capacity(256)
    list.append(mut b, string.as_bytes("{marker_str}"))
    list.push(mut b, 0u8)
    b
}}

fn sum_bytes(b: Bytes) -> u64 {{
    let mut acc = 0u64
    for i in 0u64 .. list.len(b) {{
        let v: u64 = int.narrow(b[i])
        acc = acc + v
    }}
    acc
}}

fn consumer(take reply_to: Client[Client[Shared[Bytes]]]) -> u64 waits {{
    let (client, inbox): (Client[Shared[Bytes]], Inbox[Shared[Bytes]]) = result.unwrap(conn.new(2, bytes 0))
    result.unwrap(conn.try_send(reply_to, take client))
    let buf = result.unwrap(conn.receive(inbox))
    sum_bytes(buf)
}}

fn native_worker(take arg: (Foreign[NativeI], Client[Shared[Bytes]], Client[Shared[Bytes]])) -> Shared[Bytes] {{
    let (f, sib_client, root_client) = take arg
    let p = c_path()
    let got = native.touch(f, p)
    let mut payload: Bytes = list.with_capacity(64)
    for i in 0u64 .. 64 {{
        let v: u8 = int.truncate((got + i * 7) % 251)
        list.push(mut payload, v)
    }}
    let shared_buf: Shared[Bytes] = shared.new(take payload)
    result.unwrap(conn.try_send(sib_client, shared.share(shared_buf)))
    result.unwrap(conn.try_send(root_client, shared.share(shared_buf)))
    shared_buf
}}

pub fn main(tasks: Tasks, f: Foreign[NativeI], out: Stdout) -> Result[(), Exit] waits {{
    let (c_init, i_init): (Client[Client[Shared[Bytes]]], Inbox[Client[Shared[Bytes]]]) = result.unwrap(conn.new(2, bytes 0))
    let (c_root, i_root): (Client[Shared[Bytes]], Inbox[Shared[Bytes]]) = result.unwrap(conn.new(2, bytes 0))
    let ch = result.unwrap(task.spawn_unit(tasks, bytes 131072, take c_init, consumer))
    let sib_client = result.unwrap(conn.receive(i_init))
    let nh = result.unwrap(task.spawn_unit(tasks, bytes 131072, (f, take sib_client, take c_root), native_worker))
    let sibling_sum = result.unwrap(task.join(take ch))
    let conn_buf = result.unwrap(conn.receive(i_root))
    let returned_buf = result.unwrap(task.join(take nh))
    let root_sum = sum_bytes(returned_buf)
    let conn_sum = sum_bytes(conn_buf)
    if sibling_sum == 0 || sibling_sum != root_sum || conn_sum != root_sum {{
        return Error(Exit(status: 9))
    }}
    result.unwrap(stdout.write(out, "opaque-ok"))
    Ok(())
}}
"#
        ),
    )
    .unwrap();

    let runtime = env_record_runtime();
    let tape = dir.path().join("run.tape");
    let exe = dir.path().join("app-rec");

    let (code, stdout, stderr) = cli_run(
        &pkg,
        &store,
        &runtime,
        "build",
        &[
            "--set",
            "build.recording=true",
            "--grant",
            "Tasks",
            "--grant",
            "Stdout",
            "--grant",
            "Foreign=local/app@1/main/NativeI",
            "-o",
            exe.to_str().unwrap(),
        ],
    );
    assert_eq!(code, Some(0), "recording build failed:\n{stdout}\n{stderr}");

    let (code, stdout, stderr) = cli_run(
        &pkg,
        &store,
        &runtime,
        "run",
        &[
            "--record",
            tape.to_str().unwrap(),
            "--grant",
            "Tasks",
            "--grant",
            "Stdout",
            "--grant",
            "Foreign=local/app@1/main/NativeI",
        ],
    );
    assert_eq!(code, Some(0), "live record run failed:\n{stdout}\n{stderr}");
    assert_eq!(stdout, "opaque-ok", "{stderr}");
    assert_eq!(
        std::fs::read(&marker).unwrap(),
        b"X",
        "native C helper must run exactly once during live recording"
    );

    let file = std::fs::File::open(&tape).unwrap();
    let read_at = |at: u64, buf: &mut [u8]| file.read_at(buf, at);
    let (index, _) = Index::open(read_at).unwrap();
    let mut states: Vec<(String, &'static str, Option<String>)> = Vec::new();
    for (id, path) in index.paths() {
        match index.stream_state(id) {
            Some(StreamState::Recorded { .. }) => states.push((path, "Recorded", None)),
            Some(StreamState::Opaque { descriptor, .. }) => {
                let text = descriptor
                    .strip_prefix(&[hirsel_core_ids::CODE_IDENTITY_VERSION])
                    .unwrap_or(&descriptor);
                states.push((
                    path,
                    "Opaque",
                    Some(String::from_utf8_lossy(text).into_owned()),
                ));
            }
            Some(StreamState::Pruned { .. }) => states.push((path, "Pruned", None)),
            None => {}
        }
    }
    assert_eq!(
        states.len(),
        3,
        "expected root + consumer + opaque worker: {states:?}"
    );
    assert_eq!(states[0].0, "root");
    assert_eq!(states[0].1, "Recorded");
    assert_eq!(states[1].0, "root.0");
    assert_eq!(states[1].1, "Recorded");
    assert_eq!(states[2].0, "root.1");
    assert_eq!(states[2].1, "Opaque");
    assert!(
        states[2]
            .2
            .as_deref()
            .is_some_and(|d| d.starts_with("local%2Fapp@1/main/native_worker(")),
        "OPAQUE block descriptor mismatch: {states:?}"
    );
    assert_eq!(
        index.blobs().len(),
        1,
        "opaque Shared[Bytes] must be in BLOB_STREAM"
    );
    let (_, blob_entry) = index.blobs().iter().next().unwrap();
    assert_eq!(blob_entry.kind, BlobKind::SharedPayload);

    let inspect_out = dir.path().join("inspect.txt");
    let (inspect_code, inspect_stdout, inspect_stderr) = request(
        &[
            "tape".into(),
            "inspect".into(),
            tape.display().to_string(),
            "--include-credentials".into(),
            "--out".into(),
            inspect_out.display().to_string(),
        ],
        &pkg,
    );
    assert_eq!(
        inspect_code,
        Some(0),
        "tape inspect failed:\n{inspect_stdout}\n{inspect_stderr}"
    );
    let inspect_text = std::fs::read_to_string(&inspect_out).unwrap();
    assert!(
        inspect_text.contains("root.1\nOPAQUE descriptor=local%2Fapp@1/main/native_worker("),
        "inspect output missing OPAQUE line:\n{inspect_text}"
    );

    let (v_code, v_out, v_err) = request(
        &["tape".into(), "verify".into(), tape.display().to_string()],
        &pkg,
    );
    assert_eq!(
        v_code,
        Some(0),
        "tape verify human failed:\n{v_out}\n{v_err}"
    );
    assert_eq!(
        v_out.trim(),
        "verify: consistent (sealed: 2, opaque: 1, pruned: 0, blobs: 1)"
    );
    assert!(v_err.is_empty(), "{v_err}");

    let (vj_code, vj_out, vj_err) = request(
        &[
            "tape".into(),
            "verify".into(),
            tape.display().to_string(),
            "--json".into(),
        ],
        &pkg,
    );
    assert_eq!(
        vj_code,
        Some(0),
        "tape verify json failed:\n{vj_out}\n{vj_err}"
    );
    let vj_env: serde_json::Value = serde_json::from_str(&vj_out).unwrap();
    assert_eq!(vj_env["outcome"]["kind"], "Consistent", "{vj_env}");
    assert_eq!(vj_env["result"]["consistent"], true, "{vj_env}");
    assert_eq!(vj_env["result"]["sealed"], 2, "{vj_env}");
    assert_eq!(vj_env["result"]["opaque"], 1, "{vj_env}");
    assert_eq!(vj_env["result"]["pruned"], 0, "{vj_env}");
    assert_eq!(vj_env["result"]["blobs"], 1, "{vj_env}");

    let (&blob_digest, blob_meta) = index.blobs().iter().next().unwrap();
    let (_, hdr) = Index::open(read_at).unwrap();
    let slice = blob_meta.chunks[0];
    let mut tampered = std::fs::read(&tape).unwrap();
    let blk_off = slice.block_offset as usize;
    let payload_len =
        u32::from_le_bytes(tampered[blk_off + 16..blk_off + 20].try_into().unwrap()) as usize;
    let byte_idx = blk_off
        + hirsel_tape_format::BLOCK_HEAD
        + slice.payload_offset as usize
        + slice.len as usize
        - 1;
    tampered[byte_idx] ^= 0x01;
    let check_off = blk_off + hirsel_tape_format::BLOCK_HEAD + payload_len;
    let new_check = hirsel_tape_format::xxh3(&[&hdr.tape_id, &tampered[blk_off..check_off]]);
    tampered[check_off..check_off + hirsel_tape_format::BLOCK_CHECK]
        .copy_from_slice(&new_check.to_le_bytes());
    let tampered_tape = dir.path().join("run-tampered.tape");
    std::fs::write(&tampered_tape, &tampered).unwrap();

    let expected_hex = format!("sha256:{}", hirsel_core_ids::hex::encode(&blob_digest));
    let (tv_code, tv_out, tv_err) = request(
        &[
            "tape".into(),
            "verify".into(),
            tampered_tape.display().to_string(),
        ],
        &pkg,
    );
    assert_eq!(
        tv_code,
        Some(1),
        "tampered verify human:\n{tv_out}\n{tv_err}"
    );
    assert!(
        tv_err.contains("verify: BlobDigestMismatch") && tv_err.contains(&expected_hex),
        "expected BlobDigestMismatch witness in stderr:\n{tv_err}"
    );
    let (tvj_code, tvj_out, tvj_err) = request(
        &[
            "tape".into(),
            "verify".into(),
            tampered_tape.display().to_string(),
            "--json".into(),
        ],
        &pkg,
    );
    assert_eq!(
        tvj_code,
        Some(1),
        "tampered verify json:\n{tvj_out}\n{tvj_err}"
    );
    let tvj_env: serde_json::Value = serde_json::from_str(&tvj_out).unwrap();
    assert_eq!(tvj_env["result"]["consistent"], false, "{tvj_env}");
    assert_eq!(
        tvj_env["result"]["violations"][0]["kind"], "BlobDigestMismatch",
        "{tvj_env}"
    );
    assert_eq!(
        tvj_env["result"]["violations"][0]["digest"], expected_hex,
        "{tvj_env}"
    );

    let (code, stdout, stderr) = cli_run(
        &pkg,
        &store,
        &runtime,
        "tape replay",
        &["--tape", tape.to_str().unwrap(), "--json"],
    );
    assert_eq!(code, Some(0), "tape replay failed:\n{stdout}\n{stderr}");
    assert!(
        stderr
            .lines()
            .any(|l| l == "replay: sealed: 2 of 3 units; opaque: 1"),
        "expected partial verdict line in stderr:\n{stderr}"
    );
    let env: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(env["outcome"]["kind"], "Sealed", "{env}");
    assert_eq!(
        env["result"]["verdict"],
        serde_json::json!({
            "kind": "Sealed",
            "sealed": 2,
            "total": 3,
            "opaque": 1,
            "pruned": 0,
        }),
        "{env}"
    );
    assert_eq!(
        env["result"]["opaque_units"],
        serde_json::json!(["root.1"]),
        "{env}"
    );
    assert_eq!(
        std::fs::read(&marker).unwrap(),
        b"X",
        "replay must execute ZERO native C calls"
    );

    let opaque_unit = Command::new(&exe)
        .args([
            "--hirsel-replay-recording",
            "same",
            tape.to_str().unwrap(),
            "root.1",
        ])
        .output()
        .unwrap();
    assert_ne!(
        opaque_unit.status.code(),
        Some(0),
        "expected refusal for opaque --unit: {}",
        String::from_utf8_lossy(&opaque_unit.stderr)
    );
    assert!(
        String::from_utf8_lossy(&opaque_unit.stderr)
            .contains("replay: refused: --unit names an opaque unit (not recorded)"),
        "{}",
        String::from_utf8_lossy(&opaque_unit.stderr)
    );

    for recorded_unit in ["root", "root.0"] {
        let out = Command::new(&exe)
            .args([
                "--hirsel-replay-recording",
                "same",
                tape.to_str().unwrap(),
                recorded_unit,
            ])
            .output()
            .unwrap();
        assert_eq!(
            out.status.code(),
            Some(0),
            "standalone --unit {recorded_unit} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
    assert_eq!(
        std::fs::read(&marker).unwrap(),
        b"X",
        "standalone unit replays must execute ZERO native C calls"
    );
}

#[test]
fn p6_s2_conservative_dynamic_callable_opacity() {
    hirsel_test_platform::openat2_required::require();
    let dir = tempfile::tempdir().unwrap();
    let target = hirsel_core_driver::host::HOST_TARGET.triple();
    let runtime = env_record_runtime();
    let store = dir.path().join("store");

    let pkg_a = dir.path().join("app_a");
    std::fs::create_dir(&pkg_a).unwrap();
    let pin_a = build_touch_archive(&pkg_a);
    let marker_a = dir.path().join("marker_a.txt");
    let marker_a_str = marker_a.display().to_string();

    std::fs::write(pkg_a.join("hirsel.hcfg"), manifest_text(target, &pin_a, "")).unwrap();
    std::fs::write(
        pkg_a.join("native.hirsel"),
        "pub fn touch(f: Foreign[main.NativeI], path: Bytes) -> u64\n",
    )
    .unwrap();
    std::fs::write(
        pkg_a.join("main.hirsel"),
        format!(
            r#"
pub opaque type NativeI {{}}

fn c_path() -> Bytes {{
    let mut b: Bytes = list.with_capacity(256)
    list.append(mut b, string.as_bytes("{marker_a_str}"))
    list.push(mut b, 0u8)
    b
}}

fn call_native(take arg: (Foreign[NativeI], Bytes)) -> u64 {{
    let (f, path) = take arg
    native.touch(f, path)
}}

fn apply_u64(xs: List[u64], g: own fn(u64) -> u64) -> u64 {{
    let mut acc = 0u64
    for i in 0u64 .. list.len(xs) {{
        acc = acc + g(xs[i])
    }}
    acc
}}

fn dyn_helper(take arg: (Foreign[NativeI], fn(take (Foreign[NativeI], Bytes)) -> u64)) -> u64 {{
    let (f, cb) = take arg
    let p = c_path()
    cb((f, take p))
}}

pub fn main(tasks: Tasks, f: Foreign[NativeI], out: Stdout) -> Result[(), Exit] waits {{
    let base = 5u64
    let sum = apply_u64([1u64, 2u64, 3u64], fn(x: u64) -> u64 {{ x + base }})
    let h = result.unwrap(task.spawn_unit(tasks, bytes 131072, (f, call_native), dyn_helper))
    let got = result.unwrap(task.join(take h))
    if sum != 21 || got == 0 {{
        return Error(Exit(status: 7))
    }}
    result.unwrap(stdout.write(out, "dyn-ok"))
    Ok(())
}}
"#
        ),
    )
    .unwrap();

    let tape_a = dir.path().join("dyn.tape");
    let (code, stdout, stderr) = cli_run(
        &pkg_a,
        &store,
        &runtime,
        "run",
        &[
            "--record",
            tape_a.to_str().unwrap(),
            "--grant",
            "Tasks",
            "--grant",
            "Stdout",
            "--grant",
            "Foreign=local/app@1/main/NativeI",
        ],
    );
    assert_eq!(code, Some(0), "case A live run failed:\n{stdout}\n{stderr}");
    assert_eq!(stdout, "dyn-ok");
    assert_eq!(std::fs::read(&marker_a).unwrap(), b"X");

    let (code, stdout, stderr) = cli_run(
        &pkg_a,
        &store,
        &runtime,
        "tape replay",
        &["--tape", tape_a.to_str().unwrap(), "--json"],
    );
    assert_eq!(code, Some(0), "case A replay failed:\n{stdout}\n{stderr}");
    assert!(
        stderr
            .lines()
            .any(|l| l == "replay: sealed: 1 of 2 units; opaque: 1"),
        "{stderr}"
    );
    assert_eq!(std::fs::read(&marker_a).unwrap(), b"X");

    let pkg_b = dir.path().join("app_b");
    std::fs::create_dir(&pkg_b).unwrap();
    let pin_b = build_touch_archive(&pkg_b);
    std::fs::write(pkg_b.join("hirsel.hcfg"), manifest_text(target, &pin_b, "")).unwrap();
    std::fs::write(
        pkg_b.join("native.hirsel"),
        "pub fn touch(f: Foreign[main.NativeI], path: Bytes) -> u64\n",
    )
    .unwrap();
    std::fs::write(
        pkg_b.join("main.hirsel"),
        r#"
pub opaque type NativeI {}

fn call_native(f: Foreign[NativeI], path: Bytes) -> u64 {
    native.touch(f, path)
}

fn pure_stub(_f: Foreign[NativeI], path: Bytes) -> u64 {
    list.len(path)
}

fn invoke(cb: fn(Foreign[NativeI], Bytes) -> u64, f: Foreign[NativeI]) -> u64 {
    let mut b: Bytes = list.with_capacity(4)
    list.push(mut b, 0u8)
    cb(f, b)
}

fn unused_helper(take arg: (Foreign[NativeI], fn(Foreign[NativeI], Bytes) -> u64)) -> u64 {
    let (f, cb) = take arg
    let mut b: Bytes = list.with_capacity(4)
    list.push(mut b, 0u8)
    cb(f, b)
}

pub fn main(tasks: Tasks, f: Foreign[NativeI]) -> Result[(), Exit] waits {
    // Even though root calls pure_stub dynamically, call_native escapes with the same signature!
    let _ = invoke(pure_stub, f)
    let h = result.unwrap(task.spawn_unit(tasks, bytes 131072, (f, call_native), unused_helper))
    let _ = result.unwrap(task.join(take h))
    Ok(())
}
"#,
    )
    .unwrap();

    let (code, stdout, stderr) = cli_run(
        &pkg_b,
        &store,
        &runtime,
        "build",
        &["--set", "build.recording=true"],
    );
    assert_eq!(
        code,
        Some(2),
        "case B must refuse root with matching escaping native signature:\n{stdout}\n{stderr}"
    );
    assert!(
        stderr.contains("FFI-8: a recording build cannot reach foreign code"),
        "expected FFI-8 refusal:\n{stderr}"
    );
}

#[test]
fn p6_s2_hirsel_test_pass_reuse_refused_and_replay_works_for_opaque_helper() {
    hirsel_test_platform::openat2_required::require();
    let dir = tempfile::tempdir().unwrap();
    let pkg = dir.path().join("app");
    let store = dir.path().join("store");
    std::fs::create_dir(&pkg).unwrap();
    let pin = build_touch_archive(&pkg);
    let target = hirsel_core_driver::host::HOST_TARGET.triple();
    let marker = dir.path().join("test_marker.txt");
    let marker_str = marker.display().to_string();

    let tests_cfg = r#"tests: Some(Tests(
        sources: [],
        root_limit: Some(67108864),
        grants: [Foreign("local/app@1/main/NativeI"), Tasks],
        runs: [],
    )),"#;
    std::fs::write(
        pkg.join("hirsel.hcfg"),
        manifest_text(target, &pin, tests_cfg),
    )
    .unwrap();
    std::fs::write(
        pkg.join("native.hirsel"),
        "pub fn touch(f: Foreign[main.NativeI], path: Bytes) -> u64\n",
    )
    .unwrap();
    std::fs::write(
        pkg.join("main.hirsel"),
        format!(
            r#"
pub opaque type NativeI {{}}

fn c_path() -> Bytes {{
    let mut b: Bytes = list.with_capacity(256)
    list.append(mut b, string.as_bytes("{marker_str}"))
    list.push(mut b, 0u8)
    b
}}

fn helper(take f: Foreign[NativeI]) -> u64 {{
    let p = c_path()
    native.touch(f, p)
}}

@test
fn opaque_helper_test(tasks: Tasks, f: Foreign[NativeI]) -> Result[(), ()] waits {{
    let h = result.unwrap(task.spawn_unit(tasks, bytes 131072, f, helper))
    let got = result.unwrap(task.join(take h))
    assert(got > 42)
    Ok(())
}}
"#
        ),
    )
    .unwrap();

    let live_rt = crate::support::workspace()
        .join(std::env::var_os("HIRSEL_CORE_RT_ARCHIVE").expect("HIRSEL_CORE_RT_ARCHIVE"))
        .canonicalize()
        .unwrap();

    for expected_len in [1usize, 2usize] {
        let (code, stdout, stderr) = cli_run(
            &pkg,
            &store,
            &live_rt,
            "test",
            &["--grant", "Foreign=local/app@1/main/NativeI", "--json"],
        );
        assert_eq!(
            code,
            Some(0),
            "test run #{expected_len} failed:\n{stdout}\n{stderr}"
        );
        let env: serde_json::Value = serde_json::from_str(&stdout).unwrap();
        let rows = env["result"]["tests"].as_array().unwrap();
        assert_eq!(rows.len(), 1, "{env}");
        assert_eq!(rows[0]["passed"], true, "{env}");
        assert_ne!(
            rows[0]["reused"], true,
            "opaque-helper native test must NEVER reuse a pass key: {env}"
        );
        assert_eq!(
            std::fs::read(&marker).unwrap().len(),
            expected_len,
            "native helper must execute live on every hirsel test run"
        );
    }

    let record_rt = env_record_runtime();
    let (code, stdout, stderr) = cli_run(
        &pkg,
        &store,
        &record_rt,
        "test",
        &["--replay", "--grant", "Foreign=local/app@1/main/NativeI"],
    );
    assert_eq!(code, Some(0), "test --replay failed:\n{stdout}\n{stderr}");
    assert_eq!(
        std::fs::read(&marker).unwrap().len(),
        3,
        "test --replay must run native code once in live half and ZERO times in replay half"
    );
}
