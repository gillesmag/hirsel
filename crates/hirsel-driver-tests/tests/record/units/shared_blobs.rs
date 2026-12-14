use super::roots::rl9_record;
use hirsel_core_driver::native::Backend;
use hirsel_driver_fixtures::recording::u4_replay;
use hirsel_driver_fixtures::tape_run;

const P6_S1_FANOUT_BYTES: &str = r#"
fn worker(take s: Shared[Bytes]) -> u64 {
    let n = list.len(s)
    let mut sum = 0u64
    for i in 0u64 .. n {
        let b: u64 = int.narrow(s[i])
        sum = sum + b
    }
    sum
}

pub fn main(tasks: Tasks, out: Stdout) -> Result[(), Exit] waits {
    let mut buf: Bytes = list.with_capacity(512)
    for i in 0u64 .. 512 {
        let v: u8 = int.truncate((i * 17 + 3) % 251)
        list.push(mut buf, v)
    }
    let shared_buf: Shared[Bytes] = shared.new(take buf)
    let h0 = result.unwrap(task.spawn_unit(tasks, bytes 65536, shared.share(shared_buf), worker))
    let h1 = result.unwrap(task.spawn_unit(tasks, bytes 65536, shared.share(shared_buf), worker))
    let h2 = result.unwrap(task.spawn_unit(tasks, bytes 65536, shared.share(shared_buf), worker))
    let h3 = result.unwrap(task.spawn_unit(tasks, bytes 65536, shared.share(shared_buf), worker))
    let h4 = result.unwrap(task.spawn_unit(tasks, bytes 65536, shared.share(shared_buf), worker))
    let h5 = result.unwrap(task.spawn_unit(tasks, bytes 65536, shared.share(shared_buf), worker))
    let h6 = result.unwrap(task.spawn_unit(tasks, bytes 65536, shared.share(shared_buf), worker))
    let h7 = result.unwrap(task.spawn_unit(tasks, bytes 65536, take shared_buf, worker))
    let total = result.unwrap(task.join(take h0))
        + result.unwrap(task.join(take h1))
        + result.unwrap(task.join(take h2))
        + result.unwrap(task.join(take h3))
        + result.unwrap(task.join(take h4))
        + result.unwrap(task.join(take h5))
        + result.unwrap(task.join(take h6))
        + result.unwrap(task.join(take h7))
    if total != 508360 { return Error(Exit(status: 3)) }
    result.unwrap(stdout.write(out, "fanout8"))
    Ok(())
}
"#;

const P6_S1_FOREIGN_SHARED_AND_STRIDE: &str = r#"
type Bundle: shareable + cross { tag: Bytes, inner: Shared[Bytes] }
type Pack3: shareable + cross { a: u8, b: u8, c: u8 }
type Pack6: shareable + cross { a: u16, b: u16, c: u16 }

