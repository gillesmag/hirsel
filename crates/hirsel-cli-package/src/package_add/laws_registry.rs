mod minimum_laws;
use crate::registry_laws::{Server, auth, bundle, compress, frame_path, hex, merkle, note, route};
use hirsel_native_fixtures::process::{request_command_at, tape_request_output};
use hirsel_pkg::package_content::{Binding, Content, Id, Root, Source};
use hirsel_pkg::package_manifest::name::Version;
use hirsel_pkg_registry::registry_verify::notes::Log;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

const HOST: &str = "alpha.test";
const NAME: &str = "fixture.test/json";
const NOW: u64 = 1_000_000;
const WAIT: u64 = 259_200;
const APP: &str = "pub fn main() -> Result[(), Exit] { Ok(()) }\n";
const LIB: &str = "pub fn value() -> u64 { 7u64 }\n";

#[test]
fn outside_archive_refusal_names_observed_bytes_and_limit() {
    use super::{ARCHIVE_LIMIT, EditFailure, read_outside};

    let file = tempfile::NamedTempFile::new().unwrap();
    let amount = ARCHIVE_LIMIT as u64 + 9;
    file.as_file().set_len(amount).unwrap();
    let error = read_outside(file.path(), "big.hpack").unwrap_err();
    let failure = error
        .downcast_ref::<EditFailure>()
        .expect("a typed archive budget refusal");
    let diagnostic = &failure.diagnostics[0];
    assert!(diagnostic.message.contains("big.hpack"), "{diagnostic:?}");
    assert_eq!(
        diagnostic.repair,
        Some(hirsel_envelope::RepairFact::BudgetExceeded {
            knob: None,
            amount: Some(hirsel_envelope::BudgetAmount::Number(amount)),
            limit: ARCHIVE_LIMIT as u64,
            unit: "bytes".into(),
        })
    );
}

struct Catalog<'a> {
    server: &'a Server,
    rows: Vec<Vec<u8>>,
    hints: BTreeMap<String, Vec<Value>>,
}

impl Catalog<'_> {
    fn publish(
        &mut self,
        name: &str,
        version: &str,
        source: &str,
        time: u64,
        bindings: BTreeMap<String, (Id, Binding)>,
    ) -> Root {
        self.publish_at(name, version, source, time, bindings, "0.5.0")
    }

    fn publish_at(
        &mut self,
        name: &str,
        version: &str,
        source: &str,
        time: u64,
        bindings: BTreeMap<String, (Id, Binding)>,
        minimum: &str,
    ) -> Root {
        let (id, version, root, bytes) = library_at(name, version, source, bindings, minimum);
        self.server
            .serve(HOST, &frame_path(root), compress(&bytes, 1, false));
        let row = json!([
            "release",
            id.to_string(),
            version.to_string(),
            minimum,
            hex(&root.0),
            "fixture",
            null,
            "1",
            "1",
            "aa".repeat(32),
            "bb".repeat(32),
            "128",
            auth()
        ]);
        let index = self.rows.len();
        self.rows.push(serde_json::to_vec(&row).unwrap());
        let size = self.rows.len();
        self.hints.entry(name.into()).or_default().push(json!([
            version.to_string(),
            minimum,
            index.to_string(),
            size.to_string()
        ]));
        self.server.serve(
            HOST,
            &format!("/versions/{name}"),
            serde_json::to_vec(&self.hints[name]).unwrap(),
        );
        self.server.serve(
            HOST,
            &format!("/log/heads/{size}"),
            note(
                HOST,
                Log::Release,
                size as u64,
                merkle(&self.rows),
                Some(time),
            ),
        );
        serve_log(self.server, Log::Release, &self.rows, true);
        root
    }
}

fn library(
    name: &str,
    version: &str,
    source: &str,
    bindings: BTreeMap<String, (Id, Binding)>,
) -> (Id, Version, Root, Vec<u8>) {
    library_at(name, version, source, bindings, "0.5.0")
}

fn library_at(
    name: &str,
    version: &str,
    source: &str,
    bindings: BTreeMap<String, (Id, Binding)>,
    minimum: &str,
) -> (Id, Version, Root, Vec<u8>) {
    let version = Version::parse(version).unwrap();
    let id = Id {
        name: name.into(),
        major: version.major,
    };
    let module = name.rsplit('/').next().unwrap();
    let content = Content {
        assets: Default::default(),
        comptime: Default::default(),
        id: id.clone(),
        version: version.clone(),
        min_hirsel: hirsel_core_ids::hirsel_version::Core::parse(minimum).unwrap(),
        bindings,
        files: [(
            format!("{module}.hirsel"),
            Source {
                module: vec![module.into()],
                bytes: source.as_bytes().to_vec().into(),
            },
        )]
        .into(),
        foreign: BTreeMap::new(),
    };
    let (root, bytes) = content.inventory().unwrap().encode().unwrap();
    (id, version, root, bytes)
}

