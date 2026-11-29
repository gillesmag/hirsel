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
            "user_v1.Config(contexts: [], routes: [], cache: Some(Remote(url: \"https://{url}\", trusted: [\"{}\"], settings: Some(RemoteSettings(record_bytes: Some(65536), blob_bytes: Some(65536), work_bytes: Some(65536))))))",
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
