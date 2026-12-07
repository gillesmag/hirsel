#[test]
fn default_test_store_rebuilds_when_named_grants_change() {
    let law = PackageLaw::new();
    let configure = |variable| {
        law.manifest("app", "local/app", "1.0.0",
            &format!(
                r#"sources: [("main.hirsel", "main")], dependencies: [], tests: Some(Tests(
    sources: [],
    root_limit: Some(1048576),
    grants: [],
    runs: [
        ("local/app@1/main/reads_env", TestRun(grant_change: Some(ReplaceNonDir([Stdout, Env(["{variable}"])])))),
    ],
)),"#,
            ),
        );
    };
    law.write(
        "app/main.hirsel",
        r#"
@test
fn reads_env(e: Env, out: Stdout) -> Result[(), ()] waits {
    match env.get(e, "APPENV_TEST_FIXTURE") {
        Ok(Some(value)) => result.unwrap(stdout.write(out, value)),
        _ => result.unwrap(stdout.write(out, "denied")),
    }
    Ok(())
}
"#,
    );
    let options = native_options(
        hirsel_compiler_id::IDENTITY,
        Backend::Cranelift,
        law.dir.path(),
    );
    let Link::Driver(cc) = options.link else {
        unreachable!()
    };
    let args = [
        "test".into(),
        "app".into(),
        "--libraries".into(),
        law.libraries.to_str().unwrap().into(),
        "--runtime".into(),
        options
            .runtime
            .canonicalize()
            .unwrap()
            .to_str()
            .unwrap()
            .into(),
        "--cc".into(),
        cc.canonicalize().unwrap().to_str().unwrap().into(),
        "--json".into(),
    ];
    let request = |no_resident: &str| {
        let mut request =
            hirsel_native_fixtures::process::tape_request_command(&args, law.dir.path());
        request
            .env("XDG_CACHE_HOME", law.path("cache"))
            .env("XDG_RUNTIME_DIR", law.path("runtime"))
            .env("HIRSEL_NO_RESIDENT", no_resident)
            .env("APPENV_TEST_FIXTURE", "visible");
        request
    };
    let run = || {
        let stdout = PackageLaw::pass(hirsel_native_fixtures::process::tape_request_output(
            request("1"),
        ));
        let result = serde_json::from_str::<serde_json::Value>(&stdout).unwrap()["result"].take();
        assert_eq!(result["tests"][0]["source"], "executed");
        result["tests"][0]["stdout"].as_str().unwrap().to_owned()
    };
    configure("APPENV_TEST_FIXTURE");
    assert_eq!(run(), "visible");
    assert!(
        !law.path("app/.hirsel-core").exists() && law.path("cache/hirsel/store/packs").is_dir()
    );
    configure("HIRSEL_TEST_OTHER");
    assert_eq!(run(), "denied");

    let socket = crate::resident::socket_under(&law.path("runtime"));
    std::os::unix::fs::DirBuilderExt::mode(&mut std::fs::DirBuilder::new(), 0o700)
        .recursive(true)
        .create(socket.parent().unwrap())
        .unwrap();
    let directory = std::fs::File::open(socket.parent().unwrap()).unwrap();
    let listener =
        crate::host::with_socket_path(&directory, Path::new(socket.file_name().unwrap()), |p| {
            std::os::unix::net::UnixListener::bind(p)
        })
        .unwrap();
    let server = std::thread::spawn(move || {
        let (mut client, _) = listener.accept().unwrap();
        let request = crate::resident::read_test_request(&mut client);
        assert_eq!(request["args"][0], "test");
    });
    let (status, stdout, stderr) =
        hirsel_native_fixtures::process::tape_request_output(request("0"));
    assert_eq!(status, Some(2), "{stdout}\n{stderr}");
    assert!(stdout.is_empty(), "{stdout}");
    assert!(
        stderr.contains("the server ended without an answer"),
        "{stderr}"
    );
    server.join().unwrap();
}
