/// The program of [`release_edit_is_the_cold_build`]: its exit is 24, and 30
/// once `build(6u64)` is `build(7u64)`.
const RELEASE_SUM: &str = "type N: shareable + send {\n    value: u64,\n    tail: Option[Arc[N]]\n}\nfn scale(x: u64) -> u64 { x }\nfn sum(node: Arc[N]) -> u64 {\n    scale(node.value) + match node.tail {\n        Some(t) => sum(t),\n        None => 0u64\n    }\n}\nfn build(last: u64) -> Option[Arc[N]] {\n    let mut root: Option[Arc[N]] = None\n    for i in 1u64 .. last {\n        let old = replace(mut root, None)\n        root = Some(arc.new(N(value: i, tail: take old)))\n    }\n    root\n}\npub fn main() -> Result[(), Exit] {\n    let a = match build(6u64) {\n        Some(r) => sum(r),\n        None => 0u64\n    }\n    let b = match build(3u64) {\n        Some(r) => sum(r),\n        None => 0u64\n    }\n    let mut s = string.new()\n    let _ = string.push(mut s, \"\\(a)\")\n    let _ = string.push_char(mut s, ' ')\n    let _ = string.push(mut s, \"\\(b)\")\n    let n = string.byte_len(s)\n    let mut acc = a + b\n    for i in 0u64 .. n {\n        let parsed: Result[i64, ParseError] = int.parse(string.slice(s, i, n))\n        acc = acc + match parsed {\n            Ok(v) => int.truncate(v),\n            Error(_) => 1u64\n        }\n    }\n    Error(exit_with(int.truncate(acc)))\n}\n";

/// [`RELEASE_SUM`] with two bodies, in partitions of their own, that call
/// each other and read the same constant: `ping(3)` is `pong(2) + 1` =
/// `ping(1) + 3` = `pong(0) + 4` = `2 * width("ab") + 4` = 8.
fn release_parts() -> String {
    RELEASE_SUM
        .replace("fn scale(", "cold fn scale(")
        .replace(
            "pub fn main()",
            "fn width(s: String) -> u64 { string.byte_len(s) }\nfn ping(n: u64) -> u64 {\n    if n == 0u64 { width(\"ab\") } else { pong(n - 1u64) + 1u64 }\n}\nfn pong(n: u64) -> u64 {\n    if n == 0u64 { width(\"ab\") * 2u64 } else { ping(n - 1u64) + 2u64 }\n}\npub fn main()",
        )
        .replace("let mut acc = a + b\n", "let mut acc = a + b + ping(3u64)\n")
}

