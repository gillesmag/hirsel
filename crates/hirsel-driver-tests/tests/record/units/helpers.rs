use crate::runtime::env_record_runtime;
use crate::support::{native_options, source_request};
use hirsel_core_driver::prelude::*;
use hirsel_core_driver::{Driver, Meter, native::Backend, native::ReplayPlan, package};
use hirsel_core_ids::DefPath;
use hirsel_core_resolve::PackageManifest;
use hirsel_driver_fixtures::recording::{
    frame_position, u4_blocks, u4_patched, u4_replay, u4_stream, u4_take_to_99, unit_streams,
};
use hirsel_driver_fixtures::tape_run;
use hirsel_pkg::grant::kind as grant_kind;
use std::path::Path;

const U4_UNITS: &str = r#"
fn twice(take n: u64) -> u64 { n * 2 }

fn next(take n: u64) -> u64 { n + 1 }

pub fn main(tasks: Tasks, out: Stdout) -> Result[(), Exit] waits {
    let h = result.unwrap(task.spawn_unit(tasks, bytes 65536, 21, twice))
    let g = result.unwrap(task.spawn_unit(tasks, bytes 65536, 4, next))
    let a = result.unwrap(task.join(take h))
    let b = result.unwrap(task.join(take g))
    if a != 42 || b != 5 { return Error(Exit(status: 3)) }
    result.unwrap(stdout.write(out, "units"))
    Ok(())
}
"#;

