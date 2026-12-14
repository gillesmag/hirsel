use crate::runtime::env_record_runtime;
use crate::support::{native_options, source_request};
use hirsel_core_driver::prelude::*;
use hirsel_core_driver::{Driver, Meter, native::Backend, package};
use hirsel_core_ids::DefPath;
use hirsel_core_resolve::PackageManifest;
use hirsel_driver_fixtures::recording::u4_replay;
use hirsel_pkg::grant::kind as grant_kind;
use std::os::unix::fs::FileExt;
use std::path::Path;
use std::process::Command;

const P2_S4_FANOUT_1W_4R: &str = r#"
fn make_payload(v: u64) -> Bytes {
    let mut b: Bytes = list.with_capacity(64)
    for i in 0u64 .. 64 {
        let byte: u8 = int.truncate((v * 31 + i * 7 + 3) % 251)
        list.push(mut b, byte)
    }
    b
}

fn sum_payload(b: Bytes) -> u64 {
    let mut acc = 0u64
    for i in 0u64 .. list.len(b) {
        let w: u64 = int.narrow(b[i])
        acc = acc + w
    }
    acc
}

fn reader_unit(take arg: (Reader[Bytes], Client[Client[u64]])) -> u64 waits {
    let (r, reg_tx) = take arg
    let (wake_tx, wake_rx): (Client[u64], Inbox[u64]) = result.unwrap(conn.new(16, bytes 0))
    let mut seen = 0u64
    let mut checksum = 0u64
    // Perform 8 consecutive `posted.read` calls on initial version before signaling writer,
    // guaranteeing inline `repeat_count == 8` coalescing on `Arrival::PostedRead`.
    for _i in 0u64 .. 8 {
        let snap = posted.read(r)
        if snap.version < seen { return 0 }
        seen = snap.version
        checksum = checksum + sum_payload(snap.value)
    }
    // Also perform 8 consecutive `read_if_newer(r, seen)` calls before writer advances,
    // guaranteeing `ReadIfNewerNone` coalescing (`repeat_count == 8`) as well.
    for _j in 0u64 .. 8 {
        match posted.read_if_newer(r, seen) {
            None => {}
            Some(p) => {
                seen = p.version
                checksum = checksum + sum_payload(p.value)
            }
        }
    }
    // Hand our wakeup Client to the writer: writer starts publishing v2..v100 after all 4 register.
    result.unwrap(conn.try_send(reg_tx, take wake_tx))
    // Poll `read_if_newer` and yield cleanly via `conn.receive(wake_rx)` so `workers=4` never
    // starves the writer unit; every wakeup also creates a real happens-before edge for C7!
    while seen < 100 {
        let mut advanced = false
        for _p in 0u64 .. 4 {
            match posted.read_if_newer(r, seen) {
                None => {}
                Some(p) => {
                    if p.version <= seen { return 0 }
                    seen = p.version
                    checksum = checksum + sum_payload(p.value)
                    advanced = true
                }
            }
        }
        if seen < 100 && !advanced {
            match conn.receive(wake_rx) {
                Ok(min_v) => {
                    // Causal monotonicity: writer sent `min_v` AFTER publishing `min_v`.
                    let snap = posted.read(r)
                    if snap.version < min_v || snap.version < seen { return 0 }
                    seen = snap.version
                    checksum = checksum + sum_payload(snap.value)
                }
                Error(_) => {
                    let snap = posted.read(r)
                    if snap.version < seen { return 0 }
                    seen = snap.version
                    checksum = checksum + sum_payload(snap.value)
                }
            }
        }
    }
    checksum
}