fn make_bytes(seed: u64, n: u64) -> Bytes {
    let mut b: Bytes = list.with_capacity(n)
    for i in 0u64 .. n {
        let v: u8 = int.truncate((i * 13 + seed) % 251)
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

fn maker(take c: Client[Shared[Bundle]]) -> Shared[Bytes] {
    let inner: Shared[Bytes] = shared.new(make_bytes(7, 200))
    let outer: Shared[Bundle] = shared.new(Bundle(tag: make_bytes(11, 64), inner: take inner))
    result.unwrap(conn.try_send(c, take outer))
    shared.new(make_bytes(19, 128))
}

fn stride_maker(take _unit: ()) -> (Shared[List[Pack3]], Shared[List[Pack6]]) {
    let mut p3: List[Pack3] = list.with_capacity(7)
    for i in 0u64 .. 7 {
        let v: u8 = int.truncate(i + 1)
        list.push(mut p3, Pack3(a: v, b: v + 10, c: v + 20))
    }
    let mut p6: List[Pack6] = list.with_capacity(5)
    for i in 0u64 .. 5 {
        let v: u16 = int.truncate(i + 1)
        list.push(mut p6, Pack6(a: v, b: v * 10, c: v * 100))
    }
    (shared.new(take p3), shared.new(take p6))
}

fn race_worker(take arg: (Shared[Bytes], Client[Shared[Bytes]])) -> u64 {
    let (incoming, back) = take arg
    let seen = sum_bytes(incoming)
    let own: Shared[Bytes] = shared.new(make_bytes(seen % 29, 96))
    result.unwrap(conn.try_send(back, take own))
    seen
}

pub fn main(tasks: Tasks, out: Stdout) -> Result[(), Exit] waits {
    // 1. Foreign nested-owner Shared[Bundle] sent via conn + Shared[Bytes] returned via result,
    //    both surviving their home helper and refunded when root drops them.
    let (c, i): (Client[Shared[Bundle]], Inbox[Shared[Bundle]]) = result.unwrap(conn.new(2, bytes 0))
    let mh = result.unwrap(task.spawn_unit(tasks, bytes 131072, take c, maker))
    let bundle = result.unwrap(conn.receive(i))
    let ret = result.unwrap(task.join(take mh))
    let s1 = sum_bytes(bundle.tag) + sum_bytes(bundle.inner) + sum_bytes(ret)
    {
        let _drop_bundle = take bundle
        let _drop_ret = take ret
    }

    // 2. Non-power-of-two element strides (3 bytes and 6 bytes) replayed as stand-ins.
    let sh = result.unwrap(task.spawn_unit(tasks, bytes 131072, (), stride_maker))
    let (s3, s6) = result.unwrap(task.join(take sh))
    let mut s2 = 0u64
    for idx in 0u64 .. list.len(s3) {
        let item = s3[idx]
        let a: u64 = int.narrow(item.a)
        let b: u64 = int.narrow(item.b)
        let d: u64 = int.narrow(item.c)
        s2 = s2 + a + b + d
    }
    for idx in 0u64 .. list.len(s6) {
        let item = s6[idx]
        let a: u64 = int.narrow(item.a)
        let b: u64 = int.narrow(item.b)
        let d: u64 = int.narrow(item.c)
        s2 = s2 + a + b + d
    }

    // 3. Parallel multi-unit Shared[Bytes] creation & foreign stand-in unpacking.
    let (rc, ri): (Client[Shared[Bytes]], Inbox[Shared[Bytes]]) = result.unwrap(conn.new(4, bytes 0))
    let seed_shared: Shared[Bytes] = shared.new(make_bytes(5, 160))
    let w0 = result.unwrap(task.spawn_unit(tasks, bytes 131072, (shared.share(seed_shared), conn.client(rc)), race_worker))
    let w1 = result.unwrap(task.spawn_unit(tasks, bytes 131072, (shared.share(seed_shared), conn.client(rc)), race_worker))
    let w2 = result.unwrap(task.spawn_unit(tasks, bytes 131072, (shared.share(seed_shared), conn.client(rc)), race_worker))
    let w3 = result.unwrap(task.spawn_unit(tasks, bytes 131072, (take seed_shared, take rc), race_worker))
    let mut s3_sum = 0u64
    for _ in 0u64 .. 4 {
        let back_buf = result.unwrap(conn.receive(ri))
        s3_sum = s3_sum + sum_bytes(back_buf)
    }
    let ws = result.unwrap(task.join(take w0))
        + result.unwrap(task.join(take w1))
        + result.unwrap(task.join(take w2))
        + result.unwrap(task.join(take w3))
    if s1 == 0 || s2 == 0 || s3_sum == 0 || ws == 0 {
        return Error(Exit(status: 3))
    }
    result.unwrap(stdout.write(out, "p6s1-ok"))
    Ok(())
}
"#;

#[test]
#[ignore = "explicit native integration target"]
fn p6_s1_shared_bytes_fanout_dedup_and_replay_parity() {
    hirsel_test_platform::openat2_required::require();
    use hirsel_tape_format::{BlobKind, Index, SharedPayload};

    let dir = tempfile::tempdir().unwrap();
    for backend in [Backend::Cranelift, Backend::Llvm] {
        let path = rl9_record(
            P6_S1_FANOUT_BYTES,
            dir.path(),
            "p6s1-fanout",
            backend,
            "fanout8",
        );
        let program = dir.path().join(format!("p6s1-fanout-{backend:?}"));

        let file = std::fs::File::open(&path).unwrap();
        let read_at = |at: u64, buf: &mut [u8]| std::os::unix::fs::FileExt::read_at(&file, buf, at);
        let (index, _) = Index::open(read_at).unwrap();
        assert_eq!(
            index.blobs().len(),
            1,
            "{backend:?}: 8-way Shared[Bytes] fan-out must store 1 blob"
        );
        let (&digest, entry) = index.blobs().iter().next().unwrap();
        assert_eq!(entry.kind, BlobKind::SharedPayload);
        let (kind, body) = index.read_blob(&digest, read_at).unwrap();
        assert_eq!(kind, BlobKind::SharedPayload);
        let payload = SharedPayload::decode(&body).unwrap();
        assert!(!payload.owners.is_empty());

        for only in [None, Some("root"), Some("root.0"), Some("root.7")] {
            let (code, out, err) = u4_replay(&program, &path, only);
            assert_eq!(
                (code, out.as_str(), err.as_str()),
                (Some(0), "", ""),
                "{backend:?} fanout only={only:?}"
            );
        }
    }
}

#[test]
#[ignore = "explicit native integration target"]
fn p6_s1_foreign_shared_nested_stride_parallel_and_across() {
    hirsel_test_platform::openat2_required::require();

    let dir = tempfile::tempdir().unwrap();
    for backend in [Backend::Cranelift, Backend::Llvm] {
        let path = rl9_record(
            P6_S1_FOREIGN_SHARED_AND_STRIDE,
            dir.path(),
            "p6s1-foreign",
            backend,
            "p6s1-ok",
        );
        let (v_code, v_out, v_err) = crate::command::request(
            &["tape".into(), "verify".into(), path.display().to_string()],
            dir.path(),
        );
        assert_eq!(
            v_code,
            Some(0),
            "{backend:?} tape verify human:\n{v_out}\n{v_err}"
        );
        assert!(
            v_out.contains("verify: consistent (sealed: 7, opaque: 0, pruned: 0, blobs:"),
            "{backend:?} unexpected verify output: {v_out}"
        );
        let (vj_code, vj_out, vj_err) = crate::command::request(
            &[
                "tape".into(),
                "verify".into(),
                path.display().to_string(),
                "--json".into(),
            ],
            dir.path(),
        );
        assert_eq!(
            vj_code,
            Some(0),
            "{backend:?} tape verify json:\n{vj_out}\n{vj_err}"
        );
        let vj_env: serde_json::Value = serde_json::from_str(&vj_out).unwrap();
        assert_eq!(vj_env["result"]["consistent"], true, "{vj_env}");
        assert_eq!(vj_env["result"]["sealed"], 7, "{vj_env}");

        let program = dir.path().join(format!("p6s1-foreign-{backend:?}"));
        for only in [
            None,
            Some("root"),
            Some("root.0"),
            Some("root.1"),
            Some("root.2"),
            Some("root.5"),
        ] {
            let (code, out, err) = u4_replay(&program, &path, only);
            assert_eq!(
                (code, out.as_str(), err.as_str()),
                (Some(0), "", ""),
                "{backend:?} foreign only={only:?}"
            );
        }

        let other_src = P6_S1_FANOUT_BYTES.replace("status: 3", "status: 4");
        let fanout_path = rl9_record(
            P6_S1_FANOUT_BYTES,
            dir.path(),
            "p6s1-across-rec",
            backend,
            "fanout8",
        );
        let _ = rl9_record(
            &other_src,
            dir.path(),
            "p6s1-across-other",
            backend,
            "fanout8",
        );
        let other_prog = dir.path().join(format!("p6s1-across-other-{backend:?}"));
        let argv = [
            "--hirsel-replay-recording",
            "diagnose",
            fanout_path.to_str().unwrap(),
        ];
        let (code, out, err) = tape_run(&other_prog, &argv, None);
        assert_eq!(code, Some(2), "{backend:?} across Shared[Bytes]: {err}");
        assert_eq!(out, "", "{backend:?} across stdout");
        assert!(
            err.contains(
                "replay: refused: a Shared holder with owners arriving in a replay of another revision"
            ),
            "{backend:?} across stderr: {err}"
        );
    }
}
