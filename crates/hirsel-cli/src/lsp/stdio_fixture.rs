use super::documents::file_uri;
use super::tests::{
    APP, Client, LIB_BAD, capture, cli, driver, entry, manifest, point, source_manifest, write,
};
use serde_json::{Value, json};
use std::fs;
use std::path::Path;

pub(super) const P1_APP: &str = concat!(
    "pub fn main() -> Result[(), Exit] { Ok(()) }\n",
    "type Point { x: u64, y: u64 }\n",
    "fn use_dep() -> u64 { dep.value() }\n",
    "fn other() -> u64 { second.value() }\n",
    "fn siblings() -> u64 { let _ = { let n = false; n }; { let n = 1u64; n } }\n",
    "fn capture() -> u64 { let answer = 3u64; let item = answer; let _ = dep.value(); item }\n",
    "fn draw(point: Point) -> u64 { point.x }\n",
    "fn width(amount: u64) -> u64 { amount }\n",
    "fn hints() -> u64 { let size = width(3u64); size }\n",
);

pub(super) fn p1(app: &str, lib: &str, check: impl FnOnce(&mut Client, &Path, &Path, &str)) {
    p1_with_capabilities(app, lib, Value::Null, check);
}

pub(super) fn p1_with_capabilities(
    app: &str,
    lib: &str,
    capabilities: Value,
    check: impl FnOnce(&mut Client, &Path, &Path, &str),
) {
    let driver = driver();
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let workspace = root.join("workspace with spaces");
    let app_path = workspace.join("app/main.hirsel");
    let lib_path = workspace.join("lib/main.hirsel");
    write(
        &workspace.join("hirsel.hcfg"),
        "pkg_v1.Workspace(members: [\"app\", \"lib\"])\n",
    );
    let dependency =
        "Path(package: \"fixture.test/lib\", major: 1, path: \"../lib\", authority: [])";
    write(
        &workspace.join("app/hirsel.hcfg"),
        &manifest("local/app", "main").replace(
            "dependencies: []",
            &format!(r#"dependencies: [("dep", {dependency}), ("second", {dependency})]"#),
        ),
    );
    write(
        &workspace.join("lib/hirsel.hcfg"),
        &source_manifest("fixture.test/lib", "main", "lib"),
    );
    write(&app_path, app);
    write(&lib_path, lib);
    cli(&driver, &root, &workspace, &["lock"], 0);
    let cache = root.join("cache");
    fs::create_dir(&cache).unwrap();
    let before = capture(&workspace);
    let mut client = Client::start(&driver, &root, &cache);
    client.request(
        1,
        "initialize",
        json!({"rootUri": file_uri(&workspace), "capabilities": capabilities}),
    );
    assert!(client.response(1)["result"].is_object());
    client.open(&app_path, app);
    client.open(&lib_path, lib);
    client.diagnostics(&lib_path, Some(1));
    check(&mut client, &app_path, &lib_path, app);
    client.shutdown(99);
    assert_eq!(capture(&workspace), before);
    assert!(capture(&cache).is_empty());
}

pub(super) fn at(path: &Path, source: &str, row: usize, word: &str) -> Value {
    let line = source.lines().nth(row).unwrap();
    json!({"textDocument": {"uri": file_uri(path)}, "position": point(line, line.rfind(word).unwrap(), row, "utf-16")})
}

pub(super) fn compare_cli(
    driver: &Path,
    root: &Path,
    workspace: &Path,
    lsp: &Value,
    encoding: &str,
) {
    let comparison = root.join("cli-workspace");
    for (relative, bytes) in capture(workspace) {
        if let Some(bytes) = bytes {
            let path = comparison.join(relative);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, bytes).unwrap();
        }
    }
    write(&comparison.join("lib/lib.hirsel"), LIB_BAD);
    let scratch = root.join("cli-store");
    let result: Value = serde_json::from_slice(&cli(
        driver,
        root,
        &comparison.join("app"),
        &[
            "check",
            "--frozen",
            "--json",
            "--store",
            scratch.to_str().unwrap(),
        ],
        1,
    ))
    .unwrap();
    let cli = result["diagnostics"].as_array().unwrap();
    let source: Vec<_> = cli
        .iter()
        .filter(|d| d["primary"]["module"] == "main.hirsel")
        .collect();
    assert_eq!(
        lsp.as_array().unwrap().len(),
        source.len(),
        "{lsp}\n{result}"
    );
    for diagnostic in source {
        let live = entry(lsp, diagnostic["rule"].as_str().unwrap());
        assert_eq!(
            live["range"],
            byte_range(APP, &diagnostic["primary"]["span"], encoding)
        );
        for field in ["rule", "primary", "comparison"] {
            assert_eq!(live["data"][field], diagnostic[field], "{field}");
        }
        let roles: Vec<Value> = diagnostic["secondary"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or(&[])
            .iter()
            .map(|cause| {
                let (file, text) = match cause["site"]["module"].as_str().unwrap() {
                    "main.hirsel" => ("app/main.hirsel", APP),
                    "fixture.test/lib@1/lib.hirsel" => ("lib/lib.hirsel", LIB_BAD),
                    module => panic!("unexpected diagnostic source {module}"),
                };
                json!({
                    "location": {
                        "uri": file_uri(&workspace.join(file)),
                        "range": byte_range(text, &cause["site"]["span"], encoding)
                    },
                    "message": cause["label"].as_str().map(str::to_owned)
                        .unwrap_or_else(|| cause["role"].as_str().unwrap().replace('_', " "))
                })
            })
            .collect();
        if diagnostic["rule"] == "LANG-11" {
            let lib = file_uri(&workspace.join("lib/lib.hirsel"));
            assert!(roles.iter().any(|role| role["location"]["uri"] == lib));
        }
        assert_eq!(
            live.get("relatedInformation").cloned().unwrap_or(json!([])),
            json!(roles)
        );
    }
}

fn byte_range(source: &str, span: &Value, encoding: &str) -> Value {
    let position = |offset: &Value| {
        let offset = offset.as_u64().unwrap() as usize;
        let prefix = &source[..offset];
        point(
            prefix.rsplit('\n').next().unwrap(),
            prefix.rsplit('\n').next().unwrap().len(),
            prefix.bytes().filter(|&byte| byte == b'\n').count(),
            encoding,
        )
    };
    json!({"start": position(&span["start"]), "end": position(&span["end"])})
}
