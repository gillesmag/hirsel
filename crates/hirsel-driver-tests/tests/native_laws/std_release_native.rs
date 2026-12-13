const STD_FAILS: (&str, &str) = (
    "fails",
    r#"pub fn main(out: Stdout) -> Result[(), Exit] {
    let s = "the quick brown fox jumps over the lazy dog"
    let mut n = 0u64
    let mut done = false
    while !done {
        let found = bound steps n {
            string.find(s, 0, "dog")
        }
        match found {
            Ok(_) => {
                done = true
            }
            Error(_) => {
                n += 1
            }
        }
    }
    let mut m = 0u64
    done = false
    while !done {
        let parsed = bound steps m {
            int.parse_uint("123456789012345678", 10u32)
        }
        match parsed {
            Ok(_) => {
                done = true
            }
            Error(_) => {
                m += 1
            }
        }
    }
    let mut k = 0u64
    done = false
    while !done {
        let finite = bound steps k {
            float.is_finite(float.from_bits64(k))
        }
        match finite {
            Ok(_) => {
                done = true
            }
            Error(_) => {
                k += 1
            }
        }
    }
    let mut line = string.new()
    let _ = string.push_uint(mut line, n, 10u32, 0, ' ')
    let _ = string.push_uint(mut line, m, 10u32, 1, ' ')
    let _ = string.push_uint(mut line, k, 10u32, 1, ' ')
    result.unwrap(stdout.write(out, line));
    let _ = char.digit('a', 1u32)
    Ok(())
}
"#,
);

const STD_WAITS: (&str, &str) = (
    "waits",
    r#"type SpinJob: send {
    socket: Socket,
}

fn spin(take job: SpinJob) -> u64 waits {
    let SpinJob(socket: take socket) = take job
    let (read, write) = net.split(take socket)
    let mut r = take read
    let _ = take write
    let mut buf: Bytes = list.with_capacity(1)
    match host.recv_bounded(mut r, mut buf, 1, Never) {
        Ok(1) => {},
        _ => return 0,
    }
    let mut n: u64 = 0
    while n < 1000 {
        n += 1
    }
    n
}

fn wake(mut w: WriteHalf) waits {
    let _ = result.unwrap(host.send_pair(mut w, string.as_bytes("a"), string.as_bytes(""), Never))
}

pub fn main(n: Net, tasks: Tasks, out: Stdout) -> Result[(), Exit] waits {
    let (listening, addr) = result.unwrap(host.listen(n, Addr(ip: V4(127, 0, 0, 1), port: 0), 8))
    let mut listener = take listening
    let free_client = result.unwrap(host.connect(n, addr, Never))
    let free_socket = result.unwrap(std.net.accept_from(mut listener, result.unwrap(net.local_addr(free_client)), Never))
    let (free_r, free_w_val) = net.split(take free_client)
    let mut free_w = take free_w_val
    let free = task.spawn(tasks, bytes 65536, SpinJob(socket: take free_socket), spin)
    wake(mut free_w)
    let mut line = string.new()
    match task.join(take free) {
        Ok(v) => string.push_uint(mut line, v, 10u32, 0, ' '),
        Error(_) => {},
    }
    let _ = take free_r
    let _ = take free_w
    result.unwrap(stdout.write(out, line));
    let bounded_client = result.unwrap(host.connect(n, addr, Never))
    let bounded_socket = result.unwrap(std.net.accept_from(mut listener, result.unwrap(net.local_addr(bounded_client)), Never))
    let (bounded_r, bounded_w_val) = net.split(take bounded_client)
    let mut bounded_w = take bounded_w_val
    let spawned = bound steps 100 {
        task.spawn(tasks, bytes 65536, SpinJob(socket: take bounded_socket), spin)
    }
    let bounded = result.unwrap(take spawned)
    wake(mut bounded_w)
    let stopped = match task.join(take bounded) {
        Error(Failed(causes)) => {
            let mut kind = " other"
            for c in causes {
                kind = match c.kind {
                    OutOfTime(_) => " OutOfTime",
                    _ => " other",
                }
                break
            }
            kind
        },
        _ => " finished",
    }
    let _ = take bounded_r
    let _ = take bounded_w
    result.unwrap(stdout.write(out, stopped));
    Ok(())
}
"#,
);

