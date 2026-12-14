use super::roots::rl9_record_configured;
use hirsel_core_driver::native::Backend;
use hirsel_driver_fixtures::recording::{u4_replay, unit_streams};

const DIR_ENTRIES: &str = r#"
fn writer(take d: Dir) -> u64 waits {
    let mut f = result.unwrap(host.open(d, "w", CreateNew))
    result.unwrap(host.write(mut f, string.as_bytes("w")))
    result.unwrap(host.close(take f))
    7
}

fn reader(take d: Dir) -> u64 waits {
    match host.open(d, "w", Write) {
        Error(Denied) => {},
        _ => return 1,
    }
    let mut name = string.with_capacity(1 + host.TEMP_NAME_SPARE_BYTES)
    string.push(mut name, "r")
    match host.mkdtemp(d, mut name) {
        Error(Denied) => {},
        _ => return 2,
    }
    let mut f = result.unwrap(host.open(d, "w", Read))
    let mut got: Bytes = list.with_capacity(1)
    let read = result.unwrap(host.read(mut f, mut got))
    result.unwrap(host.close(take f))
    if read != 1 { return 3 }
    7
}

pub fn main(d: Dir, tasks: Tasks, out: Stdout) -> Result[(), Exit] waits {
    let mut name = string.with_capacity(1 + host.TEMP_NAME_SPARE_BYTES)
    string.push(mut name, "t")
    let made = result.unwrap(host.mkdtemp(d, mut name))
    let ro = host.read_only(made)
    let w = result.unwrap(task.spawn_unit(tasks, bytes 65536, made, writer))
    if result.unwrap(task.join(take w)) != 7 { return Error(Exit(status: 3)) }
    let r = result.unwrap(task.spawn_unit(tasks, bytes 65536, ro, reader))
    if result.unwrap(task.join(take r)) != 7 { return Error(Exit(status: 4)) }
    result.unwrap(stdout.write(out, "dir"))
    Ok(())
}
"#;

#[test]
#[ignore = "explicit native integration target"]
fn made_dir_crosses_with_its_authority() {
    hirsel_test_platform::openat2_required::require();
    use hirsel_tape_format::{Frame, op};

    let entry = |read_only: u8| [vec![8], vec![0; 8], vec![1, 1, 5, 1, 0, 1, read_only]].concat();
    let dir = tempfile::tempdir().unwrap();
    for backend in [Backend::Cranelift, Backend::Llvm] {
        let granted = tempfile::tempdir().unwrap();
        let root_dir = granted.path().display().to_string();
        let path = rl9_record_configured(
            DIR_ENTRIES,
            dir.path(),
            "dir",
            (backend, "dir"),
            &["Dir", "Tasks", "Stdout"],
            |options| options.directories = vec![root_dir],
            &[],
        );
        let made: Vec<_> = std::fs::read_dir(granted.path())
            .unwrap()
            .map(|e| e.unwrap().path())
            .collect();
        assert_eq!(made.len(), 1, "{backend:?}: {made:?}");
        assert_eq!(
            std::fs::read(made[0].join("w")).unwrap(),
            b"w",
            "{backend:?}"
        );
        drop(granted);

        let at = format!("{backend:?}");
        let streams = unit_streams(&path, &at, &["root", "root.0", "root.1"]);
        let host_ops = |frames: &[Frame]| -> Vec<(u8, u64)> {
            frames
                .iter()
                .filter_map(|f| match f {
                    Frame::Op { op: o, object, .. } | Frame::Issue { op: o, object, .. }
                        if matches!(
                            *o,
                            op::OPEN | op::READ | op::WRITE | op::CLOSE | op::MKDTEMP
                        ) =>
                    {
                        Some((*o, *object))
                    }
                    _ => None,
                })
                .collect()
        };
        for (n, read_only, ops) in [
            (1, 0, [(op::OPEN, 1), (op::WRITE, 2), (op::CLOSE, 2)]),
            (2, 1, [(op::OPEN, 1), (op::READ, 2), (op::CLOSE, 2)]),
        ] {
            let (head, frames) = &streams[n];
            let head = head.as_ref().expect("a helper entry");
            assert_eq!(
                head.body().value.bytes(),
                entry(read_only),
                "{at}: entry {n}"
            );
            assert_eq!(host_ops(frames), ops, "{at}: helper {n} operations");
        }
        let program = path.with_extension("");
        for unit in [None, Some("root"), Some("root.0"), Some("root.1")] {
            let (code, out, err) = u4_replay(&program, &path, unit);
            assert_eq!(
                (code, out.as_str(), err.as_str()),
                (Some(0), "", ""),
                "{at} {unit:?}"
            );
        }
    }
}