/// A release unit lowered in partitions, each body nearly alone in its own
/// (a bound of one Core instruction), exits as the unit does whole, and an
/// edit's build, which reuses the partitions the edit leaves unchanged, is a
/// cold build of the edited source into an empty store: the same executable
/// bytes. The second edit makes `scale` fallible. The caller's unchanged Core
/// body must now call its status-returning symbol. A key of member bodies
/// alone reuses a call to the removed infallible symbol and fails to link.
/// The constant both partitions read is a content-named part of
/// each, which the link takes once, so its linkage does not reach the
/// executable. Exits hand-derived as in [`release_edit_is_the_cold_build`],
/// plus `ping(3)` ([`release_parts`]): 24 + 8 = 32, then 30 + 8 = 38.
/// With `scale(x) = x / x`, the sums are 6 and 2. Parsing the suffixes of
/// "6 2" adds 1 + 1 + 2, so the last exit is 6 + 2 + 4 + 8 = 20.
/// The partitioned builds lower on four workers; one worker, which lowers
/// the partitions in link order and frees each one's bodies as it goes, links
/// the same executable bytes. Catches a partition whose output depends on the
/// thread or order it is lowered in, or a join out of link order. Eight jobs
/// with memory left for two partitions at their peak (`2 * PARTITION_PEAK`
/// and a little over) never optimise three at once, and link the same bytes:
/// catches parallel O3 sized by jobs alone, which a wide machine takes past
/// the memory limit. A body added beside an edit to its one caller (`ping`
/// calls the new `cold fn one` for its `1`, exit still 32) lowers those two
/// partitions alone, and links as the cold build does: catches a key of the
/// whole unit's tables or numbering, under which any body added anywhere,
/// or a second Place's bodies beside the same library's, re-lowers every
/// partition. An edit to a call-free helper (`twice`) that `pong`'s partition
/// imports from its own (exit 34) links as the cold build does: catches a
/// key without the imported bodies, which reuses `pong` with the old helper.
#[test]
#[ignore = "explicit native integration target"]
fn release_partitions_edit_is_the_cold_build() {
    let dir = tempfile::tempdir().unwrap();
    let core = reach_core(dir.path(), "core", 0);
    let program = release_parts();
    assert!(program.contains("ping(3u64)"), "the program calls ping");
    let edited = program.replace("build(6u64)", "build(7u64)");
    let fallible = edited.replace(
        "fn scale(x: u64) -> u64 { x }",
        "fn scale(x: u64) -> u64 { x / x }",
    );
    let mut options = native_options(Backend::Llvm, dir.path());
    options.codegen = hirsel_core_ids::CodegenProfile::Speed;
    let apart = |name: &str| {
        configured(options.clone(), |configured_options| {
            configured_options.cas = dir.path().join(format!("{name}-cas"));
            configured_options.output = dir.path().join(format!("{name}-program"));
        })
    };
    let (_, _, status) = reach_build(
        &record_check(&program, &core, dir.path(), "whole"),
        &apart("whole"),
    );
    assert_eq!(status, Some(32), "whole");
    let peak = super::release::PARTITION_PEAK;
    super::release::RELEASE_PARTITION.set(Some(1));
    super::release::RELEASE_JOBS.set(Some(4));
    super::release::RELEASE_BUDGET.set(Some(4 * peak));
    super::release::RELEASE_LOWERED.set(0);
    let (cold, cold_bytes, cold_status) = reach_build(
        &record_check(&program, &core, dir.path(), "store"),
        &options,
    );
    let cold_lowered = super::release::RELEASE_LOWERED.replace(0);
    let (edit, edit_bytes, edit_status) =
        reach_build(&record_check(&edited, &core, dir.path(), "store"), &options);
    let edit_lowered = super::release::RELEASE_LOWERED.get();
    let (_, fresh_bytes, fresh_status) = reach_build(
        &record_check(&edited, &core, dir.path(), "fresh"),
        &apart("fresh"),
    );
    let (_, abi_bytes, abi_status) = reach_build(
        &record_check(&fallible, &core, dir.path(), "store"),
        &options,
    );
    let (_, abi_fresh, abi_fresh_status) = reach_build(
        &record_check(&fallible, &core, dir.path(), "abi-fresh"),
        &apart("abi-fresh"),
    );
    let added = program
        .replace("pong(n - 1u64) + 1u64", "pong(n - 1u64) + one()")
        .replace("fn ping(", "cold fn one() -> u64 { 1u64 }\nfn ping(");
    super::release::RELEASE_LOWERED.set(0);
    let (_, added_bytes, added_status) =
        reach_build(&record_check(&added, &core, dir.path(), "store"), &options);
    let added_lowered = super::release::RELEASE_LOWERED.get();
    let (_, added_fresh, added_fresh_status) = reach_build(
        &record_check(&added, &core, dir.path(), "added-fresh"),
        &apart("added-fresh"),
    );
    // `pong` calls a call-free helper another partition defines and imports
    // its body for the inliner: 2 * 2 + 4 = 8 as before, then 2 * 3 + 4 = 10.
    let helper = program
        .replace("width(\"ab\") * 2u64", "twice(width(\"ab\"))")
        .replace("fn ping(", "fn twice(x: u64) -> u64 { x * 2u64 }\nfn ping(");
    let helped = helper.replace("{ x * 2u64 }", "{ x * 3u64 }");
    let (_, _, helper_status) =
        reach_build(&record_check(&helper, &core, dir.path(), "store"), &options);
    super::release::RELEASE_LOWERED.set(0);
    let (_, helped_bytes, helped_status) =
        reach_build(&record_check(&helped, &core, dir.path(), "store"), &options);
    let helped_lowered = super::release::RELEASE_LOWERED.get();
    let (_, helped_fresh, helped_fresh_status) = reach_build(
        &record_check(&helped, &core, dir.path(), "helped-fresh"),
        &apart("helped-fresh"),
    );
    super::release::RELEASE_JOBS.set(Some(1));
    let (_, serial_bytes, serial_status) = reach_build(
        &record_check(&program, &core, dir.path(), "serial"),
        &apart("serial"),
    );
    super::release::RELEASE_JOBS.set(Some(8));
    super::release::RELEASE_BUDGET.set(Some(2 * peak + peak / 2));
    super::release::RELEASE_PEAK.set(0);
    let (_, capped_bytes, capped_status) = reach_build(
        &record_check(&program, &core, dir.path(), "capped"),
        &apart("capped"),
    );
    let capped_peak = super::release::RELEASE_PEAK.get();
    super::release::RELEASE_JOBS.set(None);
    super::release::RELEASE_BUDGET.set(None);
    super::release::RELEASE_PARTITION.set(None);
    assert_eq!(
        (
            cold_status,
            edit_status,
            fresh_status,
            serial_status,
            capped_status
        ),
        (Some(32), Some(38), Some(38), Some(32), Some(32))
    );
    assert!(
        serial_bytes == cold_bytes && capped_bytes == cold_bytes,
        "one partition worker, and two, link the executable four do"
    );
    assert!(
        capped_peak <= 2,
        "memory for two partitions lowered {capped_peak} at once"
    );
    assert!(
        edit.compiled >= 1 && edit.compiled < cold.compiled,
        "the edit regenerates only its partitions: {} of {} parts",
        edit.compiled,
        cold.compiled
    );
    assert!(
        edit_bytes == fresh_bytes,
        "the edited build is the cold build"
    );
    assert!(
        edit_lowered > 0 && edit_lowered < cold_lowered,
        "the edit lowers {edit_lowered} of {cold_lowered} partitions"
    );
    assert_eq!((abi_status, abi_fresh_status), (Some(20), Some(20)));
    assert!(
        abi_bytes == abi_fresh,
        "the edited ABI links like the cold build"
    );
    assert_eq!(
        (helper_status, helped_status, helped_fresh_status),
        (Some(32), Some(34), Some(34))
    );
    assert!(
        helped_bytes == helped_fresh,
        "an edit to a helper another partition inlines is the cold build"
    );
    assert_eq!(
        helped_lowered, 2,
        "the edited helper and the partition that imports it lower"
    );
    assert_eq!((added_status, added_fresh_status), (Some(32), Some(32)));
    assert_eq!(
        added_lowered, 2,
        "the added body and its caller lower alone"
    );
    assert!(
        added_bytes == added_fresh,
        "the added body's build is the cold build"
    );
}