const STD_CALLBACKS: (&str, &str) = (
    "callbacks",
    r#"fn heavy(x: u64) -> bool {
    let mut i = 0u64
    while i < 30 {
        i += 1
    }
    x == i
}

fn light(x: u64) -> bool {
    x == 30
}

fn call(f: fn(u64) -> bool, x: u64) -> bool {
    f(x)
}

pub fn main(out: Stdout) -> Result[(), Exit] {
    let mut xs: List[u64] = list.new()
    list.push(mut xs, 1u64)
    let f = if list.len(xs) == 1 { heavy } else { light }
    let mut n = 0u64
    let mut done = false
    while !done {
        let ran = bound steps n {
            call(f, 30)
        }
        match ran {
            Ok(_) => {
                done = true
            }
            Error(_) => {
                n += 1
            }
        }
    }
    let mut line = string.new()
    let _ = string.push_uint(mut line, n, 10u32, 0, ' ')
    result.unwrap(stdout.write(out, line));
    Ok(())
}
"#,
);

const STD_RECEIVES: (&str, &str) = (
    "receives",
    r#"type Drain: send {
    socket: Socket,
    from: Receiver[String],
    acks: Sender[()],
}

fn opened(take socket: Socket) -> bool waits {
    let (read, write) = net.split(take socket)
    let mut r = take read
    let _ = take write
    let mut buf: Bytes = list.with_capacity(1)
    match host.recv_bounded(mut r, mut buf, 1, Never) {
        Ok(1) => true,
        _ => false,
    }
}

fn next(from: Receiver[String]) -> Option[u64] waits {
    match channel.receive(from) {
        Ok(take s) => Some(list.len(string.as_bytes(s))),
        Error(_) => None,
    }
}

fn drain(take job: Drain) -> u64 waits {
    let Drain(socket: take socket, from: take from, acks: take acks) = take job
    if !opened(take socket) { return 0 }
    let first = match channel.receive(from) {
        Ok(take s) => take s,
        Error(_) => return 0,
    }
    if let Error(_) = channel.send(acks, ()) { return 0 }
    let mut total: u64 = 0
    loop {
        match next(from) {
            Some(n) => {
                total = total * 10 + n
                if let Error(_) = channel.send(acks, ()) { return 0 }
            },
            None => return total * 10 + list.len(string.as_bytes(first)),
        }
    }
}

fn stuck(take job: Drain) -> u64 waits {
    let Drain(socket: take socket, from: take from, acks: take acks) = take job
    if !opened(take socket) { return 0 }
    if let Error(_) = channel.send(acks, ()) { return 0 }
    match channel.receive(from) {
        Ok(_) => 1,
        Error(_) => 2,
    }
}

resource type Mark: send { to: Sender[u64], id: u64 } drop(mark) {
    let _ = channel.try_send(mark.to, mark.id)
}

type Phase: send {
    socket: Socket,
    from: Receiver[String],
    marks: Sender[u64],
}

type Steady: send {
    from: Receiver[String],
    early: Mark,
    late: Mark,
}

// A setup phase that ends in a tail call of its steady loop: the task is
// handed to `steady` as its root, so the marks' drops show that the setup
// mark dropped once, before the loop, and the loop's marks in its order.
fn phase(take job: Phase) -> Option[u64] waits {
    let Phase(socket: take socket, from: take from, marks: take marks) = take job
    let setup = match Mark(to: channel.sender(marks), id: 0u64) { Ok(take m) => take m, Error(_) => return None }
    let early = match Mark(to: channel.sender(marks), id: 1u64) { Ok(take m) => take m, Error(_) => return None }
    let late = match Mark(to: channel.sender(marks), id: 2u64) { Ok(take m) => take m, Error(_) => return None }
    let _ = take marks
    if !opened(take socket) { return None }
    let _ = take setup
    steady(Steady(from: take from, early: take early, late: take late))
}

fn steady(take job: Steady) -> Option[u64] waits {
    let Steady(from: take from, early: take early, late: take late) = take job
    let _ = take early
    let mut total: u64 = 0
    loop {
        match channel.receive(from) {
            Ok(take s) => { total = total + list.len(string.as_bytes(s)) },
            Error(_) => {
                let _ = take late
                return Some(total)
            },
        }
    }
}