fn serve_log(server: &Server, log: Log, rows: &[Vec<u8>], entries: bool) {
    let size = rows.len();
    let prefix = log.prefix();
    server.serve(
        HOST,
        &format!("/{prefix}/checkpoint"),
        note(HOST, log, size as u64, merkle(rows), Some(NOW)),
    );
    if size != 0 {
        let hashes = rows
            .iter()
            .flat_map(|row| merkle(std::slice::from_ref(row)))
            .collect();
        server.serve(HOST, &format!("/{prefix}/tile/0/000.p/{size}"), hashes);
        if entries {
            server.serve(
                HOST,
                &format!("/{prefix}/tile/entries/000.p/{size}"),
                bundle(rows),
            );
        }
    }
}

fn invoke(server: &Server, dir: &Path, now: u64, args: &[&str], expected: i32) -> String {
    invoke_at(server, dir, dir, now, args, expected)
}

fn invoke_at(
    server: &Server,
    dir: &Path,
    cwd: &Path,
    now: u64,
    args: &[&str],
    expected: i32,
) -> String {
    let child = command_at(server, dir, cwd, now, args);
    let (status, out, err) = tape_request_output(child);
    assert_eq!(status, Some(expected), "{args:?}\n{out}\n{err}");
    format!("{out}\n{err}")
}

fn command_at(
    server: &Server,
    dir: &Path,
    cwd: &Path,
    now: u64,
    args: &[&str],
) -> std::process::Command {
    let mut command: Vec<String> = args.iter().map(ToString::to_string).collect();
    command.extend([
        "--package-store".into(),
        dir.join("packages").display().to_string(),
    ]);
    let mut child = request_command_at(&hirsel_native_fixtures::process::harness(), &command, cwd);
    server.route(&mut child, dir);
    child
        .env("XDG_CONFIG_HOME", dir.join("config"))
        .env("XDG_CACHE_HOME", dir.join("cache"))
        .env("HIRSEL_TEST_REGISTRY_SECONDS", now.to_string());
    child
}

fn config(dir: &Path, preview: bool) {
    fs::create_dir_all(dir.join("config/hirsel")).unwrap();
    fs::write(
        dir.join("config/hirsel/config.hcfg"),
        route("*", HOST, preview, 3),
    )
    .unwrap();
}

fn snapshot(dir: &Path) -> [Option<Vec<u8>>; 2] {
    ["hirsel.hcfg", "hirsel.lock"].map(|name| fs::read(dir.join(name)).ok())
}

mod network_feedback;

#[test]
fn update_plan_names_exact_pin_even_when_binder_hints_are_missing() {
    let server = Server::start();
    let scratch = tempfile::tempdir().unwrap();
    let dir = scratch.path();
    config(dir, false);
    fs::write(dir.join("hirsel.hcfg"), "pkg_v1.Package(name: \"local/app\", version: \"1.0.0\", min_hirsel: \"0.5.0\", charge: ChargeV1, sources: [(\"main.hirsel\", \"main\")], dependencies: [])\n").unwrap();
    fs::write(dir.join("main.hirsel"), APP).unwrap();
    let mut catalog = Catalog {
        server: &server,
        rows: Vec::new(),
        hints: BTreeMap::new(),
    };
    let old = catalog.publish(NAME, "1.0.0", LIB, NOW - WAIT - 1, BTreeMap::new());
    serve_log(&server, Log::Status, &[], true);
    invoke(&server, dir, NOW, &["add", NAME, "--as", "j"], 0);
    let next = catalog.publish(NAME, "1.0.1", LIB, NOW - WAIT, BTreeMap::new());
    let bindings: BTreeMap<_, _> = [(
        "json".into(),
        (
            Id {
                name: NAME.into(),
                major: 1,
            },
            Binding::Exact(old),
        ),
    )]
    .into();
    let binder = "fixture.test/wrap";
    let (_, _, wrap, frame) = library(binder, "1.0.0", LIB, bindings.clone());
    server.serve(HOST, &frame_path(wrap), compress(&frame, 1, false));
    let manifest = dir.join("hirsel.hcfg");
    let wrapped = fs::read_to_string(&manifest).unwrap().replace(
        "dependencies: [",
        &format!("dependencies: [(\"wrap\", Published(package: \"{binder}\", major: 1, root: \"{wrap}\", locator: Registry(\"https://alpha.test\"), authority: [])), "),
    );
    fs::write(manifest, wrapped).unwrap();
    let before = snapshot(dir);
    let args = ["update", "j", "--plan"];
    let blocker = format!(
        "{NAME}@1 1.0.1 {next} is blocked because {binder}@1 -> {NAME}@1 pins {old} exactly"
    );
    let refused = invoke(&server, dir, NOW, &args, 2);
    assert!(refused.contains(&blocker), "{refused}");
    assert!(
        refused.contains("no version hints for fixture.test/wrap"),
        "{refused}"
    );
    assert_eq!(snapshot(dir), before);

    assert_eq!(catalog.publish(binder, "1.0.0", LIB, NOW, bindings), wrap);
    let planned = invoke(&server, dir, NOW, &args, 0);
    assert!(planned.contains(&blocker), "{planned}");
    assert_eq!(snapshot(dir), before);
}

