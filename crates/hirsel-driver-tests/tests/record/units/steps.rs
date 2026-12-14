use crate::runtime::env_record_runtime;
use crate::support::{native_options, source_request};
use hirsel_core_driver::prelude::*;
use hirsel_core_driver::{Driver, Meter, native::Backend, package};
use hirsel_core_ids::DefPath;
use hirsel_core_resolve::PackageManifest;
use hirsel_driver_fixtures::recording::{u4_patched, u4_replay, unit_streams};
use hirsel_driver_fixtures::tape_run;
use hirsel_pkg::grant::kind as grant_kind;
use std::path::Path;

const STEPS_RACE: &str = r#"
fn spin_to(n: u64) -> u64 {
    let mut i = 0u64
    while i < n { i += 1 }
    i
}
fn crunch(take n: u64) -> u64 { spin_to(n) }

pub fn main(tasks: Tasks, out: Stdout) -> Result[(), Exit] waits {
    let done = bound steps BUDGET {
        let a = task.spawn(tasks, bytes 4096, 150000u64, crunch)
        let b = task.spawn(tasks, bytes 4096, 90000u64, crunch)
        let mine = spin_to(100000)
        match (task.join(take a), task.join(take b)) {
            (Ok(x), Ok(y)) => x + y + mine,
            (Error(_), _) => 1,
            _ => 2,
        }
    }
    let said = match done {
        Ok(v) => if v == 340000 { "fits" } else if v == 1 { "a short" } else if v == 2 { "b short" } else { "wrong" },
        Error(_) => "parent short",
    }
    result.unwrap(stdout.write(out, said))
    Ok(())
}
"#;

const STEPS_PARK: &str = r#"
fn say(take o: Stdout) -> u64 waits {
    result.unwrap(stdout.write(o, "w"))
    1
}

fn serve(mut s: Served[StreamOp]) waits {
    let Some(take call) = provide.next(mut s) else { fail("no call") }
    let _ = provide.reply(mut s, take call, provide.stream_reply(Done))
}

pub fn main(tasks: Tasks, out: Stdout) -> Result[(), Exit] waits {
    let done = bound steps 2000000 {
        let (o, port) = provide.stdout(bytes 64, None)
        let mut s = take port
        let a = task.spawn(tasks, bytes 4096, o, say)
        let b = task.spawn(tasks, bytes 4096, o, say)
        serve(mut s)
        serve(mut s)
        match (task.join(take a), task.join(take b)) {
            (Ok(x), Ok(y)) => x + y,
            _ => 0,
        }
    }
    let said = match done {
        Ok(2) => "served",
        _ => "wrong",
    }
    result.unwrap(stdout.write(out, said))
    Ok(())
}
"#;

const STEPS_REFUND: &str = r#"
fn spin_to(n: u64) -> u64 {
    let mut i = 0u64
    while i < n { i += 1 }
    i
}
fn light(take n: u64) -> u64 { spin_to(n) }

pub fn main(tasks: Tasks, out: Stdout) -> Result[(), Exit] waits {
    let done = bound steps 400000 {
        let h = result.unwrap(task.spawn_unit(tasks, bytes 65536, 1000u64, light))
        let got = result.unwrap(task.join(take h))
        got + spin_to(300000)
    }
    let said = match done {
        Ok(v) => if v == 301000 { "refunded" } else { "wrong" },
        Error(_) => "burned",
    }
    result.unwrap(stdout.write(out, said))
    Ok(())
}
"#;

fn steps_build(dir: &Path, source: &str, name: &str, backend: Backend) -> std::path::PathBuf {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut request = source_request(source, dir);
    request.inputs.packages[1] =
        PackageManifest::directory(&root.join("core/core"), package("core"), true).unwrap();
    let product = Driver::new(hirsel_compiler_id::IDENTITY)
        .check(request, &mut Meter::new(false))
        .unwrap();
    assert!(product.accepted(), "{:?}", product.diagnostics);
    let entry = DefPath::from_full("app@1/main/main").unwrap();
    let mut options = native_options(backend, dir);
    options.runtime = env_record_runtime();
    options.recording = true;
    options.grant_mask = ["Tasks", "Stdout"]
        .iter()
        .fold(0, |m, g| m | 1 << grant_kind(g).unwrap());
    options.cas = dir.join(format!("{name}-store-{backend:?}"));
    options.output = dir.join(format!("{name}-{backend:?}"));
    product.build(&entry, &options).unwrap().executable
}

