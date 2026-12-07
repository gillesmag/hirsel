/// `hirsel prof` and `hirsel prof attach` on a slab-delivered program (Gavel
/// CS-3) name the definition that burns its CPU. Bug: the slab host installs the
/// image's text in anonymous memory, which no file symbol table covers, so attach
/// left every sample of a development `hirsel test` child unresolved, and a launch
/// refused the script as no compiled image. The oracle is the source: `hot` is the
/// only definition that loops.
#[test]
fn profiler_resolves_a_slab_programs_hot_definition_launched_and_attached() {
    use std::time::{Duration, Instant};

    if !crate::testing::host_probes::LINUX_LIVE_PROFILING {
        return;
    }
    const SOURCE: &str = r#"fn hot(seed: u64) -> u64 {
    let mut n = seed
    for i in 0u64 .. 300000000u64 {
        n = (n * 5u64 + i % 19u64) % 2147483647u64
    }
    n
}

pub fn main() -> Result[(), Exit] {
    if hot(1u64) == 0u64 { Error(Exit(status: 1)) } else { Ok(()) }
}
"#;
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let dir = tempfile::tempdir().unwrap();
    let mut request = source_request(SOURCE, dir.path());
    request.inputs.packages[1] =
        PackageManifest::directory(&root.join("core/core"), package("core"), true).unwrap();
    let product = Driver::new(hirsel_compiler_id::IDENTITY)
        .check(request, &mut Meter::new(false))
        .unwrap();
    assert!(product.accepted(), "{:?}", product.diagnostics);
    let options = native_options(Backend::Cranelift, dir.path());
    let entry = DefPath::from_full("app@1/main/main").unwrap();
    let built = product.build(&entry, &options).unwrap();
    let script = std::fs::read(&built.executable).unwrap();
    assert!(
        hirsel_mod::slab::image_start(&script).is_some(),
        "a development build is a slab script"
    );
    let check = |mode: &str, profile: hirsel_prof::Profile| {
        let db = profile.connection();
        let meta = |key: &str| -> i64 {
            db.query_row("SELECT value FROM run_meta WHERE key=?1", [key], |row| {
                row.get(0)
            })
            .unwrap()
        };
        let (total, unresolved) = (meta("samples_total"), meta("unresolved_samples"));
        // Self samples by leaf function, most first.
        let leaves: Vec<(Option<String>, Option<String>, i64)> = db
            .prepare(
                "SELECT f.name, f.def_path, count(*) AS n FROM cpu_sample s
                 JOIN callsite c ON c.id=s.callsite_id JOIN frame fr ON fr.id=c.frame_id
                 LEFT JOIN function f ON f.id=fr.function_id
                 GROUP BY f.id ORDER BY n DESC",
            )
            .unwrap()
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        let hot: i64 = leaves
            .iter()
            .filter(|(_, definition, _)| definition.as_deref() == Some("app@1/main/hot"))
            .map(|&(_, _, n)| n)
            .sum();
        println!("{mode}: hot {hot}, unresolved {unresolved} of {total}");
        assert!(
            total > 0 && hot > total * 9 / 10,
            "{mode}: hot {hot}, unresolved {unresolved} of {total}; leaves {:?}",
            &leaves[..leaves.len().min(3)]
        );
    };

    check(
        "launch",
        capture_native_profile(&built.executable, &dir.path().join("launch.hprof"), None),
    );

    let mut child = hirsel_launch::command(&built.executable)
        .unwrap()
        .spawn()
        .unwrap();
    // Attach once the host has made its text executable, as a user attaches to a
    // running `hirsel test` child: an anonymous executable mapping, named or not.
    let installed = || {
        crate::testing::host_probes::child_maps(child.id())
            .lines()
            .any(|line| {
                let fields: Vec<&str> = line.split_ascii_whitespace().collect();
                fields[1].contains('x')
                    && fields[4] == "0"
                    && fields.get(5).is_none_or(|path| path.starts_with("[anon:"))
            })
    };
    let deadline = Instant::now() + Duration::from_secs(30);
    while !installed() {
        assert!(Instant::now() < deadline, "the slab host installed no text");
        std::thread::sleep(Duration::from_millis(1));
    }
    let out = dir.path().join("attach.hprof");
    let result = hirsel_prof::attach(
        child.id(),
        Some(Duration::from_millis(300)),
        &hirsel_prof::CaptureOptions {
            out: &out,
            freq: 997,
            pmu: Some("cpu-clock"),
            kernel: false,
            stack_bytes: None,
        },
        hirsel_prof::SourceRoots::default(),
        |path, bytes| hirsel_native_link::native_debug::resolve_symbols(path, bytes, None),
    );
    child.kill().unwrap();
    child.wait().unwrap();
    result.unwrap();
    check("attach", hirsel_prof::Profile::open(&out).unwrap());
}
