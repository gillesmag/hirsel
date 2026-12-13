use crate::support::{native_options, source_request};
use hirsel_core_driver::{Backend, Driver, Meter, NativeOptions, package};
use hirsel_core_ids::DefPath;
use hirsel_core_resolve::PackageManifest;
use hirsel_driver_fixtures::run_clean;
use std::path::Path;
use std::process::Command;

// Source-level regressions for the missing core-operation bodies. Each source
// must traverse checking, instance collection, native emission, linking and the
// actual process runtime. Result values are hand-derived in the source tests.
pub(super) fn core_ops_options(backend: Backend, dir: &Path) -> NativeOptions {
    let mut options = native_options(backend, dir);
    options.instance_limit = 64;
    options
}

fn core_operations(backend: Backend) {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let cases = [
        (
            "channel FIFO and sender clone",
            "fn end(take tx: Sender[u64]) {}\nfn run() -> u64 waits { let (tx,rx): (Sender[u64], Receiver[u64]) = channel.new(2); let other = channel.sender(tx); result.unwrap(channel.send(tx,7u64)); result.unwrap(channel.send(other,11u64)); let a = result.unwrap(channel.receive(rx)); let b = result.unwrap(channel.receive(rx)); end(take tx); end(take other); match channel.receive(rx) { Ok(_) => 0u64, Error(Closed(())) => a*100u64+b } }\npub fn main() -> Result[(), Exit] { task.check_cancel(); if run()==711u64 { Ok(()) } else { Error(Exit(status:1)) } }",
            (1_048_576, 0),
            0,
        ),
        (
            "channel Full and Closed keep input",
            "fn end(take rx: Receiver[u64]) {}\nfn run() -> u64 waits { let (tx,rx): (Sender[u64], Receiver[u64]) = channel.new(1); result.unwrap(channel.try_send(tx,7u64)); let a = match channel.try_send(tx,11u64) { Ok(()) => 0u64, Error(Full(x)) => x, Error(Closed(_)) => 1u64 }; end(take rx); let b = match channel.try_send(tx,13u64) { Ok(()) => 0u64, Error(Full(_)) => 1u64, Error(Closed(x)) => x }; let z = match channel.send(tx,17u64) { Ok(()) => 0u64, Error(Closed(x)) => x }; a*10000u64+b*100u64+z }\npub fn main() -> Result[(), Exit] { if run()==111317u64 { Ok(()) } else { Error(Exit(status:1)) } }",
            (1_048_576, 0),
            0,
        ),
        // Main's 288 startup bytes and isolate's 32-byte cause cell (MEM-24) leave 60.
        // A two-u64 channel needs 80.
        (
            "channel Capacity",
            "pub fn main() -> Result[(), Exit] { let attempt = isolate(fn() { let (tx,rx): (Sender[u64], Receiver[u64]) = channel.new(2); let _ = take tx; let _ = take rx; }); let Ok(Error(take causes)) = take attempt else { return Error(Exit(status:1)) }; for c in causes { return match c.kind { Capacity(k) => if k.requested==80u64 && k.available==60u64 { Ok(()) } else { Error(Exit(status:2)) }, _ => Error(Exit(status:3)) } }; Error(Exit(status:4)) }",
            (380, 0),
            0,
        ),
        (
            "channel zero Bounds",
            "pub fn main() -> Result[(), Exit] { let (tx,rx): (Sender[u64], Receiver[u64]) = channel.new(0); let _ = take tx; let _ = take rx; Ok(()) }",
            (1_048_576, 0),
            101,
        ),
        (
            "spawn scalar ABI",
            "fn child(take x:u64) -> u64 { x+1u64 }\npub fn main(tasks:Tasks) -> Result[(), Exit] { let h = task.spawn(tasks,bytes 64,41u64,child); if result.unwrap(task.join(take h))==42u64 { Ok(()) } else { Error(Exit(status:1)) } }",
            (1_048_576, 1 << 9),
            0,
        ),
        (
            "spawn unit ABI",
            "fn child(take x:()) {}\npub fn main(tasks:Tasks) -> Result[(), Exit] { let h = task.spawn(tasks,bytes 0,(),child); result.unwrap(task.join(take h)); Ok(()) }",
            (1_048_576, 1 << 9),
            0,
        ),
        (
            "spawn aggregate ABI",
            "type Pair: send { a:u64,b:u64 }\nfn child(take x:Pair) -> Pair { Pair(a:x.b,b:x.a) }\npub fn main(tasks:Tasks) -> Result[(), Exit] { let h = task.spawn(tasks,bytes 64,Pair(a:7u64,b:11u64),child); let p = result.unwrap(task.join(take h)); if p.a==11u64 && p.b==7u64 { Ok(()) } else { Error(Exit(status:1)) } }",
            (1_048_576, 1 << 9),
            0,
        ),
        // Main's 288 leaves 359. 256+32+8+64 = 360, input 41 comes back.
        (
            "spawn Capacity returns X",
            "fn child(take x:u64) -> u64 { x }\npub fn main(tasks:Tasks) -> Result[(), Exit] { let c = task.try_spawn(tasks,bytes 64,41u64,child); match take c { Ok(_) => Error(Exit(status:1)), Error((e,x)) => if e.requested==360u64 && e.available==359u64 && x==41u64 { Ok(()) } else { Error(Exit(status:2)) } } }",
            (647, 1 << 9),
            0,
        ),
        (
            "join Failed owns causes",
            "fn child(take x:u64) -> u64 { x+1u64 }\npub fn main(tasks:Tasks) -> Result[(), Exit] { let h = task.spawn(tasks,bytes 64,18446744073709551615u64,child); match task.join(take h) { Ok(_) => Error(Exit(status:1)), Error(Failed(take causes)) => { let _ = take causes; Ok(()) }, Error(Cancelled(_)) => Error(Exit(status:2)) } }",
            (1_048_576, 1 << 9),
            0,
        ),
        (
            "cancel observed at explicit check",
            "fn child(take x:u64) -> u64 { task.check_cancel(); x }\npub fn main(tasks:Tasks) -> Result[(), Exit] { let mut h = task.spawn(tasks,bytes 64,41u64,child); task.cancel(mut h); match task.join(take h) { Ok(_) => Error(Exit(status:1)), Error(Cancelled(take causes)) => { let _ = take causes; Ok(()) }, Error(Failed(_)) => Error(Exit(status:2)) } }",
            (1_048_576, 1 << 9),
            0,
        ),
        // MEM-24: provide cells charged to a helper Unit's root limit must be
        // withdrawn and refunded when that Unit ends, not pinned into its owner's
        // run_grants across repeated stopped lives.
        (
            "helper unit root provide cells refund on exit",
            "fn inner(take n:u64) -> u64 { let (_c, take hand) = provide.clock(0u64, 0u64); drop(take hand); n + 1u64 }\nfn outer(take tasks:Tasks) -> u64 waits { let (_net, take served) = provide.net(bytes 65536); let h = result.unwrap(task.spawn_unit(tasks, bytes 65536, 7u64, inner)); let got = result.unwrap(task.join(take h)); drop(take served); got }\nfn room() -> u64 { let attempt = isolate(fn() { let (tx,rx): (Sender[u64], Receiver[u64]) = channel.new(18446744073709551615u64); let _ = take tx; let _ = take rx; }); let Ok(Error(take causes)) = take attempt else { return 0u64 }; for c in causes { return match c.kind { Capacity(k) => k.available, _ => 0u64 } }; 0u64 }\npub fn main(tasks:Tasks) -> Result[(), Exit] waits { let h0 = result.unwrap(task.spawn_unit(tasks, bytes 262144, tasks, outer)); if result.unwrap(task.join(take h0)) != 8u64 { return Error(Exit(status:1)) }; let before = room(); let mut i: u64 = 0u64; while i < 4u64 { let h = result.unwrap(task.spawn_unit(tasks, bytes 262144, tasks, outer)); if result.unwrap(task.join(take h)) != 8u64 { return Error(Exit(status:2)) }; i = i + 1u64 }; if room() == before { Ok(()) } else { Error(Exit(status:3)) } }",
            (1_048_576, 1 << 9),
            0,
        ),
    ];
    let mut cases: Vec<_> = cases
        .into_iter()
        .map(|(name, source, limit, exit)| (name, source.to_owned(), limit, exit))
        .collect();
    // MEM-20, as in the evaluator's arc_share_folds_a_pending_refund law: the
    // child's unused 64-byte reservation is pending when the parent's 64th poll
    // returns. An Arc share folds it, so both later room reads agree (0);
    // without the share the first refused admission folds it (64).
    for (name, share, expected) in [
        (
            "Arc share folds a pending refund",
            "let other = arc.share(a); ",
            0,
        ),
        ("refund pending until the next owner event", "", 64),
    ] {
        let polls = "task.check_cancel(); ".repeat(64);
        cases.push((
            name,
            format!("fn child(take x:u64) -> u64 {{ x }}\nfn room() -> u64 {{ let attempt = isolate(fn() {{ let (tx,rx): (Sender[u64], Receiver[u64]) = channel.new(18446744073709551615u64); let _ = take tx; let _ = take rx; }}); let Ok(Error(take causes)) = take attempt else {{ return 0u64 }}; for c in causes {{ return match c.kind {{ Capacity(k) => k.available, _ => 0u64 }} }}; 0u64 }}\npub fn main(tasks:Tasks) -> Result[(), Exit] {{ let a = arc.new(7u64); let h = task.spawn(tasks,bytes 64,41u64,child); {polls}{share}let first = room(); let second = room(); let _ = result.unwrap(task.join(take h)); if second - first == {expected}u64 {{ Ok(()) }} else {{ Error(Exit(status:1)) }} }}"),
            (1_048_576, 1 << 9),
            0,
        ));
    }
    let mut failures = vec![];
    for (name, source, (limit, grant_mask), exit) in cases {
        let source = source.as_str();
        let dir = tempfile::tempdir().unwrap();
        let mut request = source_request(source, dir.path());
        request.inputs.packages[1] =
            PackageManifest::directory(&root.join("core/core"), package("core"), true).unwrap();
        let product = Driver::new(hirsel_compiler_id::IDENTITY)
            .check(request, &mut Meter::new(false))
            .unwrap();
        let entry = DefPath::from_full("app@1/main/main").unwrap();
        let mut options = core_ops_options(backend, dir.path());
        options.root_limit = limit;
        options.grant_mask = grant_mask;
        let built = match product.build(&entry, &options) {
            Ok(built) => built,
            Err(e) => {
                failures.push(format!("{name}: {e}"));
                continue;
            }
        };
        let outcome = Command::new(&built.executable).output().unwrap();
        if outcome.status.code() != Some(exit)
            || !outcome.stdout.is_empty()
            || (exit == 0 && !outcome.stderr.is_empty())
            || (exit == 101 && !outcome.stderr.starts_with(b"Bounds"))
        {
            failures.push(format!(
                "{name}: expected exit {exit}, got {:?}, stdout {:?}, stderr {:?}",
                outcome.status.code(),
                outcome.stdout,
                String::from_utf8_lossy(&outcome.stderr)
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
#[ignore = "explicit native integration target"]
fn core_operations_cranelift() {
    core_operations(Backend::Cranelift);
}
#[test]
#[ignore = "explicit native integration target"]
fn core_operations_llvm() {
    core_operations(Backend::Llvm);
}

fn counted_operations(backend: Backend) {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    // Each isolate first admits its 32-byte cause cell (MEM-24, FAIL-16), so a
    // Capacity case's room is the refused admission's available bytes plus 32.
    const SEEN: &str = "fn seen(take attempt: Result[Result[u64, Causes], Capacity]) -> u64 { let Ok(Error(take causes)) = take attempt else { return 0u64 }; for c in causes { return match c.kind { Capacity(k) => k.requested*10000u64+k.available*100u64, _ => 1u64 } }; 2u64 }\n";
    let mut vectors = vec![
        (
            "fn run() -> u64 { box.unbox(box.new(7u64)) }".to_owned(),
            8,
            7,
        ),
        (
            "fn run() -> u64 { box.unbox(box.new(())); 7u64 }".to_owned(),
            0,
            7,
        ),
        (
            format!(
                "{SEEN}fn run() -> u64 {{ seen(isolate(fn() -> u64 {{ box.unbox(box.new(7u64)) }})) }}"
            ),
            7 + 32,
            80700,
        ),
        (
            format!(
                "{SEEN}fn run() -> u64 {{ seen(isolate(fn() -> u64 {{ match (bound bytes 0 {{ box.unbox(box.new(7u64)) }}) {{ Ok(v) => v, Error(_) => 3u64 }} }})) }}"
            ),
            1000,
            80000,
        ),
        (
            format!(
                "resource type R:send {{ a:u64,b:u64 }}\n{SEEN}fn run() -> u64 {{ seen(isolate(fn() -> u64 {{ let (tx,rx): (Sender[R], Receiver[R]) = channel.new(1); let _ = take tx; let _ = take rx; 0u64 }})) }}"
            ),
            71 + 32,
            727100,
        ),
        (
            format!(
                "resource type R:send {{ a:u64,b:u64 }}\n{SEEN}fn run() -> u64 {{ seen(isolate(fn() -> u64 {{ let r = result.unwrap(R(a:7u64,b:11u64)); let b = box.new(take r); let R(a:x,b:y) = box.unbox(take b); x+y }})) }}"
            ),
            55 + 32,
            80700,
        ),
    ];
    for (module, ty) in [("rc", "Rc"), ("arc", "Arc")] {
        vectors.push((format!("fn end(take h:{ty}[u64]) {{}}\nfn run() -> u64 {{ let h = {module}.new(7u64); let other = {module}.share(h); let last = match {module}.try_unwrap(take h) {{ Ok(_) => return 0u64, Error(take back) => back }}; end(take other); result.unwrap({module}.try_unwrap(take last)) }}"),16,7));
        vectors.push((format!("type Data:shareable+send {{ a:u8,b:Box[u64] }}\n{SEEN}fn run() -> u64 {{ seen(isolate(fn() -> u64 {{ let b = box.new(41u64); let data = Data(a:7u8,b:take b); let h = {module}.new(take data); let _ = take h; 0u64 }})) }}"),31 + 32,242300));
        vectors.push((format!("fn run() -> u64 {{ let b = box.new(41u64); let h = {module}.new(take b); let first = result.unwrap({module}.try_unwrap(take h)); box.unbox(take first) }}"),24,41));
    }
    let mut failures = vec![];
    for (source, room, expected) in vectors {
        let source = format!(
            "{source}\npub fn main() -> Result[(),Exit] {{ if run()=={expected}u64 {{ Ok(()) }} else {{ Error(Exit(status:1)) }} }}\n"
        );
        let dir = tempfile::tempdir().unwrap();
        let mut request = source_request(&source, dir.path());
        request.inputs.packages[1] =
            PackageManifest::directory(&root.join("core/core"), package("core"), true).unwrap();
        let product = Driver::new(hirsel_compiler_id::IDENTITY)
            .check(request, &mut Meter::new(false))
            .unwrap();
        let entry = DefPath::from_full("app@1/main/main").unwrap();
        let mut options = core_ops_options(backend, dir.path());
        options.root_limit = 288 + room;
        let built = match product.build(&entry, &options) {
            Ok(built) => built,
            Err(e) => {
                failures.push(format!("{source}: {e}"));
                continue;
            }
        };
        let output = Command::new(&built.executable).output().unwrap();
        if !output.status.success() || !output.stdout.is_empty() || !output.stderr.is_empty() {
            failures.push(format!(
                "{source}: exit {:?}, stderr {:?}",
                output.status.code(),
                String::from_utf8_lossy(&output.stderr)
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
#[ignore = "explicit native integration target"]
fn counted_operations_cranelift() {
    counted_operations(Backend::Cranelift);
}
#[test]
#[ignore = "explicit native integration target"]
fn counted_operations_llvm() {
    counted_operations(Backend::Llvm);
}

fn args_operations(backend: Backend, len_only: bool) {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    for (name, argv) in [
        ("args-len", vec![]),
        ("args-empty", vec![]),
        ("args-values", vec!["word", "beta", ""]),
    ] {
        if (name == "args-len") != len_only {
            continue;
        }
        let dir = tempfile::tempdir().unwrap();
        let source =
            std::fs::read_to_string(root.join(format!("core/front/runtime/{name}.hirsel")))
                .unwrap();
        let mut request = source_request(&source, dir.path());
        request.inputs.packages[1] =
            PackageManifest::directory(&root.join("core/core"), package("core"), true).unwrap();
        let product = Driver::new(hirsel_compiler_id::IDENTITY)
            .check(request, &mut Meter::new(false))
            .unwrap();
        let entry = DefPath::from_full("app@1/main/main").unwrap();
        let options = core_ops_options(backend, dir.path());
        let built = product.build(&entry, &options).unwrap();
        let result = Command::new(built.executable).args(argv).output().unwrap();
        assert_eq!(
            result.status.code(),
            Some(0),
            "{name}: {:?}",
            String::from_utf8_lossy(&result.stderr)
        );
        assert!(
            result.stdout.is_empty() && result.stderr.is_empty(),
            "{name}"
        );
    }
}

#[test]
#[ignore = "explicit native provider target, after args exports and engine rows land"]
fn args_len_cranelift() {
    args_operations(Backend::Cranelift, true);
}
#[test]
#[ignore = "explicit native provider target, after args exports and engine rows land"]
fn args_len_llvm() {
    args_operations(Backend::Llvm, true);
}
#[test]
#[ignore = "explicit native provider target, after args exports and engine rows land"]
fn args_values_cranelift() {
    args_operations(Backend::Cranelift, false);
}
#[test]
#[ignore = "explicit native provider target, after args exports and engine rows land"]
fn args_values_llvm() {
    args_operations(Backend::Llvm, false);
}

fn stream_operations(backend: Backend) {
    use std::os::{fd::OwnedFd, unix::net::UnixStream};
    use std::process::Stdio;
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    for (name, argv, stdout, stderr, closed, mask) in [
        ("streams", vec![], "out", "err", 0, (1 << 4) | (1 << 5)),
        (
            "args-print",
            vec!["alpha", "beta", ""],
            "alphabeta",
            "",
            0,
            1 << 4,
        ),
        ("stdout-closed", vec![], "", "", 1, 1 << 4),
        ("stderr-closed", vec![], "", "", 2, 1 << 5),
        ("stdout-line", vec![], "hi\n", "", 0, 1 << 4),
        ("stderr-line", vec![], "", "hi\n", 0, 1 << 5),
        ("stdout-cancel", vec![], "", "", 0, (1 << 4) | (1 << 9)),
        ("stderr-cancel", vec![], "", "", 0, (1 << 5) | (1 << 9)),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let source =
            std::fs::read_to_string(root.join(format!("core/front/runtime/{name}.hirsel")))
                .unwrap();
        let mut request = source_request(&source, dir.path());
        request.inputs.packages[1] =
            PackageManifest::directory(&root.join("core/core"), package("core"), true).unwrap();
        let product = Driver::new(hirsel_compiler_id::IDENTITY)
            .check(request, &mut Meter::new(false))
            .unwrap();
        let entry = DefPath::from_full("app@1/main/main").unwrap();
        let mut options = core_ops_options(backend, dir.path());
        options.grant_mask = mask;
        let built = product.build(&entry, &options).unwrap();
        let mut command = Command::new(built.executable);
        command.args(argv);
        if closed != 0 {
            // Close before exec, so EPIPE does not depend on process scheduling.
            let (writer, reader) = UnixStream::pair().unwrap();
            drop(reader);
            let fd: OwnedFd = writer.into();
            if closed == 1 {
                command.stdout(Stdio::from(fd));
            } else {
                command.stderr(Stdio::from(fd));
            }
        }
        let output = command.output().unwrap();
        assert_eq!(
            output.status.code(),
            Some(0),
            "{name}: {:?}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(output.stdout, stdout.as_bytes(), "{name}");
        assert_eq!(output.stderr, stderr.as_bytes(), "{name}");
    }
}
#[test]
#[ignore = "explicit native integration target"]
fn stream_operations_cranelift() {
    stream_operations(Backend::Cranelift);
}
#[test]
#[ignore = "explicit native integration target"]
fn stream_operations_llvm() {
    stream_operations(Backend::Llvm);
}

/// `write_line`'s composed buffer admits `byte_len(s) + 1`: eight bytes of text ask for
/// `round8(9) = 16`, not 8. A child with no storage grant is refused before stdout sees
/// a byte, and the same line then lands whole.
fn stdout_line_alloc(backend: Backend) {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let dir = tempfile::tempdir().unwrap();
    let source =
        std::fs::read_to_string(root.join("core/front/runtime/stdout-line-alloc.hirsel")).unwrap();
    let mut request = source_request(&source, dir.path());
    request.inputs.packages[1] =
        PackageManifest::directory(&root.join("core/core"), package("core"), true).unwrap();
    let product = Driver::new(hirsel_compiler_id::IDENTITY)
        .check(request, &mut Meter::new(false))
        .unwrap();
    let entry = DefPath::from_full("app@1/main/main").unwrap();
    let mut options = core_ops_options(backend, dir.path());
    // 288 bytes of main startup, the spawned task's 296-byte frame, the joined 32-byte
    // cause cell, and the line's 16.
    options.root_limit = 288 + 296 + 32 + 16;
    options.grant_mask = (1 << 4) | (1 << 9);
    let built = product.build(&entry, &options).unwrap();
    let output = Command::new(built.executable).output().unwrap();
    assert_eq!(
        output.status.code(),
        Some(0),
        "{:?}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(output.stdout, b"abcdefgh\n");
    assert!(output.stderr.is_empty());
}
#[test]
#[ignore = "explicit native integration target"]
fn stdout_line_alloc_cranelift() {
    stdout_line_alloc(Backend::Cranelift);
}
#[test]
#[ignore = "explicit native integration target"]
fn stdout_line_alloc_llvm() {
    stdout_line_alloc(Backend::Llvm);
}

/// Two tasks write 1000 lines each through one `Stdout`. Every line stays whole: the
/// output is 2000 four-byte lines, 1000 from each task, in either order.
fn stdout_line_tasks(backend: Backend) {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let dir = tempfile::tempdir().unwrap();
    let source =
        std::fs::read_to_string(root.join("core/front/runtime/stdout-line-tasks.hirsel")).unwrap();
    let mut request = source_request(&source, dir.path());
    request.inputs.packages[1] =
        PackageManifest::directory(&root.join("core/core"), package("core"), true).unwrap();
    let product = Driver::new(hirsel_compiler_id::IDENTITY)
        .check(request, &mut Meter::new(false))
        .unwrap();
    let entry = DefPath::from_full("app@1/main/main").unwrap();
    let mut options = core_ops_options(backend, dir.path());
    options.grant_mask = (1 << 4) | (1 << 9);
    let built = product.build(&entry, &options).unwrap();
    let output = Command::new(built.executable).output().unwrap();
    assert_eq!(
        output.status.code(),
        Some(0),
        "{:?}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(output.stderr.is_empty());
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(text.ends_with('\n'), "{text:?}");
    let mut first = 0usize;
    let mut second = 0usize;
    for line in text[..text.len() - 1].split('\n') {
        match line {
            "aaaa" => first += 1,
            "bbbb" => second += 1,
            other => panic!("line {other:?} is not whole"),
        }
    }
    assert_eq!((first, second), (1000, 1000));
}
#[test]
#[ignore = "explicit native integration target"]
fn stdout_line_tasks_cranelift() {
    stdout_line_tasks(Backend::Cranelift);
}
#[test]
#[ignore = "explicit native integration target"]
fn stdout_line_tasks_llvm() {
    stdout_line_tasks(Backend::Llvm);
}

/// A cancellation made while a child's finalizer is parked in a provider
/// operation interrupts nothing (FAIL-11, failure.md:173; CONC-7,
/// tasks.md:129): the finalizer finishes, the join succeeds. Every native
/// engine, LLVM optimized too.
fn finalizer_cancel(backend: Backend, optimize: bool) {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let dir = tempfile::tempdir().unwrap();
    let mut request = source_request(include_str!("finalizer_cancel.hirsel"), dir.path());
    request.inputs.packages[1] =
        PackageManifest::directory(&root.join("core/core"), package("core"), true).unwrap();
    let product = Driver::new(hirsel_compiler_id::IDENTITY)
        .check(request, &mut Meter::new(false))
        .unwrap();
    let entry = DefPath::from_full("app@1/main/main").unwrap();
    let mut options = core_ops_options(backend, dir.path());
    options.codegen = hirsel_core_ids::CodegenProfile::native_default(optimize);
    options.grant_mask = ["Clock", "Stdout", "Tasks"]
        .into_iter()
        .fold(0, |mask, kind| {
            mask | 1 << hirsel_pkg::grant::kind(kind).unwrap()
        });
    let built = product.build(&entry, &options).unwrap();
    let output = Command::new(built.executable).output().unwrap();
    assert_eq!(
        (output.status.code(), output.stdout.as_slice()),
        (Some(0), b"BDJ".as_slice()),
        "{:?}",
        String::from_utf8_lossy(&output.stderr)
    );
}
#[test]
#[ignore = "explicit native integration target"]
fn finalizer_cancel_cranelift() {
    finalizer_cancel(Backend::Cranelift, false);
}
#[test]
#[ignore = "explicit native integration target"]
fn finalizer_cancel_llvm() {
    finalizer_cancel(Backend::Llvm, false);
}
#[test]
#[ignore = "explicit native integration target"]
fn finalizer_cancel_llvm_release() {
    finalizer_cancel(Backend::Llvm, true);
}

// MEM-17 through the package product: a core type's clone body is an item with its
// own definition (`<module>/<Type>.$clone`), so reuse keys, scheduling and native
// emission reach it. The body bumps `n`, so 522 (n 4 -> 5, both lists length 2) holds
// only if the declared body ran rather than a structural copy, and the driver panicked
// on the item before it had an identity.
fn clone_body_operations(backend: Backend) {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let dir = tempfile::tempdir().unwrap();
    let source = "pub fn main() -> Result[(),Exit] { if list.proof_clone_run()==522u64 { Ok(()) } else { Error(Exit(status:1)) } }\n";
    let mut request = source_request(source, dir.path());
    request.inputs.packages[1] =
        PackageManifest::directory(&root.join("core/core"), package("core"), true).unwrap();
    let module = request.inputs.packages[1]
        .sources
        .iter_mut()
        .find(|s| s.modules == ["list"])
        .unwrap();
    let mut text = std::fs::read_to_string(&module.file).unwrap();
    text.push_str(
        r#"
pub type ProofCopy[T] { xs: List[T], n: u64 }
clone[T](p: ProofCopy[T]) { ProofCopy(xs: clone(p.xs), n: p.n + 1) }
pub fn proof_clone_run() -> u64 {
    let mut xs: List[u64] = with_capacity(2)
    push(mut xs, 7)
    push(mut xs, 9)
    let p = ProofCopy(xs: take xs, n: 4)
    let q: ProofCopy[u64] = clone(p)
    q.n * 100 + len(q.xs) * 10 + len(p.xs)
}
"#,
    );
    module.file = dir.path().join("list.hirsel");
    std::fs::write(&module.file, text).unwrap();
    let product = Driver::new(hirsel_compiler_id::IDENTITY)
        .check(request, &mut Meter::new(false))
        .unwrap();
    let entry = DefPath::from_full("app@1/main/main").unwrap();
    let mut options = native_options(backend, dir.path());
    options.instance_limit = 64;
    let built = product.build(&entry, &options).unwrap();
    let output = Command::new(built.executable).output().unwrap();
    assert_eq!(
        output.status.code(),
        Some(0),
        "{:?}",
        String::from_utf8_lossy(&output.stderr)
    );
}
#[test]
#[ignore = "explicit native integration target"]
fn clone_body_cranelift() {
    clone_body_operations(Backend::Cranelift);
}
#[test]
#[ignore = "explicit native integration target"]
fn clone_body_llvm() {
    clone_body_operations(Backend::Llvm);
}

fn string_carrier_operations(backend: Backend) {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let dir = tempfile::tempdir().unwrap();
    let source = r#"scoped type BytesHolder { value:View[Bytes] }
fn stored(b:Bytes)->BytesHolder in b { BytesHolder(value:string.as_bytes(string.proof_view(b))) }
fn forwarded(b:Bytes)->BytesHolder in b { stored(b) }
pub fn main() -> Result[(),Exit] {
        let empty = string.new()
        if string.byte_len(empty)!=0u64 { return Error(Exit(status:1)) }
        let borrowed = string.proof_view(string.as_bytes("abc"))
        if string.byte_len(borrowed)!=3u64 { return Error(Exit(status:2)) }
        let bs = string.as_bytes(borrowed)
        if list.len(bs)!=3u64 || bs[1]!=b'b' { return Error(Exit(status:3)) }
        if string.proof_moves()!=4u64 { return Error(Exit(status:4)) }
        let buffer:Bytes = list.with_capacity(4)
        let holder = forwarded(buffer)
        if list.capacity(holder.value)!=4u64 || list.len(holder.value)!=0u64 { return Error(Exit(status:6)) }
        let a = unique.new()
        let b = unique.new()
        if a==b { return Error(Exit(status:5)) }
        Ok(())
    }"#;
    let mut request = source_request(source, dir.path());
    request.inputs.packages[1] =
        PackageManifest::directory(&root.join("core/core"), package("core"), true).unwrap();
    let module = request.inputs.packages[1]
        .sources
        .iter_mut()
        .find(|s| s.modules == ["string"])
        .unwrap();
    let mut text = std::fs::read_to_string(&module.file).unwrap();
    // Test-package bodies call all three private kernels with valid empty/ASCII bytes.
    text.push_str(
        r#"
pub fn proof_view(b:Bytes) -> View[String] in b { view_string(b) }
pub fn proof_moves() -> u64 {
    let b:Bytes = list.with_capacity(4)
    let s = of_bytes(take b)
    if string.byte_len(s)!=0u64 { return 0u64 }
    let back = to_bytes(take s)
    list.capacity(back)
}
"#,
    );
    module.file = dir.path().join("string.hirsel");
    std::fs::write(&module.file, text).unwrap();
    let product = Driver::new(hirsel_compiler_id::IDENTITY)
        .check(request, &mut Meter::new(false))
        .unwrap();
    let entry = DefPath::from_full("app@1/main/main").unwrap();
    let mut options = native_options(backend, dir.path());
    options.root_limit = 296; // 288 main + round8(4); the carrier moves admit nothing.
    let built = product.build(&entry, &options).unwrap_or_else(|error| {
        panic!(
            "{error:?}\n{}",
            hirsel_core_ir::text::print(product.demand(&entry).unwrap().ir().unwrap())
        )
    });
    run_clean(&built.executable, 0);
}
#[test]
#[ignore = "explicit native integration target"]
fn string_carrier_operations_cranelift() {
    string_carrier_operations(Backend::Cranelift);
}
#[test]
#[ignore = "explicit native integration target"]
fn string_carrier_operations_llvm() {
    string_carrier_operations(Backend::Llvm);
}

fn bodied_core_operations(backend: Backend) {
    let dir = tempfile::tempdir().unwrap();
    let source = "pub fn main(a:Args) -> Result[(),Exit] { if args.echo(args.len(a))==42u64 && args.echo(7u8)==7u8 { Ok(()) } else { Error(Exit(status:1)) } }";
    let mut request = source_request(source, dir.path());
    let file = dir.path().join("args.hirsel");
    std::fs::write(
        &file,
        "pub fn len(a:Args) -> u64 { 42u64 }\npub fn echo[T:plain](take x:T) -> T { x }\n",
    )
    .unwrap();
    request.inputs.packages[1]
        .sources
        .push(hirsel_core_resolve::ModuleSource {
            package_path: None,
            foreign: None,
            captured: None,
            file,
            modules: vec!["args".into()],
            signatures: true,
        });
    let product = Driver::new(hirsel_compiler_id::IDENTITY)
        .check(request, &mut Meter::new(false))
        .unwrap();
    let entry = DefPath::from_full("app@1/main/main").unwrap();
    let options = native_options(backend, dir.path());
    let built = product.build(&entry, &options).unwrap();
    run_clean(&built.executable, 0);
}
#[test]
#[ignore = "explicit native integration target"]
fn bodied_core_operations_cranelift() {
    bodied_core_operations(Backend::Cranelift);
}
#[test]
#[ignore = "explicit native integration target"]
fn bodied_core_operations_llvm() {
    bodied_core_operations(Backend::Llvm);
}
fn causes_iteration_kind(backend: Backend) {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let dir = tempfile::tempdir().unwrap();
    let source = include_str!("../../../../core/front/cases/body/causes-kind.hirsel");
    let mut request = source_request(source, dir.path());
    request.inputs.packages[1] =
        PackageManifest::directory(&root.join("core/core"), package("core"), true).unwrap();
    let product = Driver::new(hirsel_compiler_id::IDENTITY)
        .check(request, &mut Meter::new(false))
        .unwrap();
    let mut options = native_options(backend, dir.path());
    options.grant_mask = 1 << 9;
    let entry = DefPath::from_full("app@1/main/main").unwrap();
    let built = product.build(&entry, &options).unwrap();
    run_clean(&built.executable, 0);
}
#[test]
#[ignore = "explicit native integration target"]
fn causes_iteration_kind_cranelift() {
    causes_iteration_kind(Backend::Cranelift);
}
#[test]
#[ignore = "explicit native integration target"]
fn causes_iteration_kind_llvm() {
    causes_iteration_kind(Backend::Llvm);
}

fn stream_partial_progress(backend: Backend) {
    use std::io::Read;
    use std::os::{fd::OwnedFd, unix::net::UnixStream};
    use std::process::Stdio;
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let dir = tempfile::tempdir().unwrap();
    // Larger than a Unix stream's send buffer. The reader observes a byte and
    // closes, so the writer must report both positive progress and EPIPE.
    let payload = "x".repeat(1_048_576);
    let source = format!(
        "pub fn main(out:Stdout) -> Result[(),Exit] {{ match stdout.write(out,\"{payload}\") {{ Ok(()) => Error(Exit(status:1)), Error(e) => if e.written==0u64 || e.written>=1048576u64 {{ Error(Exit(status:2)) }} else {{ match e.error {{ Closed => Ok(()), _ => Error(Exit(status:3)) }} }} }} }}"
    );
    let mut request = source_request(&source, dir.path());
    request.inputs.packages[1] =
        PackageManifest::directory(&root.join("core/core"), package("core"), true).unwrap();
    let product = Driver::new(hirsel_compiler_id::IDENTITY)
        .check(request, &mut Meter::new(false))
        .unwrap();
    let entry = DefPath::from_full("app@1/main/main").unwrap();
    let mut options = native_options(backend, dir.path());
    options.grant_mask = 1 << 4;
    options.root_limit = 288;
    let built = product.build(&entry, &options).unwrap();
    let (writer, mut reader) = UnixStream::pair().unwrap();
    let reading = std::thread::spawn(move || {
        let mut byte = [0];
        assert_eq!(reader.read(&mut byte).unwrap(), 1);
        assert_eq!(byte, [b'x']);
    });
    let fd: OwnedFd = writer.into();
    let output = Command::new(built.executable)
        .stdout(Stdio::from(fd))
        .output()
        .unwrap();
    reading.join().unwrap();
    assert_eq!(
        output.status.code(),
        Some(0),
        "{:?}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(output.stderr.is_empty());
}
#[test]
#[ignore = "explicit native integration target"]
fn stream_partial_progress_cranelift() {
    stream_partial_progress(Backend::Cranelift);
}
#[test]
#[ignore = "explicit native integration target"]
fn stream_partial_progress_llvm() {
    stream_partial_progress(Backend::Llvm);
}
fn aggregate_constants(backend: Backend) {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let dir = tempfile::tempdir().unwrap();
    let source = include_str!("../../../../core/front/cases/body/constant-aggregates.hirsel");
    let mut request = source_request(source, dir.path());
    request.inputs.packages[1] =
        PackageManifest::directory(&root.join("core/core"), package("core"), true).unwrap();
    let product = Driver::new(hirsel_compiler_id::IDENTITY)
        .check(request, &mut Meter::new(false))
        .unwrap();
    let options = native_options(backend, dir.path());
    let entry = DefPath::from_full("app@1/main/main").unwrap();
    let built = product.build(&entry, &options).unwrap();
    run_clean(&built.executable, 0);
}
#[test]
#[ignore = "explicit native integration target"]
fn aggregate_constants_cranelift() {
    aggregate_constants(Backend::Cranelift);
}
#[test]
#[ignore = "explicit native integration target"]
fn aggregate_constants_llvm() {
    aggregate_constants(Backend::Llvm);
}

fn packed_private_arrays(backend: Backend) {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let dir = tempfile::tempdir().unwrap();
    let source = include_str!("../../../../core/front/cases/body/span-private-array.hirsel");
    let mut request = source_request(source, dir.path());
    request.inputs.packages[1] =
        PackageManifest::directory(&root.join("core/core"), package("core"), true).unwrap();
    let product = Driver::new(hirsel_compiler_id::IDENTITY)
        .check(request, &mut Meter::new(false))
        .unwrap();
    let entry = DefPath::from_full("app@1/main/main").unwrap();
    let built = product
        .build(&entry, &native_options(backend, dir.path()))
        .unwrap();
    run_clean(&built.executable, 0);
}
#[test]
#[ignore = "explicit native integration target"]
fn packed_private_arrays_cranelift() {
    packed_private_arrays(Backend::Cranelift);
}
#[test]
#[ignore = "explicit native integration target"]
fn packed_private_arrays_llvm() {
    packed_private_arrays(Backend::Llvm);
}

fn packed_escaping(backend: Backend) {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let dir = tempfile::tempdir().unwrap();
    let source = include_str!("../../../../core/front/cases/body/packed-escaping.hirsel");
    let mut request = source_request(source, dir.path());
    request.inputs.packages[1] =
        PackageManifest::directory(&root.join("core/core"), package("core"), true).unwrap();
    let product = Driver::new(hirsel_compiler_id::IDENTITY)
        .check(request, &mut Meter::new(false))
        .unwrap();
    let entry = DefPath::from_full("app@1/main/main").unwrap();
    let built = product
        .build(&entry, &native_options(backend, dir.path()))
        .unwrap();
    run_clean(&built.executable, 0);
}
#[test]
#[ignore = "explicit native integration target"]
fn packed_escaping_cranelift() {
    packed_escaping(Backend::Cranelift);
}
#[test]
#[ignore = "explicit native integration target"]
fn packed_escaping_llvm() {
    packed_escaping(Backend::Llvm);
}

fn packed_private_variants(backend: Backend) {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let dir = tempfile::tempdir().unwrap();
    let source = include_str!("../../../../core/front/cases/body/span-private-variant.hirsel");
    let mut request = source_request(source, dir.path());
    request.inputs.packages[1] =
        PackageManifest::directory(&root.join("core/core"), package("core"), true).unwrap();
    let product = Driver::new(hirsel_compiler_id::IDENTITY)
        .check(request, &mut Meter::new(false))
        .unwrap();
    let entry = DefPath::from_full("app@1/main/main").unwrap();
    let built = product
        .build(&entry, &native_options(backend, dir.path()))
        .unwrap();
    run_clean(&built.executable, 0);
}
#[test]
#[ignore = "explicit native integration target"]
fn packed_private_variants_cranelift() {
    packed_private_variants(Backend::Cranelift);
}
#[test]
#[ignore = "explicit native integration target"]
fn packed_private_variants_llvm() {
    packed_private_variants(Backend::Llvm);
}