type Lively: send {
    socket: Socket,
    from: Receiver[String],
}

type Live: send {
    from: Receiver[String],
    scale: u64,
}

// The same hand-over to a loop that reads its job's fields after every
// receive. Each transfer root here reads nothing of its moved input once it
// has parked, so the runtime frees that input at the first park; the totals
// show that every resume still reads the job the root started with.
fn lively(take job: Lively) -> Option[u64] waits {
    let Lively(socket: take socket, from: take from) = take job
    if !opened(take socket) { return None }
    live(Live(from: take from, scale: 7u64))
}

fn live(take job: Live) -> Option[u64] waits {
    let mut total: u64 = 0
    loop {
        match channel.receive(job.from) {
            Ok(take s) => { total = total + job.scale * list.len(string.as_bytes(s)) },
            Error(_) => return Some(total),
        }
    }
}

fn wake(take client: Socket) waits {
    let (read, write) = net.split(take client)
    let _ = take read
    let mut w = take write
    let _ = result.unwrap(host.send_pair(mut w, string.as_bytes("a"), string.as_bytes(""), Never))
}

pub fn main(n: Net, tasks: Tasks, out: Stdout) -> Result[(), Exit] waits {
    let (listening, addr) = result.unwrap(host.listen(n, Addr(ip: V4(127, 0, 0, 1), port: 0), 8))
    let mut listener = take listening
    let drain_client = result.unwrap(host.connect(n, addr, Never))
    let drain_socket = result.unwrap(std.net.accept_from(mut listener, result.unwrap(net.local_addr(drain_client)), Never))
    let stuck_client = result.unwrap(host.connect(n, addr, Never))
    let stuck_socket = result.unwrap(std.net.accept_from(mut listener, result.unwrap(net.local_addr(stuck_client)), Never))
    let (to, from): (Sender[String], Receiver[String]) = channel.new(1)
    let (acks, acked): (Sender[()], Receiver[()]) = channel.new(1)
    let drained = task.spawn(tasks, bytes 65536, Drain(socket: take drain_socket, from: take from, acks: take acks), drain)
    wake(take drain_client)
    let mut k: u64 = 1
    while k <= 3 {
        let mut item = string.new()
        string.push_uint(mut item, k, 10u32, k, '0')
        result.unwrap(channel.send(to, take item))
        result.unwrap(channel.receive(acked))
        k += 1
    }
    let _ = take to
    let mut line = string.new()
    match task.join(take drained) {
        Ok(v) => string.push_uint(mut line, v, 10u32, 0, ' '),
        Error(_) => {},
    }
    result.unwrap(stdout.write(out, line));
    let (held, never): (Sender[String], Receiver[String]) = channel.new(1)
    let (stuck_acks, stuck_acked): (Sender[()], Receiver[()]) = channel.new(1)
    let mut parked = task.spawn(tasks, bytes 65536, Drain(socket: take stuck_socket, from: take never, acks: take stuck_acks), stuck)
    wake(take stuck_client)
    result.unwrap(channel.receive(stuck_acked))
    task.cancel(mut parked)
    let stopped = match task.join(take parked) {
        Error(Cancelled(take causes)) => { let _ = take causes; " Cancelled" },
        _ => " other",
    }
    let _ = take held
    result.unwrap(stdout.write(out, stopped));
    let phase_client = result.unwrap(host.connect(n, addr, Never))
    let phase_socket = result.unwrap(std.net.accept_from(mut listener, result.unwrap(net.local_addr(phase_client)), Never))
    let (phase_to, phase_from): (Sender[String], Receiver[String]) = channel.new(1)
    let (marks, marked): (Sender[u64], Receiver[u64]) = channel.new(4)
    let phased = task.spawn(tasks, bytes 65536, Phase(socket: take phase_socket, from: take phase_from, marks: take marks), phase)
    wake(take phase_client)
    let mut j: u64 = 1
    while j <= 5 {
        let mut item = string.new()
        string.push_uint(mut item, j, 10u32, 2 * j, '0')
        result.unwrap(channel.send(phase_to, take item))
        j += 1
    }
    let _ = take phase_to
    let mut shown = string.new()
    match task.join(take phased) {
        Ok(Some(v)) => string.push_uint(mut shown, v, 10u32, 3, ' '),
        _ => {},
    }
    while let Ok(m) = channel.receive(marked) {
        string.push_uint(mut shown, m, 10u32, 2, ' ')
    }
    result.unwrap(stdout.write(out, shown));
    let live_client = result.unwrap(host.connect(n, addr, Never))
    let live_socket = result.unwrap(std.net.accept_from(mut listener, result.unwrap(net.local_addr(live_client)), Never))
    let (live_to, live_from): (Sender[String], Receiver[String]) = channel.new(1)
    let lived = task.spawn(tasks, bytes 65536, Lively(socket: take live_socket, from: take live_from), lively)
    wake(take live_client)
    let mut i: u64 = 1
    while i <= 3 {
        let mut item = string.new()
        string.push_uint(mut item, i, 10u32, i, '0')
        result.unwrap(channel.send(live_to, take item))
        i += 1
    }
    let _ = take live_to
    let mut scaled = string.new()
    match task.join(take lived) {
        Ok(Some(v)) => string.push_uint(mut scaled, v, 10u32, 3, ' '),
        _ => {},
    }
    result.unwrap(stdout.write(out, scaled));
    Ok(())
}
"#,
);