#[test]
#[ignore = "explicit native integration target"]
fn u4_root_replays_its_helper_takes() {
    hirsel_test_platform::openat2_required::require();
    use hirsel_tape_format::{Frame, Index, op};
    use std::os::unix::fs::FileExt;

    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let dir = tempfile::tempdir().unwrap();
    let mut request = source_request(U4_UNITS, dir.path());
    request.inputs.packages[1] =
        PackageManifest::directory(&root.join("core/core"), package("core"), true).unwrap();
    let product = Driver::new(hirsel_compiler_id::IDENTITY)
        .check(request, &mut Meter::new(false))
        .unwrap();
    assert!(product.accepted(), "{:?}", product.diagnostics);
    let entry = DefPath::from_full("app@1/main/main").unwrap();
    for backend in [Backend::Cranelift, Backend::Llvm] {
        let mut options = native_options(backend, dir.path());
        options.runtime = env_record_runtime();
        options.recording = true;
        options.grant_mask = ["Tasks", "Stdout"]
            .iter()
            .fold(0, |m, g| m | 1 << grant_kind(g).unwrap());
        options.cas = dir.path().join(format!("u4-store-{backend:?}"));
        options.output = dir.path().join(format!("u4-{backend:?}"));
        let program = product.build(&entry, &options).unwrap().executable;
        let path = dir.path().join(format!("u4-{backend:?}.tape"));
        let (code, out, err) = tape_run(&program, &[], Some(&path));
        assert_eq!(
            (code, out.as_str()),
            (Some(0), "units"),
            "{backend:?}: {err}"
        );
        let tape = std::fs::read(&path).unwrap();

        let file = std::fs::File::open(&path).unwrap();
        let read = |at: u64, b: &mut [u8]| file.read_at(b, at);
        let (mut index, header) = Index::open(read).unwrap();
        let paths: Vec<_> = index.paths().collect();
        let names: Vec<_> = paths.iter().map(|(_, n)| n.as_str()).collect();
        assert_eq!(names, ["root", "root.0", "root.1"], "{backend:?}");
        let gone = paths[2].0;
        let mut blocks = index.take(0).unwrap();
        let mut decoder = blocks.decoder(read).unwrap();
        let mut frames = Vec::new();
        while let Some((flags, payload)) = blocks.next(read).unwrap() {
            frames.extend(
                decoder
                    .block(payload, flags & hirsel_tape_format::END != 0)
                    .unwrap(),
            );
        }
        let shape: Vec<_> = frames
            .iter()
            .filter(|f| !matches!(f, Frame::Turn { .. }))
            .map(|f| match f {
                Frame::Op { op: o, .. } if *o == op::UNIT_SPAWN => "spawn",
                Frame::Op { .. } => "op",
                Frame::Take { .. } => "take",
                Frame::End { .. } => "end",
                Frame::Grant { .. } => "grant",
                _ => "other",
            })
            .collect();
        assert_eq!(
            shape,
            [
                "grant", "grant", "spawn", "spawn", "take", "take", "op", "end"
            ],
            "{backend:?}: {frames:?}"
        );
        assert_eq!(
            frames.first(),
            Some(&Frame::Turn {
                gap: 0,
                task: 0,
                slice: false
            })
        );
        let first_take = frames
            .iter()
            .position(|f| matches!(f, Frame::Take { .. }))
            .unwrap()
            + 1;

        for unit in [None, Some("root.0")] {
            let (code, out, err) = u4_replay(&program, &path, unit);
            assert_eq!(
                (code, out.as_str(), err.as_str()),
                (Some(0), "", ""),
                "{backend:?} {unit:?}"
            );
        }

        let blocks = u4_blocks(&tape);
        let dropped: Vec<u8> = blocks
            .iter()
            .filter(|b| u4_stream(b) != gone)
            .flat_map(|b| b.iter().copied())
            .collect();
        let missing = dir.path().join(format!("u4-{backend:?}-missing.tape"));
        std::fs::write(&missing, &dropped).unwrap();
        let (code, out, err) = u4_replay(&program, &missing, None);
        assert_eq!(
            (code, out.as_str(), err.as_str()),
            (Some(1), "", "replay: Truncated at 0 in root.1\n"),
            "{backend:?}"
        );
        let (code, out, err) = u4_replay(&program, &missing, Some("root"));
        assert_eq!(
            (code, out.as_str(), err.as_str()),
            (Some(0), "", ""),
            "{backend:?}"
        );
        let recording = options.clone();
        options.grant_mask = 0;
        options.replay = Some(ReplayPlan {
            path: missing.to_str().unwrap().into(),
            diagnose: false,
        });
        options.output = dir.path().join(format!("u4-{backend:?}-replay"));
        let replay = product.build(&entry, &options).unwrap().executable;
        options = recording;
        let (code, out, err) = tape_run(&replay, &[], None);
        assert_eq!(
            (code, out.as_str(), err.as_str()),
            (Some(1), "", "replay: Truncated at 0 in root.1\n"),
            "{backend:?}: package replay"
        );

        let wrong = u4_patched(&tape, &header.tape_id, 0, u4_take_to_99(&[42, 5]));
        let corrupt = dir.path().join(format!("u4-{backend:?}-take.tape"));
        std::fs::write(&corrupt, &wrong).unwrap();
        let (code, out, err) = u4_replay(&program, &corrupt, Some("root"));
        assert_eq!((code, out.as_str()), (Some(1), ""), "{backend:?}: {err}");
        assert!(
            err.lines().any(|l| l
                .starts_with(&format!("replay: Diverged(Take) at {first_take} in root "))
                && l.contains("no helper with ordinal 99")),
            "{backend:?}: {err}"
        );
    }
}

const U5_ENDS: &str = r#"
type Nap { clock: Clock, until: u64 }

fn boom(take n: u64) -> u64 {
    let mut m = string.with_capacity(40)
    string.push(mut m, "boom ")
    string.push(mut m, "\(n)")
    fail(take m)
}

fn nap(take x: Nap) -> u64 waits {
    host.sleep_until(x.clock, x.until)
    1
}

