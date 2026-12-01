use super::{Run, file_uri::file_uri, run_command, stdio_client::Client};
use serde_json::{Value, json};
use std::fs;
use std::io::{BufRead, BufReader};
use std::process::{ChildStderr, Stdio};
use std::time::Instant;

const TARGET: &str = "pub fn value() -> u64 { 42u64 }\n";
const BAD_TARGET: &str = "pub fn value() -> bool { true }\n";

struct Editor {
    client: Client,
    trace: BufReader<ChildStderr>,
    generation: u64,
}

impl Editor {
    fn event(&mut self, kind: &str) -> Value {
        self.event_for(self.generation, kind)
    }

    fn event_for(&mut self, generation: u64, kind: &str) -> Value {
        let mut line = String::new();
        assert_ne!(
            self.trace.read_line(&mut line).unwrap(),
            0,
            "LSP trace ended"
        );
        let entry: Value = serde_json::from_str(
            line.strip_prefix("hirsel-lsp-work ")
                .unwrap_or_else(|| panic!("{line}")),
        )
        .unwrap();
        assert_eq!(entry["generation"], generation, "{entry}");
        assert_eq!(entry["event"], kind, "{entry}");
        entry["stats"].clone()
    }

    fn open(&mut self, uri: &str, source: &str) {
        self.client.open_uri(uri, source);
        self.generation += 1;
        self.event("checking");
        self.diagnostics(uri, 1, &[]);
        self.event("published");
    }

    fn change(&mut self, uri: &str, version: i64, source: &str) -> Instant {
        let changes = json!([{"text": source}]);
        let start = Instant::now();
        self.client.change_uri(uri, version, changes);
        self.generation += 1;
        start
    }

    fn diagnostics(&mut self, uri: &str, version: i64, codes: &[&str]) -> Instant {
        loop {
            let message = self.client.receive();
            let received = Instant::now();
            assert_eq!(
                message["method"], "textDocument/publishDiagnostics",
                "{message}"
            );
            let params = &message["params"];
            if params["uri"] != uri {
                continue;
            }
            assert_eq!(
                params["version"], version,
                "obsolete publication: {message}"
            );
            let actual: Vec<_> = params["diagnostics"]
                .as_array()
                .unwrap()
                .iter()
                .map(|entry| entry["code"].as_str().unwrap())
                .collect();
            assert_eq!(actual, codes, "{message}");
            return received;
        }
    }

    fn sample(
        &mut self,
        run: &mut Run,
        path: &'static str,
        edit: (&str, i64, &str),
        expected: (&str, i64, &[&str]),
    ) {
        let (edit_uri, edit_version, source) = edit;
        let start = self.change(edit_uri, edit_version, source);
        let (uri, version, codes) = expected;
        let end = self.diagnostics(uri, version, codes);
        self.event("checking");
        let stats = self.event("published");
        // The member can publish other open files later in the same generation.
        // Drain those messages before the next edit starts.
        self.barrier();
        run.sample(
            path,
            end - start,
            json!({
                "edit_uri": edit_uri, "edit_version": edit_version,
                "uri": uri, "version": version, "generation": self.generation,
                "diagnostic_codes": codes, "work": stats,
            }),
        );
    }

    fn barrier(&mut self) {
        self.client
            .request(2, "hirsel/editLatencyBarrier", Value::Null);
        assert_eq!(self.client.response(2)["error"]["code"], -32601);
    }
}

fn edit_source(name: &str, value: usize, signature: usize, signature_bits: u32) -> String {
    let mut types = vec!["u64"];
    let mut fields = vec![name];
    for bit in 0..signature_bits {
        if signature & (1 << bit) == 0 {
            types.push("u64");
            fields.push(name);
        } else {
            types.push("bool");
            fields.push("true");
        }
    }
    let types = types.join(", ");
    let fields = fields.join(", ");
    format!("fn seed() -> ({types}) {{ let {name} = {value}u64; ({fields}) }}\n")
}