fn std_checked(dir: &Path, project: &str, source: &str, cache: &str) -> Arc<CheckProduct> {
    let libraries = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../core");
    let project = dir.join(project);
    std::fs::create_dir_all(&project).unwrap();
    std::fs::create_dir_all(dir.join(cache)).unwrap();
    std::fs::write(project.join("main.hirsel"), source).unwrap();
    let request = CheckRequest::program(&project, &libraries, &project.join("store")).unwrap();
    let product = Driver::new(hirsel_compiler_id::IDENTITY)
        .check_reachable_with_product(request, &dir.join(cache), &mut Meter::new(false))
        .unwrap();
    assert!(
        product.accepted(),
        "{:?} {:?}",
        product.diagnostics,
        product.incomplete
    );
    product
}

#[test]
#[ignore = "explicit native integration target"]
fn idle_websocket_readers_return_their_stacks() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let dir = tempfile::tempdir().unwrap();
    let entry = DefPath::from_full("std@1/tests/websocket_upgrade/idle_reader_stacks").unwrap();
    let mut request =
        CheckRequest::libraries(&root.join("core"), &dir.path().join("check")).unwrap();
    let std = request
        .inputs
        .packages
        .iter_mut()
        .find(|p| p.package == package("std"))
        .unwrap();
    std.sources.push(hirsel_core_resolve::ModuleSource {
        package_path: None,
        file: root.join("core/std/tests/websocket_upgrade.hirsel"),
        modules: vec!["tests".into(), "websocket_upgrade".into()],
        signatures: false,
        foreign: None,
        captured: None,
    });
    request.entry = Some(entry.clone());
    let product = Driver::new(hirsel_compiler_id::IDENTITY)
        .check(request, &mut Meter::new(false))
        .unwrap();
    assert!(
        product.accepted(),
        "{:?} {:?}",
        product.diagnostics,
        product.incomplete
    );

    let probe = dir.path().join("reader-backing.c");
    let object = dir.path().join("reader-backing.o");
    std::fs::write(
        &probe,
        r#"
#include "hirsel_core_rt_host.h"
#include <stdio.h>

typedef struct { size_t readers, stacks, frames; } ReadyWaitBacking;
extern ReadyWaitBacking hirsel_core_test_ready_wait_backing(void);
extern HirselCoreHostOutcome __real_hirsel_core_host_io(
    HirselCoreContext *, uint8_t, uint64_t, HirselCoreBuffer *, uint8_t, uint64_t);

HirselCoreHostOutcome __wrap_hirsel_core_host_io(
    HirselCoreContext *ctx, uint8_t op, uint64_t handle, HirselCoreBuffer *buffer,
    uint8_t mode, uint64_t site) {
    ReadyWaitBacking backing = hirsel_core_test_ready_wait_backing();
    dprintf(1, "%zu readers, %zu stacks, %zu frames\n",
            backing.readers, backing.stacks, backing.frames);
    return __real_hirsel_core_host_io(ctx, op, handle, buffer, mode, site);
}
"#,
    )
    .unwrap();
    let mut options = native_options(Backend::Llvm, dir.path());
    command(
        Command::new(options.link.driver())
            .args(["-c", "-fPIC", "-I"])
            .arg(root.join("crates/hirsel-core-rt/include"))
            .arg(probe)
            .arg("-o")
            .arg(&object),
    )
    .unwrap();
    let scripted = root.join(std::env::var_os("HIRSEL_CORE_RT_SCRIPTED_ARCHIVE").unwrap());
    let (runtime, linker) = with_link_wrappers(
        dir.path(),
        "cc",
        &scripted,
        &object,
        &["hirsel_core_host_io"],
    );
    options.link = Link::Driver(linker);
    options.runtime = runtime;
    options.codegen = hirsel_core_ids::CodegenProfile::Speed;
    options.instance_limit = DEFAULT_INSTANCE_LIMIT;
    options.root_limit = 16 << 20;
    options.grant_mask = ["Stdout", "Tasks"]
        .into_iter()
        .fold(0, |mask, kind| mask | 1 << grant_kind(kind).unwrap());
    let built = product.build(&entry, &options).unwrap();
    let run = Command::new(built.executable).output().unwrap();
    assert!(run.status.success(), "{run:?}");
    assert_eq!(
        String::from_utf8(run.stdout).unwrap(),
        "64 readers, 0 stacks, 64 frames\nidle\n"
    );
}