pub fn main(tasks: Tasks, clock: Clock, out: Stdout) -> Result[(), Exit] waits {
    let f = result.unwrap(task.spawn_unit(tasks, bytes 65536, 5, boom))
    match task.join(take f) { Error(Failed(take causes)) => { let _ = take causes; }, _ => return Error(Exit(status: 3)) }
    let mut c = result.unwrap(task.spawn_unit(tasks, bytes 65536, Nap(clock: clock, until: 18446744073709551615), nap))
    task.cancel(mut c)
    match task.join(take c) { Error(Cancelled(take causes)) => { let _ = take causes; }, _ => return Error(Exit(status: 4)) }
    result.unwrap(stdout.write(out, "units"))
    Ok(())
}
"#;

#[test]
#[ignore = "explicit native integration target"]
fn u5_failed_and_cancelled_helper_ends_replay() {
    hirsel_test_platform::openat2_required::require();
    use hirsel_tape_format::{Arrival, Frame, HelperOutcome, Index, op};
    use std::os::unix::fs::FileExt;

    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let dir = tempfile::tempdir().unwrap();
    let mut request = source_request(U5_ENDS, dir.path());
    request.inputs.packages[1] =
        PackageManifest::directory(&root.join("core/core"), package("core"), true).unwrap();
    let product = Driver::new(hirsel_compiler_id::IDENTITY)
        .check(request, &mut Meter::new(false))
        .unwrap();
    assert!(product.accepted(), "{:?}", product.diagnostics);
    let entry = DefPath::from_full("app@1/main/main").unwrap();
    for backend in [Backend::Cranelift, Backend::Llvm] {
        let mut options = native_options(backend, dir.path());
        options.runtime = env_record_runtime();
        options.recording = true;
        options.grant_mask = ["Tasks", "Clock", "Stdout"]
            .iter()
            .fold(0, |m, g| m | 1 << grant_kind(g).unwrap());
        options.cas = dir.path().join(format!("u5-store-{backend:?}"));
        options.output = dir.path().join(format!("u5-{backend:?}"));
        let program = product.build(&entry, &options).unwrap().executable;
        let path = dir.path().join(format!("u5-{backend:?}.tape"));
        let (code, out, err) = tape_run(&program, &[], Some(&path));
        assert_eq!(
            (code, out.as_str()),
            (Some(0), "units"),
            "{backend:?}: {err}"
        );
        let tape = std::fs::read(&path).unwrap();
        let file = std::fs::File::open(&path).unwrap();
        let read = |at: u64, b: &mut [u8]| file.read_at(b, at);
        let (index, header) = Index::open(read).unwrap();
        let paths: std::collections::BTreeMap<String, u32> =
            index.paths().map(|(s, n)| (n, s)).collect();
        let names: Vec<_> = paths.keys().map(String::as_str).collect();
        assert_eq!(names, ["root", "root.0", "root.1"], "{backend:?}");
        let streams = unit_streams(&path, &format!("{backend:?}"), &names);
        let root = &streams[0].1;
        let failed = root
            .iter()
            .position(|frame| {
                matches!(frame, Frame::Take { body, .. }
                if matches!(body.arrival(), Arrival::HelperEnd(_, HelperOutcome::Failed(_), ..)))
            })
            .expect("failed helper end")
            + 1;
        let cancel = root
            .iter()
            .position(|frame| {
                matches!(
                    frame,
                    Frame::Op {
                        op: op::UNIT_CANCEL,
                        ..
                    }
                )
            })
            .expect("unit cancellation")
            + 1;

        for unit in [None, Some("root"), Some("root.0"), Some("root.1")] {
            let (code, out, err) = u4_replay(&program, &path, unit);
            assert_eq!(
                (code, out.as_str(), err.as_str()),
                (Some(0), "", ""),
                "{backend:?} {unit:?}"
            );
        }
        let one_line = |tape: &[u8], name: &str, prefix: &str| {
            let corrupt = dir.path().join(format!("u5-{backend:?}-{name}.tape"));
            std::fs::write(&corrupt, tape).unwrap();
            let (code, out, err) = u4_replay(&program, &corrupt, None);
            assert_eq!(
                (code, out.as_str()),
                (Some(1), ""),
                "{backend:?} {name}: {err}"
            );
            let lines: Vec<_> = err.lines().collect();
            assert!(
                matches!(&lines[..], [l] if l.starts_with(prefix)),
                "{backend:?} {name}: {err}"
            );
        };

        let wrong = u4_patched(&tape, &header.tape_id, 0, |payload| {
            let Some(at) = payload
                .windows(5)
                .position(|w| w[0] == 4 && w[2] == 1 && w[3] == 1 && w[4] == 4)
            else {
                return false;
            };
            payload[at + 1] = 99;
            true
        });
        one_line(
            &wrong,
            "failed",
            &format!("replay: Diverged(Take) at {failed} in root "),
        );

        let wrong = u4_patched(&tape, &header.tape_id, 0, |payload| {
            let Some(at) = payload
                .windows(5)
                .position(|w| w[0] == 167 && w[2..] == [0, 0, 0])
            else {
                return false;
            };
            payload[at + 1] = 99;
            true
        });
        one_line(
            &wrong,
            "cancel",
            &format!("replay: Diverged(Object) at {cancel} in root "),
        );

        let wrong = u4_patched(&tape, &header.tape_id, paths["root.0"], |payload| {
            let Some(at) = payload.windows(6).position(|w| w == b"boom 5") else {
                return false;
            };
            payload[at + 3] = b'n';
            true
        });
        one_line(
            &wrong,
            "message",
            "replay: Diverged(Outcome) at 2 in root.0 ",
        );
    }
}