pub fn main(tasks: Tasks, out: Stdout) -> Result[(), Exit] waits {
    let first: Shared[Bytes] = shared.new(make_payload(1))
    let (pub_h, r0) = posted.new(take first)
    let r1 = posted.reader(r0)
    let r2 = posted.reader(r0)
    let r3 = posted.reader(r0)

    let (reg_c, reg_i): (Client[Client[u64]], Inbox[Client[u64]]) = result.unwrap(conn.new(4, bytes 0))
    let h0 = result.unwrap(task.spawn_unit(tasks, bytes 131072, (take r0, conn.client(reg_c)), reader_unit))
    let h1 = result.unwrap(task.spawn_unit(tasks, bytes 131072, (take r1, conn.client(reg_c)), reader_unit))
    let h2 = result.unwrap(task.spawn_unit(tasks, bytes 131072, (take r2, conn.client(reg_c)), reader_unit))
    let h3 = result.unwrap(task.spawn_unit(tasks, bytes 131072, (take r3, take reg_c), reader_unit))

    // Wait for all 4 readers to complete their initial coalesced polls on v1.
    let w0 = result.unwrap(conn.receive(reg_i))
    let w1 = result.unwrap(conn.receive(reg_i))
    let w2 = result.unwrap(conn.receive(reg_i))
    let w3 = result.unwrap(conn.receive(reg_i))

    // Publish versions 2..=100, pinging readers every 10 versions and at 100.
    for v in 2u64 .. 101 {
        let s: Shared[Bytes] = shared.new(make_payload(v))
        let ver = posted.publish(pub_h, take s)
        if ver != v { return Error(Exit(status: 2)) }
        if v % 10 == 0 {
            let _ = conn.try_send(w0, v)
            let _ = conn.try_send(w1, v)
            let _ = conn.try_send(w2, v)
            let _ = conn.try_send(w3, v)
        }
    }

    let c0 = result.unwrap(task.join(take h0))
    let c1 = result.unwrap(task.join(take h1))
    let c2 = result.unwrap(task.join(take h2))
    let c3 = result.unwrap(task.join(take h3))
    if c0 == 0 || c1 == 0 || c2 == 0 || c3 == 0 {
        return Error(Exit(status: 3))
    }
    result.unwrap(stdout.write(out, "posted-s4-ok"))
    Ok(())
}
"#;

const P2_S4_CROSSING_AND_SURVIVOR: &str = r#"
fn read_u64(x: u64) -> u64 noalloc {
    x
}

fn maker(take _u: ()) -> (Publisher[u64], Reader[u64]) {
    let s1: Shared[u64] = shared.new(100u64)
    let (p, r) = posted.new(take s1)
    let s2: Shared[u64] = shared.new(200u64)
    let _ = posted.publish(p, take s2)
    (take p, take r)
}

pub fn main(tasks: Tasks, out: Stdout) -> Result[(), Exit] waits {
    let h = result.unwrap(task.spawn_unit(tasks, bytes 65536, (), maker))
    let (p, r) = result.unwrap(task.join(take h))
    let snap2 = posted.read(r)
    if snap2.version != 2u64 || read_u64(snap2.value) != 200u64 {
        return Error(Exit(status: 2))
    }
    let s3: Shared[u64] = shared.new(300u64)
    let v3 = posted.publish(p, take s3)
    if v3 != 3u64 {
        return Error(Exit(status: 3))
    }
    let snap3 = posted.read(r)
    if snap3.version != 3u64 || read_u64(snap3.value) != 300u64 {
        return Error(Exit(status: 4))
    }
    result.unwrap(stdout.write(out, "posted-survivor-ok"))
    Ok(())
}
"#;

fn check_source(
    source: &str,
    dir: &Path,
    name: &str,
) -> std::sync::Arc<hirsel_core_driver::CheckProduct> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut request = source_request(source, dir);
    request.inputs.packages[1] =
        PackageManifest::directory(&root.join("core/core"), package("core"), true).unwrap();
    let product = Driver::new(hirsel_compiler_id::IDENTITY)
        .check(request, &mut Meter::new(false))
        .unwrap();
    assert!(product.accepted(), "{name}: {:?}", product.diagnostics);
    product
}

fn build_checked(
    product: &hirsel_core_driver::CheckProduct,
    dir: &Path,
    name: &str,
    backend: Backend,
    workers: u32,
) -> std::path::PathBuf {
    let entry = DefPath::from_full("app@1/main/main").unwrap();
    let mut options = native_options(backend, dir);
    options.runtime = env_record_runtime();
    options.recording = true;
    options.workers = Some(workers);
    options.grant_mask = ["Tasks", "Stdout"]
        .iter()
        .fold(0, |m, g| m | 1 << grant_kind(g).unwrap());
    options.output = dir.join(format!("{name}-{backend:?}-w{workers}"));
    product.build(&entry, &options).unwrap().executable
}