fn std_of(
    options: &NativeOptions,
    publication: &mut crate::native::recipe_build::Publication,
    library: Option<&Path>,
) -> Option<native_support::std_release::StdSide> {
    std_side(publication, options, library).unwrap()
}

type Shown = (
    Option<i32>,
    Vec<u8>,
    Vec<u8>,
    Option<Vec<u8>>,
    Option<Vec<u8>>,
);

#[derive(Clone, Copy, Debug)]
enum StdBuild {
    Dev,
    Parts,
    Imported,
    Prebuilt,
}

fn std_executable(
    product: &CheckProduct,
    options: &NativeOptions,
    build: StdBuild,
    dir: &Path,
) -> PathBuf {
    use crate::native::recipe_build::Publication;
    let entry = DefPath::from_full("local/app@1/main/main").unwrap();
    let code = crate::code_store::CodeStore::new(dir.join("code"));
    let dev = configured(options.clone(), |configured_options| {
        configured_options.backend = Backend::Cranelift;
        configured_options.codegen = hirsel_core_ids::CodegenProfile::Dev;
    });
    let options = if matches!(build, StdBuild::Dev) {
        &dev
    } else {
        options
    };
    let reached = product.reachable(&entry, options.instances()).unwrap();
    let mut publication = product
        .publish_release(&entry, &reached, options, &code, 16 * 1024 * 1024)
        .unwrap();
    let std = match build {
        StdBuild::Dev => None,
        StdBuild::Parts => std_of(options, &mut publication, None).map(without_lent_std),
        StdBuild::Imported => std_of(options, &mut publication, None),
        StdBuild::Prebuilt => {
            let library = product.image.as_ref().map(|image| image.store_root());
            let std = std_of(options, &mut publication, library.as_deref());
            let unreached =
                hirsel_core_ir::Identity::plain(DefPath::from_full("std@1/base64/encode").unwrap());
            assert_eq!(
                std.as_ref()
                    .is_some_and(|std| std.roots.contains(&unreached)),
                options.logical_charge_report.is_none() && !options.recording,
                "the prebuilt side serves exactly the shipping generator"
            );
            std
        }
    };
    assemble_over(
        Publication::open(
            hirsel_compiler_id::IDENTITY,
            &code,
            publication.root(),
            &crate::code_admission::limits::local_admission_limits(),
        )
        .unwrap(),
        options,
        reached.counters,
        std,
        None,
    )
    .unwrap()
    .executable
}