/// The release build's edits in one store and parts cache are a cold
/// build of the same source: the same executable bytes. Each kind reuses
/// unchanged functions' cached post-O3 tails beside the edited ones: a body
/// edit, an edit to a helper its caller inlines, a signature change, and a
/// core (std-visible) body edit. With line tables on, the body edit also
/// shifts the unchanged recursive function and its callers down two lines.
/// Mutants caught: dropping the key's bitcode reuses a stale tail, and
/// skipping scope rebasing on restore loses debug rows. Rebuilding each
/// debug tail in a fresh context from its key also checks that the tail can
/// run without the rest of the module. Exits hand-derived
/// as in `release_part_alone_is_the_part_beside_other_misses`, with each
/// value scaled: a = scale(1 + .. + (LAST - 1)), b = scale(1 + 2), plus
/// the parsed suffixes of "{a} {b}" (1 each that does not parse), plus the
/// core's bump: 15 + 3 + 6 = 24; 21 + 3 + 6 = 30; x2: 42 + 6 + 9 = 57;
/// x3: 63 + 9 + 12 = 84; bump 1: 85.
#[test]
#[ignore = "explicit native integration target"]
fn release_edit_is_the_cold_build() {
    const P: &str = RELEASE_SUM;
    for debug_lines in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let [a, b] =
            [("core-a", 0), ("core-b", 1)].map(|(name, bump)| reach_core(dir.path(), name, bump));
        let body = P.replace("build(6u64)", "build(7u64)");
        let body = if debug_lines {
            body.replace("fn sum(", "\n\nfn sum(")
        } else {
            body
        };
        let inlined = body.replace("{ x }", "{ x * 2u64 }");
        let signature = inlined
            .replace(
                "fn scale(x: u64) -> u64 { x * 2u64 }",
                "fn scale(x: u64, m: u64) -> u64 { x * m }",
            )
            .replace("scale(node.value)", "scale(node.value, 3u64)");
        let steps = [
            ("cold", P, &a, 24),
            ("body", &body, &a, 30),
            ("inlined helper", &inlined, &a, 57),
            ("signature", &signature, &a, 84),
            ("std-visible", &signature, &b, 85),
        ];
        let mut options = native_options(Backend::Llvm, dir.path());
        options.codegen = hirsel_core_ids::CodegenProfile::Speed;
        options.debug_lines = debug_lines;
        for (n, (kind, app, core, exit)) in steps.into_iter().enumerate() {
            let check_tails = debug_lines && n == 0;
            if check_tails {
                release::TAIL_FIXTURES.with(|fixtures| *fixtures.borrow_mut() = Some(Vec::new()));
            }
            let (built, bytes, status) =
                reach_build(&record_check(app, core, dir.path(), "store"), &options);
            if check_tails {
                let fixtures = release::TAIL_FIXTURES.with(|fixtures| fixtures.take().unwrap());
                assert!(!fixtures.is_empty(), "debug release writes tail records");
                let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
                let tool = root.join(std::env::var_os("HIRSEL_TEST_TAIL_CONTEXT").expect(
                    "HIRSEL_TEST_TAIL_CONTEXT names the tail-context tool; //:core-driver-native-shard-1 supplies it",
                ));
                let llvm = hirsel_llvm_lazy::llvm_library().unwrap();
                let delivery = Command::new(&tool)
                    .arg("--part-delivery")
                    .env("LD_LIBRARY_PATH", llvm.parent().unwrap())
                    .status()
                    .unwrap();
                assert!(
                    delivery.success(),
                    "deferred LLVM delivery preserves order and errors"
                );
                let mut built_keys = 0;
                for fixture in fixtures {
                    let paths = [
                        ("tail-key", fixture.key),
                        ("tail-input", fixture.input),
                        ("tail-cached", fixture.cached),
                        ("tail-ir", fixture.ir.to_vec()),
                    ]
                    .map(|(name, data)| {
                        let path = dir.path().join(name);
                        std::fs::write(&path, data).unwrap();
                        path
                    });
                    let run = Command::new(&tool)
                        .args(paths)
                        .env("LD_LIBRARY_PATH", llvm.parent().unwrap())
                        .stderr(std::process::Stdio::inherit())
                        .output()
                        .unwrap();
                    assert!(
                        run.status.success(),
                        "the part's key is exact and the tail rebuilt using only the key equals the cached tail"
                    );
                    built_keys += usize::from(run.stdout == b"built key\n");
                }
                assert!(
                    built_keys > 0,
                    "some part read back has the key the build computed"
                );
            }
            let (cold, cold_bytes, _) = reach_build(
                &record_check(app, core, dir.path(), &format!("fresh{n}")),
                &configured(
                    native_options(Backend::Llvm, dir.path()),
                    |configured_options| {
                        configured_options.cas = dir.path().join(format!("fresh-cas{n}"));
                        configured_options.output = dir.path().join(format!("fresh-program{n}"));
                        configured_options.codegen = hirsel_core_ids::CodegenProfile::Speed;
                        configured_options.debug_lines = debug_lines;
                    },
                ),
            );
            assert_eq!(
                status,
                Some(exit),
                "{kind} (debug lines {debug_lines}): exit"
            );
            if n > 0 {
                assert!(
                    built.compiled >= 1 && built.compiled < cold.compiled,
                    "{kind} (debug lines {debug_lines}): {} of {} parts",
                    built.compiled,
                    cold.compiled
                );
            }
            assert!(
                bytes == cold_bytes,
                "{kind} (debug lines {debug_lines}): the edited build is the cold build"
            );
        }
    }
}