#[test]
#[ignore = "explicit native integration target"]
fn p2_s4_posted_law5_fanout_workers_single_unit_coalesce_verify_and_tamper() {
    hirsel_test_platform::openat2_required::require();
    use hirsel_tape_format::{Arrival, END, Frame, Index, verify};

    let dir = tempfile::tempdir().unwrap();
    let product = check_source(P2_S4_FANOUT_1W_4R, dir.path(), "p2s4");
    for backend in [Backend::Cranelift, Backend::Llvm] {
        let prog_w4 = build_checked(&product, dir.path(), "p2s4", backend, 4);
        let prog_w1 = build_checked(&product, dir.path(), "p2s4", backend, 1);
        let prog_w8 = build_checked(&product, dir.path(), "p2s4", backend, 8);

        let tape_path = dir.path().join(format!("p2s4-{backend:?}.tape"));
        let output = Command::new(&prog_w4)
            .env("HIRSEL_RECORD", &tape_path)
            .output()
            .unwrap();
        let (out, err) = (
            String::from_utf8(output.stdout).unwrap(),
            String::from_utf8(output.stderr).unwrap(),
        );
        assert_eq!(
            (output.status.code(), out.as_str()),
            (Some(0), "posted-s4-ok"),
            "{backend:?} record stderr: {err}"
        );
        assert!(!err.contains("truncated"), "{backend:?} truncated: {err}");

        let file = std::fs::File::open(&tape_path).unwrap();
        let read_at = |at: u64, buf: &mut [u8]| file.read_at(buf, at);
        let report = verify::verify(read_at).unwrap();
        assert!(
            report.is_consistent(),
            "{backend:?} verify violations: {:?}",
            report.violations
        );
        assert_eq!(report.sealed, 5, "{backend:?}: 1 writer + 4 readers");
        assert_eq!(report.opaque, 0);
        assert_eq!(report.pruned, 0);
        assert_eq!(
            report.blobs, 100,
            "{backend:?}: BLOB_STREAM stores each of v1..v100 once"
        );
        let (vc, vo, ve) = crate::command::request(
            &[
                "tape".into(),
                "verify".into(),
                tape_path.display().to_string(),
            ],
            dir.path(),
        );
        assert_eq!(vc, Some(0), "{backend:?} cli verify:\n{vo}\n{ve}");
        assert_eq!(
            vo.trim(),
            "verify: consistent (sealed: 5, opaque: 0, pruned: 0, blobs: 100)"
        );
        let (vjc, vjo, vje) = crate::command::request(
            &[
                "tape".into(),
                "verify".into(),
                tape_path.display().to_string(),
                "--json".into(),
            ],
            dir.path(),
        );
        assert_eq!(vjc, Some(0), "{backend:?} cli verify json:\n{vjo}\n{vje}");
        let vj: serde_json::Value = serde_json::from_str(&vjo).unwrap();
        assert_eq!(vj["result"]["consistent"], true, "{vj}");
        assert_eq!(vj["result"]["sealed"], 5, "{vj}");
        assert_eq!(vj["result"]["blobs"], 100, "{vj}");

        let (mut index, hdr) = Index::open(read_at).unwrap();
        let mut max_repeat = 0u64;
        for stream_id in 1u32..=4 {
            let mut blocks = index.take(stream_id).unwrap();
            let mut decoder = blocks.decoder(read_at).unwrap();
            while let Some((flags, payload)) = blocks.next(read_at).unwrap() {
                for frame in decoder.block(payload, flags & END != 0).unwrap() {
                    if let Frame::Take { body, .. } = frame
                        && let Arrival::PostedRead(pr) = body.arrival()
                    {
                        assert!(pr.repeat_count >= 1);
                        max_repeat = max_repeat.max(pr.repeat_count);
                    }
                }
            }
        }
        assert!(
            max_repeat >= 8,
            "{backend:?}: expected coalesced repeat_count >= 8, got {max_repeat}"
        );

        for (label, prog) in [("w1", &prog_w1), ("w8", &prog_w8)] {
            let (code, out, err) = u4_replay(prog, &tape_path, None);
            assert_eq!(
                (code, out.as_str(), err.as_str()),
                (Some(0), "", ""),
                "{backend:?} full replay {label}"
            );
        }

        for unit in ["root", "root.0", "root.1", "root.3"] {
            let (code, out, err) = u4_replay(&prog_w1, &tape_path, Some(unit));
            assert_eq!(
                (code, out.as_str(), err.as_str()),
                (Some(0), "", ""),
                "{backend:?} standalone --unit {unit}"
            );
        }

        let (tamper_index, _) = Index::open(read_at).unwrap();
        let mut t_index = Index::open(read_at).unwrap().0;
        let mut r1_blocks = t_index.take(2).unwrap();
        let mut r1_dec = r1_blocks.decoder(read_at).unwrap();
        let mut target_digest = None;
        'find_digest: while let Some((flags, payload)) = r1_blocks.next(read_at).unwrap() {
            for frame in r1_dec.block(payload, flags & END != 0).unwrap() {
                if let Frame::Take { body, .. } = frame
                    && let Arrival::PostedRead(pr) = body.arrival()
                    && let Some(d) = pr.blob_digest
                {
                    target_digest = Some(d);
                    break 'find_digest;
                }
            }
        }
        let target_digest = target_digest.expect("root.1 read a blob");
        let entry = tamper_index.blobs().get(&target_digest).unwrap();
        let slice = entry.chunks[0];
        let mut tampered = std::fs::read(&tape_path).unwrap();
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
        let tampered_path = dir.path().join(format!("p2s4-{backend:?}-tampered.tape"));
        std::fs::write(&tampered_path, &tampered).unwrap();

        let tf = std::fs::File::open(&tampered_path).unwrap();
        let bad_rep = verify::verify(|at, buf| tf.read_at(buf, at)).unwrap();
        assert!(
            bad_rep.violations.iter().any(|v| matches!(
                v,
                verify::Violation::BlobDigestMismatch { digest, .. } if *digest == target_digest
            )),
            "{backend:?}: expected BlobDigestMismatch, got {:?}",
            bad_rep.violations
        );
        let (tvc, _tvo, tve) = crate::command::request(
            &[
                "tape".into(),
                "verify".into(),
                tampered_path.display().to_string(),
            ],
            dir.path(),
        );
        assert_eq!(tvc, Some(1), "{backend:?} tampered cli verify:\n{tve}");
        assert!(
            tve.contains("verify: BlobDigestMismatch"),
            "{backend:?} tampered cli verify stderr:\n{tve}"
        );
        let (tvjc, tvjo, tvje) = crate::command::request(
            &[
                "tape".into(),
                "verify".into(),
                tampered_path.display().to_string(),
                "--json".into(),
            ],
            dir.path(),
        );
        assert_eq!(
            tvjc,
            Some(1),
            "{backend:?} tampered cli verify json:\n{tvjo}\n{tvje}"
        );
        let tvj: serde_json::Value = serde_json::from_str(&tvjo).unwrap();
        assert_eq!(tvj["result"]["consistent"], false, "{tvj}");
        assert_eq!(
            tvj["result"]["violations"][0]["kind"], "BlobDigestMismatch",
            "{tvj}"
        );

        let (code, _out, err) = u4_replay(&prog_w1, &tampered_path, Some("root.1"));
        assert_eq!(
            code,
            Some(1),
            "{backend:?} tampered replay must exit 1: {err}"
        );
        assert!(
            err.contains("Corrupt"),
            "{backend:?} tampered replay must report Corrupt, got: {err}"
        );
    }
}

