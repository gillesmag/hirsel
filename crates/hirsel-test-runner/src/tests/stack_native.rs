// FAIL-17 on the native engines, over the laws of the case corpus
// (core/front/cases/rules/FAIL-17-stack.hirsel, reference runs on the evaluator): every
// law holds in main on a task stack, and a 10 MiB
// chain of non-recursive frames fails a spawned task with `Stack` (its join is an
// error) or is caught by an isolate inside it, and an uncaught `Stack` in main ends
// the run with status 101 and a `Stack at` cause line (PROG-3). The walk laws compare,
// hash and clone values a million levels deep. Oracle: FAIL-17.
const FAIL17_TESTS: &str = r#"
resource type OnRefusal { depth: u64 } drop(r) { let _ = deep(r.depth); }

fn carry(n: u64, take owner: OnRefusal) -> u64 {
    let mut pad: Inline[u64, 512] = [0u64; 512]
    pad[n % 512u64] = n
    if n == 0u64 {
        pad[0u64]
    } else {
        carry(n - 1u64, take owner) + pad[n % 512u64] - n + 1u64
    }
}

fn owned_failure() -> u64 { carry(1000000u64, result.unwrap(OnRefusal(depth: 1000000u64))) }

fn caught_twice() -> u64 {
    match isolate(fn() -> u64 { owned_failure() }) {
        Ok(Error(causes)) => {
            let mut stacks = 0u64
            for cause in causes {
                match cause.kind { Stack => { stacks += 1u64 }, _ => { return 0u64 } }
            }
            if stacks == 2u64 { carry(7u64, result.unwrap(OnRefusal(depth: 3u64))) } else { 0u64 }
        },
        _ => 0u64,
    }
}

fn task_input_carry(tasks: Tasks, n: u64, take owner: OnRefusal) -> u64 waits {
    let mut input: Inline[u64, 256] = [0u64; 256]
    input[n % 256u64] = n
    if n == 0u64 {
        let h = task.spawn(tasks, bytes 65536, input, fn(take x: Inline[u64, 256]) -> u64 { x[0u64] })
        match task.join(take h) { Ok(x) => x, Error(_) => 1u64 }
    } else {
        task_input_carry(tasks, n - 1u64, take owner) + input[n % 256u64] - n + 1u64
    }
}

@test
fn task_input_owned(tasks: Tasks) -> Result[(), Exit] waits {
    if task_input_carry(tasks, 0u64, result.unwrap(OnRefusal(depth: 0u64))) != 0u64 {
        return Error(Exit(status: 2))
    }
    let _ = task_input_carry(tasks, 1000000u64, result.unwrap(OnRefusal(depth: 1000000u64)))
    Ok(())
}