pub(super) fn measure(run: &mut Run) {
    let root = run.directory.join("editor");
    let app = root.join("app");
    let lib = root.join("lib");
    fs::create_dir_all(&app).unwrap();
    fs::create_dir(&lib).unwrap();
    fs::write(
        root.join("hirsel.hcfg"),
        r#"pkg_v1.Workspace(members: ["app", "lib"])"#,
    )
    .unwrap();
    fs::write(app.join("hirsel.hcfg"), r#"
pkg_v1.Package(name: "local/app", version: "1.0.0", min_hirsel: "0.4.4", charge: ChargeV1,
    sources: [("a-edit.hirsel", "main"), ("b-callers.hirsel", "main"), ("c-stable.hirsel", "main")],
    dependencies: [("dep", Path(package: "fixture.test/lib", major: 1, path: "../lib", authority: []))])
"#).unwrap();
    fs::write(
        lib.join("hirsel.hcfg"),
        r#"
pkg_v1.Package(name: "fixture.test/lib", version: "1.0.0", min_hirsel: "0.4.4", charge: ChargeV1,
    sources: [("main.hirsel", "lib")], dependencies: [])
"#,
    )
    .unwrap();

    let edit = app.join("a-edit.hirsel");
    let callers = app.join("b-callers.hirsel");
    let dependency = lib.join("main.hirsel");
    let mut name = String::from("marker");
    let signature_bits = run.samples.ilog2() + 1;
    let original = edit_source(&name, 0, 0, signature_bits);
    let mut call_source = String::from(
        "pub fn main() -> Result[(), Exit] { Ok(()) }\nfn use_dep() -> u64 { dep.value() }\n",
    );
    for index in 0..384 {
        call_source.push_str(&format!(
            "fn use_seed_{index}() {{ let answer = seed(); let _ = answer; }}\n"
        ));
    }
    fs::write(&edit, &original).unwrap();
    fs::write(&callers, &call_source).unwrap();
    fs::write(&dependency, TARGET).unwrap();
    let stable = (0..192)
        .map(|index| format!("fn independent_{index}(value: u64) -> u64 {{ value }}\n"))
        .collect::<String>();
    fs::write(app.join("c-stable.hirsel"), stable).unwrap();
    run_command(run.command(&root).arg("lock").arg(&root));

    let (client, stderr) = Client::spawn(
        run.command(&root)
            .env("HIRSEL_LSP_STATS", "1")
            .stderr(Stdio::piped()),
    );
    let mut editor = Editor {
        client,
        trace: BufReader::new(stderr.unwrap()),
        generation: 0,
    };
    editor
        .client
        .request(1, "initialize", json!({"rootUri": file_uri(&root)}));
    assert!(editor.client.response(1)["result"].is_object());
    editor.client.notify("initialized", json!({}));
    let (edit_uri, call_uri, dep_uri) =
        (file_uri(&edit), file_uri(&callers), file_uri(&dependency));
    editor.open(&edit_uri, &original);
    editor.open(&call_uri, &call_source);
    editor.open(&dep_uri, TARGET);
    editor.barrier();

    // Supersede a generation after it starts. The edit carries enough fresh
    // input for the client to send the replacement while checking is in flight.
    let mut version = 2;
    let obsolete = format!("💥{}", "// superseded overlay\n".repeat(32_768));
    editor.change(&edit_uri, version, &obsolete);
    editor.event("checking");
    let obsolete_generation = editor.generation;
    version += 1;
    editor.change(&edit_uri, version, &original);
    editor.event_for(obsolete_generation, "discarded");
    editor.diagnostics(&edit_uri, version, &[]);
    editor.event("checking");
    editor.event("published");
    editor.barrier();
    println!(
        "{}",
        json!({"control": "obsolete_generation_discarded", "uri": edit_uri})
    );

    for i in 1..=run.samples {
        let mut sample = |path, source: &str| {
            version += 1;
            editor.sample(
                run,
                path,
                (&edit_uri, version, source),
                (&edit_uri, version, &[]),
            );
        };
        sample("lsp_literal", &edit_source(&name, i, i - 1, signature_bits));
        name = format!("marker_{i}");
        sample(
            "lsp_early_name",
            &edit_source(&name, i, i - 1, signature_bits),
        );
        sample(
            "lsp_signature_recheck",
            &edit_source(&name, i, i, signature_bits),
        );
    }

    // The dependent keeps version 1 throughout. The rule and its clearance
    // identify the publication even though the edited URI is another file.
    for i in 0..run.samples {
        let version = i64::try_from(2 + 2 * i).unwrap();
        editor.sample(
            run,
            "lsp_dependency_refusal",
            (&dep_uri, version, BAD_TARGET),
            (&call_uri, 1, &["LANG-11"]),
        );
        editor.sample(
            run,
            "lsp_dependency_repair",
            (&dep_uri, version + 1, TARGET),
            (&call_uri, 1, &[]),
        );
    }
    editor.client.shutdown(3);
    assert_eq!(fs::read_to_string(edit).unwrap(), original);
    assert_eq!(fs::read_to_string(dependency).unwrap(), TARGET);
}
