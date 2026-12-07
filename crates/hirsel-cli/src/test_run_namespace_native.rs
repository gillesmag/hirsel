#[test]
fn package_l42_frozen_makes_no_connection() {
    match hirsel_core_driver::host::HOST_TARGET.os() {
        hirsel_core_layout::Os::Linux => {}
        hirsel_core_layout::Os::Macos | hirsel_core_layout::Os::Ios => return,
    }
    const IN_NAMESPACE: &str = "HIRSEL_PACKAGES_L42_NAMESPACE";
    if std::env::var_os(IN_NAMESPACE).is_none() {
        let trace_dir = tempfile::tempdir().unwrap();
        let trace = trace_dir.path().join("network");
        let result = std::process::Command::new("unshare")
            .args([
                "--user",
                "--net",
                "--",
                "strace",
                "-f",
                "-qq",
                "-e",
                "trace=network",
                "-o",
            ])
            .arg(&trace)
            .arg(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "native::tests::package_l42_frozen_makes_no_connection",
                "--nocapture",
            ])
            .env(IN_NAMESPACE, "1")
            .env("TMPDIR", trace_dir.path())
            .output()
            .unwrap();
        assert!(result.status.success(), "{result:?}");
        let trace = std::fs::read_to_string(trace).unwrap();
        let phase = |name: &str| {
            let marker = format!("sun_path=\"l42/{name}\"");
            let start = trace.find(&marker).unwrap();
            trace[start..]
                .split("\n")
                .skip(1)
                .take_while(|line| !line.contains("sun_path=\"l42/"))
                .collect::<Vec<_>>()
        };
        for name in ["frozen", "resident-frozen"] {
            let network: Vec<_> = phase(name)
                .into_iter()
                .filter(|line| {
                    line.contains("AF_INET")
                        || line.contains("nscd/socket")
                        || line.contains("io.systemd.Resolve")
                })
                .collect();
            assert!(network.is_empty(), "{name}: {network:?}");
        }
        for name in ["ordinary", "resident-ordinary"] {
            assert!(
                phase(name)
                    .iter()
                    .any(|line| line.contains("connect(") && line.contains("AF_INET")),
                "{name}: {}",
                phase(name).join("\n")
            );
        }
        return;
    }

    let law = PackageLaw::new();
    law.fixture_json();
    law.app("app", &format!(
        "dependencies: [(\"json\", Published(package: \"fixture.test/json\", major: 1, root: \"{PACKAGE_X}\", locator: Archive(\"json.hpkg\"), authority: []))],"
    ));
    law.write(
        "app/json.hpkg",
        std::fs::read(law.path("vendor/jx.hpkg")).unwrap(),
    );
    PackageLaw::pass(law.run(&["fetch", "app"]));
    std::fs::remove_file(law.path("app/json.hpkg")).unwrap();
    for (name, url) in [("config", "cache.invalid"), ("warm-config", "warm.invalid")] {
        law.write(&format!("{name}/hirsel/config.hcfg"), format!(
            "user_v1.Config(routes: [], cache: Some(Remote(url: \"https://{url}\", trusted: [\"{}\"], trusted_checkers: [], trusted_testers: [], verdict_epochs: [], settings: Some(RemoteSettings(record_bytes: Some(65536), blob_bytes: Some(65536), work_bytes: Some(65536))))))",
            "01".repeat(32)
        ));
    }
    let runtime = tempfile::Builder::new()
        .prefix("l42-")
        .tempdir_in("/tmp")
        .unwrap();
    let shared = |command: &mut std::process::Command| {
        command.env("XDG_RUNTIME_DIR", runtime.path());
    };
    let build = |name: &str, frozen: bool, config: &str, resident: bool| {
        // The Unix-domain call delimitates trace phases. IP sockets are forbidden
        // under --frozen, but Unix-domain compiler IPC is allowed.
        let _ = std::os::unix::net::UnixStream::connect(format!("l42/{name}"));
        let mut args = vec!["build", "app", "-o", name];
        if frozen {
            args.push("--frozen");
        }
        let mut command = law.command(&args, "packages");
        shared(&mut command);
        command
            .env("XDG_CACHE_HOME", law.path(&format!("cache-{name}")))
            .env("XDG_CONFIG_HOME", law.path(config))
            .env("HIRSEL_NO_RESIDENT", if resident { "0" } else { "1" })
            .env("HIRSEL_TRACE_REQUEST_PHASES", "1")
            // A numeric proxy makes the attempt observable without working DNS.
            .env_remove("https_proxy")
            .env_remove("all_proxy")
            .env_remove("ALL_PROXY")
            .env_remove("NO_PROXY")
            .env_remove("no_proxy")
            .env("HTTPS_PROXY", "http://192.0.2.1:9");
        let answer = hirsel_native_fixtures::process::tape_request_output(command);
        assert_eq!(
            answer.2.contains("hirsel-request-phases"),
            resident,
            "{}",
            answer.2
        );
        PackageLaw::pass(answer);
    };
    build("frozen", true, "config", false);
    build("ordinary", false, "config", false);
    let server = start_resident(runtime.path(), law.dir.path(), shared);
    let served = std::panic::catch_unwind(|| {
        build("resident-ordinary", false, "warm-config", true);
        build("resident-frozen", true, "config", true);
    });
    stop_resident(runtime.path(), law.dir.path(), server);
    if let Err(panic) = served {
        std::panic::resume_unwind(panic);
    }
}