@test
fn owned_uncaught() -> Result[(), ()] { let _ = owned_failure(); Ok(()) }
@test
fn fiber_caught(tasks: Tasks) -> Result[(), Exit] waits {
    let h = task.spawn(tasks, bytes 65536, 0u64, fn(take n: u64) -> u64 { chain_caught() + n })
    match task.join(take h) {
        Ok(v) => if v == 1u64 { Ok(()) } else { Error(Exit(status: 2)) },
        Error(_) => Error(Exit(status: 3)),
    }
}
@test
fn fiber_uncaught(tasks: Tasks) -> Result[(), Exit] waits {
    let h = task.spawn(tasks, bytes 65536, 0u64, fn(take n: u64) -> u64 { c01(n) })
    match task.join(take h) {
        Ok(_) => Error(Exit(status: 2)),
        Error(_) => if recursion_caught() == 1u64 { Ok(()) } else { Error(Exit(status: 4)) },
    }
}
@test
fn main_uncaught() -> Result[(), ()] { let _ = c01(0u64); Ok(()) }
@test
fn walk_laws() -> Result[(), Exit] {
    if tail_walks(1000000u64) != 1u64 { return Error(Exit(status: 20)) }
    if head_walks(1000000u64) != 1u64 { return Error(Exit(status: 21)) }
    if kids_walk(300000u64) != 1u64 { return Error(Exit(status: 22)) }
    if grid_walk(150000u64) != 1u64 { return Error(Exit(status: 23)) }
    if tail_clones(1000000u64) != 1u64 { return Error(Exit(status: 24)) }
    if head_clones(1000000u64) != 1u64 { return Error(Exit(status: 25)) }
    if kids_clones(300000u64) != 1u64 { return Error(Exit(status: 26)) }
    if grid_clones(150000u64) != 1u64 { return Error(Exit(status: 27)) }
    if fork_clones(1000000u64) != 1u64 { return Error(Exit(status: 28)) }
    if brood_clones(300000u64) != 1u64 { return Error(Exit(status: 29)) }
    Ok(())
}
@test
fn main_laws() -> Result[(), Exit] {
    if recursion_caught() != 1u64 { return Error(Exit(status: 10)) }
    if steps_pass_it() != 1u64 { return Error(Exit(status: 11)) }
    if bytes_pass_it() != 1u64 { return Error(Exit(status: 12)) }
    if chain_caught() != 1u64 { return Error(Exit(status: 13)) }
    if finalizer_within_margin() != 1u64 { return Error(Exit(status: 14)) }
    if continues() != 1u64 { return Error(Exit(status: 15)) }
    if answer(isolate(fn() -> u64 { caught_twice() })) != 7u64 { return Error(Exit(status: 16)) }
    Ok(())
}
"#;

// FAIL-17's frame ceiling is half the 7.5 MiB allowance, 3,932,160 bytes, and
// covers the machine frame. The front counts the spawn argument's 2,304 KiB slot,
// which is under the ceiling. The engine adds the task's entry buffer of the same
// size plus its code word, which no body slot counts: a frame that keeps both is
// refused. An optimiser may drop the argument copy; that frame fits, and it runs.
fn task_input_frame_ceiling(backend: Backend) {
    let dir = tempfile::tempdir().unwrap();
    let source = r#"
fn send_input(tasks: Tasks, input: Inline[u8, WIDTH]) -> u8 waits {
    let h = task.spawn(tasks, bytes 65536, input, fn(take x: Inline[u8, WIDTH]) -> u8 { x[0u64] })
    match task.join(take h) { Ok(x) => x, Error(_) => 1u8 }
}
@test
fn sends(tasks: Tasks) -> Result[(), Exit] waits {
    let input: Inline[u8, WIDTH] = [0u8; WIDTH]
    if send_input(tasks, input) == 0u8 { Ok(()) } else { Error(Exit(status: 1)) }
}
"#
    .replace("WIDTH", &(2304 * 1024).to_string());
    let product = Driver::new(hirsel_compiler_id::IDENTITY)
        .check(prog4_request(&source, dir.path()), &mut Meter::new(false))
        .unwrap();
    assert!(
        product.accepted(),
        "{:?} {:?}",
        product.diagnostics,
        product.incomplete
    );
    let mut options = native_options(backend, dir.path());
    options.grant_mask = 1 << grant_kind("Tasks").unwrap();
    options.root_limit = 1 << 24;
    let entry = DefPath::from_full("app@1/main/sends").unwrap();
    for optimize in [false, true] {
        options.codegen = hirsel_core_ids::CodegenProfile::native_default(optimize);
        options.output = dir.path().join(format!("sends-{optimize}"));
        match TestProduct(&product).run_test(&entry, &options) {
            Err(error) => {
                let error = error.to_string();
                assert!(
                    error.contains("FAIL-17")
                        && error.contains("native frame")
                        && error.contains("past the 3932160-byte ceiling"),
                    "{error}"
                );
            }
            // Unoptimised code keeps the argument slot and the entry buffer.
            Ok(outcome) => {
                assert!(optimize, "an unoptimised frame holds both copies");
                assert_eq!(
                    outcome.output.status.code(),
                    Some(0),
                    "{}",
                    String::from_utf8_lossy(&outcome.output.stderr)
                );
            }
        }
    }
}

