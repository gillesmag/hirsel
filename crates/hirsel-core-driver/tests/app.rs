hirsel_guard::install!();
use hirsel_core_driver::app::*;
use hirsel_core_ids::{CompilerIdentity, ContentHash};
use std::fs;
use std::path::Path;
use std::sync::OnceLock;

const NOTES: &str = include_str!("app/notes.hirsel");
const RENDER: &str = include_str!("app/render.hirsel");

fn compiler() -> CompilerIdentity {
    CompilerIdentity::new(ContentHash::of_parts(
        "hirsel.app.test.v1",
        [b"app".as_slice()],
    ))
}

fn evaluator() -> Evaluator {
    static STORE: OnceLock<tempfile::TempDir> = OnceLock::new();
    let dir = STORE.get_or_init(|| tempfile::tempdir().unwrap());
    Evaluator::new(compiler(), dir.path()).unwrap()
}

struct Project(tempfile::TempDir);
impl Project {
    fn new() -> Self {
        let p = Self(tempfile::tempdir().unwrap());
        let members = [
            "desktop",
            "tools/importer",
            "services/sync",
            "tools/indexer",
            "tools/different",
            "cli",
            "other",
        ];
        p.write(
            "hirsel.hcfg",
            &format!("pkg_v1.Workspace(members: {members:?})"),
        );
        for (i, path) in members.iter().enumerate() {
            let grants = match i {
                0 => {
                    r#"Env(["NOTES_SYNC"]), ReadOnlyDir("themes"), Exec(policy: "exec.hcfg", profiles: ["index"])"#
                }
                1 => r#"Env(["NOTES_SYNC"])"#,
                2 => {
                    r#"Env(["PEER"]), Net(Connect(cidr: "127.0.0.1/32", first_port: 9000, last_port: 9000)), Secret(parameter: "token", source: Sealed("SYNC_TOKEN"), policy: "tls_serve")"#
                }
                5 => r#"ReadOnlyDir("fonts")"#,
                _ => "",
            };
            p.package(path, &format!("local/p{i}"), grants);
        }
        p.write(
            "desktop/main.hirsel",
            "pub fn main(themes: Dir, env: Env, exec: Exec) -> Result[(), ()] { Ok(()) }",
        );
        p.write(
            "cli/main.hirsel",
            "pub fn main(fonts: Dir) -> Result[(), ()] { Ok(()) }",
        );
        p.write(
            "tools/importer/main.hirsel",
            "pub fn main(env: Env) -> Result[(), ()] { Ok(()) }",
        );
        p.write(
            "services/sync/main.hirsel",
            "pub fn main(env: Env, net: Net) -> Result[(), ()] { Ok(()) }",
        );
        p.write("art/themes/base", "ink");
        p.write("assets/fonts/base", "glyphs");
        p.write("app.hirsel", NOTES);
        p
    }
    fn package(&self, path: &str, name: &str, grants: &str) {
        self.write(&format!("{path}/hirsel.hcfg"),&format!(r#"pkg_v1.Package(name: "{name}", version: "1.0.0", min_hirsel: "0.4.4", charge: ChargeV1, sources: [("main.hirsel", "main")], dependencies: [], program: Some(Program(grants: Some([{grants}]))))"#));
        self.write(&format!("{path}/main.hirsel"), "pub fn main() {}\n");
    }
    fn write(&self, file: &str, text: &str) {
        let path = self.0.path().join(file);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }
    fn capture(&self, path: &str) -> Result<Box<Capture>, Diagnostic> {
        let Discovery::Composition(c) = discover(self.0.path(), Path::new(path))? else {
            panic!("expected composition")
        };
        Ok(c)
    }
    fn plan(&self, text: &str, cmd: Command) -> Result<CheckedPlan, Diagnostic> {
        self.write("app.hirsel", text);
        let c = self.capture(".")?;
        evaluator().check(&c, &request(cmd, &[]))
    }
}

fn request(command: Command, keys: &[&str]) -> Selection {
    Selection {
        command,
        members: keys.iter().map(|k| k.to_string()).collect(),
        ..Default::default()
    }
}

fn attachment(key: &str) -> Attachment {
    Attachment {
        key: key.into(),
        slot: "NOTES_SYNC".into(),
        protocol: Protocol::Http,
    }
}

#[test]
fn app_notes_eight_selections() {
    let p = Project::new();
    let c = p.capture(".").unwrap();
    let check = |s: Selection| evaluator().check(&c, &s);
    let run = check(request(Command::Run, &[])).unwrap();
    assert_eq!(run.own.foreground.as_deref(), Some("editor"));
    assert_eq!(run.connect.bindings[0].source, Binding::Absent);
    assert_eq!(
        check(request(Command::Run, &["import"]))
            .unwrap_err()
            .message,
        "missing binding"
    );
    let attached = |cmd, key| Selection {
        attached: vec![attachment(key)],
        ..request(cmd, &[key])
    };
    let import = check(attached(Command::Run, "import")).unwrap();
    assert_eq!(import.connect.bindings[0].source, Binding::External);
    let dev = check(request(Command::Dev, &[])).unwrap();
    assert_eq!(dev.own.providers, ["sync"]);
    assert_eq!(dev.connect.bindings[0].source, Binding::Session);
    let dev = check(attached(Command::Dev, "editor")).unwrap();
    assert!(dev.own.providers.is_empty());
    assert_eq!(dev.own.attached, ["sync"]);
    let build = check(request(Command::Build, &["editor"])).unwrap();
    assert!(
        build
            .ship
            .files
            .iter()
            .any(|f| f.source == "art/themes/base")
    );
    assert!(
        build
            .ship
            .files
            .iter()
            .any(|f| f.source == "tools/indexer/main.hirsel")
    );
    assert!(
        build
            .ship
            .files
            .iter()
            .all(|f| !f.source.starts_with("services"))
    );
    assert!(check(request(Command::Build, &["index"])).is_err());
    let release = check(request(Command::Deploy, &[])).unwrap();
    assert_eq!(release.release.roots, ["sync"]);
    assert!(release.ship.files.iter().all(|f| f.owner == "sync"));
    assert!(
        release
            .inspect_json()
            .unwrap()
            .to_string()
            .contains("SYNC_TOKEN")
    );
}

#[test]
fn app_model_refusals_and_type_errors() {
    let p = Project::new();
    for (old, new, expected) in [
        ("app.default(editor),", "", "select an entry"),
        (
            "app.default(editor)",
            r#"app.default(app.program("editor", "other"))"#,
            "unknown owner",
        ),
        (
            "app.default(editor)",
            "app.default(editor), app.default(importer)",
            "multiple defaults",
        ),
        (
            "app.entry(importer)",
            "app.entry(importer), app.entry(editor)",
            "duplicate",
        ),
        ("http.publish(api),", "", "missing or incompatible export"),
        ("app.host(sync),", "", "unknown owner"),
        (
            "app.entry(importer)",
            r#"app.entry(importer), app.assets(editor, "themes", "art/themes")"#,
            "conflicting destination",
        ),
        (
            "app.entry(importer)",
            r#"app.entry(importer), app.require(editor, "NOTES_SYNC", api)"#,
            "conflicting destination",
        ),
        (
            "app.default(editor)",
            r#"app.default(app.program("other", "desktop"))"#,
            "unknown owner",
        ),
    ] {
        let error = p.plan(&NOTES.replace(old, new), Command::Run).unwrap_err();
        assert!(error.message.contains(expected), "{expected}: {error}");
        if expected == "multiple defaults"
            || expected == "duplicate"
            || expected == "conflicting destination"
        {
            assert_eq!(error.sites.len(), 2);
            assert_ne!(error.sites[0].start, error.sites[1].start);
        }
    }
    for (old, new) in [
        ("app.host(sync)", "app.host(editor)"),
        ("NOTES_SYNC\", api", "NOTES_SYNC\", sync"),
        ("app.entry(editor)", "editor"),
    ] {
        let d = p
            .plan(&NOTES.replace(old, new), Command::Inspect)
            .unwrap_err();
        assert_eq!(d.category, "LANG-11", "{d}");
        assert!(d.sites[0].line > 1);
    }
}

#[test]
fn app_model_equivalence_and_private_changes() {
    let p = Project::new();
    let original = p.plan(NOTES, Command::Inspect).unwrap();
    let twice = p
        .plan(
            &NOTES.replace(
                "app.host(sync)",
                r#"app.host(sync), app.host(app.place("secondary","services/sync"))"#,
            ),
            Command::Inspect,
        )
        .unwrap();
    assert_eq!(twice.release.roots, ["secondary", "sync"]);
    let extracted = format!(
        "fn cloud() -> app.PlaceRef {{ app.place(\"sync\", \"services/sync\") }}\n{}",
        NOTES.replace("app.place(\"sync\", \"services/sync\")", "cloud()")
    );
    let grouped = NOTES.replace(
        "app.entry(editor),\n        app.entry(importer),",
        "app.group([app.entry(importer), app.group([app.entry(editor)])]),",
    );
    for rewritten in [extracted, grouped] {
        let changed = p.plan(&rewritten, Command::Inspect).unwrap();
        assert_ne!(changed.capture_digest, original.capture_digest);
        assert_eq!(changed.ship.input_digest, original.ship.input_digest);
        assert_eq!(changed.desired_state_digest, original.desired_state_digest);
        assert_eq!(changed.connect.bindings, original.connect.bindings);
    }
    p.write(
        "tools/indexer/main.hirsel",
        "pub fn main() { let _ = 1u64 }",
    );
    for source in [
        NOTES.to_owned(),
        NOTES.replace("tools/indexer", "tools/different"),
    ] {
        let changed = p.plan(&source, Command::Inspect).unwrap();
        assert_ne!(
            changed.ship.input_digest["editor"],
            original.ship.input_digest["editor"]
        );
        assert_eq!(changed.desired_state_digest, original.desired_state_digest);
    }
    let local = NOTES
        .lines()
        .filter(|line| !line.contains("sync") && !line.contains("api"))
        .collect::<Vec<_>>()
        .join("\n");
    for command in [Command::Run, Command::Dev] {
        let selected = p.plan(&local, command).unwrap();
        assert_eq!(selected.selected, ["editor"]);
        assert!(selected.own.providers.is_empty() && selected.connect.bindings.is_empty());
    }
    assert!(
        p.plan(&local, Command::Deploy)
            .unwrap_err()
            .message
            .contains("no hosted")
    );
    let render = p.plan(RENDER, Command::Dev).unwrap();
    assert_eq!(render.selected, ["render"]);
    assert!(render.connect.bindings.is_empty() && render.release.roots.is_empty());
    assert!(
        render
            .ship
            .files
            .iter()
            .any(|f| f.source == "assets/fonts/base")
    );
    assert!(
        p.plan(RENDER, Command::Deploy)
            .unwrap_err()
            .message
            .contains("no hosted")
    );
}

#[test]
fn app_discovery_and_entry_boundary() {
    let p = Project::new();
    p.write("examples/demo.hirsel", RENDER);
    let default = p.capture(".").unwrap();
    let alternate = p.capture("examples/demo.hirsel").unwrap();
    assert_eq!(default.root(), alternate.root());
    let select = |c: &Capture| evaluator().check(c, &request(Command::Run, &[])).unwrap();
    let first = select(&default);
    let other = select(&alternate);
    assert_eq!(other.key, "render");
    assert_ne!(first.capture_digest, other.capture_digest);
    assert_eq!(first.capture_digest, select(&default).capture_digest);
    assert!(discover(p.0.path(), Path::new("missing.hirsel")).is_err());
    for path in ["desktop", "desktop/main.hirsel", "examples"] {
        assert!(matches!(
            discover(p.0.path(), Path::new(path)).unwrap(),
            Discovery::Ordinary(_)
        ));
    }
    let plain = tempfile::tempdir().unwrap();
    fs::write(plain.path().join("app.hirsel"), RENDER).unwrap();
    assert!(matches!(
        discover(plain.path(), Path::new(".")).unwrap(),
        Discovery::Ordinary(_)
    ));
    p.write("desktop/main.hirsel", RENDER);
    assert!(discover(p.0.path(), Path::new("desktop/main.hirsel")).is_err());
    for text in [
        "pub fn compose() -> u64 { 1 }",
        "fn compose() -> app.App { app.new(\"x\", []) }",
        "pub fn compose() -> app.App waits { app.new(\"x\", []) }",
        "pub fn compose(out: Stdout) -> app.App { app.new(\"x\", []) }",
        "pub fn compose() -> app.App { loop {} }",
    ] {
        let error = p.plan(text, Command::Inspect).unwrap_err();
        assert!(!error.sites.is_empty());
        if text.contains("loop") {
            assert_eq!(error.category, "APP-EVAL", "{error}")
        }
    }
    p.write("app.hirsel", "pub fn main() {}");
    assert!(p.capture(".").is_err());
}

#[test]
fn app_routes_templates_and_recipe_identity() {
    let p = Project::new();
    let source = r#"pub fn compose() -> app.App {
    let host = app.place("sync", "services/sync")
    let t = app.template("item", "other")
    app.new("sync", [
        app.host(host),
        http.publish(http.site_path("Sync.Example", "/api", host)),
        http.private_path("sync.example", "/internal", host),
        http.publish(http.site("*.example.org", host)),
        turn.publish(turn.site("turn.example", host, 14400)),
        app.class(host, "items", app.published(t, 256), 20, 4096, app.Keep, app.Packed, false),
        app.class(host, "pinned", app.pinned(t), 4, 1024, app.Delete, app.Process, false),
    ])
}"#;
    let mut result = p.plan(source, Command::Deploy).unwrap();
    assert_eq!(result.release.templates, ["item"]);
    assert_eq!(result.release.recipes.len(), 2);
    assert!(
        result
            .release
            .configuration
            .iter()
            .any(|r| r.protocol == Protocol::Turn && r.amount == 14400)
    );
    assert!(
        result
            .release
            .configuration
            .iter()
            .any(|r| r.kind == Kind::Publish && r.required && r.value == "/internal")
    );
    assert!(
        p.plan(
            &source.replace("turn.example", "SYNC.EXAMPLE"),
            Command::Deploy
        )
        .is_err()
    );
    assert!(
        p.plan(&source.replace("/api", "/internal/read"), Command::Deploy)
            .is_err()
    );
    assert!(
        p.plan(
            &source.replace("sync.example", "bad..example"),
            Command::Deploy
        )
        .is_err()
    );
    assert_eq!(result.release.classes_for("sync").count(), 2);
    let hash = "a".repeat(64);
    assert!(
        result
            .bind_recipes(&[("missing".into(), hash.clone())])
            .is_err()
    );
    let binding = ("item".into(), hash.clone());
    assert!(
        result
            .bind_recipes(&[binding.clone(), binding.clone()])
            .is_err()
    );
    assert!(result.release.recipes["item"].is_none());
    result.bind_recipes(&[binding]).unwrap();
    assert!(result.unresolved.contains(&"unverified recipe item".into()));
    assert!(
        result
            .unresolved
            .contains(&"missing required recipe sync".into())
    );
    result
        .bind_recipes(&[("sync".into(), hash.clone())])
        .unwrap();
    assert!(result.unresolved.contains(&"unverified recipe sync".into()));
    assert!(
        !result
            .unresolved
            .contains(&"missing required recipe sync".into())
    );
    assert_ne!(
        result.decision_digest(b"allow"),
        result.decision_digest(b"hold")
    );
    p.write("ceiling/hirsel.hcfg",r#"pkg_v1.Package(name: "local/item", version: "1.0.0", min_hirsel: "0.4.4", charge: ChargeV1, sources: [], dependencies: [], program: Some(Program(grants: Some([Clock]))))"#);
    let ceiling = source.replace("\"other\"", "\"ceiling\"");
    assert!(p.plan(&ceiling, Command::Deploy).is_err());
    let source = ceiling
        .replace("app.pinned(t)", "app.published(t, 5)")
        .replace(
            "app.host(host),",
            r#"app.host(host), app.template_sdk_from(t, "other", "typescript", "sdk/item"),"#,
        );
    let sdk = p.plan(&source, Command::Dev).unwrap();
    assert_eq!(sdk.own.configuration[0].selector, "other");
    let published = p.plan(&source, Command::Deploy).unwrap();
    assert_eq!(published.requested_grants["item"], ["Clock"]);
    assert!(!published.release.recipes.contains_key("item"));
    assert!(
        published
            .release
            .configuration
            .iter()
            .any(|r| r.publications == 256 && r.memory == 4096)
    );
}

#[test]
fn app_endpoint_cycles_are_not_startup_predicates() {
    let p = Project::new();
    let source = r#"pub fn compose() -> app.App {
    let a = app.place("left", "services/sync")
    let b = app.place("right", "services/sync")
    let x = app.endpoint(a, "in", app.Stream)
    let y = app.endpoint(b, "in", app.Stream)
    app.new("peer", [
        app.local(a), app.local(b), app.expose(x), app.expose(y),
        app.argument(a, "peer", y), app.argument(b, "peer", x),
    ])
}"#;
    let dev = p.plan(source, Command::Dev).unwrap();
    assert_eq!(dev.own.providers, ["left", "right"]);
    assert_eq!(dev.connect.bindings.len(), 2);
    let cycle = source.replace(
        "app.local(a),",
        "app.local(a), app.readiness(a,b,app.Healthy), app.readiness(b,a,app.Started),",
    );
    assert!(
        p.plan(&cycle, Command::Dev)
            .unwrap_err()
            .message
            .contains("cycle")
    );
    let mismatch = source.replace(
        "app.expose(y)",
        "app.expose(app.endpoint(b, \"in\", app.Datagram))",
    );
    assert!(
        p.plan(&mismatch, Command::Dev)
            .unwrap_err()
            .message
            .contains("incompatible")
    );
    let jobs = r#"pub fn compose() -> app.App {
        let a = app.place("sync","services/sync")
        let b = app.place("initialize","other")
        app.new("notes", [app.host(a), app.job(b), app.readiness(a,b,app.CompletedJob)])
    }"#;
    assert_eq!(
        p.plan(jobs, Command::Deploy).unwrap().release.jobs,
        ["initialize"]
    );
    assert!(
        p.plan(jobs, Command::Dev)
            .unwrap_err()
            .message
            .contains("completion receipt")
    );
}

