use super::*;
use hirsel_core_ids::launch::GrantKind;
use hirsel_rt_host::entry::hirsel_core_launch_word;

pub(in crate::tape) fn check_launch_replay() {
    check_describe_replay(false);
}

#[test]
fn describe_with_exec_replays_on_the_unit_pool() {
    // Launching the unit pool with `--hirsel-describe` caches `describe = true`
    // in the process-wide `Memory::launch` `OnceLock`, which leaks into
    // concurrent `OsProcess` tests via `entry::native_metadata` and triggers
    // `run stop: DescribeCapability` (exit 102). Isolate the pool in a child.
    const TEST: &str = "tape::run::tests::describe_with_exec_replays_on_the_unit_pool";
    const CHILD: &str = "HIRSEL_TEST_CHILD_DESCRIBE_UNIT_POOL";
    if std::env::var_os(CHILD).is_some() {
        check_describe_replay(true);
        return;
    }
    let output = hirsel_test_platform::process::command()
        .args(["--exact", TEST])
        .env(CHILD, "1")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "status={:?}\nstdout={}\nstderr={}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
    );
    assert!(
        String::from_utf8_lossy(&output.stdout).contains("1 passed"),
        "{output:?}"
    );
}

fn check_describe_replay(units: bool) {
    #[derive(Debug, PartialEq)]
    struct Snapshot {
        digest: Vec<u8>,
        target: Vec<u8>,
        n_place: u64,
        explicit: u64,
        wasm_stack: u64,
        revision: Vec<u8>,
        describe: u64,
        grants: Vec<u64>,
        capabilities: usize,
        emitted: bool,
    }
    type HashLanes = [u64; hirsel_core_layout::map_hash::STATE_WORDS];
    thread_local! {
        static OBSERVED: std::cell::RefCell<Vec<(Snapshot, HashLanes)>> = const { std::cell::RefCell::new(Vec::new()) };
    }
    unsafe extern "C" fn entry(
        context: *mut Context,
        config: *const Config,
        _: *mut MainResult,
    ) -> u8 {
        // SAFETY: process startup pins the context, config and launch views through entry.
        unsafe {
            let word = |field, index| hirsel_core_launch_word(context, field, index);
            let mut target = empty_buffer();
            process::hirsel_core_launch_target(context, &mut target);
            let snapshot = Snapshot {
                digest: (0..word(1, 0)).map(|i| word(2, i) as u8).collect(),
                target: std::slice::from_raw_parts(target.data, target.len).to_vec(),
                n_place: word(0, 0),
                explicit: word(16, 0),
                wasm_stack: (*(*(*context).run).launch).foreign.wasm_stack,
                revision: (0..word(17, 0)).map(|i| word(18, i) as u8).collect(),
                describe: word(5, 0),
                grants: (0..(*config).grants_len)
                    .map(|n| *(*config).grants.add(n))
                    .collect(),
                capabilities: (*config).capabilities_len,
                emitted: process::hirsel_core_describe_emit(
                    context,
                    &Buffer {
                        data: b"describe\n".as_ptr().cast_mut(),
                        len: 9,
                        capacity: 0,
                    },
                ),
            };
            OBSERVED
                .with_borrow_mut(|seen| seen.push((snapshot, (*context).map_hash_key.state().0)));
        }
        0
    }
    let scratch = tempfile::tempdir().unwrap();
    let root = scratch.path();
    use std::os::fd::AsRawFd;
    let output = std::fs::File::create(root.join("describe")).unwrap();
    let stderr = std::fs::File::create(root.join("stderr")).unwrap();
    let path = root.join("run.tape");
    let seen = std::sync::Mutex::new(Vec::new());
    for (mode, previous_format) in [(0, false), (1, false), (1, true)] {
        if previous_format {
            // Keep the Run frames and rewrite block zero in format 11, including
            // the trailing key and a valid checksum.
            let bytes = std::fs::read(&path).unwrap();
            let header_end =
                format::BLOCK_HEAD + u32::from_le_bytes(bytes[16..20].try_into().unwrap()) as usize;
            let mut header = bytes[format::BLOCK_HEAD..header_end].to_vec();
            header[..2].copy_from_slice(&11u16.to_le_bytes());
            let tape_id = header[format::TAPE_ID_AT..format::TAPE_ID_AT + 16]
                .try_into()
                .unwrap();
            header.extend_from_slice(&[0; 16]);
            let mut old = format::block(&tape_id, 0, 0, &header);
            old.extend_from_slice(&bytes[header_end + format::BLOCK_CHECK..]);
            std::fs::write(&path, old).unwrap();
        }
        let (target, arguments): (&[u8], &[&[u8]]) = if mode == 0 {
            (
                b"record-target",
                &[
                    b"--hirsel-describe",
                    b"--hirsel-n-place=73",
                    b"--hirsel-set=host.foreign.wasm_stack=65536",
                ],
            )
        } else {
            (b"replay-target", &[b"--hirsel-n-place=1"])
        };
        let args: Vec<_> = arguments
            .iter()
            .map(|a| View {
                data: a.as_ptr(),
                len: a.len(),
            })
            .collect();
        let mut input = config(&args, target, output.as_raw_fd(), stderr.as_raw_fd());
        let requirements = [hirsel_rt_kernel::entry::Requirement {
            kind: GrantKind::Exec as u8,
            index: 0,
        }];
        input.parameters = requirements.as_ptr();
        input.parameters_len = requirements.len();
        input.workers = 1;
        // SAFETY: all startup tables and names remain pinned until the run ends.
        let status = unsafe {
            on_pool(units, mode == 0, &input, &|input| {
                let status = run_taped(
                    input,
                    ptr::null(),
                    ptr::null(),
                    entry,
                    path.as_os_str().as_bytes().to_vec(),
                    mode,
                    c"launch-case".as_ptr(),
                    &[7; 32],
                    &[9; 32],
                    None,
                    None,
                    None,
                    None,
                    units,
                    None,
                );
                seen.lock()
                    .unwrap()
                    .extend(OBSERVED.with(|seen| seen.take()));
                status
            })
        };
        assert_eq!(status, u8::from(previous_format));
    }
    let seen = seen.into_inner().unwrap();
    let [(recorded, record_key), (replayed, replay_key)] = seen.as_slice() else {
        panic!("expected entry once during recording and once during replay");
    };
    assert_eq!(recorded.digest.len(), 32);
    assert_eq!(recorded.target, b"record-target");
    assert_eq!(recorded.n_place, 73);
    assert_eq!(recorded.wasm_stack, 65536);
    assert_eq!(recorded.explicit, 1);
    assert_eq!(recorded.revision, [7; 32]);
    assert_eq!(recorded.describe, 1);
    assert_eq!(recorded.grants, [0]);
    assert_eq!(recorded.capabilities, 0);
    assert!(recorded.emitted);
    assert!(
        record_key != replay_key,
        "replay reused the recording's Map key"
    );
    assert_eq!(replayed, recorded);
    assert_eq!(
        std::fs::read_to_string(root.join("stderr")).unwrap(),
        format!("replay: refused: unsupported tape format 11 (expected {FORMAT})\n")
    );
    assert_eq!(std::fs::read(root.join("describe")).unwrap(), b"describe\n");
}