#[test]
#[ignore = "explicit native integration target"]
fn p2_s4_posted_crossing_publisher_and_survivor_handover() {
    hirsel_test_platform::openat2_required::require();
    use hirsel_tape_format::verify;

    let dir = tempfile::tempdir().unwrap();
    let product = check_source(P2_S4_CROSSING_AND_SURVIVOR, dir.path(), "p2s4-surv");
    for backend in [Backend::Cranelift, Backend::Llvm] {
        let prog = build_checked(&product, dir.path(), "p2s4-surv", backend, 2);
        let tape_path = dir.path().join(format!("p2s4-surv-{backend:?}.tape"));
        let output = Command::new(&prog)
            .env("HIRSEL_RECORD", &tape_path)
            .output()
            .unwrap();
        let (out, err) = (
            String::from_utf8(output.stdout).unwrap(),
            String::from_utf8(output.stderr).unwrap(),
        );
        assert_eq!(
            (output.status.code(), out.as_str()),
            (Some(0), "posted-survivor-ok"),
            "{backend:?} record stderr: {err}"
        );
        assert!(!err.contains("truncated"), "{backend:?} truncated: {err}");

        let file = std::fs::File::open(&tape_path).unwrap();
        let report = verify::verify(|at, buf| file.read_at(buf, at)).unwrap();
        assert!(
            report.is_consistent(),
            "{backend:?} survivor verify violations: {:?}",
            report.violations
        );
        assert_eq!(report.sealed, 2);

        for only in [None, Some("root"), Some("root.0")] {
            let (code, out, err) = u4_replay(&prog, &tape_path, only);
            assert_eq!(
                (code, out.as_str(), err.as_str()),
                (Some(0), "", ""),
                "{backend:?} survivor replay only={only:?}"
            );
        }
    }
}