#[test]
fn g6_cli_named_add_update_audit() {
    let server = Server::start();
    let scratch = tempfile::tempdir().unwrap();
    let dir = scratch.path();
    config(dir, false);
    fs::write(dir.join("hirsel.hcfg"),"pkg_v1.Package(name: \"local/app\", version: \"1.0.0\", min_hirsel: \"0.5.0\", charge: ChargeV1, sources: [(\"main.hirsel\", \"main\")], dependencies: [])\n").unwrap();
    fs::write(dir.join("main.hirsel"), APP).unwrap();
    let mut catalog = Catalog {
        server: &server,
        rows: vec![],
        hints: BTreeMap::new(),
    };
    let old = catalog.publish(NAME, "0.3.0", LIB, NOW - WAIT + 1, BTreeMap::new());
    let mut status = Vec::new();
    serve_log(&server, Log::Status, &status, true);
    let run = |args: &[&str], status| invoke(&server, dir, NOW, args, status);
    let pristine = snapshot(dir);
    let blocked = run(&["add", NAME, "--json"], 75);
    assert!(
        blocked.contains(r#""code":"registry_cooldown""#),
        "{blocked}"
    );
    assert_eq!(snapshot(dir), pristine);
    let add = invoke(&server, dir, NOW + 1, &["add", NAME, "--as", "j"], 0);
    assert!(add.contains(&old.to_string()), "{add}");
    let pinned = snapshot(dir);

    let frozen = ["audit", "--frozen"];
    server.take();
    invoke(&server, dir, NOW + 86_401, &frozen, 2);
    assert_eq!(server.take(), (vec![], 0));
    run(&frozen, 0);
    assert_eq!(server.take(), (vec![], 0));
    let cache = dir.join("packages/registry");
    fs::rename(&cache, dir.join("verified")).unwrap();
    run(&frozen, 2);
    assert_eq!(server.take(), (vec![], 0));
    fs::rename(dir.join("verified"), cache).unwrap();

    let fix = catalog.publish(NAME, "0.3.1", LIB, NOW - 7200, BTreeMap::new());
    // A valid locator and a matching bundle cannot authorize a frame under a
    // signed fork or an expired head, even when their HTTP reads race.
    server.take();
    server.serve(
        HOST,
        "/log/checkpoint",
        note(
            HOST,
            Log::Release,
            1,
            merkle(&catalog.rows[1..2]),
            Some(NOW),
        ),
    );
    let audit = run(&["audit", "--json"], 2);
    assert!(audit.contains(r#""code":"registry_trust""#), "{audit}");
    assert!(audit.contains("Keep the local checkpoint"), "{audit}");
    assert!(run(&["update", "j@0.3.1"], 2).contains("does not extend"));
    assert!(!server.take().0.iter().any(|p| p.contains("/c/")));
    assert_eq!(snapshot(dir), pinned);
    server.serve(
        HOST,
        "/log/checkpoint",
        note(
            HOST,
            Log::Release,
            2,
            merkle(&catalog.rows),
            Some(NOW - 86_401),
        ),
    );
    assert!(run(&["update", "j@0.3.1"], 2).contains("freshness"));
    assert!(!server.take().0.iter().any(|p| p.contains("/c/")));
    assert_eq!(snapshot(dir), pinned);
    catalog.publish(NAME, "0.4.0", LIB, NOW - 7200, BTreeMap::new());
    status.push(
        serde_json::to_vec(&json!([
            "retire",
            hex(&old.0),
            null,
            "security",
            "incorrect input validation",
            "23",
            auth()
        ]))
        .unwrap(),
    );
    serve_log(&server, Log::Status, &status, false);
    assert!(run(&["update"], 2).contains("unavailable"));
    assert_eq!(snapshot(dir), pinned);
    serve_log(&server, Log::Status, &status, true);
    let audit = run(&["audit"], 2);
    assert!(
        audit.contains("retired (security: incorrect input validation)"),
        "{audit}"
    );
    assert!(audit.contains("hirsel update --plan"), "{audit}");
    assert!(audit.contains("registry cooldown"), "{audit}");
    let error = run(&["update"], 75);
    let fix_hex = hex(&fix.0);
    assert!(
        !dir.join("packages")
            .join(&fix_hex[..2])
            .join(&fix_hex[2..])
            .exists(),
        "refused young frame was installed"
    );
    assert!(error.contains("j 0.3.0 is retired (security: incorrect input validation).\nj 0.3.1 was published 2 h ago, inside the 72 h wait.\nTo take it now: hirsel update j@0.3.1"),"{error}");
    assert_eq!(snapshot(dir), pinned);
    run(&["update", "j@0.4.0"], 2);
    assert_eq!(snapshot(dir), pinned);

    // The second member binding constrains json to the exact old root.
    let edges = [(
        "json".into(),
        (
            Id {
                name: NAME.into(),
                major: 0,
            },
            Binding::Exact(old),
        ),
    )]
    .into();
    let wrap = catalog.publish("fixture.test/wrap", "1.0.0", LIB, NOW - WAIT, edges);
    let manifest = dir.join("hirsel.hcfg");
    let original = fs::read_to_string(&manifest).unwrap();
    let constrained_manifest = original.replace("dependencies: [",&format!("dependencies: [(\"wrap\", Published(package: \"fixture.test/wrap\", major: 1, root: \"{wrap}\", locator: Registry(\"https://alpha.test\"), authority: [])), "));
    fs::write(&manifest, constrained_manifest).unwrap();
    let constrained = snapshot(dir);
    for operand in ["j@0.3.1", "j"] {
        let rejected = run(&["update", operand, "--plan"], 2);
        assert!(
            rejected.contains("no eligible registry release")
                && rejected.contains(&format!(
                    "fixture.test/wrap@1 -> fixture.test/json@0 pins {old} exactly"
                )),
            "{rejected}"
        );
        assert_eq!(snapshot(dir), constrained);
    }
    fs::write(&manifest, &original).unwrap();
    run(&["update", "j@0.3.1"], 0);
    assert!(
        fs::read_to_string(&manifest)
            .unwrap()
            .contains(&fix.to_string())
    );

    run(&["update"], 0);

    let osv = "OSV-HIRSEL-123";
    let mut document = json!({"affected":[{"package":{"ecosystem":"Hirsel","name":NAME},"versions":["0.3.1"]}],
        "aliases":["CVE-123"],"id":osv,"modified":"2026-11-22T00:00:00Z","severity":[{"score":"high","type":"fixture"}]});
    let mut prior = Value::Null;
    for withdrawn in [false, true] {
        if withdrawn {
            document["withdrawn"] = json!("2026-11-23T00:00:00Z");
            document["modified"] = document["withdrawn"].clone();
        }
        let evidence = serde_json::to_vec(&document).unwrap();
        let digest = hex(&Sha256::digest(&evidence));
        server.serve(HOST, &format!("/e/{digest}"), evidence);
        let entry = serde_json::to_vec(&json!([
            "advise",
            hex(&fix.0),
            prior,
            osv,
            digest,
            "24",
            auth()
        ]))
        .unwrap();
        prior = json!(hex(&merkle(std::slice::from_ref(&entry))));
        status.push(entry);
        serve_log(&server, Log::Status, &status, true);
        let audit = run(&["audit", "--json"], if withdrawn { 0 } else { 2 });
        assert_eq!(audit.contains(osv), !withdrawn, "{audit}");
        if !withdrawn {
            for field in ["CVE-123", "high", "2026-11-22"] {
                assert!(audit.contains(field), "{audit}");
            }
        }
    }

    // A valid replacement removes an export called by the consumer.
    catalog.publish(
        NAME,
        "0.3.3",
        "pub fn other() -> u64 { 42u64 }\n",
        NOW,
        BTreeMap::new(),
    );
    fs::write(
        dir.join("main.hirsel"),
        format!("{APP}pub fn uses() -> u64 {{ j.value() }}\n"),
    )
    .unwrap();
    let before = snapshot(dir);
    assert!(run(&["update", "j@0.3.3"], 2).contains("does not check"));
    assert_eq!(snapshot(dir), before);
    catalog.publish(
        NAME,
        "0.3.4",
        "pub fn value() -> u64 { 7u64 }\npub fn count(e: Env) -> u64 { env.len(e) }\n",
        NOW,
        BTreeMap::new(),
    );
    let denied = run(&["update", "j@0.3.4"], 1);
    assert!(denied.contains("authority"), "{denied}");
    assert_eq!(snapshot(dir), before);

    let pre = catalog.publish(NAME, "1.1.0-rc.1", LIB, NOW - 100, BTreeMap::new());
    let safe = catalog.publish(
        "fixture.test/tools",
        "2.0.0",
        LIB,
        NOW - WAIT,
        BTreeMap::new(),
    );
    catalog.publish(
        "fixture.test/tools",
        "2.0.1",
        "pub fn count(e: Env) -> u64 { env.len(e) }\n",
        NOW - WAIT,
        BTreeMap::new(),
    );
    let before = snapshot(dir);
    let denied = run(&["add", "fixture.test/tools@2.0.1", "--json"], 4);
    assert!(denied.contains(r#""code":"needs_allow""#), "{denied}");
    assert_eq!(snapshot(dir), before);
    let add = run(&["add", "fixture.test/tools@2", "--json"], 0);
    assert!(add.contains(&safe.to_string()), "{add}");
    let part = run(&["add", "fixture.test/json@1", "--as", "next"], 2);
    assert!(part.contains("no eligible"), "{part}");
    let exact = run(&["add", "fixture.test/json@1.1.0-rc.1", "--as", "next"], 0);
    assert!(exact.contains(&pre.to_string()), "{exact}");

    run(&["update", "next"], 0);

    // Only a transitive floor names this identity. The requested release has
    // never been a manifest row or the tested root of an edge.
    let child_name = "fixture.test/child";
    let tested = catalog.publish(child_name, "0.3.1", LIB, NOW - WAIT, BTreeMap::new());
    let selected = catalog.publish(child_name, "0.3.2", LIB, NOW - 3600, BTreeMap::new());
    catalog.publish(child_name, "0.4.0", LIB, NOW - WAIT, BTreeMap::new());
    let floors = [(
        "child".into(),
        (
            Id {
                name: child_name.into(),
                major: 0,
            },
            Binding::Floor {
                tested,
                minor: 3,
                patch: 1,
            },
        ),
    )]
    .into();
    catalog.publish("fixture.test/reader", "1.0.0", LIB, NOW - WAIT, floors);
    run(&["add", "fixture.test/reader@1.0.0"], 0);
    let retired_child = serde_json::to_vec(&json!([
        "retire",
        hex(&tested.0),
        null,
        "security",
        "replace child",
        "25",
        auth()
    ]))
    .unwrap();
    let predecessor = hex(&merkle(std::slice::from_ref(&retired_child)));
    status.push(retired_child);
    serve_log(&server, Log::Status, &status, true);
    let before = snapshot(dir);
    let refusal = run(&["update", child_name], 75);
    assert!(
        refusal.contains("To take it now: hirsel update fixture.test/child@0.3.2"),
        "{refusal}"
    );
    let young_frame = hex(&selected.0);
    assert!(
        !dir.join("packages")
            .join(&young_frame[..2])
            .join(&young_frame[2..])
            .exists()
    );
    assert_eq!(snapshot(dir), before);
    status.push(
        serde_json::to_vec(&json!([
            "reinstate",
            hex(&tested.0),
            predecessor,
            "reviewed",
            "26",
            auth()
        ]))
        .unwrap(),
    );
    serve_log(&server, Log::Status, &status, true);
    let with_floor = snapshot(dir);
    let crossing = run(&["update", "fixture.test/child@0.4.0"], 2);
    assert!(
        crossing.contains("no eligible registry release"),
        "{crossing}"
    );
    assert_eq!(snapshot(dir), with_floor);
    server.take();
    run(&["update", "fixture.test/child@0.3.2"], 0);
    let (requests, _) = server.take();
    let hints: Vec<_> = requests
        .iter()
        .filter(|path| path.contains("/versions/"))
        .collect();
    assert_eq!(hints, [&format!("{HOST}/versions/{child_name}")]);
    let text = fs::read_to_string(&manifest).unwrap();
    assert!(
        text.split_whitespace()
            .collect::<String>()
            .contains("selections:Some([")
            && text.contains(&selected.to_string()),
        "{text}"
    );

    config(dir, true);
    let preview = run(&["audit"], 0);
    let label = "single-operator signed-log wipeable preview (quorum 0), unwitnessed";
    assert!(preview.contains(label), "{preview}");
    let (row, intent) = crate::registry_laws::signed_takedown(
        HOST,
        "fixture.test",
        fix.0,
        prior,
        "fixture removal",
        3,
    );
    server.serve(
        HOST,
        &format!("/e/{}", hex(&Sha256::digest(&intent))),
        intent,
    );
    let head = serde_json::to_vec(&row).unwrap();
    status.push(head);
    serve_log(&server, Log::Status, &status, true);
    let audit = run(&["audit"], 2);
    assert!(
        audit.contains("taken down (legal: fixture removal)"),
        "{audit}"
    );
    let fix_hex = hex(&fix.0);
    let cached = dir.join("packages").join(&fix_hex[..2]).join(&fix_hex[2..]);
    fs::remove_file(&cached).unwrap();
    server.take();
    let refused = run(&["fetch"], 2);
    assert!(refused.contains("taken down"), "{refused}");
    assert!(!cached.exists());
    assert!(
        !server
            .take()
            .0
            .contains(&format!("{HOST}{}", frame_path(fix)))
    );
}

#[test]
fn cold_floor_proofs_reuse_the_authenticated_release_bundle() {
    let server = Server::start();
    let scratch = tempfile::tempdir().unwrap();
    let dir = scratch.path();
    config(dir, false);
    fs::write(dir.join("hirsel.hcfg"), "pkg_v1.Package(name: \"local/app\", version: \"1.0.0\", min_hirsel: \"0.5.0\", charge: ChargeV1, sources: [(\"main.hirsel\", \"main\")], dependencies: [])\n").unwrap();
    fs::write(dir.join("main.hirsel"), APP).unwrap();
    let mut catalog = Catalog {
        server: &server,
        rows: vec![],
        hints: BTreeMap::new(),
    };
    let mut bindings = BTreeMap::new();
    for i in 0..24 {
        let alias = format!("child{i}");
        let name = format!("fixture.test/{alias}");
        let root = catalog.publish(&name, "1.0.0", LIB, NOW - WAIT, BTreeMap::new());
        bindings.insert(
            alias,
            (
                Id { name, major: 1 },
                Binding::Floor {
                    tested: root,
                    minor: 0,
                    patch: 0,
                },
            ),
        );
    }
    catalog.publish(NAME, "1.0.0", LIB, NOW - WAIT, bindings);
    serve_log(&server, Log::Status, &[], true);
    invoke(&server, dir, NOW, &["add", "fixture.test/json@1.0.0"], 0);
    let (requests, connections) = server.take();
    let hints: Vec<_> = requests
        .iter()
        .enumerate()
        .filter(|(_, p)| p.contains("/versions/fixture.test/child"))
        .map(|(i, _)| i)
        .collect();
    let frames: Vec<_> = requests
        .iter()
        .enumerate()
        .filter(|(_, p)| p.contains("/c/"))
        .map(|(i, _)| i)
        .collect();
    assert!(
        hints.is_empty(),
        "proved pins performed discovery: {hints:?}"
    );
    assert_eq!(frames.len(), 25);
    assert_eq!(
        requests
            .iter()
            .filter(|p| p.contains("/log/tile/entries/"))
            .count(),
        1
    );
    assert!((2..=8).contains(&connections), "{connections} connections");
}

#[test]
fn decimal_hints_skip_skew_and_unrelated_advisory_lag() {
    let server = Server::start();
    let scratch = tempfile::tempdir().unwrap();
    let dir = scratch.path();
    config(dir, false);
    fs::write(dir.join("hirsel.hcfg"), "pkg_v1.Package(name: \"local/app\", version: \"1.0.0\", min_hirsel: \"0.5.0\", charge: ChargeV1, sources: [(\"main.hirsel\", \"main\")], dependencies: [])\n").unwrap();
    fs::write(dir.join("main.hirsel"), APP).unwrap();
    let mut catalog = Catalog {
        server: &server,
        rows: vec![],
        hints: BTreeMap::new(),
    };
    let nested = "fixture.test/json/other";
    let root = catalog.publish(nested, "1.0.0", LIB, NOW - WAIT, BTreeMap::new());
    catalog.publish(NAME, "1.0.0", LIB, NOW - WAIT, BTreeMap::new());
    let nested_path = format!("/versions/{nested}");
    server.serve(HOST, &nested_path, b"[]".to_vec());
    let doc = serde_json::to_vec(&json!({"id":"OSV-LAG","modified":"2026-01-01","affected":[{"package":{"name":nested,"ecosystem":"Hirsel"},"versions":["1.0.0"]}]})).unwrap();
    let digest = hex(&Sha256::digest(&doc));
    server.serve(HOST, &format!("/e/{digest}"), doc);
    let rows = [serde_json::to_vec(&json!([
        "advise",
        hex(&root.0),
        null,
        "OSV-LAG",
        digest,
        "24",
        auth()
    ]))
    .unwrap()];
    serve_log(&server, Log::Status, &rows, true);
    server.serve(
        HOST,
        &format!("/versions/{NAME}"),
        br#"[["4.0.0","0.5.0","8","9"],["3.0.0","0.5.0","1","4"],["2.0.0","0.5.0","0","1"],["1.0.0","0.5.0","1","2"]]"#.to_vec(),
    );
    invoke(&server, dir, NOW, &["add", NAME], 0);
    server.serve(
        HOST,
        &nested_path,
        br#"[["1.0.0","0.5.0","0","1"]]"#.to_vec(),
    );
    invoke(&server, dir, NOW, &["add", nested], 0);
    let audit = invoke(&server, dir, NOW, &["audit", "--frozen"], 2);
    assert!(audit.contains("OSV-LAG"), "{audit}");
}

/// Bug: a young-only refusal named no way forward, though an exact version bypasses the age wait
/// (registry.md section 5). The refusal must name the newest eligible release, and that command
/// must succeed.
#[test]
fn young_only_add_names_the_exact_add_that_works() {
    let server = Server::start();
    let scratch = tempfile::tempdir().unwrap();
    let dir = scratch.path();
    config(dir, false);
    fs::write(dir.join("hirsel.hcfg"), "pkg_v1.Package(name: \"local/app\", version: \"1.0.0\", min_hirsel: \"0.5.0\", charge: ChargeV1, sources: [(\"main.hirsel\", \"main\")], dependencies: [])\n").unwrap();
    fs::write(dir.join("main.hirsel"), APP).unwrap();
    let mut catalog = Catalog {
        server: &server,
        rows: vec![],
        hints: BTreeMap::new(),
    };
    catalog.publish(NAME, "0.3.0", LIB, NOW - 7200, BTreeMap::new());
    let newest = catalog.publish(NAME, "0.3.1", LIB, NOW - 7200, BTreeMap::new());
    serve_log(&server, Log::Status, &[], true);
    let pristine = snapshot(dir);
    let refusal = invoke(&server, dir, NOW, &["add", NAME, "--as", "j"], 75);
    let hint = "fixture.test/json 0.3.1 was published 2 h ago.\nTo take it now: hirsel add fixture.test/json@0.3.1 --as j";
    assert!(refusal.contains(hint), "{refusal}");
    assert_eq!(snapshot(dir), pristine);
    let command = hint.rsplit_once("hirsel ").unwrap().1;
    let args: Vec<&str> = command.split(' ').collect();
    invoke(&server, dir, NOW, &args, 0);
    let manifest = fs::read_to_string(dir.join("hirsel.hcfg")).unwrap();
    assert!(manifest.contains(&newest.to_string()), "{manifest}");
}

/// Bug: `add` verified every registry row of the workspace, so a row in an unrelated member
/// whose root is local and absent from the registry failed the add with "no version hints".
/// Rows the add does not change must not touch the registry.
#[test]
fn add_leaves_unrelated_member_rows_unverified() {
    let server = Server::start();
    let scratch = tempfile::tempdir().unwrap();
    let dir = scratch.path();
    config(dir, false);
    let local = "fixture.test/local";
    let (_, _, local_root, local_bytes) = library(local, "1.0.0", LIB, BTreeMap::new());
    hirsel_pkg::package_store::PackageStore::new(Some(dir.join("packages")))
        .unwrap()
        .install_entry(local_root, &local_bytes)
        .unwrap();
    fs::write(
        dir.join("hirsel.hcfg"),
        "pkg_v1.Workspace(members: [\"app\", \"ui\"])\n",
    )
    .unwrap();
    for (member, dependencies) in [
        ("app", String::new()),
        (
            "ui",
            format!(
                "(\"local\", Published(package: \"{local}\", major: 1, root: \"{local_root}\", locator: Registry(\"https://{HOST}\"), authority: []))"
            ),
        ),
    ] {
        fs::create_dir(dir.join(member)).unwrap();
        fs::write(dir.join(member).join("hirsel.hcfg"), format!("pkg_v1.Package(name: \"local/{member}\", version: \"1.0.0\", min_hirsel: \"0.5.0\", charge: ChargeV1, sources: [(\"main.hirsel\", \"main\")], dependencies: [{dependencies}])\n")).unwrap();
        fs::write(dir.join(member).join("main.hirsel"), APP).unwrap();
    }
    let mut catalog = Catalog {
        server: &server,
        rows: vec![],
        hints: BTreeMap::new(),
    };
    let added = catalog.publish(NAME, "1.0.0", LIB, NOW - WAIT, BTreeMap::new());
    serve_log(&server, Log::Status, &[], true);
    server.take();
    invoke_at(&server, dir, &dir.join("app"), NOW, &["add", NAME], 0);
    let (requests, _) = server.take();
    assert!(
        !requests.iter().any(|path| path.contains(local)),
        "{requests:?}"
    );
    let manifest = fs::read_to_string(dir.join("app/hirsel.hcfg")).unwrap();
    assert!(manifest.contains(&added.to_string()), "{manifest}");
}

/// The `--allow` law: a non-empty reach is never written without `--allow` covering it,
/// whoever the caller is. Bug caught: `add` binding a package that reaches Net and Env
/// with a ceiling the caller never named (the old carry-over or a silent `[]` that a
/// later edit widens), or prompting/holding instead of refusing with the exact list.
/// Oracle: the fixture's reach is hand-derived from its source, where `ping` spends
/// its `Net` through `host.connect` and its `Env` through `env.len`, so the card's reach
/// is exactly {Net, Env} (GRANT_NAMES order) and the pure package's is empty.
#[test]
fn add_writes_a_reach_only_under_a_covering_allow() {
    use hirsel_pkg::package_manifest::{Dependency, Manifest};
    const REACHING: &str = "pub fn ping(n: Net, e: Env, addr: Addr) -> Result[Socket, NetError] waits {\n    let _ = env.len(e)\n    host.connect(n, addr, Never)\n}\n";
    let server = Server::start();
    let scratch = tempfile::tempdir().unwrap();
    let dir = scratch.path();
    config(dir, false);
    fs::write(dir.join("hirsel.hcfg"),"pkg_v1.Package(name: \"local/app\", version: \"1.0.0\", min_hirsel: \"0.5.0\", charge: ChargeV1, sources: [(\"main.hirsel\", \"main\")], dependencies: [])\n").unwrap();
    fs::write(dir.join("main.hirsel"), APP).unwrap();
    let mut catalog = Catalog {
        server: &server,
        rows: vec![],
        hints: BTreeMap::new(),
    };
    let net = catalog.publish(
        "fixture.test/net",
        "1.0.0",
        REACHING,
        NOW - WAIT,
        BTreeMap::new(),
    );
    catalog.publish(
        "fixture.test/pure",
        "1.0.0",
        LIB,
        NOW - WAIT,
        BTreeMap::new(),
    );
    serve_log(&server, Log::Status, &[], true);
    let reach = ["Net", "Env"];
    let mask = |kinds: &[&str]| {
        kinds
            .iter()
            .map(|kind| 1u32 << hirsel_pkg::grant::kind(kind).unwrap())
            .fold(0, |all, bit| all | bit)
    };
    // The agent contract: stdin closed, no terminal prompt, one JSON object on stdout.
    let add = |args: &[&str], expected: i32| -> Value {
        let mut command: Vec<String> = args.iter().map(ToString::to_string).collect();
        command.extend([
            "--json".into(),
            "--package-store".into(),
            dir.join("packages").display().to_string(),
        ]);
        let mut child =
            request_command_at(&hirsel_native_fixtures::process::harness(), &command, dir);
        server.route(&mut child, dir);
        child
            .stdin(std::process::Stdio::null())
            .env("XDG_CONFIG_HOME", dir.join("config"))
            .env("XDG_CACHE_HOME", dir.join("cache"))
            .env("HIRSEL_TEST_REGISTRY_SECONDS", NOW.to_string());
        let (status, out, err) = tape_request_output(child);
        assert_eq!(status, Some(expected), "{args:?}\n{out}\n{err}");
        let receipt: Value = serde_json::from_str(&out).unwrap_or_else(|e| panic!("{e}\n{out}"));
        assert_eq!(receipt["exit"], expected, "{receipt}");
        receipt
    };
    let ceiling = |alias: &str| {
        let manifest = Manifest::parse(
            &fs::read(dir.join("hirsel.hcfg")).unwrap(),
            &dir.join("hirsel.hcfg"),
        )
        .unwrap();
        match manifest.package.unwrap().dependencies.get(alias) {
            Some(Dependency::Published(_, _, _, ceiling)) => Some(*ceiling),
            _ => None,
        }
    };
    let pristine = snapshot(dir);
    for allow in [None, Some("Env")] {
        let mut args = vec!["add", "fixture.test/net@1.0.0"];
        args.extend(allow.iter().flat_map(|allow| ["--allow", *allow]));
        let refused = add(&args, 4);
        assert_eq!(refused["error"]["code"], "needs_allow", "{refused}");
        let detail = refused["error"]["message"].as_str().unwrap();
        assert!(
            detail.ends_with(&format!("--allow {}", reach.join(","))),
            "{detail}"
        );
        // D6: the rerun is the same command line with the named list in place of `--allow`.
        let store = dir.join("packages").display().to_string();
        assert_eq!(
            refused["next"],
            json!([{
                "kind": "argv",
                "argv": ["hirsel", "add", "fixture.test/net@1.0.0", "--json", "--package-store",
                    store, "--allow", reach.join(",")],
                "summary": "rerun with consent",
            }]),
            "{refused}"
        );
        assert_eq!(refused["result"]["consent"]["card"]["reach"], json!(reach));
        assert_eq!(refused["result"]["consent"]["root"], net.to_string());
        assert_eq!(
            snapshot(dir),
            pristine,
            "{allow:?} wrote a manifest or lock"
        );
    }
    add(&["add", "fixture.test/net@1.0.0", "--allow", "Env,Net"], 0);
    assert_eq!(ceiling("net"), Some(mask(&reach)));
    // Re-adding the bound row names no list, so it may not keep the ceiling it has.
    let bound = snapshot(dir);
    add(&["add", "fixture.test/net@1.0.0"], 4);
    assert_eq!(snapshot(dir), bound);
    // An empty reach binds with an empty ceiling and needs no flag.
    let pure = add(&["add", "fixture.test/pure@1.0.0"], 0);
    assert_eq!(pure["result"]["consent"]["card"]["reach"], json!([]));
    assert_eq!(ceiling("pure"), Some(0));
    // 5399: the applied registry add's result is exactly the published payload, consent included.
    let described = hirsel_cli_args::describe(hirsel_cli_args::named("add").unwrap());
    let payload = &described["result"]["payload"];
    let mut published: Vec<&str> = ["fields", "optional_fields"]
        .iter()
        .flat_map(|key| payload[key].as_array().unwrap())
        .map(|field| field.as_str().unwrap())
        .collect();
    published.sort_unstable();
    let mut written: Vec<&str> = pure["result"]
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    written.sort_unstable();
    assert_eq!(written, published, "{pure}");
}