const U5_ITEMS: &str = r#"
pub fn main(out: Stdout) -> Result[(), Exit] waits {
    let (c, inbox): (Client[u64], Inbox[u64]) = result.unwrap(conn.new(2, bytes 0))
    result.unwrap(conn.send(c, 5))
    result.unwrap(conn.send(c, 7))
    let a = result.unwrap(conn.receive(inbox))
    let b = result.unwrap(conn.receive(inbox))
    if a * 10 + b != 57 { return Error(Exit(status: 3)) }
    result.unwrap(stdout.write(out, "conn"))
    Ok(())
}
"#;

#[test]
#[ignore = "explicit native integration target"]
fn u5_items_replay_from_their_takes() {
    hirsel_test_platform::openat2_required::require();

    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let dir = tempfile::tempdir().unwrap();
    let mut request = source_request(U5_ITEMS, dir.path());
    request.inputs.packages[1] =
        PackageManifest::directory(&root.join("core/core"), package("core"), true).unwrap();
    let product = Driver::new(hirsel_compiler_id::IDENTITY)
        .check(request, &mut Meter::new(false))
        .unwrap();
    assert!(product.accepted(), "{:?}", product.diagnostics);
    let entry = DefPath::from_full("app@1/main/main").unwrap();
    for backend in [Backend::Cranelift, Backend::Llvm] {
        let mut options = native_options(backend, dir.path());
        options.runtime = env_record_runtime();
        options.recording = true;
        options.grant_mask = 1 << grant_kind("Stdout").unwrap();
        options.cas = dir.path().join(format!("u5i-store-{backend:?}"));
        options.output = dir.path().join(format!("u5i-{backend:?}"));
        let program = product.build(&entry, &options).unwrap().executable;
        let path = dir.path().join(format!("u5i-{backend:?}.tape"));
        let (code, out, err) = tape_run(&program, &[], Some(&path));
        assert_eq!(
            (code, out.as_str()),
            (Some(0), "conn"),
            "{backend:?}: {err}"
        );
        let frames = unit_streams(&path, &format!("{backend:?}"), &["root"]);
        let (code, out, err) = u4_replay(&program, &path, None);
        assert_eq!(
            (code, out.as_str(), err.as_str()),
            (Some(0), "", ""),
            "{backend:?}: {:#?}",
            frames[0].1
        );
        let tape = std::fs::read(&path).unwrap();
        let tape_id = hirsel_tape_format::Index::open(|at: u64, b: &mut [u8]| {
            std::os::unix::fs::FileExt::read_at(&std::fs::File::open(&path).unwrap(), b, at)
        })
        .unwrap()
        .1
        .tape_id;
        let one_line = |name: &str, window: &[u8], at: usize, prefix: &str| {
            let wrong = u4_patched(&tape, &tape_id, 0, |payload| {
                let Some(i) = payload.windows(window.len()).position(|w| w == window) else {
                    return false;
                };
                payload[i + at] = 99;
                true
            });
            let corrupt = dir.path().join(format!("u5i-{backend:?}-{name}.tape"));
            std::fs::write(&corrupt, wrong).unwrap();
            let (code, out, err) = u4_replay(&program, &corrupt, None);
            assert_eq!(
                (code, out.as_str()),
                (Some(1), ""),
                "{backend:?} {name}: {err}"
            );
            let lines: Vec<_> = err.lines().collect();
            assert!(
                matches!(&lines[..], [l] if l.starts_with(prefix)),
                "{backend:?} {name}: {err}"
            );
        };
        one_line(
            "send",
            &[165, 3, 10, 8, 5],
            1,
            &format!(
                "replay: Diverged(Object) at {} in root ",
                frame_position(&frames[0].1, 2)
            ),
        );
        one_line(
            "item",
            &[0, 2, 8, 5],
            1,
            &format!(
                "replay: Diverged(Take) at {} in root ",
                frame_position(&frames[0].1, 4)
            ),
        );
        one_line(
            "close",
            &[3, 2, 0, 0, 0],
            1,
            &format!(
                "replay: Diverged(Object) at {} in root ",
                frame_position(&frames[0].1, 8)
            ),
        );
    }
}

