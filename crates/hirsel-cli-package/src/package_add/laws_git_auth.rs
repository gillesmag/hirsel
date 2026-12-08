// Operator Git authorization over the same verified TLS fixture as the anonymous Git laws.

const GIT_TOKEN: &str = "fixture-sentinel-git-token";

fn git_auth_config(law: &PackageLaw, repo: &str, basic: bool) -> String {
    use base64::Engine;
    use std::os::unix::fs::PermissionsExt;

    law.write("token", format!("{GIT_TOKEN}\r\n"));
    fs::set_permissions(law.path("token"), fs::Permissions::from_mode(0o600)).unwrap();
    let file = law.path("token");
    let (credential, header) = if basic {
        let encoded = base64::engine::general_purpose::STANDARD.encode(format!("ci:{GIT_TOKEN}"));
        (
            format!("BasicTokenFile(user: \"ci\", file: {file:?})"),
            format!("Basic {encoded}"),
        )
    } else {
        (
            format!("BearerFile({file:?})"),
            format!("Bearer {GIT_TOKEN}"),
        )
    };
    law.write("config/hirsel/config.hcfg", format!(
        "user_v1.Config(routes: [], git_auth: [GitAuth(repository: {repo:?}, credential: {credential})])"
    ));
    header
}

fn git_auth_command(law: &PackageLaw, server: &GitServer, mut command: Command) -> Command {
    server.route(&mut command);
    command.env("XDG_CONFIG_HOME", law.path("config"));
    command
}

fn git_auth_add(
    law: &PackageLaw,
    server: &GitServer,
    dir: &str,
    args: &[&str],
) -> (Option<i32>, String, String) {
    PackageLaw::output(git_auth_command(law, server, add(law, dir, args)))
}

fn git_auth_clean(bytes: &[u8], header: &str) {
    for text in [GIT_TOKEN, header, header.split_once(' ').unwrap().1] {
        assert!(
            !bytes
                .windows(text.len())
                .any(|part| part == text.as_bytes()),
            "credential escaped the transport"
        );
    }
}

fn git_auth_scan(path: &Path, header: &str) {
    if path.is_dir() {
        for file in fs::read_dir(path).unwrap() {
            git_auth_scan(&file.unwrap().path(), header);
        }
    } else {
        git_auth_clean(&fs::read(path).unwrap(), header);
    }
}