fn fail17_stack_laws(backend: Backend) {
    // FAIL-17's native layout: the allowance, the cleanup margin, two frames at the
    // ceiling and 512 KiB of engine calls. One page less is not a task stack.
    const FLOOR: u64 = (7680 + 256 + 2 * 3840 + 512) * 1024;
    for page in [4096, 16384] {
        assert!(hirsel_core_layout::stack::admits_reservation(FLOOR, page));
        assert!(!hirsel_core_layout::stack::admits_reservation(
            FLOOR - page,
            page
        ));
    }
    task_input_frame_ceiling(backend);
    let dir = tempfile::tempdir().unwrap();
    let laws = include_str!("../../../../core/front/cases/rules/FAIL-17-stack.hirsel");
    // The corpus's refused frame is the build-time law; these runs exclude it.
    let laws = &laws[..laws.find("// A frame of two 2 MiB locals").unwrap()];
    let source = format!("{laws}{FAIL17_TESTS}");
    let product = Driver::new(hirsel_compiler_id::IDENTITY)
        .check(prog4_request(&source, dir.path()), &mut Meter::new(false))
        .unwrap();
    assert!(
        product.accepted(),
        "{:?} {:?}",
        product.diagnostics,
        product.incomplete
    );
    let test = |name: &str| DefPath::from_full(&format!("app@1/main/{name}")).unwrap();
    let mut options = native_options(backend, dir.path());
    let default_runtime = options.runtime.clone();
    let floor_runtime = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(std::env::var_os("HIRSEL_CORE_RT_SCRIPTED_ARCHIVE").unwrap());
    options.grant_mask = 1 << grant_kind("Tasks").unwrap();
    for optimize in [false, true] {
        options.codegen = hirsel_core_ids::CodegenProfile::native_default(optimize);
        // The walk laws hold two values a million levels deep at once.
        for (name, code, limit) in [
            ("main_laws", 0, 1 << 20),
            ("walk_laws", 0, 1 << 28),
            ("fiber_caught", 0, 1 << 20),
            ("fiber_uncaught", 0, 1 << 20),
            ("main_uncaught", 101, 1 << 20),
            ("owned_uncaught", 101, 1 << 20),
            ("task_input_owned", 101, 1 << 20),
        ] {
            options.runtime.clone_from(if name == "task_input_owned" {
                &floor_runtime
            } else {
                &default_runtime
            });
            options.root_limit = limit;
            options.output = dir.path().join(format!("{name}-{optimize}"));
            let outcome = TestProduct(&product)
                .run_test(&test(name), &options)
                .unwrap();
            let stderr = String::from_utf8_lossy(&outcome.output.stderr);
            assert_eq!(
                outcome.output.status.code(),
                Some(code),
                "{name} optimize {optimize}: {stderr}"
            );
            if matches!(name, "owned_uncaught" | "task_input_owned") {
                // The primary refusal belongs to the callee holding the only
                // resource. Its drop recurses past the released cleanup margin.
                let mut sites = stderr.lines();
                let refused = if name == "task_input_owned" {
                    "fn task_input_carry("
                } else {
                    "fn carry("
                };
                for function in [refused, "fn deep("] {
                    let line = source
                        .lines()
                        .position(|s| s.starts_with(function))
                        .unwrap()
                        + 1;
                    let site = sites.next().unwrap_or("");
                    assert!(
                        site.contains(&format!("Stack at app@1/main.hirsel:{line}:")),
                        "{name}: {stderr}"
                    );
                }
                assert!(sites.next().is_none(), "{name}: {stderr}");
            } else if code == 101 {
                assert_eq!(stderr.lines().count(), 1, "{name}: {stderr}");
                assert!(
                    stderr.starts_with("Stack at app@1/main.hirsel:"),
                    "{name}: {stderr}"
                );
            }
        }
    }
}

#[test]
#[ignore = "explicit native integration target"]
fn fail17_stack_cranelift() {
    fail17_stack_laws(Backend::Cranelift);
}

#[test]
#[ignore = "explicit native integration target"]
fn fail17_stack_llvm() {
    fail17_stack_laws(Backend::Llvm);
}