fn std_run(product: &CheckProduct, options: &NativeOptions, build: StdBuild, dir: &Path) -> Shown {
    let executable = std_executable(product, options, build, dir);
    if let Some(report) = &options.logical_charge_report {
        let _ = std::fs::remove_file(report);
    }
    let tape = dir.join("run.tape");
    let _ = std::fs::remove_file(&tape);
    let mut command = Command::new(executable);
    command.current_dir(dir).env_remove("HIRSEL_RECORD");
    if options.recording && options.replay.is_none() {
        command
            .env("HIRSEL_RECORD", &tape)
            .env("HIRSEL_RECORD_ID", "00112233445566778899aabbccddeeff");
    }
    let run = command.output().unwrap();
    (
        run.status.code(),
        run.stdout,
        run.stderr,
        options
            .logical_charge_report
            .as_ref()
            .map(|p| std::fs::read(p).expect("the run wrote its charge report")),
        options
            .recording
            .then(|| std::fs::read(&tape).ok())
            .flatten(),
    )
}

#[test]
#[ignore = "explicit native integration target"]
fn a_separate_std_is_lowered_once_for_the_roots_a_program_reaches() {
    use crate::native::recipe_build::Publication;
    let dir = tempfile::tempdir().unwrap();
    let entry = DefPath::from_full("local/app@1/main/main").unwrap();
    let (name, source) = UNIT_PROGRAMS[2];
    let source = format!(
        r#"fn find_right(s: String) -> Option[u64] {{
    let mut entries: Map[String, u64] = map.new()
    map.insert(mut entries, "right", 1)
    if let Some(_) = map.get(entries, "right") {{
        if float.to_bits64(float.exp(0.0)) != 0x3ff0000000000000 {{
            return None
        }}
        string.find(s, 0, "right")
    }} else {{
        None
    }}
}}
{}"#,
        source.replace("string.find(s, 0, \"right\")", "find_right(s)")
    );
    let find = hirsel_core_ir::Identity::plain(DefPath::from_full("std@1/string/find").unwrap());
    let split =
        hirsel_core_ir::Identity::plain(DefPath::from_full("std@1/string/split_once").unwrap());
    let first_lane =
        hirsel_core_ir::Identity::plain(DefPath::from_full("core@1/map/first_lane").unwrap());
    let exp = hirsel_core_ir::Identity::plain(DefPath::from_full("std@1/float/exp").unwrap());
    let mut options = native_options(Backend::Llvm, &dir.path().join(name));
    options.codegen = hirsel_core_ids::CodegenProfile::Speed;
    options.instance_limit = crate::native::DEFAULT_INSTANCE_LIMIT;
    options.grant_mask = if source.contains("out: Stdout") {
        1 << 4
    } else {
        0
    };
    let mut sides: Vec<(hirsel_core_ids::ContentHash, Vec<Vec<u8>>, Vec<u8>)> = Vec::new();
    for cache in ["cache", "cache-b", "cache-c"] {
        if cache == "cache-c" {
            let side = crate::store::Store::cas(&options.cas)
                .unwrap()
                .side(sides[0].0);
            let blobs = side.blob_names();
            assert!(!blobs.is_empty(), "the side holds its blobs");
            for name in blobs {
                side.forget(crate::store::kind::BLOB, name);
            }
        }
        let product = std_checked(dir.path(), name, &source, cache);
        let code =
            crate::code_store::CodeStore::new(dir.path().join(name).join(format!("code-{cache}")));
        let reached = product.reachable(&entry, options.instances()).unwrap();
        assert!(
            reached.instances.as_ref().unwrap().contains(&first_lane),
            "the map probe reaches its plain helper"
        );
        let mut publication = product
            .publish_release(&entry, &reached, &options, &code, 16 * 1024 * 1024)
            .unwrap();
        let std = std_of(&options, &mut publication, None).expect("an optimised build's std");
        assert!(std.roots.contains(&split), "the entry's call uses the side");
        assert!(
            !std.roots.contains(&find),
            "the helper's call stays in the program"
        );
        assert!(
            !std.roots.contains(&first_lane),
            "the specialised probe keeps its plain helper"
        );
        if cache != "cache-b" {
            assert!(
                std.lowered > 0,
                "a build that lowers the std counts what it lowered"
            );
        } else {
            assert_eq!(
                std.lowered, 0,
                "a build over the stored side lowers none of it"
            );
        }
        let lent = lent_std_bytes(&std).unwrap();
        assert!(!lent.is_empty(), "the std lends bodies");
        assert!(
            std.roots.contains(&exp),
            "the std side optimises the scalar routine"
        );
        sides.push((std.key, std.codes(), lent));
        if cache == "cache-c" {
            let root = publication.root();
            let library = product.image.as_ref().map(|image| image.store_root());
            let built = publication
                .assemble_with(&options, reached.counters, library.as_deref())
                .unwrap();
            let run = Command::new(&built.executable).output().unwrap();
            assert_eq!(
                (run.status.code(), run.stdout),
                (Some(0), b"right".to_vec())
            );
            let first = std::fs::read(&built.executable).unwrap();
            drop(product);
            std::fs::remove_dir_all(dir.path().join(cache)).unwrap();
            std::fs::remove_file(dir.path().join(name).join("main.hirsel")).unwrap();
            std::fs::remove_file(&built.executable).unwrap();
            let again = Publication::open(
                hirsel_compiler_id::IDENTITY,
                &code,
                root,
                &crate::code_admission::limits::local_admission_limits(),
            )
            .unwrap()
            .assemble(&options, Default::default())
            .unwrap();
            assert!(
                std::fs::read(&again.executable).unwrap() == first,
                "the recipe's executable"
            );
        }
    }
    assert!(sides[0] == sides[1] && sides[1] == sides[2], "the std side");

    let libraries = dir.path().join("libraries");
    copy_tree(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("../../core"),
        &libraries,
    );
    let (name, source) = UNIT_PROGRAMS[2];
    let project = dir.path().join("sources");
    std::fs::create_dir_all(&project).unwrap();
    std::fs::write(project.join("main.hirsel"), source).unwrap();
    let mut options = native_options(Backend::Llvm, &project);
    options.codegen = hirsel_core_ids::CodegenProfile::Speed;
    options.instance_limit = crate::native::DEFAULT_INSTANCE_LIMIT;
    options.grant_mask = 1 << 4;
    let run = |label: &str| {
        let request = CheckRequest::program(&project, &libraries, &project.join(label)).unwrap();
        let product = Driver::new(hirsel_compiler_id::IDENTITY)
            .check(request, &mut Meter::new(false))
            .unwrap();
        assert!(
            product.accepted() && product.image.is_none(),
            "{name} {label}"
        );
        let code = crate::code_store::CodeStore::new(project.join(label).join("code"));
        let reached = product.reachable(&entry, options.instances()).unwrap();
        let publication = product
            .publish_release(&entry, &reached, &options, &code, 16 * 1024 * 1024)
            .unwrap();
        let built = publication.assemble(&options, reached.counters).unwrap();
        let run = Command::new(&built.executable)
            .current_dir(&project)
            .output()
            .unwrap();
        (run.status.code(), run.stdout)
    };
    assert_eq!(
        run("before"),
        (Some(0), b"right".to_vec()),
        "over the unedited std"
    );
    let list = libraries.join("std/list.hirsel");
    let text = std::fs::read_to_string(&list).unwrap();
    let head =
        "pub fn find_byte(xs: Bytes, start: u64, end: u64, byte: u8) -> Option[u64] noalloc {\n";
    assert!(text.contains(head), "list.find_byte");
    std::fs::write(
        &list,
        text.replace(
            head,
            &format!("{head}    if end >= start {{\n        return None\n    }}\n"),
        ),
    )
    .unwrap();
    assert_eq!(run("after"), (Some(2), Vec::new()), "over the edited std");
}

