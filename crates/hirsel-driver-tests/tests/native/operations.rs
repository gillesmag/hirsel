use super::case_runs::ordered_case;
use crate::support::{native_options, source_request};
use hirsel_core_driver::{Backend, CheckRequest, Driver, Meter, package};
use hirsel_core_ids::DefPath;
use hirsel_core_resolve::PackageManifest;
use hirsel_driver_fixtures::run_clean;
use hirsel_pkg::grant::kind as grant_kind;
use std::path::Path;
use std::process::Command;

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
        let product = Driver::new(hirsel_compiler_id::IDENTITY)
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
        let product = Driver::new(hirsel_compiler_id::IDENTITY)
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
    let product = Driver::new(hirsel_compiler_id::IDENTITY)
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
        let product = Driver::new(hirsel_compiler_id::IDENTITY)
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
    let product = Driver::new(hirsel_compiler_id::IDENTITY)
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
    let source = include_str!("../../../../core/front/cases/body/resource-grant.hirsel");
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
    let source = include_str!("../../../../core/front/cases/body/ordered-generic.hirsel");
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
    let product = Driver::new(hirsel_compiler_id::IDENTITY)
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
        include_str!("../../../../core/front/cases/body/map-update.hirsel"),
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
    let product = Driver::new(hirsel_compiler_id::IDENTITY)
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
        include_str!("../../../../core/front/cases/body/ordered-stable.hirsel"),
    );
}
/// FORM #65: compact values cross generic order and equality by their value row.
fn ordered_compact(backend: Backend) {
    ordered_case(
        backend,
        include_str!("../../../../core/front/cases/body/ordered-compact.hirsel"),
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
        include_str!("../../../../core/front/cases/body/statement-slot-extents.hirsel"),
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
