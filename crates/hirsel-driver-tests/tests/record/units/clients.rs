use crate::runtime::env_record_runtime;
use crate::support::{native_options, source_request};
use hirsel_core_driver::prelude::*;
use hirsel_core_driver::{Driver, Meter, native::Backend, package};
use hirsel_core_ids::DefPath;
use hirsel_core_resolve::PackageManifest;
use hirsel_driver_fixtures::recording::{frame_position, u4_patched, u4_replay, unit_streams};
use hirsel_driver_fixtures::tape_run;
use hirsel_pkg::grant::kind as grant_kind;
use std::path::Path;

const U5_CLIENTS: &str = r#"
fn relay(take cs: (Client[u64], Client[u64], Client[u64], Client[Client[u64]])) -> Client[u64] waits {
    let (take kept, take dropped, take passed, take hello) = take cs
    result.unwrap(conn.send(kept, 7))
    drop(take dropped)
    result.unwrap(conn.send(hello, take passed))
    drop(take hello)
    kept
}

pub fn main(tasks: Tasks, out: Stdout) -> Result[(), Exit] waits {
    let (c, inbox): (Client[u64], Inbox[u64]) = result.unwrap(conn.new(2, bytes 0))
    let other = conn.client(c)
    let third = conn.client(c)
    let (hello, hello_in): (Client[Client[u64]], Inbox[Client[u64]]) = result.unwrap(conn.new(1, bytes 0))
    let x = (take c, take other, take third, take hello)
    let h = result.unwrap(task.spawn_unit(tasks, bytes 65536, take x, relay))
    let back = result.unwrap(task.join(take h))
    result.unwrap(conn.send(back, 5))
    drop(take back)
    let passed = result.unwrap(conn.receive(hello_in))
    drop(take passed)
    let a = result.unwrap(conn.receive(inbox))
    let b = result.unwrap(conn.receive(inbox))
    if a * 10 + b != 75 { return Error(Exit(status: 3)) }
    result.unwrap(stdout.write(out, "clients"))
    Ok(())
}
"#;

#[test]
#[ignore = "explicit native integration target"]
fn u5_clients_cross_and_drop_in_another_unit() {
    hirsel_test_platform::openat2_required::require();

    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let dir = tempfile::tempdir().unwrap();
    let entry = DefPath::from_full("app@1/main/main").unwrap();
    let build = |source: &str, name: &str, backend: Backend| {
        let mut request = source_request(source, dir.path());
        request.inputs.packages[1] =
            PackageManifest::directory(&root.join("core/core"), package("core"), true).unwrap();
        let product = Driver::new(hirsel_compiler_id::IDENTITY)
            .check(request, &mut Meter::new(false))
            .unwrap();
        assert!(product.accepted(), "{:?}", product.diagnostics);
        let mut options = native_options(backend, dir.path());
        options.runtime = env_record_runtime();
        options.recording = true;
        options.grant_mask = ["Tasks", "Stdout"]
            .iter()
            .fold(0, |m, g| m | 1 << grant_kind(g).unwrap());
        options.cas = dir.path().join(format!("{name}-store-{backend:?}"));
        options.output = dir.path().join(format!("{name}-{backend:?}"));
        product.build(&entry, &options).unwrap().executable
    };
    for backend in [Backend::Cranelift, Backend::Llvm] {
        let program = build(U5_CLIENTS, "u5c", backend);
        let path = dir.path().join(format!("u5c-{backend:?}.tape"));
        let (code, out, err) = tape_run(&program, &[], Some(&path));
        assert_eq!(
            (code, out.as_str()),
            (Some(0), "clients"),
            "{backend:?}: {err}"
        );
        let frames = unit_streams(&path, &format!("{backend:?}"), &["root", "root.0"]);
        for unit in [None, Some("root"), Some("root.0")] {
            let (code, out, err) = u4_replay(&program, &path, unit);
            assert_eq!(
                (code, out.as_str(), err.as_str()),
                (Some(0), "", ""),
                "{backend:?} {unit:?}: {frames:#?}"
            );
        }
        let tape = std::fs::read(&path).unwrap();
        let tape_id = hirsel_tape_format::Index::open(|at: u64, b: &mut [u8]| {
            std::os::unix::fs::FileExt::read_at(&std::fs::File::open(&path).unwrap(), b, at)
        })
        .unwrap()
        .1
        .tape_id;
        let one_line =
            |name: &str, stream: u32, after: &[u8], window: &[u8], at: usize, expected: &str| {
                let wrong = u4_patched(&tape, &tape_id, stream, |payload| {
                    let from = match after {
                        [] => 0,
                        _ => match payload.windows(after.len()).position(|w| w == after) {
                            Some(i) => i + after.len(),
                            None => return false,
                        },
                    };
                    let Some(i) = payload[from..]
                        .windows(window.len())
                        .position(|w| w == window)
                    else {
                        return false;
                    };
                    payload[from + i + at] = 99;
                    true
                });
                let corrupt = dir.path().join(format!("u5c-{backend:?}-{name}.tape"));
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
                    "{backend:?} {name}: {err} {frames:#?}"
                );
            };
        let mut snapshot = vec![1, 0, 1, 0, 0, 0, 0, 3, 2, 0, 0, 0, 0, 0, 0, 0];
        snapshot.extend([0; 8]);
        snapshot.push(8);
        one_line(
            "layout",
            1,
            &[],
            &snapshot,
            24,
            &format!(
                "replay: Diverged(Outcome) at {} in root.0 ",
                frame_position(&frames[1].1, 5)
            ),
        );
        let send = [165, 1, 10, 8, 7];
        one_line(
            "close",
            1,
            &send,
            &[3, 2, 0, 0, 0],
            1,
            &format!(
                "replay: Diverged(Object) at {} in root.0 ",
                frame_position(&frames[1].1, 3)
            ),
        );
        let five = [0, 3, 8, 5, 0, 0, 0, 0, 0, 0, 0, 0];
        one_line(
            "take",
            0,
            &five,
            &[1, 3],
            1,
            &format!(
                "replay: Diverged(Take) at {} in root ",
                frame_position(&frames[0].1, 12)
            ),
        );

        let other = build(
            &U5_CLIENTS.replace("status: 3", "status: 4"),
            "u5c-other",
            backend,
        );
        let argv = [
            "--hirsel-replay-recording",
            "diagnose",
            path.to_str().unwrap(),
        ];
        let (code, out, err) = tape_run(&other, &argv, None);
        assert_eq!(
            (code, out.as_str(), err.as_str()),
            (
                Some(2),
                "",
                "replay: build differs\nreplay: revision differs\n\
                 replay: refused: a client arriving in a replay of another revision\n"
            ),
            "{backend:?} across"
        );
    }
}
