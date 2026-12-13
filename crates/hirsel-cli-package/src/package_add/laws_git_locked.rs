const HOOKS: [&str; 28] = [
    "applypatch-msg",
    "pre-applypatch",
    "post-applypatch",
    "pre-commit",
    "pre-merge-commit",
    "prepare-commit-msg",
    "commit-msg",
    "post-commit",
    "pre-rebase",
    "post-checkout",
    "post-merge",
    "pre-push",
    "pre-receive",
    "update",
    "proc-receive",
    "post-receive",
    "post-update",
    "reference-transaction",
    "push-to-checkout",
    "pre-auto-gc",
    "post-rewrite",
    "sendemail-validate",
    "fsmonitor-watchman",
    "p4-changelist",
    "p4-prepare-changelist",
    "p4-post-changelist",
    "p4-pre-submit",
    "post-index-change",
];

fn trap(law: &PackageLaw, path: &str, sentinel: &Path) {
    use std::os::unix::fs::PermissionsExt;
    law.write(
        path,
        format!("#!/bin/sh\n: > '{}'\nexit 1\n", sentinel.display()),
    );
    fs::set_permissions(law.path(path), fs::Permissions::from_mode(0o755)).unwrap();
}

#[test]
fn l33_nothing_in_the_repository_runs() {
    let law = PackageLaw::new();
    let server = GitServer::start(&law);
    server.serve("alpha.test/r4", r4());
    let sentinel = law.path("SENTINEL");
    trap(&law, "bin/git", &sentinel);
    trap(&law, "trap/sentinel", &sentinel);
    for hook in HOOKS {
        trap(&law, &format!("trap/hooks/{hook}"), &sentinel);
    }
    let program = law.path("trap/sentinel");
    law.write(
        "gitconfig",
        format!(
            "[filter \"sentinel\"]\n\tsmudge = {p}\n\tclean = {p}\n\tprocess = {p}\n\trequired = true\n[core]\n\thooksPath = {h}\n",
            p = program.display(),
            h = law.path("trap/hooks").display()
        ),
    );
    app_at(&law, "app");
    let mut command = add(&law, "app", &["git+https://alpha.test/r4?dir=wrap#v1"]);
    server.route(&mut command);
    let path = std::env::var_os("PATH").unwrap_or_default();
    let mut paths = vec![law.path("bin")];
    paths.extend(std::env::split_paths(&path));
    command
        .env("PATH", std::env::join_paths(paths).unwrap())
        .env("GIT_CONFIG_GLOBAL", law.path("gitconfig"));
    PackageLaw::pass(result(command.output().unwrap()));
    let binding = wrap_binding("https://alpha.test/r4", R4, PACKAGE_W, Some("refs/tags/v1"));
    assert!(
        holds(&manifest_text(&law, "app"), &binding),
        "{}",
        manifest_text(&law, "app")
    );
    assert!(!sentinel.exists());
    let log = server.log();
    assert!(
        log.iter()
            .all(|entry| !entry.contains("/evil") && !entry.contains("/lfs")),
        "{log:?}"
    );
}

fn empty(law: &PackageLaw, name: &str) {
    let _ = fs::remove_dir_all(law.path(name));
    fs::create_dir(law.path(name)).unwrap();
}

