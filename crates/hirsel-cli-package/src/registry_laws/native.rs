//! Installed-package and resident request laws against the registry fixture.
use super::*;
use hirsel_core_driver::test_fixtures::native_options;
use hirsel_native_fixtures::process::{self, start_resident, stop_resident};

fn cached_path(path: &Path, root: Root) -> PathBuf {
    let name = hex(&root.0);
    path.join(&name[..2]).join(&name[2..])
}

pub(super) fn builds(
    server: &Server,
    dir: &Path,
    target: Root,
    child: Root,
    target_c: &[u8],
    child_c: &[u8],
) {
    let project = dir.join("app");
    let store = dir.join("packages");
    let empty = dir.join("empty");
    let config = dir.join("config");
    fs::create_dir_all(config.join("hirsel")).unwrap();
    fs::write(
        config.join("hirsel/config.hcfg"),
        routes(
            &(route_row("*", "default.test", false, 3)
                + &route_row("fixture.test/*", BETA, false, 3)
                + &route_row("fixture.test/tenant/*", ALPHA, true, 3)),
        ),
    )
    .unwrap();
    fs::create_dir(&project).unwrap();
    fs::write(
        project.join("hirsel.hcfg"),
        format!(
            r#"pkg_v1.Package(
    name: "local/app",
    version: "1.0.0",
    min_hirsel: "0.4.4",
    charge: ChargeV1,
    sources: [("main.hirsel", "main")],
    dependencies: [
        ("wrap", Published(
            package: {TARGET:?},
            major: 1,
            root: "{target}",
            locator: Registry("https://alpha.test"),
            authority: [],
        )),
    ],
)
"#
        ),
    )
    .unwrap();
    fs::write(
        project.join("main.hirsel"),
        "pub fn main() -> Result[(), Exit] { Ok(()) }\n",
    )
    .unwrap();
    let libraries = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../core")
        .canonicalize()
        .unwrap();
    let runtime_archive = native_options(
        hirsel_compiler_id::IDENTITY,
        hirsel_core_driver::Backend::Cranelift,
        dir,
    )
    .runtime
    .canonicalize()
    .unwrap();
    let runtime = tempfile::Builder::new()
        .prefix("registry-")
        .tempdir_in("/tmp")
        .unwrap();
    let environment = |cmd: &mut std::process::Command| {
        server.route(cmd, dir);
        cmd.env("XDG_CONFIG_HOME", &config)
            .env("XDG_CACHE_HOME", dir.join("cache"))
            .env("XDG_RUNTIME_DIR", runtime.path());
    };
    let run_with = |args: &[&str], packages: &Path, no_resident: &str| {
        let mut args = args.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        args.extend(["--package-store".into(), packages.display().to_string()]);
        if args[0] == "build" {
            for (flag, path) in [
                ("--libraries", libraries.clone()),
                ("--runtime", runtime_archive.clone()),
                ("--store", dir.join("compiler-store")),
                ("--code-store", dir.join("code-store")),
            ] {
                args.extend([flag.into(), path.display().to_string()]);
            }
        }
        let mut cmd =
            process::request_command_at(&hirsel_native_fixtures::process::harness(), &args, dir);
        environment(&mut cmd);
        cmd.env("HIRSEL_NO_RESIDENT", no_resident);
        cmd.env("HIRSEL_TRACE_REQUEST_PHASES", "1");
        process::tape_request_output(cmd)
    };
    let run = |args: &[&str], packages: &Path| run_with(args, packages, "1");
    let first = compress(target_c, 1, false);
    let second = compress(target_c, 9, true);
    assert_ne!(first, second);
    assert_eq!(
        Library::read_frame(first.as_slice(), Some(first.len() as u64))
            .unwrap()
            .0,
        target
    );
    assert_eq!(
        Library::read_frame(second.as_slice(), None).unwrap().0,
        target
    );
    let parent_path = frame_path(target);
    let child_path = frame_path(child);
    server.take();
    serve_target_release(server, target);
    let (row, intent) = signed_takedown(
        ALPHA,
        "fixture.test/tenant",
        target.0,
        json!(null),
        "removed",
        3,
    );
    let rows = [serde_json::to_vec(&row).unwrap()];
    server.serve(
        ALPHA,
        &format!("/e/{}", hex(&Sha256::digest(&intent))),
        intent,
    );
    server.serve(
        ALPHA,
        "/status/checkpoint",
        note(ALPHA, Log::Status, 1, merkle(&rows), None),
    );
    server.serve(ALPHA, "/status/tile/entries/000.p/1", bundle(&rows));
    server.serve(ALPHA, &parent_path, first.clone());
    let (status, _, error) = run(&["fetch", "app"], &empty);
    assert_eq!(status, Some(2), "{error}");
    assert!(error.contains("taken down"), "{error}");
    assert!(!cached_path(&empty, target).exists());
    assert!(!server.take().0.contains(&format!("{ALPHA}{parent_path}")));
    server.serve(
        ALPHA,
        "/status/checkpoint",
        note(ALPHA, Log::Status, 0, merkle(&[]), None),
    );
    server.redirect(
        ALPHA,
        &parent_path,
        format!("https://beta.test{parent_path}"),
    );
    server.serve(BETA, &parent_path, second.clone());
    let (status, _, error) = run(&["fetch", "app"], &store);
    assert_eq!(status, Some(2), "{error}");
    assert!(error.contains("HTTP 302"), "{error}");
    assert_eq!(
        server.take().0,
        [
            format!("{ALPHA}/status/checkpoint"),
            format!("{ALPHA}{parent_path}")
        ]
    );
    assert!(!project.join("hirsel.lock").exists());

    server.serve(ALPHA, &parent_path, first);
    server.serve(ALPHA, &child_path, compress(child_c, 3, true));
    let (status, _, error) = run(&["fetch", "app"], &store);
    assert_eq!(status, Some(0), "{error}");
    let (requests, connections) = server.take();
    assert_eq!(
        requests,
        [
            format!("{ALPHA}/status/checkpoint"),
            format!("{ALPHA}{parent_path}"),
            format!("{ALPHA}{child_path}")
        ]
    );
    assert_eq!(
        connections, 1,
        "exact children reuse the carrier connection"
    );
    assert_eq!(fs::read(cached_path(&store, target)).unwrap(), target_c);
    assert_eq!(fs::read(cached_path(&store, child)).unwrap(), child_c);
    let lock = fs::read_to_string(project.join("hirsel.lock")).unwrap();
    assert!(
        lock.contains("source: Registry(\"https://alpha.test\")"),
        "{lock}"
    );
    assert!(
        lock.contains(&format!("source: Via(\"{TARGET}@1\")")),
        "{lock}"
    );
    fs::remove_file(cached_path(&store, child)).unwrap();
    let (status, _, error) = run(&["fetch", "app", "--locked"], &store);
    assert_eq!(status, Some(0), "{error}");
    assert_eq!(
        server.take().0,
        [
            format!("{ALPHA}/status/checkpoint"),
            format!("{ALPHA}{child_path}")
        ]
    );

    let frozen = |resident: bool| {
        let output = if resident {
            "resident-output"
        } else {
            "oneshot-output"
        };
        for (cache, code) in [(&store, 0), (&empty, 2)] {
            let (status, _, error) = run_with(
                &["build", "app", "--frozen", "-o", output],
                cache,
                if resident { "0" } else { "1" },
            );
            assert_eq!(status, Some(code), "{error}");
            assert_eq!(error.contains("hirsel-request-phases"), resident, "{error}");
            if code != 0 {
                assert!(error.contains("--offline does not fetch"), "{error}");
            }
            assert_eq!(
                server.take(),
                (Vec::new(), 0),
                "frozen build touched registry transport"
            );
        }
    };
    frozen(false);
    let child = start_resident(runtime.path(), dir, environment);
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| frozen(true)));
    stop_resident(runtime.path(), dir, child);
    if let Err(panic) = result {
        std::panic::resume_unwind(panic);
    }
}
