#[test]
fn resident_server_settles_packs_after_build_and_preserves_incremental_patch() {
    let law = PackageLaw::new();
    law.manifest(
        "app",
        "local/app",
        "1.0.0",
        "sources: [(\"main.hirsel\", \"main\")], dependencies: [], program: Some(Program(grants: Some([Stdout]))),",
    );
    let source = |msg: &str| {
        law.write(
            "app/main.hirsel",
            format!(
                "pub fn main(out: Stdout) -> Result[(), Exit] waits {{\n    result.unwrap(stdout.write(out, \"{msg}\\n\"))\n    Ok(())\n}}\n"
            ),
        );
    };
    let options = native_options(
        hirsel_compiler_id::IDENTITY,
        Backend::Cranelift,
        law.dir.path(),
    );
    let Link::Driver(cc) = options.link else {
        unreachable!()
    };
    let cc = match hirsel_core_driver::host::HOST_TARGET.object_format() {
        hirsel_core_layout::ObjectFormat::Elf => hirsel_driver_fixtures::appending_driver(
            law.dir.path(),
            "cc-with-symbol",
            "-Wl,--defsym=resident_pack_settle_marker=1",
        ),
        hirsel_core_layout::ObjectFormat::MachO => cc,
    };
    let path = |path: PathBuf| path.canonicalize().unwrap().to_str().unwrap().to_owned();
    let args: Vec<String> = vec![
        "build".into(),
        "app".into(),
        "--output".into(),
        "program".into(),
        "--json".into(),
        "--libraries".into(),
        law.libraries.to_str().unwrap().into(),
        "--store".into(),
        law.path("resident-store").to_str().unwrap().into(),
        "--runtime".into(),
        path(options.runtime),
        "--cc".into(),
        path(cc),
    ];
    let runtime = law.path("runtime");
    let directory = law.dir.path();
    let output = law.path("program");
    let shared = |command: &mut Command| {
        command.env("XDG_CACHE_HOME", law.path("cache"));
    };
    let build = || {
        let _ = std::fs::remove_file(&output);
        let mut request = hirsel_native_fixtures::process::tape_request_command(&args, directory);
        shared(&mut request);
        request
            .env("XDG_RUNTIME_DIR", &runtime)
            .env("PWD", directory)
            .env("HIRSEL_NO_RESIDENT", "0")
            .env("HIRSEL_TRACE_REQUEST_PHASES", "1");
        let (status, stdout, stderr) =
            hirsel_native_fixtures::process::tape_request_output(request);
        assert_eq!(status, Some(0), "{stdout}\n{stderr}");
        let work = stderr
            .lines()
            .filter_map(|line| line.strip_prefix("hirsel-build-work "))
            .map(|work| serde_json::from_str::<serde_json::Value>(work).unwrap())
            .find_map(|work| work.get("native").cloned())
            .unwrap_or_else(|| panic!("missing build trace: {stderr}"));
        let ran = Command::new(&output).output().unwrap();
        assert!(ran.status.success(), "{ran:?}");
        (work, ran.stdout, stderr)
    };

    let server = start_resident_serving(
        &runtime,
        directory,
        &["--set", "host.compiler.resident.collect_after=1"],
        shared,
    );
    source("alpha");
    let (work1, ran1, stderr1) = build();
    assert!(stderr1.contains("hirsel-request-phases"), "{stderr1}");
    assert_eq!(work1["link_route"], "first_full", "{stderr1}");
    assert_eq!(ran1, b"alpha\n");

    std::thread::sleep(std::time::Duration::from_millis(1200));

    if let Some((hpack_vmas, hpack_rss_kb)) =
        crate::host::mapped_rss::suffix_rss_kb(server.id(), ".hpack")
    {
        assert!(
            hpack_vmas > 0,
            "expected resident build to map at least one .hpack store file"
        );
        assert_eq!(
            hpack_rss_kb, 0,
            "settled resident .hpack mappings must hold 0 KiB RSS while idle (across {hpack_vmas} VMAs)"
        );
    }

    source("bravo");
    let (work2, ran2, stderr2) = build();
    assert!(stderr2.contains("hirsel-request-phases"), "{stderr2}");
    assert_eq!(work2["link_route"], "patch", "{stderr2}");
    assert_eq!(ran2, b"bravo\n");
    stop_resident(&runtime, directory, server);
}