const U5_SECRETS: &str = r#"
fn bounce(take k: Secret) -> Secret waits {
    let (c, i): (Client[Secret], Inbox[Secret]) = result.unwrap(conn.new(1, bytes 0))
    result.unwrap(conn.send(c, take k))
    result.unwrap(conn.receive(i))
}

pub fn main(tasks: Tasks, out: Stdout) -> Result[(), Exit] waits {
    let mut b: Bytes = list.with_capacity(1)
    list.push(mut b, 5)
    let s = result.unwrap(secret.seal(take b, "mac"))
    let (c, i): (Client[Secret], Inbox[Secret]) = result.unwrap(conn.new(1, bytes 0))
    result.unwrap(conn.send(c, take s))
    let k = result.unwrap(conn.receive(i))
    let h = result.unwrap(task.spawn_unit(tasks, bytes 65536, take k, bounce))
    let back = result.unwrap(task.join(take h))
    result.unwrap(conn.send(c, take back))
    let last = result.unwrap(conn.receive(i))
    result.unwrap(stdout.write(out, "secret"))
    Ok(())
}
"#;

#[test]
#[ignore = "explicit native integration target"]
fn u5_secrets_cross_in_items_entries_and_results() {
    hirsel_test_platform::openat2_required::require();

    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let dir = tempfile::tempdir().unwrap();
    let mut request = source_request(U5_SECRETS, dir.path());
    request.inputs.packages[1] =
        PackageManifest::directory(&root.join("core/core"), package("core"), true).unwrap();
    let product = Driver::new(hirsel_compiler_id::IDENTITY)
        .check(request, &mut Meter::new(false))
        .unwrap();
    assert!(product.accepted(), "{:?}", product.diagnostics);
    let entry = DefPath::from_full("app@1/main/main").unwrap();
    for backend in [Backend::Cranelift, Backend::Llvm] {
        let mut options = native_options(backend, dir.path());
        options.runtime = env_record_runtime();
        options.recording = true;
        options.grant_mask = ["Tasks", "Stdout"]
            .iter()
            .fold(0, |m, g| m | 1 << grant_kind(g).unwrap());
        options.cas = dir.path().join(format!("u5s-store-{backend:?}"));
        options.output = dir.path().join(format!("u5s-{backend:?}"));
        let program = product.build(&entry, &options).unwrap().executable;
        let path = dir.path().join(format!("u5s-{backend:?}.tape"));
        let (code, out, err) = tape_run(&program, &[], Some(&path));
        assert_eq!(
            (code, out.as_str()),
            (Some(0), "secret"),
            "{backend:?}: {err}"
        );
        let frames = unit_streams(&path, &format!("{backend:?}"), &["root", "root.0"]);
        let (code, out, err) = u4_replay(&program, &path, None);
        assert_eq!(
            (code, out.as_str(), err.as_str()),
            (Some(0), "", ""),
            "{backend:?}: {frames:#?}"
        );
        let tape = std::fs::read(&path).unwrap();
        let tape_id = hirsel_tape_format::Index::open(|at: u64, b: &mut [u8]| {
            std::os::unix::fs::FileExt::read_at(&std::fs::File::open(&path).unwrap(), b, at)
        })
        .unwrap()
        .1
        .tape_id;
        let one_line = |name: &str, stream: u32, ordinal: u8, expected: &str| {
            let window = [1, 7, ordinal, 1, 0, 0, 0, 0];
            let wrong = u4_patched(&tape, &tape_id, stream, |payload| {
                let Some(i) = payload.windows(8).position(|w| w == window) else {
                    return false;
                };
                payload[i + 4] = 99;
                true
            });
            let corrupt = dir.path().join(format!("u5s-{backend:?}-{name}.tape"));
            std::fs::write(&corrupt, wrong).unwrap();
            let (code, out, err) = u4_replay(&program, &corrupt, None);
            assert_eq!(
                (code, out.as_str()),
                (Some(1), ""),
                "{backend:?} {name}: {err}"
            );
            let lines: Vec<_> = err.lines().collect();
            assert!(
                matches!(&lines[..], [l] if l.starts_with(expected)),
                "{backend:?} {name}: {err}"
            );
        };
        one_line(
            "item",
            0,
            5,
            &format!(
                "replay: Diverged(Arg) at {} in root ",
                frame_position(&frames[0].1, 5)
            ),
        );
        one_line(
            "entry",
            1,
            1,
            &format!(
                "replay: Diverged(Arg) at {} in root.0 ",
                frame_position(&frames[1].1, 1)
            ),
        );
        one_line(
            "result",
            0,
            7,
            &format!(
                "replay: Diverged(Arg) at {} in root ",
                frame_position(&frames[0].1, 7)
            ),
        );
    }
}