/// Two generic describers of one generic function: each instance's
/// `code.describe(same)` has its own callable adapter (`$callable[instance:
/// <describer>]`), and both describe `same[u64]` under one descriptor symbol
/// (`Module::descriptor_symbol`). Lowered one body per partition, the
/// adapters sit in different partitions; each defined the shared descriptor
/// as its own and the link stopped on a duplicate `$static`. Exit 24 when
/// both values are the one described function and call it: hand-derived
/// from `same`, 3 == 3 and 3 != 4.
#[test]
#[ignore = "explicit native integration target"]
fn release_partitions_define_a_shared_descriptor_once() {
    const SHARED: &str = "fn same[T: key](a: T, b: T) -> bool { a == b }\nfn first[T: key]() -> StaticFn[fn(T, T) -> bool] { code.describe(same) }\nfn second[T: key]() -> StaticFn[fn(T, T) -> bool] { code.describe(same) }\npub fn main() -> Result[(), Exit] {\n    let a: StaticFn[fn(u64, u64) -> bool] = first()\n    let b: StaticFn[fn(u64, u64) -> bool] = second()\n    if a == b && (code.callable(a))(3, 3) && !(code.callable(b))(3, 4) {\n        Error(exit_with(24u8))\n    } else {\n        Error(exit_with(1u8))\n    }\n}\n";
    let dir = tempfile::tempdir().unwrap();
    let core = reach_core(dir.path(), "core", 0);
    let mut options = native_options(Backend::Llvm, dir.path());
    options.codegen = hirsel_core_ids::CodegenProfile::Speed;
    super::release::RELEASE_PARTITION.set(Some(1));
    let (_, bytes, status) =
        reach_build(&record_check(SHARED, &core, dir.path(), "store"), &options);
    super::release::RELEASE_PARTITION.set(None);
    assert_eq!(status, Some(24));
    let file = object::File::parse(bytes.as_slice()).unwrap();
    if file.format() == object::BinaryFormat::Elf {
        use object::{Object, ObjectSection, ObjectSegment};
        let section = file.section_by_name(".rodata").unwrap();
        let object::SectionFlags::Elf { sh_flags, .. } = section.flags() else {
            unreachable!()
        };
        assert_eq!(
            sh_flags.0 & object::elf::SHF_WRITE.0,
            0,
            ".rodata has SHF_WRITE"
        );
        let segment = file
            .segments()
            .find(|segment| {
                section.address() >= segment.address()
                    && section.address() + section.size() <= segment.address() + segment.size()
            })
            .unwrap();
        let object::SegmentFlags::Elf { p_flags, .. } = segment.flags() else {
            unreachable!()
        };
        assert_eq!(
            p_flags.0 & object::elf::PF_W.0,
            0,
            ".rodata has a writable load segment"
        );
    }
}

