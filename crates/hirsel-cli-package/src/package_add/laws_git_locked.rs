// Git source laws L33, L34, L54 and L67 (packages.md section 12) over the fixture of laws_git.rs,
// included after it.

/// Every hook name githooks(5) of Git 2.43.0 lists.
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

/// Writes an executable script at `path` that creates `sentinel` and exits 1.
fn trap(law: &PackageLaw, path: &str, sentinel: &Path) {
    use std::os::unix::fs::PermissionsExt;
    law.write(
        path,
        format!("#!/bin/sh\n: > '{}'\nexit 1\n", sentinel.display()),
    );
    fs::set_permissions(law.path(path), fs::Permissions::from_mode(0o755)).unwrap();
}

/// L33. bug: a fetch through the `git` program, a checkout that applies `eol=crlf` (30 bytes
/// of `wrap.hirsel` and another root) or `export-ignore` (no `wrap.hirsel`), and one that
/// follows `.gitmodules` to `/evil` or `.lfsconfig` to `/lfs`.
/// oracle: R4 from Git 2.43.0 and W from section 6: the bytes the tree holds, unconverted.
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

/// A fresh, empty package store `name`.
fn empty(law: &PackageLaw, name: &str) {
    let _ = fs::remove_dir_all(law.path(name));
    fs::create_dir(law.path(name)).unwrap();
}

/// L34. bug: a build that resolves a ref, a `--frozen` command that touches the network, a
/// store miss that cannot be refilled from the pinned commit, and a POST that follows a
/// redirect or a base taken from anywhere but the `info/refs` answer.
/// oracle: the request logs written by hand from GIT-7 and GIT-12, X and W from section 6,
/// and the refusal texts of section 9.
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
    // 1. The server is gone, and its address with it.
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
    // 2. One info/refs GET and one fetch of C1, nothing listed.
    locked(&server);
    let only_c1 = [info("alpha.test", "r1"), fetching("alpha.test", "r1", C1)];
    assert_eq!(server.log(), only_c1);

    // 3. A moved tag changes nothing.
    point(&server, "alpha.test/r1", "refs/tags/v1", C2);
    locked(&server);
    assert_eq!(server.log(), only_c1);

    // 4. W without X: X is refilled from the commit through fixture.test/wrap@1's source.
    let x = law.path(&package_entry("s", PACKAGE_X));
    if x.is_dir() {
        fs::remove_dir_all(&x).unwrap();
    } else {
        fs::remove_file(&x).unwrap();
    }
    PackageLaw::pass(server.run(&law, &["check", "app", "--locked"], "s"));
    assert_eq!(stored(&law, "s"), roots(&[PACKAGE_X, PACKAGE_W]));
    assert_eq!(server.log(), only_c1);

    // 5. The server will not send C1.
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
        "fixture.test/wrap@1: fetching git:https://alpha.test/r1#10db31da08f6c22e51d217d4502d215ca1b54582/wrap failed: the server would not send commit 10db31da08f6c22e51d217d4502d215ca1b54582",
    );
    server.with(|served| served.hook = None);
    server.log();

    // 6. --frozen over an empty store touches nothing.
    empty(&law, "s");
    PackageLaw::refuse(
        server.run(&law, &["check", "app", "--frozen"], "s"),
        "fixture.test/wrap@1 sha256:80a83ca8ae0190eecddd2e8c986ee5bf35049e9f947a41480d485b3bafc1e5c5 is not in the package store, and --offline does not fetch (source git:https://alpha.test/r1#10db31da08f6c22e51d217d4502d215ca1b54582/wrap)",
    );
    assert_eq!(server.log(), Vec::<String>::new());

    // 7. info/refs redirects to beta.test: the POST goes to beta.test once.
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

/// L54. bug: a binding whose `rev` was edited and whose `root` was not, answered from a store
/// that holds the old root, so `lock`, `lock --locked` and `check` pass and build the old
/// commit where an empty store refuses; and an update that cannot take the new commit's root.
/// oracle: C1 and C2 from Git 2.43.0, W and W2 from section 6; the refusals are section 9's
/// `fetch mismatch` and `offline, absent` rows written by hand.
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

    // The rev is edited to C2 and the root is left at W. `packages` holds W, `cold` nothing.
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

    // `hirsel update wrap` reads the commit-only row at its rev and takes that commit's root.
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

/// L67. bug: a git binding whose root the toolchain vendors is answered by the vendored copy
/// whatever its rev, so after an edit of `rev` alone `lock` writes the new commit beside the
/// old root (the s3 1.0.9 repin, 77c8449e) where a toolchain without that copy refuses.
/// oracle: section 5 step 3 and GIT-12; the `fetch mismatch` and `offline, absent` refusals of
/// section 9 written by hand, and the commit's root as `hirsel add` bound it from the commit.
#[test]
fn l67_a_vendored_root_answers_only_its_recorded_commit() {
    // L59's pin: a root the toolchain vendors with no commit record for alpha.test.
    const PINNED: &str = "sha256:a20c04d2f98ed6a62712f21fb5d07456e0ac6a7e8ab830ed159c8780796b5a9d";
    let law = PackageLaw::new();
    let server = GitServer::start(&law);
    let tree = Tree::default()
        .file("hirsel.hcfg", "pkg_v1.Workspace(members: [\"media_bits\"])\n")
        .file(
            "media_bits/hirsel.hcfg",
            "pkg_v1.Package(name: \"hirsel.ai/media_bits\", version: \"1.0.0\", min_hirsel: \"0.4.4\", charge: ChargeV1, sources: [(\"media_bits.hirsel\", \"media_bits\")], dependencies: [])\n",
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

    // The binding names the commit and is edited to the vendored root, as a repin that
    // edits `rev` and leaves `root`. `packages` holds the commit's record, `cold` nothing.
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

    // `hirsel update media_bits` binds the commit's own root again.
    let mut command = invocation_command(&law, "app", "update", &["media_bits"]);
    server.route(&mut command);
    PackageLaw::pass(result(command.output().unwrap()));
    assert_eq!(manifest_text(&law, "app"), manifest);
    PackageLaw::pass(server.run(&law, &["lock", "app", "--locked"], "cold"));
}
