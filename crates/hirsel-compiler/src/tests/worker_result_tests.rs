use super::{
    Caps, ContentHash, Limit, PublishRequest, Refusal, Service, assert_scratch_empty, caps,
    engine_free_worker_path, grant, parse_digest, read_source, real_worker_path, refusal, service,
    worker,
};

#[test]
fn explicit_tool_refusal_is_distinct_from_worker_termination() {
    assert_eq!(
        refusal(
            "echo '\"ToolRefusal\"'; echo 'link tool refused' >&2; exit 2",
            caps()
        ),
        Refusal::ToolRefusal("link tool refused\n".into())
    );
}

#[test]
fn publication_worker_preserves_unsupported_and_tool_refusals() {
    let dir = tempfile::tempdir().unwrap();
    let request = PublishRequest {
        recipe: ContentHash([1; 32]),
        name: "published".into(),
        address: ContentHash([2; 32]),
        signature: ContentHash([3; 32]),
    };
    let compile = |status| {
        let script = format!("echo 'publication refused' >&2; exit {status}");
        service(dir.path(), &script, caps(), 1, 0).compile_publication(&request, b"bundle")
    };
    assert_eq!(
        compile(2),
        Err(Refusal::Unsupported("publication refused\n".into()))
    );
    assert_eq!(
        compile(1),
        Err(Refusal::ToolRefusal("publication refused\n".into()))
    );
}

#[test]
fn capped_worker_emits_the_selected_typed_exports() {
    use super::{Caps, Request, Service, Target, real_worker_path, request};
    let dir = tempfile::tempdir().unwrap();
    let service = Service::new(
        real_worker_path(),
        dir.path().into(),
        Caps::HOST,
        1,
        0,
        u64::MAX,
    );
    let files = [("main.hirsel", b"pub fn left(take v: u64) -> u64 { v + 1u64 }\npub fn right(take v: u64) -> u64 { v + 2u64 }\npub fn main() -> Result[(), Exit] { Ok(()) }".as_slice())];
    let request = Request {
        files: &files,
        ..request(Target::X86_64Linux)
    };
    let program = service.compile(&request).unwrap();
    let root = hirsel_mod::Module::parse(&program.bytes).unwrap();
    assert_eq!(root.entries().count(), 1);
    assert_eq!(
        root.entries().next().unwrap().descriptor,
        hirsel_mod::NO_DESCRIPTOR
    );
    let names = ["local/app@1/main/left", "local/app@1/main/right"];
    let select = |path: &str| {
        crate::ExportSelection::plain(hirsel_core_ids::DefPath::from_full(path).unwrap())
    };
    let names_selected = names.map(select);
    let built = service.compile_exports(&request, &names_selected).unwrap();
    let module = hirsel_mod::Module::parse(&built.bytes).unwrap();
    let entries: Vec<_> = module.entries().collect();
    assert_eq!(entries.len(), names.len());
    assert_eq!(entries[0].signature, entries[1].signature);
    let zero = 0u64.to_le_bytes();
    for name in names {
        let id = hirsel_core_ids::ContentHash::of_parts(
            "hirsel.core-symbol.v1",
            [name.as_bytes(), &zero, &zero],
        );
        let row = entries
            .iter()
            .find(|row| row.identity == id)
            .expect("selected entry");
        let descriptor = module.descriptor(row).unwrap().unwrap();
        let (&version, identity) = descriptor.identity.split_first().unwrap();
        assert_eq!(version, hirsel_core_ids::CODE_IDENTITY_VERSION);
        let source_identity = format!("{}(take u64)->u64", name.replace("local/", "local%2F"));
        assert_eq!(identity, source_identity.as_bytes());
        assert!(descriptor.revision.is_some());
    }
    let reversed = service
        .compile_exports(&request, &[select(names[1]), select(names[0])])
        .unwrap();
    assert_eq!(built, reversed);
    let recording = service
        .compile_exports(
            &Request {
                policy: hirsel_mod::RECORDING,
                ..request
            },
            &names_selected,
        )
        .unwrap();
    assert_ne!(recording.key, built.key);
    let recording = hirsel_mod::Module::parse(&recording.bytes).unwrap();
    assert_eq!(recording.header.policy, hirsel_mod::RECORDING);
    assert!(matches!(
        service.compile_exports(
            &request,
            &[select(names[0]), select("local/app@1/main/absent")]
        ),
        Err(Refusal::Unsupported(_))
    ));
}