#[test]
#[ignore = "explicit native integration target"]
fn steps_shared_turns_replay() {
    hirsel_test_platform::openat2_required::require();
    use hirsel_tape_format::Frame;

    let dir = tempfile::tempdir().unwrap();
    for backend in [Backend::Cranelift, Backend::Llvm] {
        for (budget, fits) in [("2000000", true), ("300000", false)] {
            let name = format!("race{budget}");
            let source = STEPS_RACE.replace("BUDGET", budget);
            let program = steps_build(dir.path(), &source, &name, backend);
            let (code, plain, err) = tape_run(&program, &[], None);
            assert_eq!(code, Some(0), "{backend:?} {budget}: {err}");
            assert_eq!(plain == "fits", fits, "{backend:?} {budget}: {plain}");
            assert_ne!(plain, "wrong", "{backend:?} {budget}");
            let path = dir.path().join(format!("{name}-{backend:?}.tape"));
            let (code, out, err) = tape_run(&program, &[], Some(&path));
            assert_eq!(
                (code, out.as_str()),
                (Some(0), plain.as_str()),
                "{backend:?} {budget}: {err}"
            );
            let streams = unit_streams(&path, &format!("{backend:?}"), &["root"]);
            let mut sliced = Vec::new();
            let turns: Vec<_> = streams[0]
                .1
                .iter()
                .filter_map(|f| match f {
                    Frame::Turn { gap, task, slice } => {
                        sliced.extend(slice.then_some((*gap, *task)));
                        Some((*gap, *task))
                    }
                    _ => None,
                })
                .collect();
            assert!(
                !turns.is_empty(),
                "{backend:?} {budget}: {:#?}",
                streams[0].1
            );
            let (code, out, err) = u4_replay(&program, &path, None);
            assert_eq!(
                (code, out.as_str(), err.as_str()),
                (Some(0), "", ""),
                "{backend:?} {budget}"
            );

            let tape = std::fs::read(&path).unwrap();
            let tape_id = hirsel_tape_format::Index::open(|at: u64, b: &mut [u8]| {
                std::os::unix::fs::FileExt::read_at(&std::fs::File::open(&path).unwrap(), b, at)
            })
            .unwrap()
            .1
            .tape_id;
            let wrong = u4_patched(&tape, &tape_id, 0, |payload| {
                turns.iter().any(|&(gap, task)| {
                    if gap >= 128 || task >= 128 {
                        return false;
                    }
                    let frame = [0x1f, gap as u8, task as u8];
                    let Some(at) = payload.windows(3).position(|w| w == frame) else {
                        return false;
                    };
                    payload[at + 2] = 99;
                    true
                })
            });
            let corrupt = dir.path().join(format!("{name}-{backend:?}-turn.tape"));
            std::fs::write(&corrupt, wrong).unwrap();
            let (code, out, err) = u4_replay(&program, &corrupt, None);
            assert_eq!(
                (code, out.as_str()),
                (Some(1), ""),
                "{backend:?} {budget}: {err}"
            );
            assert!(
                err.starts_with("replay: Diverged(Schedule)"),
                "{backend:?} {budget}: {err}"
            );

            assert!(!sliced.is_empty(), "{backend:?} {budget}");
            let moved = u4_patched(&tape, &tape_id, 0, |payload| {
                sliced.iter().any(|&(gap, task)| {
                    if gap >= 128 || task >= 128 {
                        return false;
                    }
                    let frame = [0x3f, gap as u8, task as u8];
                    let Some(at) = payload.windows(3).position(|w| w == frame) else {
                        return false;
                    };
                    payload[at] = 0x1f;
                    true
                })
            });
            let corrupt = dir.path().join(format!("{name}-{backend:?}-slice.tape"));
            std::fs::write(&corrupt, moved).unwrap();
            let (code, out, err) = u4_replay(&program, &corrupt, None);
            assert_eq!(
                (code, out.as_str()),
                (Some(1), ""),
                "{backend:?} {budget}: {err}"
            );
            assert!(
                err.starts_with("replay: Diverged(Schedule)"),
                "{backend:?} {budget}: {err}"
            );
        }
        let program = steps_build(dir.path(), STEPS_PARK, "park", backend);
        let path = dir.path().join(format!("park-{backend:?}.tape"));
        let (code, out, err) = tape_run(&program, &[], Some(&path));
        assert_eq!(
            (code, out.as_str()),
            (Some(0), "served"),
            "{backend:?} park: {err}"
        );
        let (code, out, err) = u4_replay(&program, &path, None);
        assert_eq!(
            (code, out.as_str(), err.as_str()),
            (Some(0), "", ""),
            "{backend:?} park: {:#?}",
            unit_streams(&path, &format!("{backend:?}"), &["root"])[0].1
        );
    }
}