#[test]
#[ignore = "explicit native integration target"]
fn the_engine_file_keys_the_std_side_but_not_elf_debug_aliases() {
    let dir = tempfile::tempdir().unwrap();
    let entry = DefPath::from_full("local/app@1/main/main").unwrap();
    let (name, source) = UNIT_PROGRAMS[2];
    let build = |stand_in: u8| {
        let library = dir.path().join(format!("libLLVM-{stand_in}.so"));
        std::fs::write(&library, [0x5a, 0x5a, 0x5a, stand_in]).unwrap();
        let base = dir.path().join(format!("build-{stand_in}"));
        let mut options = native_options(Backend::Llvm, &base);
        options.codegen = hirsel_core_ids::CodegenProfile::Speed;
        options.instance_limit = crate::native::DEFAULT_INSTANCE_LIMIT;
        options.grant_mask = 1 << 4;
        crate::tool_inputs::LLVM_LIBRARY.set(Some(library));
        let product = std_checked(&base, name, source, "cache");
        let code = crate::code_store::CodeStore::new(base.join("code"));
        let reached = product.reachable(&entry, options.instances()).unwrap();
        let limit = 16 * 1024 * 1024;
        let mut publication = product
            .publish_release(&entry, &reached, &options, &code, limit)
            .unwrap();
        let std = std_of(&options, &mut publication, None).expect("an optimised build's std");
        let key = std.key;
        let limits = crate::code_admission::limits::local_admission_limits();
        let opened = crate::native::recipe_build::Publication::open(
            hirsel_compiler_id::IDENTITY,
            &code,
            publication.root(),
            &limits,
        );
        let built =
            assemble_over(opened.unwrap(), &options, reached.counters, Some(std), None).unwrap();
        crate::tool_inputs::LLVM_LIBRARY.set(None);
        let run = Command::new(&built.executable).output().unwrap();
        assert_eq!(
            (run.status.code(), run.stdout),
            (Some(0), b"right".to_vec()),
            "{stand_in}"
        );
        let bytes = std::fs::read(&built.executable).unwrap();
        let detached =
            crate::testing::detached::assert_stripped_release_elf(&built.executable, &bytes);
        (key, bytes, detached)
    };
    let (first, second) = (build(0), build(1));
    assert_ne!(first.0, second.0, "the engine file keys the std side");
    assert_eq!(
        first.1, second.1,
        "the executables do not differ by the engine file"
    );
    assert_eq!(
        first.2, second.2,
        "the detached DWARF does not differ by the engine file"
    );
}