pub(super) fn configured_caps() {
    use super::{CheckLibraryCaps, FILES, GrantSettings, Limit, ModulePolicy, Target, request};
    let dir = tempfile::tempdir().unwrap();
    let request = request(Target::X86_64Linux);
    let source_bytes = (FILES[0].0.len() + FILES[0].1.len()) as u64;
    use hirsel_config_schema::{Config, host_v1::PackSession};
    let config = format!(
        "host_v1.PackSession(host:PackHost(compiler:Some(ModuleSettings(input_bytes:Some({}), retired_code_bytes:Some(17)))))",
        source_bytes - 1
    );
    let config = PackSession::read(config.as_bytes(), Default::default()).unwrap();
    let module = ModulePolicy::resolve(
        config.host.compiler.as_ref(),
        &["host.compiler.queue=0"],
        2 << 30,
    )
    .unwrap();
    assert_eq!(module.retired_code_bytes(), 17);
    assert!(
        ModulePolicy::resolve(
            config.host.compiler.as_ref(),
            &["host.compiler.input_bytes=1"],
            2 << 30
        )
        .is_err()
    );
    let d = CheckLibraryCaps::REGISTRY;
    let one_worker = d.memory_bytes + d.output_bytes + d.diagnostics_bytes as u64;
    let one_call = d.max_raw_content_bytes + 96 + d.output_bytes;
    assert!(
        GrantSettings::read(
            None,
            &["host.compiler.workers=1"],
            one_worker + one_call - 1
        )
        .is_err()
    );
    assert!(GrantSettings::read(None, &["host.compiler.workers=1"], one_worker + one_call).is_ok());
    let never = module.service(dir.path().join("absent"), dir.path().join("scratch"));
    assert_eq!(never.compile(&request), Err(Refusal::Limit(Limit::Input)));
    assert!(!never.scratch.exists());
    for (workers, queue, retired, memory) in [
        (0, 2, 0, u64::MAX),
        (2, u64::MAX, 0, u64::MAX),
        (1, 0, 1025, 1024),
        (4, 0, 0, caps().memory_bytes * 4),
    ] {
        assert!(ModulePolicy::bind(caps(), workers, queue, retired, memory).is_err());
    }
    let queued = ModulePolicy::bind(
        caps(),
        1,
        3,
        0,
        caps().memory_bytes
            + caps().output_bytes
            + caps().diagnostics_bytes as u64
            + caps().input_bytes,
    )
    .unwrap()
    .service(dir.path().join("absent"), dir.path().into());
    let seat = queued.seat(caps().input_bytes).unwrap();
    assert!(matches!(queued.seat(1), Err(Refusal::Limit(Limit::Memory))));
    drop(seat);
    assert!(queued.seat(1).is_ok());

    let grant = |values: &[&str]| GrantSettings::read(None, values, 2 << 30);
    for name in [
        "raw_bytes",
        "total_bytes",
        "packages",
        "history_bytes",
        "output_bytes",
        "diagnostics_bytes",
        "cpu_seconds",
        "wall_ms",
        "memory_bytes",
    ] {
        let key = format!("host.registry.check.{name}");
        assert!(grant(&[&format!("{key}=0")]).unwrap_err().contains(&key));
    }
    for settings in [
        &[
            "host.registry.check.raw_bytes=9",
            "host.registry.check.total_bytes=8",
        ][..],
        &["host.compiler.workers=7"],
        &["host.compiler.workers=0"],
        &["host.compiler.queue=18446744073709551615"],
        &["host.registry.check.raw_bytes=67108865"],
        &["host.registry.check.packages=4294967296"],
        &["host.registry.check.history_bytes=3"],
    ] {
        assert!(grant(settings).is_err(), "{settings:?}");
    }
    assert_eq!(
        grant(&["host.compiler.workers=1", "host.registry.check.raw_bytes=8"])
            .unwrap()
            .check
            .max_raw_content_bytes,
        8
    );
}