const U5_KEY_SHARES: &str = r#"
fn bounce(take k: secret.KeyShare) -> secret.KeyShare waits {
    let (c, i): (Client[secret.KeyShare], Inbox[secret.KeyShare]) = result.unwrap(conn.new(1, bytes 0))
    result.unwrap(conn.send(c, take k))
    result.unwrap(conn.receive(i))
}

pub fn main(tasks: Tasks, out: Stdout) -> Result[(), Exit] waits {
    let mut point: Bytes = list.with_capacity(32)
    let s = result.unwrap(secret.key_share(provide.random(11), X25519, mut point))
    let (c, i): (Client[secret.KeyShare], Inbox[secret.KeyShare]) = result.unwrap(conn.new(1, bytes 0))
    result.unwrap(conn.send(c, take s))
    let k = result.unwrap(conn.receive(i))
    let h = result.unwrap(task.spawn_unit(tasks, bytes 65536, take k, bounce))
    let back = result.unwrap(task.join(take h))
    result.unwrap(conn.send(c, take back))
    let last = result.unwrap(conn.receive(i))
    let mut again: Bytes = list.with_capacity(32)
    let fresh = result.unwrap(secret.key_share(provide.random(12), X25519, mut again))
    let profile: schedule.Profile13 = Quic(Aes128GcmSha256)
    let hash = string.as_bytes("0123456789abcdef0123456789abcdef")
    let crossed = result.unwrap(schedule.tls13(profile, Client, take last, hash, hash))
    let made = result.unwrap(schedule.tls13(profile, Server, take fresh, hash, hash))
    drop(take crossed)
    drop(take made)
    result.unwrap(stdout.write(out, "share"))
    Ok(())
}
"#;

