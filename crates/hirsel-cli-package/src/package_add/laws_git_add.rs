const L23_BINDING: &str = "(\"wrap\", Published(package: \"fixture.test/wrap\", major: 1, root: \"sha256:35f96cf9d1a2c255f014d268fe823e2df1f845362b459a46b7a6098e6e848fb3\", locator: Git(url: \"https://github.com/o/r\", rev: \"f66e1d462e989a62d14fb9683a52f923105d86a6\", reference: Some(\"refs/tags/v1\"), dir: Some(\"wrap\")), authority: []))";

fn point(server: &GitServer, key: &str, name: &str, commit: &str) {
    server.with(|served| {
        served
            .repos
            .get_mut(key)
            .unwrap()
            .refs
            .insert(name.into(), commit.into())
    });
}

#[test]
fn l23_github_reference_is_a_commit() {
    let law = PackageLaw::new();
    let server = GitServer::start(&law);
    let mut repo = Repo::r1();
    repo.refs.insert("refs/tags/v10".into(), C2.into());
    server.serve("github.com/o/r", repo);

    app_at(&law, "app");
    PackageLaw::pass(server.add(&law, "app", &["github:o/r/wrap@v1"]));
    assert!(
        holds(&manifest_text(&law, "app"), L23_BINDING),
        "{}",
        manifest_text(&law, "app")
    );
    assert_eq!(
        server.log(),
        [
            info("github.com", "o/r"),
            listing("github.com", "o/r", &["refs/tags/v1", "refs/heads/v1"]),
            fetching("github.com", "o/r", C1),
        ]
    );

    app_at(&law, "head");
    let stdout = PackageLaw::pass(server.add(&law, "head", &["github:o/r/wrap"]));
    let head = L23_BINDING.replace("refs/tags/v1", "refs/heads/main");
    assert!(
        holds(&manifest_text(&law, "head"), &head),
        "{}",
        manifest_text(&law, "head")
    );
    assert!(
        stdout.contains(&format!(
            "HEAD of https://github.com/o/r is refs/heads/main at {C1}"
        )),
        "{stdout}"
    );
    assert_eq!(server.log()[1], listing("github.com", "o/r", &["HEAD"]));

    app_at(&law, "pinned");
    PackageLaw::pass(server.add(&law, "pinned", &[&format!("github:o/r/wrap@{C1}")]));
    let pinned = L23_BINDING.replace("Some(\"refs/tags/v1\")", "None");
    assert!(
        holds(&manifest_text(&law, "pinned"), &pinned),
        "{}",
        manifest_text(&law, "pinned")
    );
    assert_eq!(
        server.log(),
        [info("github.com", "o/r"), fetching("github.com", "o/r", C1)]
    );
}