/// Packed Place LLVM emission routes through partitioned release LLVM + prebuilt
/// `std_side` reuse: respects `PARTITION_PEAK` worker bounds, lowers multiple
/// partitions, reuses a prebuilt packed-module `std_side` (`std_lowered == 0`),
/// produces a valid PACK-7 `hirsel_mod::Module`, and hits the release-unit cache
/// on repeat assembly (`compiled == 0`, identical bytes).
#[test]
fn tenant_assembly_memory_phases() {
    use super::std_release::capture;
    const MANIFEST: &str = r#"pkg_v1.Package(
    name: "local/hosted_open_place",
    version: "1.0.0",
    min_hirsel: "0.5.0",
    charge: ChargeV1,
    sources: [("main.hirsel", "main")],
    dependencies: [
        ("std", Toolchain(package: "std", major: 1, authority: [])),
        ("store", Toolchain(package: "store", major: 1, authority: [])),
        ("runner", Toolchain(package: "runner", major: 1, authority: [])),
    ],
    build: Some(Build(root_limit: Some(536870912))),
    program: Some(Program(grants: Some([Dir("."), Clock, Random, Tasks]))),
)
"#;
    const SOURCE: &str = r#"fn register(mut _registry: runner.Registry[(), ()]) -> Result[(), runner.RegisterError] {
    Ok(())
}

fn schema(mut _declaration: store.Declare) -> Result[(), store.Error] {
    Ok(())
}

fn place_setup(dir: Dir, clock: Clock, random: Random, tasks: Tasks, args: Args) -> Result[
    runner.HostedConfig[(), (), (), ()], Exit] {
    Ok(runner.HostedConfig(directory: dir, sizes: store.default_settings(),
        selection: runner.launch_selection(args)?, place: code.describe(register),
        n_place: 1048576u64, schema: code.describe(schema),
        session: runner.wire_defaults(65536u64, std.http_origin.native_origin()),
        max_sessions: 2u64, proxies: list.new(), publisher_bytes: Some(8388608u64), tasks: tasks,
        clock: clock, random: random, stop: runner.Stop(lag_ms: 0u64, grace_ms: 1000u64),
        wire: None, grants: None, triggers: None, idle: None, http: None, members: None))
}