#[test]
#[ignore = "explicit native integration target"]
fn steps_helper_residual_replays() {
    hirsel_test_platform::openat2_required::require();
    use hirsel_tape_format::{Arrival, Frame};

    let dir = tempfile::tempdir().unwrap();
    let mut builds = Vec::new();
    for backend in [Backend::Cranelift, Backend::Llvm] {
        let program = steps_build(dir.path(), STEPS_REFUND, "refund", backend);
        let (code, out, err) = tape_run(&program, &[], None);
        assert_eq!(
            (code, out.as_str()),
            (Some(0), "refunded"),
            "{backend:?}: {err}"
        );
        let path = dir.path().join(format!("refund-{backend:?}.tape"));
        let (code, out, err) = tape_run(&program, &[], Some(&path));
        assert_eq!(
            (code, out.as_str()),
            (Some(0), "refunded"),
            "{backend:?}: {err}"
        );
        let streams = unit_streams(&path, &format!("{backend:?}"), &["root", "root.0"]);
        let grant = streams[1].0.as_ref().unwrap().body().bound.unwrap();
        let ended = streams[1].1.iter().find_map(|f| match f {
            Frame::HelperEnd { ending, .. } => Some(ending.residual()),
            _ => None,
        });
        let taken = streams[0].1.iter().find_map(|f| match f {
            Frame::Take { body, .. } => match body.arrival() {
                Arrival::HelperEnd(_, _, residual, _, _) => Some(residual),
                _ => None,
            },
            _ => None,
        });
        let residual = taken.unwrap();
        assert_eq!(ended, Some(residual), "{backend:?}");
        assert!(
            residual > 0 && residual < grant,
            "{backend:?}: {residual} of {grant}"
        );
        builds.push((grant, residual));
        for unit in [None, Some("root"), Some("root.0")] {
            let (code, out, err) = u4_replay(&program, &path, unit);
            assert_eq!(
                (code, out.as_str(), err.as_str()),
                (Some(0), "", ""),
                "{backend:?} {unit:?}"
            );
        }

        let tape = std::fs::read(&path).unwrap();
        let tape_id = hirsel_tape_format::Index::open(|at: u64, b: &mut [u8]| {
            std::os::unix::fs::FileExt::read_at(&std::fs::File::open(&path).unwrap(), b, at)
        })
        .unwrap()
        .1
        .tape_id;
        let varint = |mut n: u64| {
            let mut out = Vec::new();
            while n >= 0x80 {
                out.push(n as u8 | 0x80);
                n >>= 7;
            }
            out.push(n as u8);
            out
        };
        let (from, to) = (varint(residual), varint(grant + 1));
        assert_eq!(from.len(), to.len(), "{backend:?}: {residual} {grant}");
        let mut head = vec![0, 8];
        head.extend(1000u64.to_le_bytes());
        head.push(0);
        head.extend(&from);
        let wrong = u4_patched(&tape, &tape_id, 0, |payload| {
            let Some(at) = payload.windows(head.len()).position(|w| w == head) else {
                return false;
            };
            let at = at + head.len() - from.len();
            payload[at..at + to.len()].copy_from_slice(&to);
            true
        });
        let corrupt = dir.path().join(format!("refund-{backend:?}-residual.tape"));
        std::fs::write(&corrupt, wrong).unwrap();
        let (code, out, err) = u4_replay(&program, &corrupt, Some("root"));
        assert_eq!((code, out.as_str()), (Some(1), ""), "{backend:?}: {err}");
        assert!(
            err.starts_with("replay: Diverged(Take)"),
            "{backend:?}: {err}"
        );
    }
    assert_eq!(builds[0], builds[1]);
}