fn config(args: &[View], target: &[u8], stdout: i32, stderr: i32) -> OsConfig {
    OsConfig {
        root_limit: 1 << 20,
        args: args.as_ptr(),
        args_len: args.len(),
        directories: ptr::null(),
        directories_len: 0,
        grant_mask: 0,
        stdout_fd: stdout,
        stderr_fd: stderr,
        parameters: ptr::null(),
        parameters_len: 0,
        net_rules: ptr::null(),
        net_rules_len: 0,
        directory_ops: std::ptr::null(),
        process_ops: std::ptr::null(),
        socket_activation: std::ptr::null(),
        secret_grants: core::ptr::null(),
        secret_grants_len: 0,
        env_patterns: hirsel_rt_kernel::process::View {
            data: std::ptr::null(),
            len: 0,
        },
        secret_ops: std::ptr::null(),
        env_ops: std::ptr::null(),
        exec_bindings: std::ptr::null(),
        exec_bindings_len: 0,
        exec_ops: std::ptr::null(),
        cred_grants: std::ptr::null(),
        cred_grants_len: 0,
        revision: &[7; 32],
        place: 0,
        compiler_ops: std::ptr::null(),
        stdin_secret_ops: std::ptr::null(),
        cred_ops: std::ptr::null(),
        loaders: std::ptr::null(),
        places_ops: std::ptr::null(),
        place_ops: std::ptr::null(),
        workers: 0,
        foreign_pins: std::ptr::null(),
        foreign_pins_len: 0,
        cores: 0,
        target: View {
            data: target.as_ptr(),
            len: target.len(),
        },
    }
}

#[path = "panic_trace_tests.rs"]
mod panic_trace;

#[test]
fn compiler_library_input_refuses_record_and_replay_before_entry() {
    use std::os::fd::AsRawFd;
    use std::sync::atomic::{AtomicUsize, Ordering};
    static ENTERED: AtomicUsize = AtomicUsize::new(0);
    unsafe extern "C" fn empty(_: *mut Context, _: *const Config, _: *mut MainResult) -> u8 {
        0
    }
    unsafe extern "C" fn open(context: *mut Context, _: *const Config, _: *mut MainResult) -> u8 {
        ENTERED.fetch_add(1, Ordering::SeqCst);
        unsafe { hirsel_rt_host::host_ops::hirsel_core_compiler_library_pipe(context, 1, 0) };
        0
    }

    let dir = tempfile::tempdir().unwrap();
    let stderr_path = dir.path().join("stderr");
    let stderr = std::fs::File::create(&stderr_path).unwrap();
    let mut input = config(&[], b"compiler-tape", -1, stderr.as_raw_fd());
    let tape = |name: &str| dir.path().join(name).as_os_str().as_bytes().to_vec();
    let run = |input: &OsConfig, entry, name, mode| unsafe {
        run_taped(
            input,
            ptr::null(),
            ptr::null(),
            entry,
            tape(name),
            mode,
            c"compiler-tape".as_ptr(),
            &[7; 32],
            &[9; 32],
            None,
            None,
            None,
            None,
            false,
            None,
        )
    };
    // A complete tape lets replay reach grant admission independently of the
    // refused recording (which has no successful main).
    assert_eq!(run(&input, empty, "complete", 0), 0);
    let req = hirsel_rt_kernel::entry::Requirement {
        kind: GrantKind::Compiler as u8,
        index: 0,
    };
    input.parameters = &req;
    input.parameters_len = 1;
    input.grant_mask = GrantKind::Compiler.bit();
    assert_eq!(run(&input, open, "refused", 0), NOT_STARTED);
    assert_eq!(run(&input, open, "complete", 1), 1);
    assert_eq!(ENTERED.load(Ordering::SeqCst), 0);
    assert_eq!(
        std::fs::read_to_string(stderr_path).unwrap(),
        "tape: Compiler grant recording and replay are unavailable\nreplay: Compiler grant recording and replay are unavailable\n"
    );
}