#[test]
fn l34_locked_builds_use_the_commit() {
    let law = PackageLaw::new();
    let source = format!("git:https://alpha.test/r1#{C1}/wrap");
    {
        let server = GitServer::start(&law);
        server.serve("alpha.test/r1", Repo::r1());
        app_at(&law, "app");
        PackageLaw::pass(server.add(&law, "app", &["git+https://alpha.test/r1?dir=wrap#v1"]));
    }
    let dead = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let mut command = law.command(&["build", "app", "--frozen"], "packages");
    command
        .env(
            "ALL_PROXY",
            format!("http://{}", dead.local_addr().unwrap()),
        )
        .env("NO_PROXY", "")
        .env_remove("no_proxy");
    drop(dead);
    PackageLaw::pass(PackageLaw::output(command));

    let server = GitServer::start(&law);
    server.serve("alpha.test/r1", Repo::r1());
    let locked = |server: &GitServer| {
        empty(&law, "s");
        PackageLaw::pass(server.run(&law, &["check", "app", "--locked"], "s"));
        assert_eq!(stored(&law, "s"), roots(&[PACKAGE_X, PACKAGE_W]));
    };
    locked(&server);
    let only_c1 = [info("alpha.test", "r1"), fetching("alpha.test", "r1", C1)];
    assert_eq!(server.log(), only_c1);

    point(&server, "alpha.test/r1", "refs/tags/v1", C2);
    locked(&server);
    assert_eq!(server.log(), only_c1);

    let x = law.path(&package_entry("s", PACKAGE_X));
    if x.is_dir() {
        fs::remove_dir_all(&x).unwrap();
    } else {
        fs::remove_file(&x).unwrap();
    }
    PackageLaw::pass(server.run(&law, &["check", "app", "--locked"], "s"));
    assert_eq!(stored(&law, "s"), roots(&[PACKAGE_X, PACKAGE_W]));
    assert_eq!(server.log(), only_c1);

    server.hook(|request| {
        (request.command.as_deref() == Some("fetch")).then(|| {
            let mut out = Vec::new();
            pkt(
                &mut out,
                format!("ERR upload-pack: not our ref {C1}").as_bytes(),
            );
            Reply::Ok("application/x-git-upload-pack-result", out)
        })
    });
    empty(&law, "s");
    PackageLaw::refuse(
        server.run(&law, &["check", "app", "--locked"], "s"),
        "fixture.test/wrap@1: fetching git:https://alpha.test/r1#f66e1d462e989a62d14fb9683a52f923105d86a6/wrap failed: the server would not send commit f66e1d462e989a62d14fb9683a52f923105d86a6",
    );
    server.with(|served| served.hook = None);
    server.log();

    empty(&law, "s");
    PackageLaw::refuse(
        server.run(&law, &["check", "app", "--frozen"], "s"),
        "fixture.test/wrap@1 sha256:35f96cf9d1a2c255f014d268fe823e2df1f845362b459a46b7a6098e6e848fb3 is not in the package store, and --offline does not fetch (source git:https://alpha.test/r1#f66e1d462e989a62d14fb9683a52f923105d86a6/wrap)",
    );
    assert_eq!(server.log(), Vec::<String>::new());

    server.serve("beta.test/r1", Repo::r1());
    let redirect = |target: &'static str, post: bool| {
        move |request: &Request| {
            let location = || vec![("Location", target.to_owned())];
            if request.host == "alpha.test" && request.method == "GET" {
                return Some(Reply::Status(302, location()));
            }
            (post && request.host == "beta.test" && request.method == "POST").then(|| {
                Reply::Status(
                    302,
                    vec![(
                        "Location",
                        "https://alpha.test/r1/git-upload-pack".to_owned(),
                    )],
                )
            })
        }
    };
    server.hook(redirect(
        "https://beta.test/r1/info/refs?service=git-upload-pack",
        false,
    ));
    locked(&server);
    assert_eq!(
        server.log(),
        [
            info("alpha.test", "r1"),
            info("beta.test", "r1"),
            fetching("beta.test", "r1", C1)
        ]
    );
    server.hook(redirect(
        "https://beta.test/r1/info/refs?service=git-upload-pack",
        true,
    ));
    empty(&law, "s");
    PackageLaw::refuse(
        server.run(&law, &["check", "app", "--locked"], "s"),
        &format!("fixture.test/wrap@1: fetching {source} failed: the server answered 302"),
    );
    server.hook(redirect(
        "http://beta.test/r1/info/refs?service=git-upload-pack",
        false,
    ));
    empty(&law, "s");
    PackageLaw::refuse(
        server.run(&law, &["check", "app", "--locked"], "s"),
        &format!(
            "fixture.test/wrap@1: fetching {source} failed: redirected to http://beta.test/r1/info/refs?service=git-upload-pack, which is not https"
        ),
    );
}