#[test]
fn app_private_delivery_never_expands_rights() {
    let p = Project::new();
    let source = r#"pub fn compose() -> app.App {
        let a = app.place("left","services/sync")
        let b = app.place("right","services/sync")
        let e = app.fixed(app.endpoint(b,"in",app.Stream),"127.0.0.1:9000")
        app.new("peer", [app.host(a),app.host(b),app.expose(e),app.private_env(a,"PEER",e,true)])
    }"#;
    let result = p.plan(source, Command::Deploy).unwrap();
    assert!(
        result
            .connect
            .exports
            .iter()
            .all(|f| f.kind == Kind::Export)
    );
    for (from, to) in [
        ("9000", "9001"),
        ("127.0.0.1", "127.0.0.2"),
        ("PEER", "OTHER"),
    ] {
        assert!(
            p.plan(&source.replace(from, to), Command::Deploy)
                .unwrap_err()
                .message
                .contains("grant")
        );
    }
    let entries = r#"pub fn compose() -> app.App {
        let a = app.program("client","desktop")
        let b = app.program("server","other")
        let e = app.program_endpoint(b,"in",app.Stream)
        app.new("notes",[app.entry(a),app.entry(b),app.default(a),app.expose(e),app.program_input(a,"NOTES_SYNC",e,true)])
    }"#;
    let dev = p.plan(entries, Command::Dev).unwrap();
    assert_eq!(dev.own.foreground.as_deref(), Some("client"));
    assert_eq!(dev.own.providers, ["server"]);
    assert!(
        p.plan(&entries.replace("NOTES_SYNC", "UNDECLARED"), Command::Dev)
            .unwrap_err()
            .message
            .contains("input outside requested Env grant")
    );
    let no_env = r#"pub fn compose() -> app.App {
        let a = app.program("client","cli")
        let b = app.program("server","other")
        let e = app.program_endpoint(b,"in",app.Stream)
        app.new("notes",[app.entry(a),app.entry(b),app.default(a),app.expose(e),app.program_input(a,"NOTES_SYNC",e,true)])
    }"#;
    assert!(
        p.plan(no_env, Command::Dev)
            .unwrap_err()
            .message
            .contains("missing Env parameter")
    );
    let c = p.capture(".").unwrap();
    let disconnected = Selection {
        disconnected: true,
        ..request(Command::Dev, &[])
    };
    assert!(
        evaluator()
            .check(&c, &disconnected)
            .unwrap_err()
            .message
            .contains("missing binding")
    );
    let offline = Selection {
        offline: true,
        ..request(Command::Dev, &[])
    };
    assert!(
        evaluator()
            .check(&c, &offline)
            .unwrap_err()
            .message
            .contains("offline")
    );
}

