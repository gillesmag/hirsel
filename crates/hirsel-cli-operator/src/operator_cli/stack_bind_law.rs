use std::{fs, path::Path, process::Command};

fn hirsel(root: &Path, args: &[&str], exit: i32) -> String {
    let driver = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(std::env::var_os("HIRSEL_DEV_TEST_DRIVER").expect("bare driver"))
        .canonicalize()
        .unwrap();
    let result = Command::new(driver)
        .current_dir(root)
        .args(args)
        .output()
        .unwrap();
    let stdout = String::from_utf8(result.stdout).unwrap();
    let stderr = String::from_utf8(result.stderr).unwrap();
    assert_eq!(
        result.status.code(),
        Some(exit),
        "{args:?}\n{stdout}\n{stderr}"
    );
    if exit == 0 {
        stdout
    } else {
        assert!(stdout.is_empty(), "{stdout}");
        stderr
    }
}

fn manifest([api, jobs, a, b, worker]: [&str; 5]) -> String {
    let old = "0".repeat(64);
    let slot = |hash: &str| format!(r#"recipe: Some(("{hash}")),"#);
    let member = |name: &str, role: &str, recipe: &str, places: &str| {
        format!(
            r#"("{name}", StackMember(role: {role}, {recipe}
            package: Package(name: "local/{name}", version: "1.0.0", min_hirsel: "0.4.4",
                charge: ChargeV1, sources: [], dependencies: [],
                program: Some(Program(grants: Some([Clock]))),
                deploy: Some(Deploy(places: [{places}])))))"#
        )
    };
    let places = r#"
        Class(param: "a", code: Pinned("tpl_a"), children: 1, retire: Keep),
        Class(param: "b", code: Pinned("tpl_b"), children: 1, retire: Keep),
        Class(param: "open", code: Published("tpl_open", 2), children: 1, retire: Keep),
        Class(param: "other", code: Published("tpl_none", 3), children: 1, retire: Keep)"#;
    let members = [
        member("worker", "Root", &slot(worker), ""),
        member("tpl_open", "Template", "", ""),
        member("api", "Root", &slot(api), places),
        member("tpl_b", "Template", &slot(b), ""),
        member("jobs", "Job", &slot(jobs), ""),
        member("tpl_a", "Template", &slot(a), ""),
        member("tpl_none", "Template", "recipe: None,", ""),
    ];
    format!(
        "// recipe: Some(\"{old}\")\npkg_v1.Stack(members:[{}])",
        members.join(",")
    )
}

#[test]
fn binds_declared_slots_for_fmt_and_offline_deploy() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let original = manifest([&"0".repeat(64); 5]);
    fs::write(root.join("stack.hcfg"), &original).unwrap();
    let [api, jobs, a, b, worker] = ["ab", "cd", "ef", "01", "23"].map(|s| s.repeat(32));
    let mut args = vec!["stack", "bind", "stack.hcfg"];
    let bindings = [
        format!("api={api}"),
        format!("jobs={jobs}"),
        format!("tpl_a={a}"),
        format!("tpl_b={b}"),
        format!("worker={worker}"),
    ];
    for binding in &bindings {
        args.extend(["--recipe", binding]);
    }
    let bound = hirsel(root, &args, 0);
    let expected = manifest([&api, &jobs, &a, &b, &worker]);
    fs::write(root.join("expected.hcfg"), expected).unwrap();
    hirsel(root, &["fmt", "expected.hcfg"], 0);
    assert_eq!(
        bound,
        fs::read_to_string(root.join("expected.hcfg")).unwrap()
    );
    args.extend(["--output", "bound.hcfg"]);
    assert!(hirsel(root, &args, 0).is_empty());
    assert_eq!(fs::read_to_string(root.join("bound.hcfg")).unwrap(), bound);
    assert_eq!(
        fs::read_to_string(root.join("stack.hcfg")).unwrap(),
        original
    );
    hirsel(root, &["fmt", "--check", "bound.hcfg"], 0);
    let plan = hirsel(
        root,
        &["deploy", "bound.hcfg", "--plan", "--offline", "--json"],
        0,
    );
    let plan: serde_json::Value = serde_json::from_str(&plan).unwrap();
    let roots = &plan["result"]["roots"];
    assert_eq!(roots[0]["group"], "api");
    assert_eq!(roots[0]["recipe"], api);
    assert_eq!(roots[1]["role"], "Job");
    assert_eq!(roots[1]["recipe"], jobs);
    assert_eq!(roots[2]["group"], "worker");
    assert_eq!(roots[2]["recipe"], worker);
    let classes = &roots[0]["create"]["places"];
    assert_eq!(classes[0]["code"]["pinned"], a);
    assert_eq!(classes[1]["code"]["pinned"], b);
    assert_eq!(classes[2]["code"]["published"]["templates"], 2);
    assert_eq!(classes[3]["code"]["published"]["templates"], 3);
}

#[test]
fn refuses_invalid_bindings_and_invalid_stacks_before_writing() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let file = root.join("stack.hcfg");
    let original = manifest([&"0".repeat(64); 5]);
    fs::write(&file, &original).unwrap();
    let hash = "a".repeat(64);
    let api = format!("api={hash}");
    let hex = "recipe hash must contain 64 lowercase hexadecimal digits";
    for (binding, why) in [
        ("worker".to_owned(), "--recipe requires MEMBER=HASH"),
        ("worker=abc".to_owned(), hex),
        (format!("worker={hash}0"), hex),
        (format!("worker={}", "A".repeat(64)), hex),
        (format!("worker={}", "g".repeat(64)), hex),
        (api.clone(), "duplicate recipe binding for api"),
        (format!("other={hash}"), "unknown stack member other"),
        (
            format!("tpl_open={hash}"),
            "stack member tpl_open has no declared recipe",
        ),
        (
            format!("tpl_none={hash}"),
            "stack member tpl_none has no declared recipe",
        ),
        (
            format!("jobs={hash}"),
            "missing recipe bindings for worker, tpl_b, tpl_a",
        ),
    ] {
        let err = hirsel(
            root,
            &[
                "stack",
                "bind",
                "stack.hcfg",
                "--recipe",
                &api,
                "--recipe",
                &binding,
                "-o",
                "stack.hcfg",
            ],
            2,
        );
        assert!(err.contains(why), "{err}");
        assert_eq!(fs::read_to_string(&file).unwrap(), original);
    }
    let invalid = original.replace("Published(\"tpl_open\", 2)", "Pinned(\"tpl_open\")");
    fs::write(&file, &invalid).unwrap();
    let err = hirsel(
        root,
        &[
            "stack",
            "bind",
            "stack.hcfg",
            "--recipe",
            &api,
            "-o",
            "stack.hcfg",
        ],
        2,
    );
    assert!(
        err.contains("stack member tpl_open requires an attested recipe"),
        "{err}"
    );
    assert_eq!(fs::read_to_string(file).unwrap(), invalid);
}