include!("std_differential_native.rs");

#[test]
#[ignore = "explicit native integration target"]
fn failure_sites_release_reproduces_across_checkout_roots() {
    if site_fixture_is_macho() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let inputs = temp.path().join("inputs");
    std::fs::create_dir(&inputs).unwrap();
    let objcopy =
        PathBuf::from(std::env::var_os("LLVM_SYS_231_PREFIX").unwrap()).join("bin/llvm-objcopy");
    let build = |name| {
        let root = temp.path().join(name);
        std::fs::create_dir(&root).unwrap();
        let mut request = source_request(
            "fn overflow(x: u64) -> u64 {\n    x + 1\n}\npub fn main() -> Result[(), Exit] {\n    if overflow(18446744073709551615u64) == 0 { Ok(()) } else { Error(Exit(status: 7)) }\n}\n",
            &root,
        );
        let source = &mut request.inputs.packages[0].sources[0];
        let file = root.join("program.hirsel");
        std::fs::rename(&source.file, &file).unwrap();
        source.file = file;
        request.manifest = Some(inputs.clone());
        let product = Driver::new(hirsel_compiler_id::IDENTITY)
            .check(request, &mut Meter::new(false))
            .unwrap();
        assert!(product.accepted(), "{:?}", product.diagnostics);
        let mut options = native_options(Backend::Llvm, &root);
        options.codegen = hirsel_core_ids::CodegenProfile::Speed;
        let entry = DefPath::from_full("app@1/main/main").unwrap();
        let built = product.build(&entry, &options).unwrap();
        let stripped = Command::new(&objcopy)
            .args(["--strip-all", "--remove-section=.comment"])
            .arg(&built.executable)
            .output()
            .unwrap();
        assert!(stripped.status.success(), "{stripped:?}");
        let output = Command::new(&built.executable).output().unwrap();
        assert_eq!(output.status.code(), Some(101), "{output:?}");
        assert_eq!(
            output.stderr,
            b"Overflow at app@1/@module/main/program.hirsel:2:5\n"
        );
        std::fs::read(&built.executable).unwrap()
    };
    let short = build("short");
    let long = build("checkout-with-a-longer-path");
    assert!(
        short == long,
        "stripped release bytes differ across checkout roots"
    );
}