#[test]
fn app_revalidate_before_effects() {
    let p = Project::new();
    let plan = p.plan(NOTES, Command::Build).unwrap();
    assert!(plan.ship.artifact_digest.is_empty());
    assert!(plan.ship.input_digest.contains_key("editor"));
    let e = evaluator();
    e.revalidate(&plan).unwrap();
    p.write("art/themes/base", "blue");
    assert_eq!(e.revalidate(&plan).err().unwrap().category, "APP-STALE");
    p.write("art/themes/base", "ink");
    p.write("app.hirsel", RENDER);
    assert_eq!(e.revalidate(&plan).err().unwrap().category, "APP-STALE");
}

#[test]
fn app_program_argument_binding() {
    let p = Project::new();
    let source = r#"pub fn compose() -> app.App {
        let client = app.program("client", "cli")
        let daemon = app.program("daemon", "other")
        let ep = app.program_endpoint(daemon, "rpc", app.Stream)
        app.new("demo", [
            app.entry(client),
            app.default(client),
            app.local_program(daemon),
            app.expose(ep),
            app.program_argument(client, "endpoint", ep),
        ])
    }"#;
    let dev = p.plan(source, Command::Dev).unwrap();
    assert_eq!(dev.own.foreground.as_deref(), Some("client"));
    assert_eq!(dev.own.providers, ["daemon"]);
    assert_eq!(dev.connect.bindings.len(), 1);
    assert_eq!(dev.connect.bindings[0].consumer, "client");
    assert_eq!(dev.connect.bindings[0].slot, "endpoint");
    assert_eq!(dev.connect.bindings[0].provider, "daemon");
    assert_eq!(dev.connect.bindings[0].delivery, Kind::Argument);
    assert_eq!(dev.connect.bindings[0].source, Binding::Session);

    assert!(
        p.plan(source, Command::Run)
            .unwrap_err()
            .message
            .contains("missing binding")
    );
    assert!(
        p.plan(&source.replace("app.expose(ep),", ""), Command::Dev)
            .unwrap_err()
            .message
            .contains("missing or incompatible export")
    );
    let duplicate = source.replace(
        r#"app.program_argument(client, "endpoint", ep),"#,
        r#"app.program_argument(client, "endpoint", ep), app.program_argument(client, "endpoint", ep),"#,
    );
    let conflict = p.plan(&duplicate, Command::Dev).unwrap_err();
    assert!(conflict.message.contains("conflicting destination"));
    assert_eq!(conflict.sites.len(), 2);
    assert_ne!(conflict.sites[0].start, conflict.sites[1].start);

    // Dev-only LocalProgram stays excluded from plain default build.
    let build = p.plan(source, Command::Build).unwrap();
    assert_eq!(build.selected, ["client"]);
    assert!(build.ship.input_digest.contains_key("client"));
    assert!(!build.ship.input_digest.contains_key("daemon"));
    assert!(build.release.roots.is_empty());
}
