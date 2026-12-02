use super::*;
use std::process::Command;

const CASE: &str = "tape::run::tests::panic_trace::recorded_panic_names_the_replay_truncation";

unsafe extern "C" fn panicking_entry(
    context: *mut Context,
    _: *const Config,
    _: *mut MainResult,
) -> u8 {
    let payload = Buffer {
        data: b"x".as_ptr().cast_mut(),
        len: 1,
        capacity: 0,
    };
    for _ in 0..(2 * format::CLOSE_FRAMES + 11) {
        // SAFETY: the run pins its context and the describe bytes are static.
        if !unsafe { process::hirsel_core_describe_emit(context, &payload) } {
            return 0;
        }
    }
    panic!("native recording panic fixture");
}

#[test]
fn recorded_panic_names_the_replay_truncation() {
    if let Some(role) = std::env::var_os("HIRSEL_PANIC_TRACE_CHILD") {
        let arguments: &[&[u8]] = if role == "record" {
            &[b"--hirsel-describe"]
        } else {
            &[b"--hirsel-replay-recording", b"same", b"panic.tape"]
        };
        let args: Vec<_> = arguments
            .iter()
            .map(|arg| View {
                data: arg.as_ptr(),
                len: arg.len(),
            })
            .collect();
        let config = config(&args, b"panic-test", 1, 2);
        // SAFETY: all launch operands are pinned through process exit.
        let status = unsafe {
            hirsel_core_os_run_recording(
                &config,
                ptr::null(),
                ptr::null(),
                panicking_entry,
                c"panic-test".as_ptr(),
                &[7; 32],
                &[9; 32],
            )
        };
        std::process::exit(i32::from(status));
    }
    let dir = tempfile::tempdir().unwrap();
    let run = |role: &str| {
        let mut cmd = Command::new(std::env::current_exe().unwrap());
        cmd.args(["--exact", CASE, "--nocapture"])
            .current_dir(dir.path())
            .env("HIRSEL_PANIC_TRACE_CHILD", role)
            .env_remove("HIRSEL_RECORD")
            .env_remove("HIRSEL_RECORD_ID");
        if role == "record" {
            cmd.env("HIRSEL_RECORD", "panic.tape");
        }
        let output = cmd.output().unwrap();
        (
            output.status,
            String::from_utf8_lossy(&output.stderr).into_owned(),
        )
    };
    let (crash, log) = run("record");
    assert!(
        !crash.success() && log.contains("native recording panic fixture"),
        "{log}"
    );
    let file = std::fs::File::open(dir.path().join("panic.tape")).unwrap();
    use std::os::unix::fs::FileExt;
    let (_, header) = format::Index::open(|at, bytes| file.read_at(bytes, at)).unwrap();
    let tape = hirsel_core_ids::hex::encode(&header.tape_id);
    let prefix = format!("record: panic on tape {tape} at ");
    let position = log
        .lines()
        .find_map(|line| line.strip_prefix(&prefix))
        .unwrap_or_else(|| panic!("missing panic position on tape {tape}: {log}"));
    let frame: u64 = position.strip_suffix(" in root").unwrap().parse().unwrap();
    assert!(frame > 1, "{position}");
    let (status, verdict) = run("replay");
    assert_eq!(status.code(), Some(1), "{verdict}");
    assert!(
        verdict
            .lines()
            .any(|line| line == format!("replay: Truncated at {position}")),
        "{verdict}"
    );
}