#[test]
#[ignore = "explicit native integration target"]
fn u5_key_shares_cross_and_agree() {
    hirsel_test_platform::openat2_required::require();

    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let dir = tempfile::tempdir().unwrap();
    let mut request = source_request(U5_KEY_SHARES, dir.path());
    request.inputs.packages[1] =
        PackageManifest::directory(&root.join("core/core"), package("core"), true).unwrap();
    let product = Driver::new(hirsel_compiler_id::IDENTITY)
        .check(request, &mut Meter::new(false))
        .unwrap();
    assert!(product.accepted(), "{:?}", product.diagnostics);
    let entry = DefPath::from_full("app@1/main/main").unwrap();
    for backend in [Backend::Cranelift, Backend::Llvm] {
        let mut options = native_options(backend, dir.path());
        options.runtime = env_record_runtime();
        options.recording = true;
        options.grant_mask = ["Tasks", "Stdout"]
            .iter()
            .fold(0, |m, g| m | 1 << grant_kind(g).unwrap());
        options.cas = dir.path().join(format!("u5k-store-{backend:?}"));
        options.output = dir.path().join(format!("u5k-{backend:?}"));
        let program = product.build(&entry, &options).unwrap().executable;
        let path = dir.path().join(format!("u5k-{backend:?}.tape"));
        let (code, out, err) = tape_run(&program, &[], Some(&path));
        assert_eq!(
            (code, out.as_str()),
            (Some(0), "share"),
            "{backend:?}: {err}"
        );
        let frames = unit_streams(&path, &format!("{backend:?}"), &["root", "root.0"]);
        let (code, out, err) = u4_replay(&program, &path, None);
        assert_eq!(
            (code, out.as_str(), err.as_str()),
            (Some(0), "", ""),
            "{backend:?}: {frames:#?}"
        );
        let tape = std::fs::read(&path).unwrap();
        let tape_id = hirsel_tape_format::Index::open(|at: u64, b: &mut [u8]| {
            std::os::unix::fs::FileExt::read_at(&std::fs::File::open(&path).unwrap(), b, at)
        })
        .unwrap()
        .1
        .tape_id;
        let one_line = |name: &str, stream: u32, ordinal: u8, expected: &str| {
            let window = [1, 8, ordinal, 0, 0, 0, 0, 0, 0, 0];
            let wrong = u4_patched(&tape, &tape_id, stream, |payload| {
                let Some(i) = payload.windows(10).position(|w| w == window) else {
                    return false;
                };
                payload[i + 3] = 99;
                true
            });
            let corrupt = dir.path().join(format!("u5k-{backend:?}-{name}.tape"));
            std::fs::write(&corrupt, wrong).unwrap();
            let (code, out, err) = u4_replay(&program, &corrupt, None);
            assert_eq!(
                (code, out.as_str()),
                (Some(1), ""),
                "{backend:?} {name}: {err}"
            );
            let lines: Vec<_> = err.lines().collect();
            assert!(
                matches!(&lines[..], [l] if l.starts_with(expected)),
                "{backend:?} {name}: {err}"
            );
        };
        one_line(
            "item",
            0,
            5,
            &format!(
                "replay: Diverged(Arg) at {} in root ",
                frame_position(&frames[0].1, 5)
            ),
        );
        one_line(
            "entry",
            1,
            1,
            &format!(
                "replay: Diverged(Arg) at {} in root.0 ",
                frame_position(&frames[1].1, 1)
            ),
        );
        one_line(
            "result",
            0,
            7,
            &format!(
                "replay: Diverged(Arg) at {} in root ",
                frame_position(&frames[0].1, 7)
            ),
        );
    }
}