#[test]
fn every_source_form_parses_and_a_refusal_lists_them() {
    use crate::package_add::options::Source;
    type Form = (&'static str, fn(&Source) -> bool);
    let forms: [Form; 10] = [
        ("https://HOST/PATH", |s| matches!(s, Source::Url(_))),
        ("git+https://HOST/PATH[?dir=DIR][#REF]", |s| {
            matches!(s, Source::Git(_))
        }),
        ("github:OWNER/REPO[/DIR][@REF]", |s| {
            matches!(s, Source::Git(_))
        }),
        ("git+file:///PATH[?dir=DIR]#COMMIT", |s| {
            matches!(s, Source::Git(_))
        }),
        ("PATH@COMMIT", |s| matches!(s, Source::Git(_))),
        ("FILE.hpkg", |s| matches!(s, Source::Archive(_))),
        ("sha256:HEX", |s| matches!(s, Source::Store(_))),
        ("NAME@MAJOR", |s| matches!(s, Source::Toolchain(_))),
        ("SCOPE/NAME[@MAJOR|@VERSION]", |s| {
            matches!(s, Source::Registry(_))
        }),
        ("MEMBER_DIR", |s| matches!(s, Source::Member(_))),
    ];
    let table = hirsel_cli_args::ADD_SOURCES;
    let rows: Vec<(&str, &str)> = table
        .lines()
        .skip(1)
        .map(|row| {
            row.trim()
                .split_once("  ")
                .map(|(f, e)| (f, e.trim()))
                .unwrap()
        })
        .collect();
    assert_eq!(
        rows.iter().map(|row| row.0).collect::<Vec<_>>(),
        forms.map(|form| form.0),
        "{table}"
    );
    let git = |text: &str| match Source::parse(text.into()) {
        Ok(Source::Git(request)) => (request.url, request.dir, request.reference),
        _ => panic!("{text} is not a git source"),
    };
    for ((form, example), (_, is)) in rows.iter().zip(forms) {
        let parsed = Source::parse((*example).into()).unwrap_or_else(|e| panic!("{example}: {e}"));
        assert!(is(&parsed), "{form}: {example}");
    }
    assert_eq!(git(rows[1].1), git(rows[2].1));
    assert_eq!(
        git("git+https://alpha.test/r1?dir=wrap#v1"),
        (
            "https://alpha.test/r1".into(),
            Some("wrap".into()),
            Some("v1".into())
        )
    );

    let law = PackageLaw::new();
    let help = PackageLaw::pass(law.tool(&["add", "--help"]));
    assert!(help.contains(table), "{help}");
    app_at(&law, "app");
    let before = manifest_text(&law, "app");
    for (text, first) in [
        (
            "git:https://alpha.test/r1",
            "git:https://alpha.test/r1 is not a SOURCE form",
        ),
        (
            "ssh://alpha.test/r1",
            "ssh://alpha.test/r1 is not a SOURCE form",
        ),
        (
            "git:alpha.test/r1",
            "git:alpha.test/r1 is not a member of this workspace",
        ),
        (
            "sha256:00",
            "sha256:00: expected sha256: followed by 64 lowercase hex digits",
        ),
    ] {
        PackageLaw::refuse(
            invoke(&law, "app", &[text]),
            &format!("{first}\n{}", table.trim_end()),
        );
    }
    assert_eq!(manifest_text(&law, "app"), before);
}

#[test]
fn l24_each_source_text_has_one_meaning() {
    let law = PackageLaw::new();
    let server = GitServer::start(&law);
    let mut repo = Repo::r1();
    repo.refs.insert("refs/heads/v1".into(), C1.into());
    server.serve("alpha.test/r1", repo);
    app_at(&law, "app");
    let before = manifest_text(&law, "app");
    for text in [
        "github:o/r/../x",
        "github:o",
        "git+https://alpha.test/r1?x=1",
        "git+https://user@alpha.test/r1",
        "git+https://alpha.test/r1#",
        "git+http://alpha.test/r1",
        "git+ssh://alpha.test/r1",
        "git+https://Alpha.test/r1",
    ] {
        let (status, _, stderr) = server.add(&law, "app", &[text]);
        assert_eq!(status, Some(2), "{text}: {stderr}");
        let refusal = format!(
            "hirsel: {text} is not git+https://HOST/PATH[?dir=DIR][#REF], git+file:///PATH[?dir=DIR]#COMMIT, PATH@COMMIT or github:OWNER/REPO[/DIR][@REF]: "
        );
        let (first, forms) = stderr.split_once('\n').unwrap();
        assert!(
            first.starts_with(&refusal) && forms == hirsel_cli_args::ADD_SOURCES,
            "{text}: {stderr}"
        );
        assert_eq!(manifest_text(&law, "app"), before);
        assert_eq!(server.log(), Vec::<String>::new(), "{text}");
    }
    law.empty_store();

    PackageLaw::refuse(
        server.add(&law, "app", &["git+https://alpha.test/r1?dir=wrap#v1"]),
        "https://alpha.test/r1: v1 names both refs/tags/v1 and refs/heads/v1; write the full name",
    );
    assert_eq!(manifest_text(&law, "app"), before);
    law.empty_store();
    server.log();
    PackageLaw::pass(server.add(
        &law,
        "app",
        &["git+https://alpha.test/r1?dir=wrap#refs/tags/v1"],
    ));
    let binding = wrap_binding("https://alpha.test/r1", C1, PACKAGE_W, Some("refs/tags/v1"));
    assert!(
        holds(&manifest_text(&law, "app"), &binding),
        "{}",
        manifest_text(&law, "app")
    );
    server.log();

    app_at(&law, "html");
    let (status, _, stderr) = server.add(&law, "html", &["https://alpha.test/r1"]);
    assert_eq!(status, Some(2), "{stderr}");
    assert!(
        stderr.starts_with("hirsel: url:https://alpha.test/r1 is not a package archive: "),
        "{stderr}"
    );
    assert_eq!(server.log(), ["alpha.test GET /r1"]);
}

#[test]
fn l35_moved_tag_is_reported() {
    let law = PackageLaw::new();
    let server = GitServer::start(&law);
    server.serve("alpha.test/r1", Repo::r1());
    let tagged = "git+https://alpha.test/r1?dir=wrap#v1";
    app_at(&law, "app");
    PackageLaw::pass(server.add(&law, "app", &[tagged]));

    point(&server, "alpha.test/r1", "refs/tags/v1", C2);
    let manifest = manifest_text(&law, "app");
    let lock = fs::read(law.path("app/hirsel.lock")).unwrap();
    PackageLaw::refuse(
        server.add(&law, "app", &[tagged]),
        "https://alpha.test/r1 refs/tags/v1 moved:
  bound: f66e1d462e989a62d14fb9683a52f923105d86a6 sha256:35f96cf9d1a2c255f014d268fe823e2df1f845362b459a46b7a6098e6e848fb3
  fetched: a6e69b706db36ff48b7fdb9fa5849c47c2e5c1f6 sha256:91f6f563e3b585182a7770dc57d684d8a811f5850a6abe5f1257b0ddbaa94d20
to take it, run: hirsel update wrap",
    );
    assert_eq!(manifest_text(&law, "app"), manifest);
    assert_eq!(fs::read(law.path("app/hirsel.lock")).unwrap(), lock);
    assert_eq!(stored(&law, "packages"), roots(&[PACKAGE_X, PACKAGE_W]));

    let mut command = invocation_command(&law, "app", "update", &["wrap"]);
    server.route(&mut command);
    let stdout = PackageLaw::pass(result(command.output().unwrap()));
    assert!(stdout.contains(&format!("{PACKAGE_W} -> ")), "{stdout}");
    assert!(stdout.contains(PACKAGE_W2), "{stdout}");
    let binding = wrap_binding(
        "https://alpha.test/r1",
        C2,
        PACKAGE_W2,
        Some("refs/tags/v1"),
    );
    assert!(
        holds(&manifest_text(&law, "app"), &binding),
        "{}",
        manifest_text(&law, "app")
    );
    point(&server, "alpha.test/r1", "refs/tags/v1", C1);

    app_at(&law, "branch");
    let branch = "git+https://alpha.test/r1?dir=wrap#main";
    PackageLaw::pass(server.add(&law, "branch", &[branch]));
    point(&server, "alpha.test/r1", "refs/heads/main", C2);
    PackageLaw::refuse(
        server.add(&law, "branch", &[branch]),
        "https://alpha.test/r1 refs/heads/main now names another commit:
  bound: f66e1d462e989a62d14fb9683a52f923105d86a6 sha256:35f96cf9d1a2c255f014d268fe823e2df1f845362b459a46b7a6098e6e848fb3
  fetched: a6e69b706db36ff48b7fdb9fa5849c47c2e5c1f6 sha256:91f6f563e3b585182a7770dc57d684d8a811f5850a6abe5f1257b0ddbaa94d20
to take it, run: hirsel update wrap",
    );
    point(&server, "alpha.test/r1", "refs/heads/main", C1);

    app_at(&law, "named");
    PackageLaw::pass(server.add(&law, "named", &[tagged]));
    point(&server, "alpha.test/r1", "refs/tags/v2", C2);
    let stdout =
        PackageLaw::pass(server.add(&law, "named", &["git+https://alpha.test/r1?dir=wrap#v2"]));
    let named_update = format!(
        "local/app@1 dependency changes (0 outside packages added)\n\
         hirsel: updated fixture.test/wrap@1 {PACKAGE_W} -> {PACKAGE_W2} in hirsel.hcfg\n"
    );
    assert!(stdout.starts_with(&named_update), "{stdout}");
    let binding = wrap_binding(
        "https://alpha.test/r1",
        C2,
        PACKAGE_W2,
        Some("refs/tags/v2"),
    );
    assert!(
        holds(&manifest_text(&law, "named"), &binding),
        "{}",
        manifest_text(&law, "named")
    );
}

#[test]
fn repinning_git_keeps_the_rest_of_the_manifest_byte_identical() {
    let law = PackageLaw::new();
    let server = GitServer::start(&law);
    server.serve("github.com/o/r", Repo::r1());
    law.app("app", "");
    let old = format!("github:o/r/wrap@{C1}");
    PackageLaw::pass(server.add(&law, "app", &[&old, "--allow", "Foreign,Net"]));
    let before = format!(
        r#"// Keep this layout.
pkg_v1.Package(
  version: "1.0.0", name: "local/app",
  min_hirsel: "0.6.0", charge: ChargeV1,
  dependencies: [
    // Keep this binding comment.
    ("wrap", Published(major: 1, package: "fixture.test/wrap", root: "{PACKAGE_W}",
        locator: Git(rev: "{C1}", url: "https://github.com/o/r", dir: Some("wrap"), reference: None),
        authority: [Foreign,  Net])),
    ("std", Toolchain(package: "std", major: 1, authority: [])),
  ],
  sources: [("main.hirsel", "main")],
)
"#
    );
    law.write("app/hirsel.hcfg", &before);
    let pin = format!("github:o/r/wrap@{C2}");
    PackageLaw::pass(server.add(&law, "app", &[&pin, "--allow", "Net,Foreign"]));
    let expected = before.replace(PACKAGE_W, PACKAGE_W2).replace(C1, C2);
    assert_eq!(manifest_text(&law, "app"), expected);
    let lock = fs::read(law.path("app/hirsel.lock")).unwrap();
    PackageLaw::pass(server.add(&law, "app", &[&pin, "--allow", "Foreign,Net"]));
    assert_eq!(manifest_text(&law, "app"), expected);
    assert_eq!(fs::read(law.path("app/hirsel.lock")).unwrap(), lock);
}

#[test]
fn batch_add_resolves_linked_git_sources_before_publishing() {
    let law = PackageLaw::new();
    let server = GitServer::start(&law);
    server.serve("github.com/o/r", Repo::r1());
    app_at(&law, "app");
    PackageLaw::pass(law.run(&["lock", "app"]));
    let state = || {
        ["hirsel.hcfg", "hirsel.lock"]
            .map(|file| fs::read(law.path(&format!("app/{file}"))).unwrap())
    };
    let before = state();
    let wrap = "github:o/r/wrap@v1";
    let json = "github:o/r/json@v1";
    let (status, stdout, stderr) = server.add(&law, "app", &[wrap, "github:o/r/json@missing"]);
    assert_ne!(status, Some(0), "{stdout}\n{stderr}");
    assert!(stderr.contains("missing"), "{stdout}\n{stderr}");
    assert_eq!(state(), before);

    PackageLaw::pass(server.add(&law, "app", &[wrap, json]));
    let manifest = manifest_text(&law, "app");
    assert!(holds(&manifest, L23_BINDING), "{manifest}");
    assert!(
        holds(
            &manifest,
            r#"("json", Published(package: "fixture.test/json", major: 1"#
        ),
        "{manifest}"
    );
    let lock = fs::read_to_string(law.path("app/hirsel.lock")).unwrap();
    assert!(
        lock.contains(PACKAGE_W) && lock.contains(PACKAGE_X),
        "{lock}"
    );
    PackageLaw::pass(law.run(&["check", "app", "--frozen"]));
}

fn local_repository(law: &PackageLaw) -> (String, String) {
    let objects = r1_objects();
    let ids = objects.reachable(C1);
    let git = "repos/main/.git";
    law.write(&format!("{git}/HEAD"), "ref: refs/heads/main\n");
    let (kind, data) = &objects.0[C1];
    let mut framed = format!("{} {}\0", kind.name(), data.len()).into_bytes();
    framed.extend_from_slice(data);
    law.write(
        &format!("{git}/objects/{}/{}", &C1[..2], &C1[2..]),
        deflate(&framed),
    );
    let packed = &ids[1..];
    let mut entries = Vec::new();
    let mut previous_blob: Option<(usize, &String)> = None;
    for id in packed {
        let (kind, data) = &objects.0[id];
        let entry = match (kind, previous_blob) {
            (Kind::Blob, Some((at, base))) => {
                let delta = delta(&objects.0[base].1, data);
                if entries.len() % 2 == 0 {
                    Entry::Offset(at, delta)
                } else {
                    Entry::Reference(base.clone(), delta)
                }
            }
            _ => Entry::Whole(*kind, data.clone()),
        };
        entries.push(entry);
        if *kind == Kind::Blob {
            previous_blob = Some((entries.len() - 1, id));
        }
    }
    assert!(
        entries.iter().any(|e| matches!(e, Entry::Offset(..)))
            && entries.iter().any(|e| matches!(e, Entry::Reference(..)))
    );
    let (pack, offsets) = write_pack_at(&entries);
    let mut rows: Vec<(Vec<u8>, u32)> = packed
        .iter()
        .zip(&offsets)
        .map(|(id, at)| (unhex(id), *at as u32))
        .collect();
    rows.sort();
    let mut idx = b"\xfftOc\0\0\0\x02".to_vec();
    for byte in 0..256usize {
        let below = rows
            .iter()
            .filter(|(id, _)| usize::from(id[0]) <= byte)
            .count();
        idx.extend((below as u32).to_be_bytes());
    }
    for (id, _) in &rows {
        idx.extend(id);
    }
    for _ in &rows {
        idx.extend(0u32.to_be_bytes());
    }
    for (_, at) in &rows {
        idx.extend(at.to_be_bytes());
    }
    idx.extend(&pack[pack.len() - 20..]);
    let sum = sha1(&idx);
    idx.extend(sum);
    law.write(&format!("{git}/objects/pack/pack-r1.pack"), &pack);
    law.write(&format!("{git}/objects/pack/pack-r1.idx"), idx);
    law.write("repos/co/.git", "gitdir: ../main/.git/worktrees/co\n");
    law.write(&format!("{git}/worktrees/co/commondir"), "../..\n");
    law.write(&format!("{git}/worktrees/co/HEAD"), format!("{C1}\n"));
    law.write("repos/co/wrap/hirsel.hcfg", WRAP_MANIFEST);
    law.write("repos/co/wrap/wrap.hirsel", WRAP_V2);
    law.write("repos/co/json/hirsel.hcfg", JSON_MANIFEST);
    law.write("repos/co/json/json.hirsel", PACKAGE_X_SOURCE);
    let canonical = |path: &str| {
        fs::canonicalize(law.path(path))
            .unwrap()
            .display()
            .to_string()
    };
    (canonical("repos/main"), canonical("repos/co"))
}

#[test]
fn add_local_git_commit_and_test_it() {
    let law = PackageLaw::new();
    let (main, co) = local_repository(&law);
    law.app("app", "");
    law.write(
        "app/main.hirsel",
        "pub fn main() -> Result[(), Exit] { Ok(()) }\n@test fn uses_wrap() -> Result[(), ()] { assert(wrap.one() == 1u64); Ok(()) }\n",
    );
    let before = manifest_text(&law, "app");
    for text in [
        "../repos/co/wrap@main".to_owned(),
        format!("git+file://{main}?dir=wrap#v1"),
    ] {
        let (status, _, stderr) = invoke(&law, "app", &[&text]);
        assert_eq!(status, Some(2), "{text}: {stderr}");
        assert!(
            stderr.contains("a repository on this machine is named at a full commit id, not"),
            "{text}: {stderr}"
        );
    }
    assert_eq!(manifest_text(&law, "app"), before);

    PackageLaw::pass(invoke(&law, "app", &[&format!("../repos/co/wrap@{C1}")]));
    let binding = wrap_binding(&format!("file://{co}"), C1, PACKAGE_W, None);
    assert!(
        holds(&manifest_text(&law, "app"), &binding),
        "{}",
        manifest_text(&law, "app")
    );
    let report = PackageLaw::pass(law.run(&[
        "test",
        "app",
        "--locked",
        "--backend",
        "eval",
        "--set",
        "tests.root_limit=1048576",
        "--exact",
        "local/app@1/main/uses_wrap",
        "--json",
    ]));
    let report = serde_json::from_str::<serde_json::Value>(&report).unwrap()["result"].take();
    assert_eq!(report["tests"][0]["passed"], true, "{report}");
    PackageLaw::pass(law.with_store(&["fetch", "app", "--locked"], "cold-store"));
    assert!(law.path(&package_entry("cold-store", PACKAGE_W)).exists());

    let binding = wrap_binding(&format!("file://{main}"), C1, PACKAGE_W, None);
    for (app, text) in [
        ("bare", format!("git+file://{main}?dir=wrap#{C1}")),
        ("at", format!("git+file://{main}@{C1}?dir=wrap")),
    ] {
        law.app(app, "");
        PackageLaw::pass(invoke(&law, app, &[&text]));
        assert!(
            holds(&manifest_text(&law, app), &binding),
            "{text}: {}",
            manifest_text(&law, app)
        );
    }
}