#[test]
fn git_auth_exact_binding_is_shared_by_add_update_and_locked_fetch() {
    for basic in [false, true] {
        let law = PackageLaw::new();
        let server = GitServer::start(&law);
        let header = git_auth_config(&law, "https://ALPHA.test:443/r1.git", basic);
        for repo in ["r1.git", "r1"] {
            server.serve(&format!("alpha.test/{repo}"), Repo::r1());
        }
        let seen = Arc::new(Mutex::new(Vec::new()));
        server.hook({
            let header = header.clone();
            let seen = Arc::clone(&seen);
            move |req| {
                seen.lock()
                    .unwrap()
                    .push((req.path.clone(), req.authorization.is_some()));
                (req.path.starts_with("/r1.git/") && req.authorization.as_deref() != Some(&header))
                    .then(|| Reply::Status(401, Vec::new()))
            }
        });
        app_at(&law, "app");
        let (status, out, err) = git_auth_add(
            &law,
            &server,
            "app",
            &["git+https://alpha.test/r1.git?dir=wrap#v1", "--json"],
        );
        assert_eq!(status, Some(0), "{out}\n{err}");
        git_auth_clean(out.as_bytes(), &header);
        git_auth_clean(err.as_bytes(), &header);
        let receipt: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert_eq!(receipt["result"]["evidence"]["root"], PACKAGE_W);
        assert_eq!(
            server.log(),
            [
                info("alpha.test", "r1.git"),
                listing("alpha.test", "r1.git", &["refs/tags/v1", "refs/heads/v1"]),
                fetching("alpha.test", "r1.git", C1),
            ]
        );
        let check = |store, mode| {
            let command = law.command(&["check", "app", mode], store);
            PackageLaw::output(git_auth_command(&law, &server, command))
        };
        empty(&law, "cold");
        PackageLaw::pass(check("cold", "--locked"));
        assert_eq!(
            server.log(),
            [
                info("alpha.test", "r1.git"),
                fetching("alpha.test", "r1.git", C1)
            ]
        );
        assert!(seen.lock().unwrap().drain(..).all(|(_, auth)| auth));
        let update = invocation_command(&law, "app", "update", &["wrap", "--json"]);
        let (status, out, err) = PackageLaw::output(git_auth_command(&law, &server, update));
        assert_eq!(status, Some(0), "{out}\n{err}");
        git_auth_clean(out.as_bytes(), &header);
        git_auth_clean(err.as_bytes(), &header);
        assert!(!server.log().is_empty());
        assert!(seen.lock().unwrap().drain(..).all(|(_, auth)| auth));
        fs::remove_file(law.path("token")).unwrap();
        PackageLaw::pass(check("cold", "--frozen"));
        PackageLaw::pass(check("cold", "--locked"));
        assert!(server.log().is_empty());
        empty(&law, "offline");
        let (status, _, err) = check("offline", "--frozen");
        assert_eq!(status, Some(2), "{err}");
        assert!(err.contains("--offline does not fetch"), "{err}");
        assert!(server.log().is_empty());
        for (dir, url) in [
            ("sibling", "git+https://alpha.test/r1?dir=wrap#v1"),
            ("port", "git+https://alpha.test:444/r1.git?dir=wrap#v1"),
        ] {
            app_at(&law, dir);
            let _ = git_auth_add(&law, &server, dir, &[url]);
            let requests = std::mem::take(&mut *seen.lock().unwrap());
            assert!(!requests.is_empty());
            assert!(requests.iter().all(|(_, auth)| !auth));
        }
        git_auth_scan(&law.path("app"), &header);
        git_auth_scan(&law.path("packages"), &header);
        git_auth_scan(&law.path("cold"), &header);
    }
}

#[test]
fn git_auth_redirects_refuse_without_forwarding_or_upgrading() {
    let law = PackageLaw::new();
    let server = GitServer::start(&law);
    server.serve("alpha.test/r1", Repo::r1());
    let header = git_auth_config(&law, "https://alpha.test/r1", true);
    app_at(&law, "app");
    let target = "git+https://alpha.test/r1?dir=wrap#v1";
    for command in [None, Some("ls-refs"), Some("fetch")] {
        server.hook(move |req| {
            (req.command.as_deref() == command).then(|| Reply::Status(307, vec![
                ("Location", format!("https://alpha.test/sibling/info/refs?service=git-upload-pack&echo={GIT_TOKEN}"))
            ]))
        });
        let (status, out, err) = git_auth_add(&law, &server, "app", &[target]);
        assert_eq!(status, Some(2), "{err}");
        assert!(
            err.contains("authenticated Git requests do not follow redirects"),
            "{err}"
        );
        git_auth_clean(out.as_bytes(), &header);
        git_auth_clean(err.as_bytes(), &header);
        assert_eq!(
            server.log().len(),
            match command {
                None => 1,
                Some("ls-refs") => 2,
                _ => 3,
            }
        );
    }
    server.hook(|req| {
        assert!(req.authorization.is_none());
        (req.path == "/anonymous/info/refs").then(|| {
            Reply::Status(
                302,
                vec![(
                    "Location",
                    "https://alpha.test/r1/info/refs?service=git-upload-pack".into(),
                )],
            )
        })
    });
    fs::remove_file(law.path("token")).unwrap();
    PackageLaw::pass(git_auth_add(
        &law,
        &server,
        "app",
        &["git+https://alpha.test/anonymous?dir=wrap#v1"],
    ));
    assert_eq!(
        server.log(),
        [
            info("alpha.test", "anonymous"),
            info("alpha.test", "r1"),
            listing("alpha.test", "r1", &["refs/tags/v1", "refs/heads/v1"]),
            fetching("alpha.test", "r1", C1)
        ]
    );
}

