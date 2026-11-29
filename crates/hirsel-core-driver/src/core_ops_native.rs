include!("host_ops_native.rs");

// Source-level regressions for the missing core-operation bodies. Each source
// must traverse checking, instance collection, native emission, linking and the
// actual process runtime. Result values are hand-derived in the source tests.
fn core_ops_options(backend: Backend, root: &Path, dir: &Path) -> NativeOptions {
    let runtime =
        root.join(std::env::var_os("HIRSEL_CORE_RT_ARCHIVE").expect("native runtime archive"));
    let target = crate::host::HOST_TARGET.triple();
    let link = crate::host::test_link();
    NativeOptions {
        backend,
        cas: dir.join("cas"),
        root_limit: 1_048_576,
        instance_limit: 64,
        ..NativeOptions::development(target.into(), runtime, link, dir.join("program"))
    }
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
        let product = Driver::default()
            .check(request, &mut Meter::new(false))
            .unwrap();
        let entry = DefPath::from_full("app@1/main/main").unwrap();
        let options = NativeOptions {
            root_limit: limit,
            grant_mask,
            ..core_ops_options(backend, &root, dir.path())
        };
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
        let product = Driver::default()
            .check(request, &mut Meter::new(false))
            .unwrap();
        let entry = DefPath::from_full("app@1/main/main").unwrap();
        let options = NativeOptions {
            root_limit: 288 + room,
            ..core_ops_options(backend, &root, dir.path())
        };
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
        ("args-values", vec!["alpha", "beta", ""]),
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
        let product = Driver::default()
            .check(request, &mut Meter::new(false))
            .unwrap();
        let entry = DefPath::from_full("app@1/main/main").unwrap();
        let options = core_ops_options(backend, &root, dir.path());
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
        let product = Driver::default()
            .check(request, &mut Meter::new(false))
            .unwrap();
        let entry = DefPath::from_full("app@1/main/main").unwrap();
        let options = NativeOptions {
            grant_mask: mask,
            ..core_ops_options(backend, &root, dir.path())
        };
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
    let product = Driver::default()
        .check(request, &mut Meter::new(false))
        .unwrap();
    let entry = DefPath::from_full("app@1/main/main").unwrap();
    let options = NativeOptions {
        optimize,
        grant_mask: ["Clock", "Stdout", "Tasks"]
            .into_iter()
            .fold(0, |mask, kind| {
                mask | 1 << crate::native::grant_kind(kind).unwrap()
            }),
        ..core_ops_options(backend, &root, dir.path())
    };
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
    let product = Driver::default()
        .check(request, &mut Meter::new(false))
        .unwrap();
    let entry = DefPath::from_full("app@1/main/main").unwrap();
    let options = NativeOptions {
        instance_limit: 64,
        ..crate::native::tests::native_options(backend, dir.path())
    };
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
    let product = Driver::default()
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
            foreign: None,
            captured: None,
            file,
            modules: vec!["args".into()],
            signatures: true,
        });
    let product = Driver::default()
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
    let source = include_str!("../../../core/front/cases/body/causes-kind.hirsel");
    let mut request = source_request(source, dir.path());
    request.inputs.packages[1] =
        PackageManifest::directory(&root.join("core/core"), package("core"), true).unwrap();
    let product = Driver::default()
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
    let product = Driver::default()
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
    let source = include_str!("../../../core/front/cases/body/constant-aggregates.hirsel");
    let mut request = source_request(source, dir.path());
    request.inputs.packages[1] =
        PackageManifest::directory(&root.join("core/core"), package("core"), true).unwrap();
    let product = Driver::default()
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
    let source = include_str!("../../../core/front/cases/body/span-private-array.hirsel");
    let mut request = source_request(source, dir.path());
    request.inputs.packages[1] =
        PackageManifest::directory(&root.join("core/core"), package("core"), true).unwrap();
    let product = Driver::default()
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
    let source = include_str!("../../../core/front/cases/body/packed-escaping.hirsel");
    let mut request = source_request(source, dir.path());
    request.inputs.packages[1] =
        PackageManifest::directory(&root.join("core/core"), package("core"), true).unwrap();
    let product = Driver::default()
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
    let source = include_str!("../../../core/front/cases/body/span-private-variant.hirsel");
    let mut request = source_request(source, dir.path());
    request.inputs.packages[1] =
        PackageManifest::directory(&root.join("core/core"), package("core"), true).unwrap();
    let product = Driver::default()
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
fn generic_runtime_operations(backend: Backend) {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let make = "fn make[T:send](n:u64) -> (Sender[T],Receiver[T]) { channel.new(n) }";
    // Each isolate first admits its 32-byte cause cell (MEM-24, FAIL-16), so a
    // Capacity case's room is the refused admission's available bytes plus 32.
    let cap = "fn cap(take a: Result[Result[(), Causes], Capacity], requested:u64, available:u64) -> Result[(),Exit] { let Ok(Error(take causes)) = take a else { return Error(Exit(status:1)) }; for c in causes { return match c.kind { Capacity(k) => if k.requested==requested && k.available==available { Ok(()) } else { Error(Exit(status:2)) }, _ => Error(Exit(status:3)) } }; Error(Exit(status:4)) }";
    let launch = "fn launch[X:send,R:send](tasks:Tasks,bytes n:u64,take x:X,f:fn(take X)->R) -> Result[Task[R],(Capacity,X)] { task.try_spawn(tasks,bytes n,take x,f) }";
    let vectors = [
        (format!("{make}\npub fn main()->Result[(),Exit] {{ let (tx,rx):(Sender[()],Receiver[()])=make(1); let _=take tx; let _=take rx; Ok(()) }}"),64,0),
        // P is logically 9 bytes and physically 16.
        (format!("{make}\n{cap}\ntype P:send {{a:u8,b:u64}}\npub fn main()->Result[(),Exit] {{ cap(isolate(fn() {{ let (tx,rx):(Sender[P],Receiver[P])=make(2); let _=take tx; let _=take rx; }}),82u64,81u64) }}"),81 + 32,0),
        // A resource holder is 8, independent of its 16-byte resource block.
        (format!("{make}\n{cap}\nresource type R:send {{a:u64,b:u64}}\npub fn main()->Result[(),Exit] {{ cap(isolate(fn() {{ let (tx,rx):(Sender[R],Receiver[R])=make(1); let _=take tx; let _=take rx; }}),72u64,71u64) }}"),71 + 32,0),
        (format!("{make}\n{cap}\npub fn main()->Result[(),Exit] {{ cap(isolate(fn() {{ let (tx,rx):(Sender[u64],Receiver[u64])=make(18446744073709551615u64); let _=take tx; let _=take rx; }}),18446744073709551615u64,1000u64) }}"),1000 + 32,0),
        ("type P:send {a:u8,b:u64}\nfn transfer[T:send](take x:T)->T waits { let (tx,rx):(Sender[T],Receiver[T])=channel.new(1); result.unwrap(channel.send(tx,take x)); result.unwrap(channel.receive(rx)) }\npub fn main()->Result[(),Exit] { let p=transfer(P(a:7u8,b:11u64)); if p.a==7u8 && p.b==11u64 { Ok(()) } else { Error(Exit(status:1)) } }".to_owned(),1000,0),
        ("resource type R:send {a:u64,b:u64}\nfn transfer[T:send](take x:T)->T waits { let (tx,rx):(Sender[T],Receiver[T])=channel.new(1); result.unwrap(channel.send(tx,take x)); result.unwrap(channel.receive(rx)) }\npub fn main()->Result[(),Exit] { let r=result.unwrap(R(a:7u64,b:11u64)); let p=transfer(take r); if p.a==7u64 && p.b==11u64 { Ok(()) } else { Error(Exit(status:1)) } }".to_owned(),1000,0),
        (format!("{launch}\ntype P:send {{a:u8,b:u64}}\nfn child(take x:u64)->P {{P(a:7u8,b:x)}}\npub fn main(tasks:Tasks)->Result[(),Exit] {{ let c=launch(tasks,bytes 64,41u64,child); match take c {{ Ok(_) => Error(Exit(status:1)), Error((e,x)) => if e.requested==361u64 && e.available==360u64 && x==41u64 {{ Ok(()) }} else {{ Error(Exit(status:2)) }} }} }}"),360,1<<9),
        (format!("{launch}\ntype P:send {{a:u8,b:u64}}\nfn child(take x:u64)->P {{P(a:7u8,b:x)}}\npub fn main(tasks:Tasks)->Result[(),Exit] {{ let h=result.unwrap(launch(tasks,bytes 64,41u64,child)); let p=result.unwrap(task.join(take h)); if p.a==7u8 && p.b==41u64 {{ Ok(()) }} else {{ Error(Exit(status:1)) }} }}"),1000,1<<9),
    ];
    let mut failures = vec![];
    for (source, room, grants) in vectors {
        let dir = tempfile::tempdir().unwrap();
        let mut request = source_request(&source, dir.path());
        request.inputs.packages[1] =
            PackageManifest::directory(&root.join("core/core"), package("core"), true).unwrap();
        let product = Driver::default()
            .check(request, &mut Meter::new(false))
            .unwrap();
        let entry = DefPath::from_full("app@1/main/main").unwrap();
        let mut options = native_options(backend, dir.path());
        options.root_limit = 288 + room;
        options.grant_mask = grants;
        let built = match product.build(&entry, &options) {
            Ok(built) => built,
            Err(error) => {
                failures.push(format!("{source}: {error}"));
                continue;
            }
        };
        let output = Command::new(built.executable).output().unwrap();
        if output.status.code() != Some(0) || !output.stdout.is_empty() || !output.stderr.is_empty()
        {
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
fn generic_runtime_operations_cranelift() {
    generic_runtime_operations(Backend::Cranelift);
}
#[test]
#[ignore = "explicit native integration target"]
fn generic_runtime_operations_llvm() {
    generic_runtime_operations(Backend::Llvm);
}

fn generic_counted_operations(backend: Backend) {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let boxing = "fn boxed[T](take x:T)->Box[T] {box.new(take x)}\nfn unboxed[T](take x:Box[T])->T {box.unbox(take x)}";
    // Each isolate first admits its 32-byte cause cell (MEM-24, FAIL-16), so a
    // Capacity case's room is the refused admission's available bytes plus 32.
    let seen = "fn seen(take attempt: Result[Result[u64, Causes], Capacity]) -> u64 { let Ok(Error(take causes)) = take attempt else { return 0u64 }; for c in causes { return match c.kind { Capacity(k) => k.requested*10000u64+k.available*100u64, _ => 1u64 } }; 2u64 }";
    let mut vectors = vec![
        (
            format!("{boxing}\nfn run()->u64 {{unboxed(boxed(()));7u64}}"),
            0,
            7,
        ),
        (
            format!("{boxing}\nfn run()->u64 {{let s=unboxed(boxed(\"abc\"));string.byte_len(s)}}"),
            24,
            3,
        ),
        (
            format!(
                "{boxing}\n{seen}\ntype P {{a:u8,b:u32,c:u8}}\nfn run()->u64 {{ seen(isolate(fn() -> u64 {{ let p=unboxed(boxed(P(a:7u8,b:11u32,c:13u8)));let va:u64=int.widen(p.a);va }})) }}"
            ),
            7 + 32,
            80700,
        ),
        (
            format!(
                "{boxing}\n{seen}\nresource type R:send {{a:u64,b:u64}}\nfn run()->u64 {{ seen(isolate(fn() -> u64 {{ let r=result.unwrap(R(a:7u64,b:11u64));let R(a:x,b:y)=unboxed(boxed(take r));x+y }})) }}"
            ),
            55 + 32,
            80700,
        ),
    ];
    for (module, ty, bounds) in [("rc", "Rc", "shareable"), ("arc", "Arc", "shareable+send")] {
        let helpers = format!(
            "fn new_owner[T:{bounds}](take x:T)->{ty}[T] {{{module}.new(take x)}}\nfn share_owner[T:{bounds}](x:{ty}[T])->{ty}[T] {{{module}.share(x)}}\nfn unwrap_owner[T:{bounds}](take x:{ty}[T])->Result[T,{ty}[T]] {{{module}.try_unwrap(take x)}}\nfn end[T:{bounds}](take x:{ty}[T]) {{}}"
        );
        vectors.push((format!("{helpers}\ntype P:shareable+send {{a:u8,b:u32,c:u8}}\nfn run()->u64 {{ let h=new_owner(P(a:7u8,b:11u32,c:13u8));let other=share_owner(h);let h2=match unwrap_owner(take h) {{Ok(_) => return 0u64,Error(take back) => back}};end(take other);let p=result.unwrap(unwrap_owner(take h2));let va:u64=int.widen(p.a);let vb:u64=int.widen(p.b);let vc:u64=int.widen(p.c);va+vb+vc }}"),16,31));
        vectors.push((format!("{helpers}\ntype P:shareable+send {{a:u8,b:Box[u64]}}\n{seen}\nfn run()->u64 {{ seen(isolate(fn() -> u64 {{ let b=box.new(41u64);let h=new_owner(P(a:7u8,b:take b));end(take h);0u64 }})) }}"),31 + 32,242300));
    }
    let mut failures = vec![];
    for (body, room, expected) in vectors {
        let source = format!(
            "{body}\npub fn main()->Result[(),Exit] {{if run()=={expected}u64 {{Ok(())}} else {{Error(Exit(status:1))}}}}"
        );
        let dir = tempfile::tempdir().unwrap();
        let mut request = source_request(&source, dir.path());
        request.inputs.packages[1] =
            PackageManifest::directory(&root.join("core/core"), package("core"), true).unwrap();
        let product = Driver::default()
            .check(request, &mut Meter::new(false))
            .unwrap();
        let entry = DefPath::from_full("app@1/main/main").unwrap();
        let mut options = native_options(backend, dir.path());
        options.root_limit = 288 + room;
        let built = match product.build(&entry, &options) {
            Ok(built) => built,
            Err(error) => {
                failures.push(format!("{source}: {error}"));
                continue;
            }
        };
        let output = Command::new(built.executable).output().unwrap();
        if output.status.code() != Some(0) || !output.stdout.is_empty() || !output.stderr.is_empty()
        {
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
fn generic_counted_operations_cranelift() {
    generic_counted_operations(Backend::Cranelift);
}
#[test]
#[ignore = "explicit native integration target"]
fn generic_counted_operations_llvm() {
    generic_counted_operations(Backend::Llvm);
}

fn returned_argument_views(backend: Backend) {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let dir = tempfile::tempdir().unwrap();
    let source =
        std::fs::read_to_string(root.join("core/front/runtime/args-returned-views.hirsel"))
            .unwrap();
    let mut request = source_request(&source, dir.path());
    request.inputs.packages[1] =
        PackageManifest::directory(&root.join("core/core"), package("core"), true).unwrap();
    let product = Driver::default()
        .check(request, &mut Meter::new(false))
        .unwrap();
    let entry = DefPath::from_full("app@1/main/main").unwrap();
    let mut options = native_options(backend, dir.path());
    options.root_limit = 288;
    options.grant_mask = 1 << 4;
    let built = product.build(&entry, &options).unwrap();
    let output = Command::new(built.executable)
        .args(["alpha", "beta", ""])
        .output()
        .unwrap();
    assert_eq!(
        output.status.code(),
        Some(0),
        "{:?}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(output.stdout, b"alphabeta");
    assert!(output.stderr.is_empty());
}
#[test]
#[ignore = "explicit native integration target"]
fn returned_argument_views_cranelift() {
    returned_argument_views(Backend::Cranelift);
}
#[test]
#[ignore = "explicit native integration target"]
fn returned_argument_views_llvm() {
    returned_argument_views(Backend::Llvm);
}

fn string_growth_operations(backend: Backend) {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    for (name, room) in [
        ("string-growth", 16 + 32 + 8),
        ("string-growth-refusal", 32),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let source =
            std::fs::read_to_string(root.join(format!("core/front/runtime/{name}.hirsel")))
                .unwrap();
        let mut request = source_request(&source, dir.path());
        request.inputs.packages[1] =
            PackageManifest::directory(&root.join("core/core"), package("core"), true).unwrap();
        let product = Driver::default()
            .check(request, &mut Meter::new(false))
            .unwrap();
        let entry = DefPath::from_full("app@1/main/main").unwrap();
        let mut options = native_options(backend, dir.path());
        options.root_limit = 288 + room;
        let built = product.build(&entry, &options).unwrap();
        let output = Command::new(built.executable).output().unwrap();
        assert_eq!(
            output.status.code(),
            Some(0),
            "{name}: {:?}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(
            output.stdout.is_empty() && output.stderr.is_empty(),
            "{name}"
        );
    }
}
#[test]
#[ignore = "explicit native integration target"]
fn string_growth_operations_cranelift() {
    string_growth_operations(Backend::Cranelift);
}
#[test]
#[ignore = "explicit native integration target"]
fn string_growth_operations_llvm() {
    string_growth_operations(Backend::Llvm);
}

fn string_shorten_operations(backend: Backend) {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let dir = tempfile::tempdir().unwrap();
    let source =
        std::fs::read_to_string(root.join("core/front/runtime/string-shorten.hirsel")).unwrap();
    let mut request = source_request(&source, dir.path());
    request.inputs.packages[1] =
        PackageManifest::directory(&root.join("core/core"), package("core"), true).unwrap();
    let product = Driver::default()
        .check(request, &mut Meter::new(false))
        .unwrap();
    let entry = DefPath::from_full("app@1/main/main").unwrap();
    let mut options = native_options(backend, dir.path());
    options.root_limit = 296;
    let built = product.build(&entry, &options).unwrap();
    let output = Command::new(built.executable).output().unwrap();
    assert_eq!(
        output.status.code(),
        Some(0),
        "{:?}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(output.stdout.is_empty() && output.stderr.is_empty());
}
#[test]
#[ignore = "explicit native integration target"]
fn string_shorten_operations_cranelift() {
    string_shorten_operations(Backend::Cranelift);
}
#[test]
#[ignore = "explicit native integration target"]
fn string_shorten_operations_llvm() {
    string_shorten_operations(Backend::Llvm);
}

// A declared finalizer grant reaches the native row: under a grant of 0 the finalizers'
// allocations fail with Capacity and the program does not exit cleanly.
fn resource_grant(backend: Backend) {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let dir = tempfile::tempdir().unwrap();
    let source = include_str!("../../../core/front/cases/body/resource-grant.hirsel");
    let mut request = source_request(source, dir.path());
    request.inputs.packages[1] =
        PackageManifest::directory(&root.join("core/core"), package("core"), true).unwrap();
    let product = Driver::default()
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
fn resource_grant_cranelift() {
    resource_grant(Backend::Cranelift);
}
#[test]
#[ignore = "explicit native integration target"]
fn resource_grant_llvm() {
    resource_grant(Backend::Llvm);
}
fn ordered_generic(backend: Backend) {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let dir = tempfile::tempdir().unwrap();
    let source = include_str!("../../../core/front/cases/body/ordered-generic.hirsel");
    let mut request = source_request(source, dir.path());
    request.inputs.packages[1] =
        PackageManifest::directory(&root.join("core/core"), package("core"), true).unwrap();
    let product = Driver::default()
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
fn ordered_generic_cranelift() {
    ordered_generic(Backend::Cranelift);
}
#[test]
#[ignore = "explicit native integration target"]
fn ordered_generic_llvm() {
    ordered_generic(Backend::Llvm);
}

// map.get's Option[View[V]] row is made by substitution in the instance's own module.
// With the rigid V placeholder left in its view field, the instance copied 24 bytes into
// the caller's 8-byte slot: a segfault on Cranelift, a missed key under LLVM (M1 json).
fn generic_view_payload(backend: Backend) {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let dir = tempfile::tempdir().unwrap();
    let source = r#"fn grown(src: String, lo: u64, hi: u64) -> String {
  let mut out = string.new()
  string.push(mut out, string.slice(src, lo, hi))
  out
}
fn probe(path: String, doc: String) -> u64 {
  let mut m: Map[String, u64] = map.new()
  let _ = map.insert(mut m, grown(doc, 2, 7), 5u64)
  let _ = map.insert(mut m, grown(doc, 9, 10), 6u64)
  let key = string.slice(path, 1, 6)
  match map.get(m, key) { Some(v) => v, None => 99 }
}
pub fn main() -> Result[(), Exit] {
  let p = string.from("/items/1/name")
  let d = string.from("{\"items\":\"n\"}")
  if probe(p, d) == 5 { Ok(()) } else { Error(Exit(status: 3)) }
}
"#;
    let mut request = source_request(source, dir.path());
    request.inputs.packages[1] =
        PackageManifest::directory(&root.join("core/core"), package("core"), true).unwrap();
    let product = Driver::default()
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
fn generic_view_payload_cranelift() {
    generic_view_payload(Backend::Cranelift);
}
#[test]
#[ignore = "explicit native integration target"]
fn generic_view_payload_llvm() {
    generic_view_payload(Backend::Llvm);
}

// std.json.write_value[in r] reaches itself through a closure; erasing its region gives
// that call row the instance's own key, and materialization added the body as a second
// row of the key: two definitions of one link name, which LLVM rejects (M1 json matched).
fn region_recursive_instance(backend: Backend) {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let dir = tempfile::tempdir().unwrap();
    let app = dir.path().join("app");
    std::fs::create_dir(&app).unwrap();
    std::fs::write(
        app.join("main.hirsel"),
        r#"fn arr(r: Region, s: String) -> bool {
    match std.json.parse(r, s) {
        Ok(v) => match v { Arr(_) => true, _ => false },
        Error(_) => false,
    }
}
pub fn main() -> Result[(), Exit] {
    let s = string.from("[null, [true]]")
    region doc {
        if arr(doc, s) { Ok(()) } else { Error(Exit(status: 3)) }
    }
}
"#,
    )
    .unwrap();
    let request =
        CheckRequest::directory(&app, &root.join("core"), &dir.path().join("store")).unwrap();
    let product = Driver::default()
        .check(request, &mut Meter::new(false))
        .unwrap();
    let entry = DefPath::from_full("local/app@1/main/main").unwrap();
    let built = product
        .build(&entry, &native_options(backend, dir.path()))
        .unwrap();
    run_clean(&built.executable, 0);
}
#[test]
#[ignore = "explicit native integration target"]
fn region_recursive_instance_cranelift() {
    region_recursive_instance(Backend::Cranelift);
}
#[test]
#[ignore = "explicit native integration target"]
fn region_recursive_instance_llvm() {
    region_recursive_instance(Backend::Llvm);
}
fn map_update_value(backend: Backend) {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let dir = tempfile::tempdir().unwrap();
    let source = concat!(
        include_str!("../../../core/front/cases/body/map-update.hirsel"),
        r#"
resource type Trace {out:Stdout,id:u64} drop(t) {let _=stdout.write(t.out,"D")}
fn clean_once(out:Stdout)->u64 {
 let mut m:Map[u64,Trace]=map.new()
 map.insert(mut m,1u64,result.unwrap(Trace(out:out,id:8)))
 option.unwrap(map.update(mut m,1u64,fn(mut value:Trace)->u64 {value.id+=1;value.id}))
}
pub fn main(out:Stdout)->Result[(),Exit] waits {
 if counter()==17 && owners()==9 && clean_once(out)==9 {Ok(())}else{Error(Exit(status:1))}
}
"#
    );
    let mut request = source_request(source, dir.path());
    request.inputs.packages[1] =
        PackageManifest::directory(&root.join("core/core"), package("core"), true).unwrap();
    let product = Driver::default()
        .check(request, &mut Meter::new(false))
        .unwrap();
    let entry = DefPath::from_full("app@1/main/main").unwrap();
    let mut options = native_options(backend, dir.path());
    options.grant_mask = 1 << grant_kind("Stdout").unwrap();
    let built = product.build(&entry, &options).unwrap();
    let output = Command::new(&built.executable).output().unwrap();
    assert_eq!(output.status.code(), Some(0), "{:?}", output.stderr);
    assert_eq!(output.stdout, b"D");
    assert!(output.stderr.is_empty());
}
#[test]
#[ignore = "explicit native integration target"]
fn map_update_value_cranelift() {
    map_update_value(Backend::Cranelift);
}
#[test]
#[ignore = "explicit native integration target"]
fn map_update_value_llvm() {
    map_update_value(Backend::Llvm);
}

fn ordered_stable(backend: Backend) {
    ordered_case(
        backend,
        include_str!("../../../core/front/cases/body/ordered-stable.hirsel"),
    );
}
/// FORM #65: compact values cross generic order and equality by their value row.
fn ordered_compact(backend: Backend) {
    ordered_case(
        backend,
        include_str!("../../../core/front/cases/body/ordered-compact.hirsel"),
    );
}
#[test]
#[ignore = "explicit native integration target"]
fn ordered_compact_cranelift() {
    ordered_compact(Backend::Cranelift);
}
#[test]
#[ignore = "explicit native integration target"]
fn ordered_compact_llvm() {
    ordered_compact(Backend::Llvm);
}
/// LANG-6 (native-model-fault-1023, N13): slots never needed at once share a home
/// (hirsel_core_ir::extent::share_slots), so a straight-line body's frame is bounded
/// by what is needed at once, not by its length. Each `?` call's result slot was a
/// home of its own (108 KB at 3,000 calls on Cranelift, 192 KB on LLVM). The sum is
/// n(n-1)/2 per level.
///
/// The bound is checked through the task stack: `place` recurses DEPTH levels
/// before its straight-line body, so every level's frame is live at once. A task
/// stack's allowance is 7.5 MiB (FAIL-17), which allows 7.5 KiB per level.
/// A shared frame holds a few result slots and spills, well under that. Unshared,
/// a level holds at least 36 B per call: 108 KB at 3,000 calls, so 1,024 levels
/// need about 110 MB and fail with `Stack`.
fn straight_line_calls(backend: Backend) {
    const DEPTH: u64 = 1024;
    for n in [3000u64, 10000] {
        let mut source = String::from(
            "type Reg { n: u64 }\ntype RegErr = Room(u64) | Dup(u64)\nfn add(mut r: Reg, k: u64) -> Result[(), RegErr] {\n    if k == 1000000000 { return Error(Dup(k)) }\n    r.n += k\n    Ok(())\n}\nfn place(mut r: Reg, depth: u64) -> Result[(), RegErr] {\n    if depth > 1 { place(mut r, depth - 1)? }\n",
        );
        for i in 0..n {
            source.push_str(&format!("    add(mut r, {i})?\n"));
        }
        source.push_str(&format!(
            "    Ok(())\n}}\npub fn main() -> Result[(), Exit] {{\n    let mut r = Reg(n: 0)\n    match place(mut r, {DEPTH}) {{ Ok(_) => {{}}, Error(_) => return Error(Exit(status: 2)) }}\n    if r.n == {} {{ Ok(()) }} else {{ Error(Exit(status: 1)) }}\n}}\n",
            DEPTH * (n * (n - 1) / 2)
        ));
        ordered_case(backend, &source);
    }
}
#[test]
#[ignore = "explicit native integration target"]
fn straight_line_calls_cranelift() {
    straight_line_calls(Backend::Cranelift);
}
#[test]
#[ignore = "explicit native integration target"]
fn straight_line_calls_llvm() {
    straight_line_calls(Backend::Llvm);
}
/// A temporary a `let` view reaches keeps its storage while the view is read, and a
/// closure environment whose address outlives its statement is never shared (the
/// corpus case's values).
fn statement_slot_extents(backend: Backend) {
    ordered_case(
        backend,
        include_str!("../../../core/front/cases/body/statement-slot-extents.hirsel"),
    );
}
#[test]
#[ignore = "explicit native integration target"]
fn statement_slot_extents_cranelift() {
    statement_slot_extents(Backend::Cranelift);
}
#[test]
#[ignore = "explicit native integration target"]
fn statement_slot_extents_llvm() {
    statement_slot_extents(Backend::Llvm);
}
fn ordered_case(backend: Backend, source: &str) {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let dir = tempfile::tempdir().unwrap();
    let mut request = source_request(source, dir.path());
    request.inputs.packages[1] =
        PackageManifest::directory(&root.join("core/core"), package("core"), true).unwrap();
    let product = Driver::default()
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
fn ordered_stable_cranelift() {
    ordered_stable(Backend::Cranelift);
}
#[test]
#[ignore = "explicit native integration target"]
fn ordered_stable_llvm() {
    ordered_stable(Backend::Llvm);
}
include!("case_runs_native.rs");

#[test]
#[ignore = "explicit native integration target"]
fn crc32c_contract_on_both_native_engines() {
    let source = include_str!("../../../core/std/tests/crc32.hirsel");
    let start = source.find("fn castagnoli_vectors()").unwrap();
    for engine in [Backend::Cranelift, Backend::Llvm] {
        run_lines_native(engine, &source[start..]);
    }
}

/// core.md "Floats": the unary float operations and IEEE comparison predicates.
fn float_contract(backend: Backend) {
    run_lines_native(
        backend,
        include_str!("../../../core/front/cases/body/float-unary.hirsel"),
    );
}
#[test]
#[ignore = "explicit native integration target"]
fn float_unary_cranelift() {
    float_contract(Backend::Cranelift);
}
#[test]
#[ignore = "explicit native integration target"]
fn float_unary_llvm() {
    float_contract(Backend::Llvm);
}
/// FORM #97: a NaN reaches `to_bits` and `total_order` as the canonical NaN after each
/// path that only moves bits (memory, growth, parameters, results, indirect calls,
/// tasks, channels, clone_in, compact fields). The case's `main` checks every run
/// line; its exit status names the first path that differs.
fn float_nan_paths(backend: Backend) {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let dir = tempfile::tempdir().unwrap();
    let source = include_str!("../../../core/front/cases/body/float-nan-paths.hirsel");
    let mut request = source_request(source, dir.path());
    request.inputs.packages[1] =
        PackageManifest::directory(&root.join("core/core"), package("core"), true).unwrap();
    let product = Driver::default()
        .check(request, &mut Meter::new(false))
        .unwrap();
    let mut options = native_options(backend, dir.path());
    options.grant_mask = 1 << 9;
    let built = product
        .build(&DefPath::from_full("app@1/main/main").unwrap(), &options)
        .unwrap();
    run_clean(&built.executable, 0);
}
#[test]
#[ignore = "explicit native integration target"]
fn float_nan_paths_cranelift() {
    float_nan_paths(Backend::Cranelift);
}
#[test]
#[ignore = "explicit native integration target"]
fn float_nan_paths_llvm() {
    float_nan_paths(Backend::Llvm);
}
/// MEM-4: build_in and dest.put, a put that overflows and a foreign child, on each engine.
fn dest_put(backend: Backend) {
    run_lines_native(
        backend,
        include_str!("../../../core/front/cases/body/dest-put.hirsel"),
    );
}
#[test]
#[ignore = "explicit native integration target"]
fn dest_put_cranelift() {
    dest_put(Backend::Cranelift);
}
#[test]
#[ignore = "explicit native integration target"]
fn dest_put_llvm() {
    dest_put(Backend::Llvm);
}
/// PACK-12: every way out of a byte bound, a step bound and an isolate around one
/// call leaves each entered scope once, with the rows fused, on each engine.
fn contained_call(backend: Backend) {
    run_lines_native(
        backend,
        include_str!("../../../core/front/cases/body/contained-call.hirsel"),
    );
}
#[test]
#[ignore = "explicit native integration target"]
fn contained_call_cranelift() {
    contained_call(Backend::Cranelift);
}
#[test]
#[ignore = "explicit native integration target"]
fn contained_call_llvm() {
    contained_call(Backend::Llvm);
}
/// MEM-17, T1.5: own clone and its refusal's drop and refund, on each engine.
fn clone_own(backend: Backend) {
    run_lines_native(
        backend,
        include_str!("../../../core/front/cases/body/clone-own.hirsel"),
    );
}
#[test]
#[ignore = "explicit native integration target"]
fn clone_own_cranelift() {
    clone_own(Backend::Cranelift);
}
#[test]
#[ignore = "explicit native integration target"]
fn clone_own_llvm() {
    clone_own(Backend::Llvm);
}
/// MEM-17: clone shares counted edges, on each engine.
fn clone_counted(backend: Backend) {
    run_lines_native(
        backend,
        include_str!("../../../core/front/cases/body/clone-counted.hirsel"),
    );
}
#[test]
#[ignore = "explicit native integration target"]
fn clone_counted_cranelift() {
    clone_counted(Backend::Cranelift);
}
#[test]
#[ignore = "explicit native integration target"]
fn clone_counted_llvm() {
    clone_counted(Backend::Llvm);
}
/// MEM-17: clone_in copies region values into another region, on each engine.
fn clone_in(backend: Backend) {
    run_lines_native(
        backend,
        include_str!("../../../core/front/cases/body/clone-in.hirsel"),
    );
}
#[test]
#[ignore = "explicit native integration target"]
fn clone_in_cranelift() {
    clone_in(Backend::Cranelift);
}
#[test]
#[ignore = "explicit native integration target"]
fn clone_in_llvm() {
    clone_in(Backend::Llvm);
}
/// MEM-10: an optional link field is put and read, on each engine.
fn compact_option_link(backend: Backend) {
    run_lines_native(
        backend,
        include_str!("../../../core/front/cases/body/compact-option-link.hirsel"),
    );
}
#[test]
#[ignore = "explicit native integration target"]
fn compact_option_link_cranelift() {
    compact_option_link(Backend::Cranelift);
}
#[test]
#[ignore = "explicit native integration target"]
fn compact_option_link_llvm() {
    compact_option_link(Backend::Llvm);
}
/// MEM-4, MEM-12: a FixedSpan field is emitted from a List view, packed, on each engine.
fn stream_fixed_span(backend: Backend) {
    run_lines_native(
        backend,
        include_str!("../../../core/front/cases/stream-fixed-span.hirsel"),
    );
}
#[test]
#[ignore = "explicit native integration target"]
fn stream_fixed_span_cranelift() {
    stream_fixed_span(Backend::Cranelift);
}
#[test]
#[ignore = "explicit native integration target"]
fn stream_fixed_span_llvm() {
    stream_fixed_span(Backend::Llvm);
}
/// MEM-4: views of completed elements of an open writer, on each engine.
fn stream_completed(backend: Backend) {
    run_lines_native(
        backend,
        include_str!("../../../core/front/cases/stream-completed.hirsel"),
    );
}
#[test]
#[ignore = "explicit native integration target"]
fn stream_completed_cranelift() {
    stream_completed(Backend::Cranelift);
}
#[test]
#[ignore = "explicit native integration target"]
fn stream_completed_llvm() {
    stream_completed(Backend::Llvm);
}
/// LANG-6, MEM-4: an emitted Text operand's temporary is dropped only where it was made.
fn stream_text_temp(backend: Backend) {
    run_lines_native(
        backend,
        include_str!("../../../core/front/cases/stream-text-temp.hirsel"),
    );
}
#[test]
#[ignore = "explicit native integration target"]
fn stream_text_temp_cranelift() {
    stream_text_temp(Backend::Cranelift);
}
#[test]
#[ignore = "explicit native integration target"]
fn stream_text_temp_llvm() {
    stream_text_temp(Backend::Llvm);
}
/// MEM-24: finish_trim refunds round8(n) - round8(used) to the limit, on each engine.
fn stream_finish_trim(backend: Backend) {
    run_lines_native(
        backend,
        include_str!("../../../core/front/cases/stream-finish-trim.hirsel"),
    );
}
#[test]
#[ignore = "explicit native integration target"]
fn stream_finish_trim_cranelift() {
    stream_finish_trim(Backend::Cranelift);
}
#[test]
#[ignore = "explicit native integration target"]
fn stream_finish_trim_llvm() {
    stream_finish_trim(Backend::Llvm);
}

fn span_rigid(backend: Backend) {
    run_lines_native(
        backend,
        include_str!("../../../core/front/cases/body/span-rigid.hirsel"),
    );
}
#[test]
#[ignore = "explicit native integration target"]
fn span_rigid_cranelift() {
    span_rigid(Backend::Cranelift);
}
#[test]
#[ignore = "explicit native integration target"]
fn span_rigid_llvm() {
    span_rigid(Backend::Llvm);
}

fn generic_row_through_seq(backend: Backend) {
    run_lines_native(
        backend,
        include_str!("../../../core/front/cases/body/generic-row-through-seq.hirsel"),
    );
}
#[test]
#[ignore = "explicit native integration target"]
fn generic_row_through_seq_cranelift() {
    generic_row_through_seq(Backend::Cranelift);
}
#[test]
#[ignore = "explicit native integration target"]
fn generic_row_through_seq_llvm() {
    generic_row_through_seq(Backend::Llvm);
}

fn uninitialized_take_names(backend: Backend) {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let dir = tempfile::tempdir().unwrap();
    let source = include_str!("../../../core/front/cases/body/uninit-take-name.hirsel");
    let mut request = source_request(source, dir.path());
    request.inputs.packages[1] =
        PackageManifest::directory(&root.join("core/core"), package("core"), true).unwrap();
    let product = Driver::default()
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
fn uninitialized_take_names_cranelift() {
    uninitialized_take_names(Backend::Cranelift);
}
#[test]
#[ignore = "explicit native integration target"]
fn uninitialized_take_names_llvm() {
    uninitialized_take_names(Backend::Llvm);
}
// SEM-5 / FORM #65: insertion and lookup derive compact key helpers from its
// value row's typed locator. Equal values in separate blobs hit; prefixes miss.
fn stable_key_map(backend: Backend) {
    ordered_case(
        backend,
        include_str!("../../../core/front/cases/body/key-stable-map.hirsel"),
    );
}
#[test]
#[ignore = "explicit native integration target"]
fn stable_key_map_cranelift() {
    stable_key_map(Backend::Cranelift);
}
#[test]
#[ignore = "explicit native integration target"]
fn stable_key_map_llvm() {
    stable_key_map(Backend::Llvm);
}

fn closed_collection_comparison(backend: Backend) {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let dir = tempfile::tempdir().unwrap();
    let source = include_str!("../../../core/front/cases/body/compare-collections.hirsel");
    let mut request = source_request(source, dir.path());
    request.inputs.packages[1] =
        PackageManifest::directory(&root.join("core/core"), package("core"), true).unwrap();
    let product = Driver::default()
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
fn closed_collection_comparison_cranelift() {
    closed_collection_comparison(Backend::Cranelift);
}
#[test]
#[ignore = "explicit native integration target"]
fn closed_collection_comparison_llvm() {
    closed_collection_comparison(Backend::Llvm);
}

fn loop_capture_entry(backend: Backend) {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let dir = tempfile::tempdir().unwrap();
    let source = include_str!("../../../core/front/cases/body/loop-capture-entry.hirsel");
    let mut request = source_request(source, dir.path());
    request.inputs.packages[1] =
        PackageManifest::directory(&root.join("core/core"), package("core"), true).unwrap();
    let product = Driver::default()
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
fn loop_capture_entry_cranelift() {
    loop_capture_entry(Backend::Cranelift);
}
#[test]
#[ignore = "explicit native integration target"]
fn loop_capture_entry_llvm() {
    loop_capture_entry(Backend::Llvm);
}

fn word_load_bit_counts(backend: Backend) {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let source = include_str!("../../../core/front/cases/body/word-bit-counts.hirsel");
    for (check, exit) in [
        ("positive()", 0),
        ("word(8)==0u64", 101),
        ("word(18446744073709551615)==0u64", 101),
        ("word(18446744073709551608)==0u64", 101),
        ("short()==0u64", 101),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let main = format!(
            "{source}\npub fn main()->Result[(),Exit] {{ if {check} {{ Ok(()) }} else {{ Error(Exit(status:1)) }} }}"
        );
        let mut request = source_request(&main, dir.path());
        request.inputs.packages[1] =
            PackageManifest::directory(&root.join("core/core"), package("core"), true).unwrap();
        let product = Driver::default()
            .check(request, &mut Meter::new(false))
            .unwrap();
        let entry = DefPath::from_full("app@1/main/main").unwrap();
        let built = product
            .build(&entry, &native_options(backend, dir.path()))
            .unwrap();
        let output = Command::new(&built.executable).output().unwrap();
        assert_eq!(output.status.code(), Some(exit), "{check}: {output:?}");
        assert!(output.stdout.is_empty(), "{check}: {output:?}");
        if exit == 101 {
            assert!(output.stderr.starts_with(b"Bounds"), "{check}: {output:?}");
        } else {
            assert!(output.stderr.is_empty(), "{check}: {output:?}");
        }
    }
}
#[test]
#[ignore = "explicit native integration target"]
fn word_load_bit_counts_cranelift() {
    word_load_bit_counts(Backend::Cranelift);
}
#[test]
#[ignore = "explicit native integration target"]
fn word_load_bit_counts_llvm() {
    word_load_bit_counts(Backend::Llvm);
}

fn holder_payload_read(backend: Backend) {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let dir = tempfile::tempdir().unwrap();
    let source = include_str!("../../../core/front/cases/body/holder-payload-read.hirsel");
    let source = format!(
        "{source}\npub fn main()->Result[(),Exit] {{ if positive() {{ Ok(()) }} else {{ Error(Exit(status:1)) }} }}"
    );
    let mut request = source_request(&source, dir.path());
    request.inputs.packages[1] =
        PackageManifest::directory(&root.join("core/core"), package("core"), true).unwrap();
    let product = Driver::default()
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
fn holder_payload_read_cranelift() {
    holder_payload_read(Backend::Cranelift);
}
#[test]
#[ignore = "explicit native integration target"]
fn holder_payload_read_llvm() {
    holder_payload_read(Backend::Llvm);
}

fn loop_anchor_lifetimes(backend: Backend) {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let dir = tempfile::tempdir().unwrap();
    let source = include_str!("../../../core/front/cases/body/loop-anchor-accepted.hirsel");
    let declared = include_str!("../../../core/front/cases/body/loop-declared-anchors.hirsel")
        .replace("positive()", "declared_positive()");
    let source = format!(
        "{source}\n{declared}\npub fn main()->Result[(),Exit] {{ if positive() && declared_positive() {{ Ok(()) }} else {{ Error(Exit(status:1)) }} }}"
    );
    let mut request = source_request(&source, dir.path());
    request.inputs.packages[1] =
        PackageManifest::directory(&root.join("core/core"), package("core"), true).unwrap();
    let product = Driver::default()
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
fn loop_anchor_lifetimes_cranelift() {
    loop_anchor_lifetimes(Backend::Cranelift);
}
#[test]
#[ignore = "explicit native integration target"]
fn loop_anchor_lifetimes_llvm() {
    loop_anchor_lifetimes(Backend::Llvm);
}

fn mut_scoped_anchors(backend: Backend) {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let dir = tempfile::tempdir().unwrap();
    let source = include_str!("../../../core/front/cases/body/mut-scoped-anchors.hirsel");
    let source = format!(
        "{source}\npub fn main()->Result[(),Exit] {{ if positive() {{ Ok(()) }} else {{ Error(Exit(status:1)) }} }}"
    );
    let mut request = source_request(&source, dir.path());
    request.inputs.packages[1] =
        PackageManifest::directory(&root.join("core/core"), package("core"), true).unwrap();
    let product = Driver::default()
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
fn mut_scoped_anchors_cranelift() {
    mut_scoped_anchors(Backend::Cranelift);
}
#[test]
#[ignore = "explicit native integration target"]
fn mut_scoped_anchors_llvm() {
    mut_scoped_anchors(Backend::Llvm);
}

fn temporary_owner_views(backend: Backend) {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let dir = tempfile::tempdir().unwrap();
    let source = include_str!("../../../core/front/cases/body/index-temporary-owner.hirsel");
    let source = format!(
        "{source}\npub fn main()->Result[(),Exit] {{ if positive() {{ Ok(()) }} else {{ Error(Exit(status:1)) }} }}"
    );
    let mut request = source_request(&source, dir.path());
    request.inputs.packages[1] =
        PackageManifest::directory(&root.join("core/core"), package("core"), true).unwrap();
    let product = Driver::default()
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
fn temporary_owner_views_cranelift() {
    temporary_owner_views(Backend::Cranelift);
}
#[test]
#[ignore = "explicit native integration target"]
fn temporary_owner_views_llvm() {
    temporary_owner_views(Backend::Llvm);
}
/// MEM-12: seq.index_in's region block and seq.get's checked offset load, and the
/// refusal that charges nothing, on each engine.
fn seq_index(backend: Backend) {
    run_lines_native(
        backend,
        include_str!("../../../core/front/cases/body/seq-index.hirsel"),
    );
}
#[test]
#[ignore = "explicit native integration target"]
fn seq_index_cranelift() {
    seq_index(Backend::Cranelift);
}
#[test]
#[ignore = "explicit native integration target"]
fn seq_index_llvm() {
    seq_index(Backend::Llvm);
}
/// FAIL-4: construction temporaries on a failing field and on a refused admission, on
/// each engine (values here; the drop order is the evaluator's trace).
fn constructor_temporaries(backend: Backend) {
    run_lines_native(
        backend,
        include_str!("../../../core/front/cases/body/constructor-temporaries.hirsel"),
    );
}
#[test]
#[ignore = "explicit native integration target"]
fn constructor_temporaries_cranelift() {
    constructor_temporaries(Backend::Cranelift);
}
#[test]
#[ignore = "explicit native integration target"]
fn constructor_temporaries_llvm() {
    constructor_temporaries(Backend::Llvm);
}

/// LANG-10: a read of a `Never` binder ends its block with `unreachable` (FORM #31a) and
/// a Never field takes no bytes, on each engine.
fn never_values(backend: Backend) {
    run_lines_native(
        backend,
        include_str!("../../../core/front/cases/body/never-values.hirsel"),
    );
}
#[test]
#[ignore = "explicit native integration target"]
fn never_values_cranelift() {
    never_values(Backend::Cranelift);
}
#[test]
#[ignore = "explicit native integration target"]
fn never_values_llvm() {
    never_values(Backend::Llvm);
}

fn packed_writer_reservation(backend: Backend) {
    run_lines_native(
        backend,
        include_str!("../../../core/front/cases/body/packed-writer-reservation.hirsel"),
    );
}
#[test]
#[ignore = "explicit native integration target"]
fn packed_writer_reservation_cranelift() {
    packed_writer_reservation(Backend::Cranelift);
}
#[test]
#[ignore = "explicit native integration target"]
fn packed_writer_reservation_llvm() {
    packed_writer_reservation(Backend::Llvm);
}

fn packed_scan_offsets(backend: Backend) {
    run_lines_native(
        backend,
        include_str!("../../../core/front/cases/body/packed-scan-offsets.hirsel"),
    );
}
#[test]
#[ignore = "explicit native integration target"]
fn packed_scan_offsets_cranelift() {
    packed_scan_offsets(Backend::Cranelift);
}
#[test]
#[ignore = "explicit native integration target"]
fn packed_scan_offsets_llvm() {
    packed_scan_offsets(Backend::Llvm);
}

fn for_carrier_bounds(backend: Backend) {
    run_lines_native(
        backend,
        include_str!("../../../core/front/cases/body/for-carrier-bounds.hirsel"),
    );
}
#[test]
#[ignore = "explicit native integration target"]
fn for_carrier_bounds_cranelift() {
    for_carrier_bounds(Backend::Cranelift);
}
#[test]
#[ignore = "explicit native integration target"]
fn for_carrier_bounds_llvm() {
    for_carrier_bounds(Backend::Llvm);
}

fn guarded_byte_prefix(backend: Backend) {
    run_lines_native(
        backend,
        include_str!("../../../core/front/cases/body/guarded-byte-prefix.hirsel"),
    );
}
#[test]
#[ignore = "explicit native integration target"]
fn guarded_byte_prefix_cranelift() {
    guarded_byte_prefix(Backend::Cranelift);
}
#[test]
#[ignore = "explicit native integration target"]
fn guarded_byte_prefix_llvm() {
    guarded_byte_prefix(Backend::Llvm);
}

fn generic_stable_kernels(backend: Backend) {
    run_lines_native(
        backend,
        include_str!("../../../core/front/cases/body/generic-stable-kernels.hirsel"),
    );
}
#[test]
#[ignore = "explicit native integration target"]
fn generic_stable_kernels_cranelift() {
    generic_stable_kernels(Backend::Cranelift);
}
#[test]
#[ignore = "explicit native integration target"]
fn generic_stable_kernels_llvm() {
    generic_stable_kernels(Backend::Llvm);
}

fn generic_stable_keys(backend: Backend) {
    run_lines_native(
        backend,
        include_str!("../../../core/front/cases/body/generic-stable-keys.hirsel"),
    );
}
#[test]
#[ignore = "explicit native integration target"]
fn generic_stable_keys_cranelift() {
    generic_stable_keys(Backend::Cranelift);
}
#[test]
#[ignore = "explicit native integration target"]
fn generic_stable_keys_llvm() {
    generic_stable_keys(Backend::Llvm);
}

fn clone_stable(backend: Backend) {
    run_lines_native(
        backend,
        include_str!("../../../core/front/cases/body/clone-stable.hirsel"),
    );
}
#[test]
#[ignore = "explicit native integration target"]
fn clone_stable_cranelift() {
    clone_stable(Backend::Cranelift);
}
#[test]
#[ignore = "explicit native integration target"]
fn clone_stable_llvm() {
    clone_stable(Backend::Llvm);
}

fn wire_net_source(backend: Backend) {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let dir = tempfile::tempdir().unwrap();
    let mut request = source_request(
        r#"
fn one_rule(take r: Rule) -> List[Rule] {
    let mut rules: List[Rule] = list.new()
    list.push(mut rules, take r)
    take rules
}
pub fn main(n: Net) -> Result[(), Exit] waits {
    match host.connect(n, Addr(ip: V4(134744072u32), port: 80), Never) { Error(Denied) => {}, _ => return Error(Exit(status: 1)) }
    let (listener0, local) = match host.listen(n, Addr(ip: V4(2130706433u32), port: 0), 16) {
        Ok(take opened) => take opened,
        Error(Denied) => return Error(Exit(status: 3)),
        Error(_) => return Error(Exit(status: 2))
    }
    let mut listener = listener0
    let client = result.unwrap(host.connect(n, local, Never))
    let (server, peer) = result.unwrap(host.accept(mut listener, Never))
    if local.port == 0 || peer.port == 0 { return Error(Exit(status: 6)) }
    match peer.ip { V4(2130706433u32) => {}, _ => return Error(Exit(status: 7)) }
    match host.listen(n, Addr(ip: V4(0u32), port: 0), 16) { Error(Denied) => {}, _ => return Error(Exit(status: 4)) }
    let child = result.unwrap(net.narrow(n, one_rule(Rule(dir: Connect, prefix: V4(2130706433u32), bits: 32, ports: (80u16, 80u16), reach: Any))))
    match host.connect(child, Addr(ip: V4(2130706433u32), port: 81), Never) { Error(Denied) => {}, _ => return Error(Exit(status: 5)) }
    // NET-18: 126.0.0.0/7 holds public addresses, so the public child keeps it,
    // and a loopback connect it covers is refused and counted once.
    let public = result.unwrap(net.narrow(n, one_rule(Rule(dir: Connect, prefix: V4(0u32), bits: 0, ports: (1u16, 65535u16), reach: Public))))
    match host.connect(public, local, Never) { Error(Denied) => {}, _ => return Error(Exit(status: 8)) }
    if net.denials(n).not_public != 1 { return Error(Exit(status: 9)) }
    match net.class(V4(2130706433u32)) { Loopback => {}, _ => return Error(Exit(status: 10)) }
    match net.narrow(n, one_rule(Rule(dir: Listen, prefix: V4(0u32), bits: 0, ports: (1u16, 65535u16), reach: Public))) { Error(_) => {}, _ => return Error(Exit(status: 11)) }
    Ok(())
}
"#,
        dir.path(),
    );
    request.inputs.packages[1] =
        PackageManifest::directory(&root.join("core/core"), package("core"), true).unwrap();
    let product = Driver::default()
        .check(request, &mut Meter::new(false))
        .unwrap();
    assert!(
        product.accepted(),
        "{}",
        serde_json::to_string(&product.machine_diagnostics().unwrap()).unwrap()
    );
    let entry = DefPath::from_full("app@1/main/main").unwrap();
    let mut options = native_options(backend, dir.path());
    options.grant_mask = 1 << 1;
    let bare = product.build(&entry, &options).unwrap();
    assert_not_started(
        &Command::new(bare.executable).output().unwrap(),
        &format!(
            "not started: Net requires --grant {}\n",
            hirsel_core_net::RULE_SYNTAX
        ),
    );
    options.net_rules = ["Connect 126.0.0.0/7 1-65535", "Listen 127.0.0.0/8 0-65535"]
        .map(|r| hirsel_core_net::GrantRule::parse(r).unwrap())
        .to_vec();
    let granted = product.build(&entry, &options).unwrap();
    assert!(
        granted.linked,
        "the executable key includes explicit Net rules"
    );
    run_clean(&granted.executable, 0);
    options.net_rules =
        vec![hirsel_core_net::GrantRule::parse("Connect 127.0.0.0/8 1-65535").unwrap()];
    let changed = product.build(&entry, &options).unwrap();
    assert!(changed.linked);
    run_clean(&changed.executable, 3);
}
#[test]
fn wire_net_source_cranelift() {
    wire_net_source(Backend::Cranelift);
}
#[test]
fn wire_net_source_llvm() {
    wire_net_source(Backend::Llvm);
}

/// CAP-1 and CAP-7. A wildcard grants only its own names, narrowing preserves
/// the intersection, and a Secret's source cannot also become public input.
#[test]
fn env_authority_bounds_the_snapshot_and_refuses_secret_overlap() {
    use hirsel_core_net::{EnvPatterns, EnvSnapshot, SecretGrant};

    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let dir = tempfile::tempdir().unwrap();
    let source = r#"
pub fn access(e: Env) -> u8 {
    match env.get(e, "PRIVATE_VALUE") {
        Error(Denied) => {},
        _ => return 11,
    }
    let n = result.unwrap(env.narrow(e, "APP_A,PRIVATE_VALUE"))
    match (env.get(n, "PRIVATE_VALUE"), env.get(n, "APP_B")) {
        (Error(Denied), Error(Denied)) => {},
        _ => return 12,
    }
    match (env.name(n, 0), env.get(n, "APP_A")) {
        (Some(name), Ok(Some(value))) if env.len(n) == 1 && name == "APP_A" && value == "a" => {},
        _ => return 13,
    }
    0
}

pub fn main(e: Env, secret: Secret) -> Result[(), Exit] {
    let status = access(e)
    if status == 0 { Ok(()) } else { Error(Exit(status: status)) }
}
"#;
    let mut request = source_request(source, dir.path());
    request.inputs.packages[1] =
        PackageManifest::directory(&root.join("core/core"), package("core"), true).unwrap();
    let product = Driver::default()
        .check(request, &mut Meter::new(false))
        .unwrap();
    assert!(
        product.accepted(),
        "{:?} {:?}",
        product.diagnostics,
        product.incomplete
    );
    let access = hirsel_core_ir::Identity::plain(DefPath::from_full("app@1/main/access").unwrap());
    let checked = product.units([access.clone()], 65536).unwrap();
    let modules = checked.modules().unwrap();
    let (module, function) = hirsel_core_materialize::join(&modules, &access).unwrap();
    let env = EnvSnapshot {
        patterns: EnvPatterns::parse("APP_*").unwrap(),
        entries: vec![
            ("APP_A".into(), b"a".to_vec()),
            ("APP_B".into(), b"b".to_vec()),
        ],
    };
    assert_eq!(
        hirsel_core_eval::run_stdio(&module, function, &[0], 1 << 20, &[], Some(env)).outcome,
        hirsel_core_eval::Outcome::Returned(vec![0]),
        "11 means an ungranted value escaped, 12 means narrowing widened or failed to remove a name, 13 means the intersection lost a covered value",
    );

    let entry = DefPath::from_full("app@1/main/main").unwrap();
    let mut options = native_options(Backend::Cranelift, dir.path());
    options.grant_mask = 1 << grant_kind("Env").unwrap();
    options
        .secret_grants
        .push(SecretGrant::new("secret", "env:PRIVATE_VALUE", "tls_send(test.example)").unwrap());
    let launch = |patterns| {
        let mut options = options.clone();
        options.env_patterns = EnvPatterns::parse(patterns);
        let built = product.build(&entry, &options).unwrap();
        Command::new(&built.executable)
            .env_clear()
            .env("APP_A", "a")
            .env("APP_B", "b")
            .env("PRIVATE_VALUE", "fixture")
            .output()
            .unwrap()
    };
    let accepted = launch("APP_*");
    assert_eq!(
        accepted.status.code(),
        Some(0),
        "11 means an ungranted value escaped, 12 means narrowing widened or failed to remove a name, 13 means the intersection lost a covered value: {:?}",
        accepted.stderr
    );
    assert_not_started(
        &launch("APP_*,PRIVATE_*"),
        "not started: Env grant covers Secret source variable \"PRIVATE_VALUE\"\n",
    );
}