#[test]
fn guest_compiles_against_the_pinned_export() {
    use std::fmt::Write as _;
    use std::path::Path;
    use std::process::Command;
    if guest_evaluation_unconfined() {
        return;
    }
    let scratch = tempfile::tempdir().unwrap();
    let input = |name| {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../..")
            .join(std::env::var_os(name).unwrap())
            .canonicalize()
            .unwrap()
    };
    let guest = scratch.path().join("guest");
    let bot = scratch.path().join("bot");
    std::fs::create_dir(&bot).unwrap();
    std::fs::write(bot.join("bot.hirsel"), "pub fn tick() -> u64 { 1 }").unwrap();
    std::fs::write(bot.join("hirsel.hcfg"), r#"pkg_v1.Package(name: "foo.bar/bot", version: "1.0.0", min_hirsel: "0.6.0", charge: ChargeV1, sources: [("bot.hirsel", "bot")], dependencies: [])"#).unwrap();
    let pack = Command::new(super::real_worker_path())
        .current_dir(scratch.path())
        .env("XDG_CACHE_HOME", scratch.path().join("cache"))
        .args([
            "pack",
            "bot",
            "--output",
            "bot.hpkg",
            "--package-store",
            "packages",
        ])
        .output()
        .unwrap();
    assert!(
        pack.status.success(),
        "{}",
        String::from_utf8_lossy(&pack.stderr)
    );
    let mut escaped = String::new();
    for byte in std::fs::read(scratch.path().join("bot.hpkg")).unwrap() {
        write!(escaped, "\\x{byte:02x}").unwrap();
    }
    std::fs::create_dir(&guest).unwrap();
    std::fs::write(
        guest.join("main.hirsel"),
        include_str!("compile_guest.hirsel").replace("ARCHIVE_BYTES", &escaped),
    )
    .unwrap();
    std::fs::write(guest.join("hirsel.hcfg"), r#"pkg_v1.Package(name: "local/compiler_guest", version: "1.0.0", min_hirsel: "0.6.0", charge: ChargeV1, sources: [("main.hirsel", "main")], dependencies: [("std", Toolchain(package: "std", major: 1, authority: []))], program: Some(Program(grants: Some([Compiler]))))"#).unwrap();
    // A worker's memory under its grant must not grow with the host's CPU count: under
    // one fixed grant the guest passes on one CPU, the reference, and on every CPU of
    // the host, which a test action gives at least two. The guest's workers need 221 MiB
    // on one CPU and 291 MiB on two when they are as wide as the host, so 256 MiB holds
    // one and not the other. A host that cannot pin a CPU runs only the wide arm.
    for one_cpu in [true, false] {
        let mut command = Command::new(super::real_worker_path());
        command
            .current_dir(scratch.path())
            .env("XDG_CACHE_HOME", scratch.path().join("cache"))
            .env("XDG_DATA_HOME", scratch.path().join("data"))
            .args([
                "run",
                "--source-core",
                "--backend",
                "cranelift",
                // compile_guest.hirsel's report-cap law reads this cap.
                "--set",
                "host.registry.check.diagnostics_bytes=1000",
                "--set",
                "host.registry.check.memory_bytes=268435456",
                "--runtime",
            ])
            .arg(input("HIRSEL_CORE_RT_ARCHIVE"))
            .arg(&guest);
        if one_cpu && !super::host::on_one_cpu(&mut command) {
            continue;
        }
        let out = command.output().unwrap();
        assert!(
            out.status.success(),
            "one CPU: {one_cpu}\n{}\n{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
    }
}

#[test]
fn file_limit_guest_cache_preserves_worker_output_cap() {
    use std::fmt::Write as _;
    use std::io::Write as _;
    use std::process::Command;
    use std::sync::atomic::AtomicBool;
    if guest_evaluation_unconfined() {
        return;
    }

    let dir = tempfile::tempdir().unwrap();
    let worker_path = real_worker_path();
    let guest = dir.path().join("guest");
    std::fs::create_dir(&guest).unwrap();
    std::fs::write(
        guest.join("hirsel.hcfg"),
        r#"pkg_v1.Package(
            name: "fixture.test/guest",
            version: "1.0.0",
            min_hirsel: "0.6.0",
            charge: ChargeV1,
            sources: [("guest.hirsel", "guest")],
            dependencies: [],
        )"#,
    )
    .unwrap();
    let export = "pub fn run(_input: ()) {}\n";
    std::fs::write(guest.join("guest.hirsel"), export).unwrap();
    let packed = Command::new(&worker_path)
        .current_dir(dir.path())
        .env("XDG_CACHE_HOME", dir.path().join("cache"))
        .env("XDG_STATE_HOME", dir.path().join("state"))
        .args(["pack", "guest", "--offline", "--output", "guest.hpkg"])
        .output()
        .unwrap();
    assert!(
        packed.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&packed.stdout),
        String::from_utf8_lossy(&packed.stderr)
    );
    let archive = std::fs::read(dir.path().join("guest.hpkg")).unwrap();
    let mut source = export.to_owned();
    for n in 0..96 {
        writeln!(source, "pub fn number_{n}() -> u64 {{ {n} }}").unwrap();
    }

    // The output cap is the worker's file limit: 256 KiB stays well below a pack's
    // 64 MiB hold and the ~6 MB guest cache so packs still split, without forcing
    // thousands of tiny pack flushes under the CPU bound.
    let bounds = Caps {
        cpu_seconds: 30,
        memory_bytes: 512 << 20,
        wall_ms: 60_000,
        input_bytes: 1 << 20,
        output_bytes: 256 << 10,
        ..caps()
    };
    let scratch = dir.path().join("scratch");
    let compiler = Service::new(worker_path, scratch.clone(), bounds, 1, 0, u64::MAX)
        .with_engine_free(engine_free_worker_path())
        .with_images(dir.path().join("images"), u64::MAX);
    let reply = worker::run_module(
        &compiler,
        bounds.input_bytes,
        &AtomicBool::new(false),
        grant::module::EVALUATE_WORKER,
        bounds,
        bounds.diagnostics_bytes,
        |out| {
            for value in [
                bounds.input_bytes,
                bounds.diagnostics_bytes as u64,
                1_000_000,
                1 << 20,
                0, // The canonical codec writes zero bytes for the unit argument.
            ] {
                out.write_all(&value.to_le_bytes())?;
            }
            // PACK-14 digest for fn(())->() with the v4 closure and ABI signature domains.
            out.write_all(
                &parse_digest("d340bd8d9580e78bde686625edbd2aa57acc6f38e7e9a3e5adc2b92db317396d")
                    .unwrap()
                    .0,
            )?;
            for text in ["fn(())->()", "guest", "run"] {
                out.write_all(&(text.len() as u64).to_le_bytes())?;
                out.write_all(text.as_bytes())?;
            }
            out.write_all(&1u64.to_le_bytes())?;
            for text in ["guest.hirsel", &source] {
                out.write_all(&(text.len() as u64).to_le_bytes())?;
                out.write_all(text.as_bytes())?;
            }
            out.write_all(&archive)
        },
    )
    .expect("guest compilation must fit the worker's per-file limit");
    assert!(
        reply.status.success(),
        "{:?}: {:?}\n{}",
        reply.status,
        reply.bytes,
        String::from_utf8_lossy(&reply.diagnostics)
    );
    let (tag, steps) = reply.bytes.split_first().unwrap();
    assert_eq!(*tag, 0);
    assert!(u64::from_le_bytes(steps.try_into().unwrap()) > 0);
    // The confined worker staged the guest's checked image and the host kept it.
    let kept = std::fs::read_dir(scratch.join("checked-guests/images"))
        .unwrap()
        .count();
    assert_eq!(kept, 1);
    std::fs::remove_dir_all(scratch.join("checked-guests")).unwrap();
    assert_scratch_empty(&scratch);

    let oversized = service(
        dir.path(),
        "exec /usr/bin/printf '%1000000s' '' > artifact",
        bounds,
        1,
        0,
    );
    assert_eq!(
        worker::run_module(
            &oversized,
            0,
            &AtomicBool::new(false),
            grant::module::EVALUATE_WORKER,
            bounds,
            bounds.diagnostics_bytes,
            |_| Ok(()),
        )
        .err(),
        Some(Refusal::Limit(Limit::Output))
    );
    assert_scratch_empty(&scratch);
}

/// Whether this host runs guest evaluation without OS confinement, which only a
/// host that cannot confine may do: a delegated-cgroup run must confine it.
fn guest_evaluation_unconfined() -> bool {
    if !super::host::CONFINES_GUEST {
        return false;
    }
    let Some(reason) = super::host::missing_confinement() else {
        return false;
    };
    assert!(
        std::env::var_os("HIRSEL_TEST_DELEGATED_CGROUP").is_none(),
        "{reason}"
    );
    true
}

/// A guest evaluate worker reads, writes and connects nothing outside the
/// inputs its supervisor names, and refuses rather than run unconfined.
#[test]
fn guest_evaluate_worker_is_confined_to_its_inputs() {
    use std::os::unix::fs::PermissionsExt;
    use std::sync::atomic::AtomicBool;

    if !super::host::CONFINES_GUEST {
        return;
    }

    let dir = tempfile::tempdir().unwrap();
    let secret = dir.path().join("secret");
    std::fs::write(&secret, b"host secret").unwrap();
    let outside = [
        dir.path().join("escaped"),
        std::env::current_dir().unwrap().join("escaped-guest-write"),
    ];
    let bin = dir.path().join("bin");
    std::fs::create_dir(&bin).unwrap();
    let worker = bin.join("worker");
    let script = format!(
        "#!/usr/bin/python3 -S
import errno, os, socket, sys
def denied(action, *codes):
    try:
        action()
    except OSError as e:
        return e.errno in codes
    return False
if not denied(lambda: open({secret:?}, 'rb').read(1), errno.EACCES):
    sys.stderr.write('read outside its inputs\\n'); sys.exit(1)
for path in {outside:?}:
    if not denied(lambda: open(path, 'wb').write(b'x'), errno.EACCES):
        sys.stderr.write(f'wrote {{path}}\\n'); sys.exit(1)
for family in (socket.AF_INET, socket.AF_INET6, socket.AF_UNIX):
    if not denied(lambda: socket.socket(family, socket.SOCK_STREAM).close(), errno.EPERM):
        sys.stderr.write(f'opened socket {{family}}\\n'); sys.exit(1)
open('own-scratch', 'wb').write(b'x')
sys.stderr.write('confined\\n')",
        secret = secret.display().to_string(),
        outside = outside
            .iter()
            .map(|path| path.display().to_string())
            .collect::<Vec<_>>(),
    );
    std::fs::write(&worker, script).unwrap();
    std::fs::set_permissions(&worker, std::fs::Permissions::from_mode(0o755)).unwrap();
    let scratch = dir.path().join("scratch");
    let bounds = Caps {
        memory_bytes: 128 << 20,
        ..caps()
    };
    let service = Service::new(worker.clone(), scratch.clone(), bounds, 1, 0, u64::MAX)
        .with_engine_free(worker);
    let evaluate = || {
        worker::run_module(
            &service,
            0,
            &AtomicBool::new(false),
            grant::module::EVALUATE_WORKER,
            bounds,
            bounds.diagnostics_bytes,
            |_| Ok(()),
        )
    };

    if super::host::missing_confinement().is_some() {
        assert!(std::env::var_os("HIRSEL_TEST_DELEGATED_CGROUP").is_none());
        assert!(matches!(evaluate(), Err(Refusal::Unavailable(_))));
    } else {
        let reply = evaluate().unwrap();
        assert!(
            reply.status.success(),
            "{:?}: {}",
            reply.status,
            String::from_utf8_lossy(&reply.diagnostics)
        );
        assert_eq!(reply.diagnostics, b"confined\n");
        assert_scratch_empty(&scratch);
        struct RestoreCgroup;
        impl Drop for RestoreCgroup {
            fn drop(&mut self) {
                super::host::disable_cgroup_for_test(false);
            }
        }
        super::host::disable_cgroup_for_test(true);
        let _restore = RestoreCgroup;
        // Without a delegated cgroup the worker never starts.
        assert!(
            matches!(evaluate(), Err(Refusal::Unavailable(ref why)) if why.contains("cgroup v2")),
        );
    }
    assert_scratch_empty(&scratch);
    for path in &outside {
        assert!(!path.exists(), "{}", path.display());
    }
}

/// Every engine-free worker installs its own seccomp filter before it reads
/// a request, so a confined worker drops the launch filter's exec and seccomp.
#[test]
fn guest_evaluate_worker_seals_before_reading_a_request() {
    if super::host::seccomp_filters(std::process::id()).is_none() {
        return;
    }
    for arg in [
        grant::module::EVALUATE_WORKER,
        read_source::WORKER_ARG,
        crate::check_library::WORKER_ARG,
    ] {
        worker_seals_before_reading_a_request(&engine_free_worker_path(), arg);
    }
}

fn worker_seals_before_reading_a_request(executable: &std::path::Path, arg: &str) {
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    let inherited = super::host::seccomp_filters(std::process::id()).unwrap();
    let cwd = tempfile::tempdir().unwrap();
    let mut command = Command::new(executable);
    assert!(super::host::without_new_privs(&mut command));
    let mut worker = command
        .arg(arg)
        .env_clear()
        .current_dir(cwd.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let started = Instant::now();
    let sealed = loop {
        assert!(worker.try_wait().unwrap().is_none(), "{arg} ended unsealed");
        if super::host::seccomp_filters(worker.id()) == Some(inherited + 1) {
            break true;
        }
        if started.elapsed() > Duration::from_secs(60) {
            break false;
        }
        std::thread::sleep(Duration::from_millis(5));
    };
    drop(worker.stdin.take());
    worker.wait().unwrap();
    assert!(sealed, "{arg} blocked on its request without sealing");
}

/// A source read runs in the engine-free worker under the registry's
/// confinement, never in the code-generating `hirsel`.
#[test]
fn source_reads_run_confined_in_the_engine_free_worker() {
    use std::sync::atomic::AtomicBool;

    let dir = tempfile::tempdir().unwrap();
    let scratch = dir.path().join("scratch");
    let service = Service::new(
        dir.path().join("no-hirsel"),
        scratch.clone(),
        caps(),
        1,
        0,
        u64::MAX,
    )
    .with_engine_free(engine_free_worker_path());
    let archive = b"\x07\x00\x06\x00\x17github.com/example/leaf\x01\x00\x00\x00\x09charge-v1\x80\x80\x80\x08\x80\x80\x80 \x80 \x80\x80\x80\x10\x00\x02\x10src/empty.hirsel\x01\x05empty\x00\x0esrc/one.hirsel\x01\x04leaf\x0d// \xe7\x8c\xab\x0a// \xce\xb1\x0a\x00\x00";
    let read = |path: &[u8], limit| {
        read_source::run(
            &service,
            crate::CheckLibraryCaps::REGISTRY,
            archive,
            &[&[0], path].concat(),
            limit,
            &AtomicBool::new(false),
        )
        .and_then(read_source::answer)
    };
    if let Some(reason) = super::host::missing_confinement() {
        assert!(
            std::env::var_os("HIRSEL_TEST_DELEGATED_CGROUP").is_none(),
            "{reason}"
        );
        assert!(matches!(
            read(b"src/one.hirsel", 13),
            Err(Refusal::Unavailable(_))
        ));
    } else {
        assert_eq!(
            read(b"src/one.hirsel", 13),
            Ok((0, "// \u{732b}\n// \u{3b1}\n".as_bytes().to_vec()))
        );
        assert_eq!(read(b"src/two.hirsel", 13).map(|(tag, _)| tag), Ok(2));
        assert_eq!(
            read(b"src/one.hirsel", 12),
            Err(Refusal::Limit(Limit::Output))
        );
    }
    assert_scratch_empty(&scratch);
}