pub fn main(dir: Dir, clock: Clock, random: Random, tasks: Tasks, args: Args) -> Result[(),
    Exit] waits {
    let Some(_) = runner.launch_factory(clock, code.describe(register), code.describe(schema),
        code.describe(serve))? else {
        return Ok(())
    }
    runner.store_hosted(place_setup(dir, clock, random, tasks, args)?)
}

fn serve(dir: Dir, clock: Clock, random: Random, tasks: Tasks, args: Args) -> Result[(),
    Exit] waits {
    runner.serve_hosted(args, place_setup(dir, clock, random, tasks, args)?)
}
"#;
    // Keep the installed toolchain and the two assemblies on the test
    // action's disk scratch. The installation alone occupies over 2 GiB.
    let cache = std::env::var_os("XDG_CACHE_HOME").expect("test cache");
    std::fs::create_dir_all(&cache).unwrap();
    let dir = tempfile::tempdir_in(cache).unwrap();
    let compiler_bin = copy_installed_compiler(dir.path().join("install"));
    let compiler = hirsel_compiler_id::IDENTITY;
    let installed = crate::installation::Installed::discover(&compiler_bin)
        .unwrap()
        .expect("installed toolchain");
    let std_library = installed
        .product(compiler, "std")
        .unwrap()
        .expect("installed std product")
        .store_root();

    let sources = dir.path().join("place");
    std::fs::create_dir_all(&sources).unwrap();
    std::fs::write(sources.join("hirsel.hcfg"), MANIFEST).unwrap();
    std::fs::write(sources.join("main.hirsel"), SOURCE).unwrap();

    // Emit the LLVM Place recipe using the installed std/store/runner images.
    let code_dir = dir.path().join("code");
    let metrics = dir.path().join("recipe-metrics.json");
    let build = Command::new(&compiler_bin)
        .arg("build")
        .arg(&sources)
        .arg("--store")
        .arg(dir.path().join("compiler-store"))
        .args([
            "--backend",
            "llvm",
            "--emit",
            "recipe",
            "--set",
            "place.n_place=16777216",
        ])
        .arg("--code-store")
        .arg(&code_dir)
        .arg("--metrics")
        .arg(&metrics)
        .env("XDG_CACHE_HOME", dir.path().join("cache"))
        .env("XDG_DATA_HOME", dir.path().join("data"))
        .env("HIRSEL_MEMORY_LIMIT", "2G")
        .env("HIRSEL_JOBS", "2")
        .output()
        .unwrap();
    assert!(
        build.status.success(),
        "emit recipe failed ({}): {}\nmetrics: {:?}",
        build.status,
        String::from_utf8_lossy(&build.stderr),
        std::fs::read_to_string(metrics)
    );
    let target = crate::host::HOST_TARGET.triple().to_owned();
    let root = super::recipe_build::parse_root(std::str::from_utf8(&build.stdout).unwrap().trim())
        .unwrap();
    let code = crate::code_store::CodeStore::new(&code_dir);
    let limits = crate::code_admission::limits::local_admission_limits();

    let mut options = NativeOptions::development(
        compiler,
        target,
        PathBuf::new(),
        Link::Driver(PathBuf::new()),
        dir.path().join("place-cold.mod"),
        dir.path().join("cas"),
    );
    options.backend = Backend::Llvm;
    options.codegen = hirsel_core_ids::CodegenProfile::Speed;

    let peak = super::release::PARTITION_PEAK;
    super::release::RELEASE_PARTITION.set(Some(512));
    super::release::RELEASE_JOBS.set(Some(8));
    super::release::RELEASE_BUDGET.set(Some(2 * peak + peak / 2));
    super::release::RELEASE_LOWERED.set(0);
    super::release::RELEASE_PEAK.set(0);

    let assemble = |options| {
        crate::assembly_memory::collect(|| {
            let verified = crate::code_admission::admit_local_installed(
                compiler,
                &code,
                root,
                &limits,
                &crate::code_admission::NativeSemantics,
                &installed,
            )
            .unwrap();
            assemble_place_image(verified, options, &std_library).unwrap()
        })
    };
    eprintln!("tenant recipe {root}: assembling cold module");
    let ((cold, cold_samples), cold_std) = capture(|| assemble(&options));
    let cold_lowered = super::release::RELEASE_LOWERED.get();
    let cold_peak = super::release::RELEASE_PEAK.get();

    // Warm repeat against the same CAS must hit release-unit selection cache.
    let warm_options = configured(options.clone(), |configured_options| {
        configured_options.output = dir.path().join("place-warm.mod");
    });
    super::release::RELEASE_LOWERED.set(0);
    eprintln!("tenant cold assembly: {cold_lowered} partitions, peak {cold_peak}");
    let ((warm, warm_samples), warm_std) = capture(|| assemble(&warm_options));
    let warm_lowered = super::release::RELEASE_LOWERED.get();
    eprintln!("tenant warm assembly: {warm_lowered} partitions");

    for samples in [&cold_samples, &warm_samples] {
        assert_eq!(samples.first().unwrap().phase, "admission", "{samples:?}");
        assert_eq!(samples.last().unwrap().phase, "hand-off", "{samples:?}");
        assert!(samples.iter().any(|sample| sample.phase == "link"));
        for sample in samples {
            assert_eq!(sample.pid, std::process::id());
            use hirsel_core_layout::Os;
            match crate::host::HOST_TARGET.os() {
                Os::Linux => {
                    assert!(sample.vm_data_bytes.unwrap() > 0, "{sample:?}");
                    assert!(sample.pss_anon_bytes.unwrap() > 0, "{sample:?}");
                    assert!(sample.pss_file_bytes.unwrap() > 0, "{sample:?}");
                }
                Os::Macos | Os::Ios => {
                    assert_eq!(sample.pss_anon_bytes, None);
                    assert_eq!(sample.pss_file_bytes, None);
                }
            }
            match sample.phase {
                "admission" => {
                    assert_eq!(sample.active_partitions, 0);
                    assert!(sample.decoded_body_bytes_retained > 0, "{sample:?}");
                }
                "lowering" => {
                    assert!((1..=2).contains(&sample.active_partitions), "{sample:?}");
                    assert!(sample.decoded_body_bytes_retained > 0, "{sample:?}");
                }
                "link" | "hand-off" => {
                    assert_eq!(sample.active_partitions, 0);
                    assert_eq!(sample.decoded_body_bytes_retained, 0);
                }
                phase => panic!("unexpected assembly phase {phase}"),
            }
        }
    }
    assert!(cold_samples.iter().any(|sample| sample.phase == "lowering"));
    assert!(warm_samples.iter().all(|sample| sample.phase != "lowering"));

    super::release::RELEASE_JOBS.set(None);
    super::release::RELEASE_BUDGET.set(None);
    super::release::RELEASE_PARTITION.set(None);

    assert!(
        cold_lowered > 1,
        "expected partitioned LLVM lowering, lowered only {cold_lowered} partitions"
    );
    assert!(
        cold_peak <= 2,
        "PARTITION_PEAK budget for 2 workers lowered {cold_peak} partitions at once"
    );
    assert_eq!(
        cold.reach.std_lowered, 0,
        "packed Place LLVM build must reuse prebuilt std_side"
    );
    assert!(cold.compiled > 0, "cold build must emit release parts");
    assert_eq!(warm_lowered, 0, "warm build must lower 0 partitions");
    assert_eq!(warm.compiled, 0, "warm build must compile 0 parts");
    assert_eq!(warm.reach.std_lowered, 0);
    assert!(
        !cold_std.parts.is_empty(),
        "the module reaches installed std parts"
    );
    assert_eq!(cold_std.scanned, 0, "prebuilt std parts carry adjacency");
    assert_eq!(
        warm_std.scanned, 0,
        "warm std selection never rescans covered parts"
    );
    assert_eq!(
        warm_std.parts, cold_std.parts,
        "the same ordered object and debug bytes"
    );

    let cold_bytes = std::fs::read(&cold.executable).unwrap();
    let warm_bytes = std::fs::read(&warm.executable).unwrap();
    assert_eq!(cold_bytes, warm_bytes, "warm module matches cold bytes");

    let parsed = hirsel_mod::Module::parse(&cold_bytes).unwrap();
    assert_eq!(parsed.header.backend, hirsel_mod::Backend::Llvm);
    super::placement::check_serving_pack7(&parsed).unwrap();
    assert!(
        parsed
            .entries()
            .any(|e| e.role == hirsel_mod::EntryRole::Activation),
        "module has Activation entry"
    );
    assert!(
        parsed
            .entries()
            .any(|e| e.role == hirsel_mod::EntryRole::ServingFactory),
        "module has ServingFactory entry"
    );
}