#[test]
fn git_auth_nested_git_requires_an_explicit_workspace_binding() {
    let law = PackageLaw::new();
    let server = GitServer::start(&law);
    let (private, rev) = rj_repo();
    server.serve("alpha.test/rj", private);
    let wrapped = nested_wrap(&server, "alpha.test/wrapped", &rev, PACKAGE_X);
    let header = git_auth_config(&law, "https://alpha.test/rj", false);
    server.hook(move |req| {
        if req.path.starts_with("/rj/") {
            return (req.authorization.as_deref() != Some(&header))
                .then(|| Reply::Status(401, Vec::new()));
        }
        assert!(req.authorization.is_none());
        None
    });
    let target = format!("git+https://alpha.test/wrapped?dir=wrap#{wrapped}");
    app_at(&law, "unbound");
    let (status, _, err) = git_auth_add(&law, &server, "unbound", &[&target]);
    assert_eq!(status, Some(2), "{err}");
    assert!(err.contains("no Git credential was sent"), "{err}");
    assert!(stored(&law, "packages").is_empty());
    assert_eq!(
        server.log(),
        [
            info("alpha.test", "wrapped"),
            fetching("alpha.test", "wrapped", &wrapped),
            info("alpha.test", "rj")
        ]
    );
    law.app("bound", &format!(
        "dependencies: [(\"json\", Published(package: \"fixture.test/json\", major: 1, root: \"{PACKAGE_X}\", locator: Git(url: \"https://alpha.test/rj\", rev: \"{rev}\"), authority: []))],"
    ));
    PackageLaw::pass(git_auth_add(&law, &server, "bound", &[&target]));
    assert_eq!(
        server.log(),
        [
            info("alpha.test", "wrapped"),
            fetching("alpha.test", "wrapped", &wrapped),
            info("alpha.test", "rj"),
            fetching("alpha.test", "rj", &rev)
        ]
    );
}

