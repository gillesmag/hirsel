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
            "user_v1.Config(contexts: [], routes: [], cache: Some(Remote(url: \"https://{url}\", trusted: [\"{}\"], trusted_checkers: [], settings: Some(RemoteSettings(record_bytes: Some(65536), blob_bytes: Some(65536), work_bytes: Some(65536))))))",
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

/// A restored job must compile changed source, link its own executable and run
/// its own tests. A partial or unauthorized bundle must leave the endpoint fresh.
#[test]
fn portable_cache_restores_only_signed_compilation_work() {
    use hirsel_core_net::key_wrap::{self, SignAlg, SigningRandom};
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
            "user_v1.Config(contexts: [], routes: [], cache: Some(Remote(url: {url:?}, trusted: [{builders}], trusted_checkers: [], signing_key: {signer}, settings: Some(RemoteSettings(record_bytes: Some(1048576), blob_bytes: Some(16777216), work_bytes: Some(33554432))))))"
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
    PackageLaw::pass(run(
        &builder,
        &["cache", "export", "bundle", "--max-bytes", "67108864"],
    ));
    let bytes = std::fs::read(builder.path("bundle")).unwrap();
    // The only producer output this runner receives is the framed bundle.
    let import = |data: &[u8], limit: usize| {
        runner.write("bundle", data);
        run(
            &runner,
            &[
                "cache",
                "import",
                "bundle",
                "--max-bytes",
                &limit.to_string(),
            ],
        )
    };
    let refuse = |data: &[u8], limit, exit| {
        let result = import(data, limit);
        assert_eq!(result.0, Some(exit), "{result:?}");
        assert!(!runner.path("endpoint").exists());
    };
    configure(&runner, "", false);
    refuse(&bytes, bytes.len(), 78);
    configure(&runner, &unlisted, false);
    refuse(&bytes, bytes.len(), 77);
    configure(&runner, &trusted, false);
    refuse(&bytes, bytes.len() - 1, 75);
    let mut trailing = bytes.clone();
    trailing.push(1);
    refuse(&trailing, trailing.len(), 65);
    let len = u64::from_le_bytes(bytes[8..16].try_into().unwrap()) as usize;
    let mut damaged = bytes.clone();
    damaged[16 + len] ^= 1; // The first blob follows its signed record.
    refuse(&damaged, bytes.len(), 65);
    for tag in [4, 5] {
        // An otherwise valid builder signature cannot authorize a verdict or executable.
        let mut disallowed = bytes.clone();
        let record = &mut disallowed[16..16 + len];
        record[12] = tag;
        let (body, sig) = record.split_at_mut(len - 64);
        let message = [b"hirsel.signed-record.v1\0".as_slice(), body].concat();
        sig.copy_from_slice(
            &key_wrap::sign(
                SignAlg::Ed25519,
                &pkcs8,
                &message,
                SigningRandom::Host,
                None,
            )
            .unwrap(),
        );
        refuse(&disallowed, bytes.len(), 65);
    }
    let receipt = PackageLaw::pass(import(&bytes, bytes.len()));
    project(&runner, 17);
    let restored = build(&runner, 17);
    assert_eq!(restored, 0);
    project(&runner, 29);
    let key = |job: &PackageLaw, options: &[&str]| {
        let args = [&["-C", "app", "cache", "info", "--json"][..], options].concat();
        let output = PackageLaw::pass(run(job, &args));
        serde_json::from_str::<serde_json::Value>(&output).unwrap()["export_key"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    // These inputs are fixed in a single running compiler. A different build
    // must select another Actions entry even with the same project and lock.
    use crate::cache_cli::ExportKey;
    use hirsel_distribution::Digest;
    let scope = ExportKey {
        format: "format-a",
        record_version: 1,
        builders: BTreeSet::from([trusted.clone()]),
        checkers: BTreeSet::new(),
        compiler: "compiler-a",
        host: "host-a",
        archive: Some(Digest::of(b"archive-a")),
        targets: BTreeSet::from(["target-a".into()]),
        settings: Digest::of(b"settings"),
        lock: Digest::of(b"lock"),
    };
    for other in [
        ExportKey {
            format: "format-b",
            ..scope.clone()
        },
        ExportKey {
            record_version: 2,
            ..scope.clone()
        },
        ExportKey {
            compiler: "compiler-b",
            ..scope.clone()
        },
        ExportKey {
            host: "host-b",
            ..scope.clone()
        },
        ExportKey {
            archive: Some(Digest::of(b"archive-b")),
            ..scope.clone()
        },
        ExportKey {
            archive: None,
            ..scope.clone()
        },
        ExportKey {
            checkers: BTreeSet::from([trusted.clone()]),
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
    let report: serde_json::Value = serde_json::from_str(&test.1).unwrap();
    assert_eq!(report["tests"][0]["definition"], "local/app@1/main/actual");
    assert_eq!(report["tests"][0]["passed"], false);
    assert_eq!(report["tests"][0]["source"], "executed");
    eprintln!(
        "portable cache {} bytes {receipt}objects compiled cold={cold} restored={restored} changed={changed}",
        bytes.len()
    );
}