#[test]
fn l54_warm_and_cold_stores_agree() {
    let law = PackageLaw::new();
    let server = GitServer::start(&law);
    server.serve("alpha.test/r1", Repo::r1());
    app_at(&law, "app");
    PackageLaw::pass(server.add(
        &law,
        "app",
        &[&format!("git+https://alpha.test/r1?dir=wrap#{C1}")],
    ));
    let bound = wrap_binding("https://alpha.test/r1", C1, PACKAGE_W, None);
    assert!(
        holds(&manifest_text(&law, "app"), &bound),
        "{}",
        manifest_text(&law, "app")
    );

    let edited = manifest_text(&law, "app").replace(C1, C2);
    law.write("app/hirsel.hcfg", &edited);
    let lock = fs::read(law.path("app/hirsel.lock")).unwrap();
    let source = format!("git:https://alpha.test/r1#{C2}/wrap");
    for store in ["packages", "cold"] {
        if store == "cold" {
            empty(&law, store);
        }
        for arguments in [
            &["lock", "app"][..],
            &["lock", "app", "--locked"],
            &["check", "app"],
        ] {
            PackageLaw::refuse(
                server.run(&law, arguments, store),
                &format!(
                    "fixture.test/wrap@1: {source} holds {PACKAGE_W2}, but the binding pins {PACKAGE_W}"
                ),
            );
        }
        PackageLaw::refuse(
            server.run(&law, &["check", "app", "--frozen"], store),
            &format!(
                "fixture.test/wrap@1 {PACKAGE_W} is not in the package store, and --offline does not fetch (source {source})"
            ),
        );
    }
    assert_eq!(manifest_text(&law, "app"), edited);
    assert_eq!(fs::read(law.path("app/hirsel.lock")).unwrap(), lock);

    let mut command = invocation_command(&law, "app", "update", &["wrap"]);
    server.route(&mut command);
    PackageLaw::pass(result(command.output().unwrap()));
    let rebound = wrap_binding("https://alpha.test/r1", C2, PACKAGE_W2, None);
    assert!(
        holds(&manifest_text(&law, "app"), &rebound),
        "{}",
        manifest_text(&law, "app")
    );
    PackageLaw::pass(server.run(&law, &["check", "app", "--frozen"], "packages"));
    PackageLaw::pass(server.run(&law, &["check", "app", "--locked"], "cold"));
}

#[test]
fn l67_a_vendored_root_answers_only_its_recorded_commit() {
    const PINNED: &str = "sha256:80e490edef8c96916afe77b20073e8ab8834179a2c3bacecd9830d52ffd6b5a8";
    let law = PackageLaw::new();
    let server = GitServer::start(&law);
    let tree = Tree::default()
        .file("hirsel.hcfg", "pkg_v1.Workspace(members: [\"media_bits\"])\n")
        .file(
            "media_bits/hirsel.hcfg",
            "pkg_v1.Package(name: \"hirsel.ai/media_bits\", version: \"1.0.0\", min_hirsel: \"0.6.0\", charge: ChargeV1, sources: [(\"media_bits.hirsel\", \"media_bits\")], dependencies: [])\n",
        )
        .file("media_bits/media_bits.hirsel", WRAP_V1);
    let mut objects = Objects::default();
    let commit = objects.commit(&tree, None, 1_700_000_000, "v1");
    server.serve("alpha.test/media_bits", Repo::at(objects, &commit));
    app_at(&law, "app");
    PackageLaw::pass(server.add(
        &law,
        "app",
        &[&format!(
            "git+https://alpha.test/media_bits?dir=media_bits#{commit}"
        )],
    ));
    let manifest = manifest_text(&law, "app");
    let at = manifest.find("root: \"").expect("the binding's root") + 7;
    let fetched = manifest[at..at + 71].to_owned();
    assert_ne!(fetched, PINNED);

    law.write("app/hirsel.hcfg", manifest.replace(&fetched, PINNED));
    let lock = fs::read(law.path("app/hirsel.lock")).unwrap();
    let source = format!("git:https://alpha.test/media_bits#{commit}/media_bits");
    for store in ["packages", "cold"] {
        if store == "cold" {
            empty(&law, store);
        }
        PackageLaw::refuse(
            server.run(&law, &["lock", "app"], store),
            &format!(
                "hirsel.ai/media_bits@1: {source} holds {fetched}, but the binding pins {PINNED}"
            ),
        );
        PackageLaw::refuse(
            server.run(&law, &["lock", "app", "--offline"], store),
            &format!(
                "hirsel.ai/media_bits@1 {PINNED} is not in the package store, and --offline does not fetch (source {source})"
            ),
        );
    }
    assert_eq!(fs::read(law.path("app/hirsel.lock")).unwrap(), lock);

    let mut command = invocation_command(&law, "app", "update", &["media_bits"]);
    server.route(&mut command);
    PackageLaw::pass(result(command.output().unwrap()));
    assert_eq!(manifest_text(&law, "app"), manifest);
    PackageLaw::pass(server.run(&law, &["lock", "app", "--locked"], "cold"));
}