#[test]
fn git_auth_redacts_echoes_and_keeps_content_verification() {
    let law = PackageLaw::new();
    let server = GitServer::start(&law);
    server.serve("alpha.test/r1", Repo::r1());
    let header = git_auth_config(&law, "https://alpha.test/r1", true);
    app_at(&law, "app");
    let target = "git+https://alpha.test/r1?dir=wrap#v1";
    for where_echo in ["status", "pkt-line", "sideband", "symref"] {
        server.hook({
            let header = header.clone();
            move |req| {
                let echo = format!("{GIT_TOKEN} {header}");
                match (where_echo, req.command.as_deref()) {
                    ("status", None) => Some(Reply::Raw(Box::new(move |tls| {
                        let _ = write!(tls, "HTTP/1.1 401 {echo}\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{echo}", echo.len());
                    }))),
                    ("pkt-line", Some("ls-refs")) => {
                        let mut out = Vec::new();
                        pkt(&mut out, format!("ERR {echo}\n").as_bytes());
                        Some(Reply::Ok("application/x-git-upload-pack-result", out))
                    }
                    ("sideband", Some("fetch")) => {
                        let mut out = Vec::new();
                        pkt(&mut out, b"packfile\n");
                        pkt(&mut out, format!("\x03{echo}\n").as_bytes());
                        Some(Reply::Ok("application/x-git-upload-pack-result", out))
                    }
                    ("symref", Some("ls-refs")) => {
                        let mut out = Vec::new();
                        pkt(&mut out, format!("{C1} HEAD symref-target:refs/heads/{}\n", header.split_once(' ').unwrap().1).as_bytes());
                        Some(Reply::Ok("application/x-git-upload-pack-result", out))
                    }
                    _ => None,
                }
            }
        });
        let target = if where_echo == "symref" {
            "git+https://alpha.test/r1?dir=wrap"
        } else {
            target
        };
        let (status, out, err) = git_auth_add(&law, &server, "app", &[target, "--json"]);
        assert_eq!(status, Some(2), "{out}\n{err}");
        git_auth_clean(out.as_bytes(), &header);
        git_auth_clean(err.as_bytes(), &header);
        assert!(stored(&law, "packages").is_empty());
    }
    server.hook(|_| None);
    let (repo, rev) = built(r1_tree().file("wrap/hirsel.hcfg", format!("{GIT_TOKEN}\n")));
    server.serve("alpha.test/r1", repo);
    let bad = format!("git+https://alpha.test/r1?dir=wrap#{rev}");
    let (status, out, err) = git_auth_add(&law, &server, "app", &[&bad, "--json"]);
    assert_eq!(status, Some(2), "{out}\n{err}");
    git_auth_clean(out.as_bytes(), &header);
    git_auth_clean(err.as_bytes(), &header);
    let manifest = WRAP_MANIFEST.replace(
        "Path(package: \"fixture.test/json\", major: 1, path: \"../json\", authority: [])",
        &format!("Published(package: \"fixture.test/json\", major: 1, root: \"{PACKAGE_X}\", locator: Git(url: \"https://alpha.test/{GIT_TOKEN}\", rev: \"{C1}\"), authority: [])"),
    );
    let (repo, rev) = built(r1_tree().file("wrap/hirsel.hcfg", manifest));
    server.serve("alpha.test/r1", repo);
    server.log();
    let target_with_echo = format!("git+https://alpha.test/r1?dir=wrap#{rev}");
    let (status, out, err) = git_auth_add(&law, &server, "app", &[&target_with_echo, "--json"]);
    assert_eq!(status, Some(2), "{out}\n{err}");
    git_auth_clean(out.as_bytes(), &header);
    git_auth_clean(err.as_bytes(), &header);
    assert_eq!(
        server.log(),
        [info("alpha.test", "r1"), fetching("alpha.test", "r1", &rev)]
    );
    server.serve("alpha.test/r1", Repo::r1());
    law.write(
        "untrusted.pem",
        include_bytes!("../../../hirsel-core-rt/testdata/tls/github-ca.pem"),
    );
    server.log();
    let mut command = git_auth_command(&law, &server, add(&law, "app", &[target]));
    command.env("SSL_CERT_FILE", law.path("untrusted.pem"));
    let (status, _, err) = PackageLaw::output(command);
    assert_eq!(status, Some(2), "{err}");
    assert!(err.contains("authenticated HTTPS request failed"), "{err}");
    assert!(server.log().is_empty());
    let (status, out, err) = git_auth_add(
        &law,
        &server,
        "app",
        &[target, "--root", PACKAGE_W2, "--json"],
    );
    assert_eq!(status, Some(2), "{out}\n{err}");
    assert!(out.contains("fetched root differs from --root"), "{out}");
    git_auth_clean(out.as_bytes(), &header);
    git_auth_clean(err.as_bytes(), &header);
    assert!(stored(&law, "packages").is_empty());
    assert!(!law.path("app/hirsel.lock").exists());
    PackageLaw::pass(git_auth_add(&law, &server, "app", &[target]));
    empty(&law, "wrong-commit");
    let pack = pack_of(&r1_objects(), &r1_objects().reachable(C2), Packing::Whole);
    server.hook(fetch_answers(pack));
    let command = law.command(&["check", "app", "--locked"], "wrong-commit");
    let (status, _, err) = PackageLaw::output(git_auth_command(&law, &server, command));
    assert_eq!(status, Some(2), "{err}");
    assert!(stored(&law, "wrong-commit").is_empty());
}