/// A copied `file://` depot is a portable cache. A runner that trusts the
/// builder restores its compilation work and compiles nothing; one that
/// trusts another key compiles everything. A restored job still compiles
/// changed source, links its own executable and runs its own tests.
/// Bug: a depot whose signer the runner did not list is used, or a received
/// object stands in for changed source.
#[test]
fn portable_cache_restores_only_signed_compilation_work() {
    use hirsel_core_net::key_wrap;
    use hirsel_native_fixtures::process::tape_request_command;

    let builder = PackageLaw::new();
    let runner = PackageLaw::new();
    let pkcs8 = key_wrap::ed25519_generate();
    let public = |key: &[u8]| hirsel_core_ids::hex::encode(&key_wrap::ed25519_public(key).unwrap());
    let trusted = public(&pkcs8);
    let unlisted = public(&key_wrap::ed25519_generate());
    builder.write("signer.pk8", &pkcs8);
    let configure = |job: &PackageLaw, key: &str, signing: bool| {
        let signer = if signing {
            format!("Some({:?})", job.path("signer.pk8"))
        } else {
            "None".into()
        };
        let url = format!("file://{}", job.path("endpoint").display());
        let builders = if key.is_empty() {
            String::new()
        } else {
            format!("{key:?}")
        };
        job.write("config/hirsel/config.hcfg", format!(
            "user_v1.Config(routes: [], cache: Some(Remote(url: {url:?}, trusted: [{builders}], trusted_checkers: [], trusted_testers: [], verdict_epochs: [], signing_key: {signer}, settings: Some(RemoteSettings(record_bytes: Some(1048576), blob_bytes: Some(16777216), work_bytes: Some(33554432))))))"
        ));
    };
    let run = |job: &PackageLaw, args: &[&str]| {
        let mut command = if matches!(args[0], "cache" | "-C") {
            tape_request_command(
                &args.iter().map(|s| s.to_string()).collect::<Vec<_>>(),
                job.dir.path(),
            )
        } else {
            job.command(args, "packages")
        };
        command
            .env("XDG_CONFIG_HOME", job.path("config"))
            .env("XDG_CACHE_HOME", job.path("cache"))
            .env("HIRSEL_TRACE_REQUEST_PHASES", "1");
        PackageLaw::output(command)
    };
    let project = |job: &PackageLaw, status: u8| {
        job.app("app", "dependencies: [], tests: Some(Tests(sources: [], root_limit: Some(1048576), grants: [], runs: [])),");
        job.write("app/main.hirsel", format!("pub fn main() -> Result[(), Exit] {{ Error(Exit(status: {status}u8)) }}\n@test\nfn actual() -> Result[(), ()] {{ Error(()) }}\n"));
    };
    let build = |job: &PackageLaw, exit| {
        let result = run(job, &["build", "app", "-o", "program"]);
        let trace = result.2.clone();
        PackageLaw::pass(result);
        let work = trace
            .lines()
            .filter_map(|line| line.strip_prefix("hirsel-build-work "))
            .map(|row| serde_json::from_str::<serde_json::Value>(row).unwrap())
            .find(|work| work["native"].is_object())
            .unwrap();
        assert_eq!(work["native"]["linked"], true, "{work}");
        assert_eq!(
            Command::new(job.path("program")).status().unwrap().code(),
            Some(exit)
        );
        work["native"]["objects_compiled"].as_u64().unwrap()
    };
    configure(&builder, &trusted, true);
    project(&builder, 17);
    let cold = build(&builder, 17);
    assert!(cold > 0);
    let export = runner.path("endpoint");
    PackageLaw::pass(run(
        &builder,
        &["cache", "export", export.to_str().unwrap()],
    ));
    let bounded = runner.path("bounded");
    PackageLaw::pass(run(
        &builder,
        &[
            "cache",
            "export",
            bounded.to_str().unwrap(),
            "--max-bytes",
            "1",
        ],
    ));
    assert_eq!(tree_bytes(&bounded), 0);
    assert!(!builder.path("app/.hirsel-core").exists());
    let json = |args: &[&str]| -> serde_json::Value {
        serde_json::from_str::<serde_json::Value>(&PackageLaw::pass(run(&builder, args))).unwrap()
            ["result"]
            .clone()
    };
    let info = json(&["-C", "app", "cache", "info", "--json"]);
    assert_eq!(
        info["store"],
        builder.path("cache/hirsel/store").to_str().unwrap()
    );
    assert!(
        info["export_key"]
            .as_str()
            .unwrap()
            .starts_with(info["restore_prefix"].as_str().unwrap())
    );
    let stats = || json(&["cache", "stats", "--json"]);
    assert!(stats()["store"]["pack_count"].as_u64().unwrap() > 0);
    PackageLaw::pass(run(&builder, &["cache", "gc"]));
    assert!(stats()["store"]["pack_count"].as_u64().unwrap() > 0);
    PackageLaw::pass(run(&builder, &["cache", "gc", "--max-bytes", "1"]));
    assert_eq!(stats()["store"]["pack_count"], 0);
    PackageLaw::pass(run(&builder, &["cache", "clean"]));
    assert!(!builder.path("cache/hirsel/store").exists());
    fn tree_bytes(dir: &std::path::Path) -> u64 {
        (std::fs::read_dir(dir).unwrap())
            .map(|entry| {
                let entry = entry.unwrap();
                match entry.file_type().unwrap().is_dir() {
                    true => tree_bytes(&entry.path()),
                    false => entry.metadata().unwrap().len(),
                }
            })
            .sum()
    }
    let depot_bytes = tree_bytes(&runner.path("endpoint"));
    project(&runner, 17);
    configure(&runner, &unlisted, false);
    assert_eq!(
        build(&runner, 17),
        cold,
        "a depot signed by an unlisted key was used"
    );
    std::fs::remove_dir_all(runner.path("cache")).unwrap();
    configure(&runner, &trusted, false);
    let restored = build(&runner, 17);
    assert_eq!(restored, 0);
    project(&runner, 29);
    let key = |job: &PackageLaw, options: &[&str]| {
        let args = [&["-C", "app", "cache", "info", "--json"][..], options].concat();
        let output = PackageLaw::pass(run(job, &args));
        serde_json::from_str::<serde_json::Value>(&output).unwrap()["result"]["cache_key"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    // These inputs are fixed in a single running compiler. A different build
    // must select another Actions entry even with the same project and lock.
    use crate::cache_cli::CacheKey;
    use hirsel_distribution::Digest;
    let scope = CacheKey {
        format: "format-a",
        store_version: 1,
        builders: BTreeSet::from([trusted.clone()]),
        checkers: BTreeSet::new(),
        testers: BTreeSet::new(),
        namespace: Some("m/".into()),
        compiler: "compiler-a",
        host: "host-a",
        archive: Some(Digest::of(b"archive-a")),
        targets: BTreeSet::from(["target-a".into()]),
        settings: Digest::of(b"settings"),
        lock: Digest::of(b"lock"),
    };
    for other in [
        CacheKey {
            format: "format-b",
            ..scope.clone()
        },
        CacheKey {
            store_version: 2,
            ..scope.clone()
        },
        CacheKey {
            compiler: "compiler-b",
            ..scope.clone()
        },
        CacheKey {
            host: "host-b",
            ..scope.clone()
        },
        CacheKey {
            archive: Some(Digest::of(b"archive-b")),
            ..scope.clone()
        },
        CacheKey {
            archive: None,
            ..scope.clone()
        },
        CacheKey {
            checkers: BTreeSet::from([trusted.clone()]),
            ..scope.clone()
        },
        CacheKey {
            namespace: Some("e/repo/1/".into()),
            ..scope.clone()
        },
    ] {
        assert_ne!(scope.digest().unwrap(), other.digest().unwrap());
    }
    let cold_key = key(&builder, &[]);
    assert_eq!(
        key(&runner, &[]),
        cold_key,
        "a source edit and relocation preserve the lookup key"
    );
    assert_ne!(key(&runner, &["--target", "aarch64-apple-ios"]), cold_key);
    assert_ne!(key(&runner, &["--set", "build.recording=true"]), cold_key);
    let lock = std::fs::read(runner.path("app/hirsel.lock")).unwrap();
    runner.write("app/hirsel.lock", [&lock[..], b"\n"].concat());
    assert_ne!(key(&runner, &[]), cold_key);
    runner.write("app/hirsel.lock", lock);
    configure(&runner, &unlisted, false);
    assert_ne!(key(&runner, &[]), cold_key);
    configure(&runner, &trusted, false);
    let changed = build(&runner, 29);
    assert!(changed > 0);
    let test = run(
        &runner,
        &[
            "test",
            "app",
            "--exact",
            "local/app@1/main/actual",
            "--json",
        ],
    );
    assert_eq!(test.0, Some(1), "{test:?}");
    let report = serde_json::from_str::<serde_json::Value>(&test.1).unwrap()["result"].take();
    assert_eq!(report["tests"][0]["definition"], "local/app@1/main/actual");
    assert_eq!(report["tests"][0]["passed"], false);
    assert_eq!(report["tests"][0]["source"], "executed");
    eprintln!(
        "portable cache {depot_bytes} bytes, objects compiled cold={cold} restored={restored} changed={changed}"
    );
}
