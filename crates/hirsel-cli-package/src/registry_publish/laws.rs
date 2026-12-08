use crate::registry_laws::{bundle, merkle, note, route};
use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64};
use hirsel_native_fixtures::process::{CHILD_MARK, request_command_at};
use hirsel_pkg::package_content::{Binding, Content, Root};
use hirsel_pkg::package_docs::{DocsDigest, Document, PackageDocs};
use hirsel_pkg_registry::registry_verify::notes::Log;
use ring::signature::{ED25519, Ed25519KeyPair, KeyPair, UnparsedPublicKey};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::os::unix::{fs::PermissionsExt, process::CommandExt};
use std::path::Path;
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::Duration;

mod admin;
mod agents;
mod diagnostics;
mod local_git;
mod signers;

const ORDER: [&str; 4] = ["base", "left", "right", "root"];
const SOURCE: &str = "0123456789012345678901234567890123456789";
const CA: &[u8] = include_bytes!("../../../hirsel-core-rt/testdata/tls/sts-ca.pem");

fn key_snapshot(root: &Path) -> BTreeMap<std::path::PathBuf, (u32, Option<Vec<u8>>)> {
    fn visit(
        root: &Path,
        path: &Path,
        rows: &mut BTreeMap<std::path::PathBuf, (u32, Option<Vec<u8>>)>,
    ) {
        if !path.exists() {
            return;
        }
        let meta = fs::symlink_metadata(path).unwrap();
        rows.insert(
            path.strip_prefix(root).unwrap().to_owned(),
            (
                meta.permissions().mode(),
                meta.is_file().then(|| fs::read(path).unwrap()),
            ),
        );
        if meta.is_dir() {
            for child in fs::read_dir(path).unwrap() {
                visit(root, &child.unwrap().path(), rows);
            }
        }
    }
    let mut rows = BTreeMap::new();
    visit(root, root, &mut rows);
    rows
}

#[test]
fn publish_agent_exits_without_stdin_or_a_terminal() {
    let fixture = Fixture::new();
    let refusal = |args: &[&str], exit, code| {
        let output = fixture.run("recipe", args);
        assert_eq!(output.0, Some(exit), "{output:?}");
        let report: Value = serde_json::from_str(&output.1).expect("one JSON object on stdout");
        assert_eq!(report["v"], 2, "{report}");
        assert_eq!(report["exit"], exit, "{report}");
        assert_eq!(report["error"]["code"], code, "{report}");
    };
    refusal(
        &["publish", "--json", "--generation", "1"],
        2,
        "invalid_input",
    );
    refusal(&["publish", "--json", "--key"], 2, "invalid_input");
    refusal(&["registry", "publish", "--json"], 2, "invalid_input");
    for args in [
        &["publish", "--no-recovery", "--json"][..],
        &[
            "registry",
            "enroll",
            "fixture.test",
            "--no-recovery",
            "--json",
        ],
        &[
            "registry",
            "enroll",
            "fixture.test",
            "--ci",
            "build.yml",
            "--json",
        ],
        &[
            "registry",
            "enroll",
            "fixture.test",
            "--generate-owner",
            "--generate-owner",
            "--json",
        ],
    ] {
        refusal(args, 2, "invalid_input");
    }
}

#[test]
fn diamond_workspace_retries_the_middle_upload() {
    let fixture = Fixture::new();
    let peer = Peer::start();
    fixture.configure(&peer);
    let failed = fixture.publish("workspace", &["--workspace"]);
    assert!(
        failed.0 != Some(0) && failed.2.contains("unavailable"),
        "{failed:?}"
    );
    assert!(
        failed
            .2
            .contains(r#"committed: ["fixture.test/base@1","fixture.test/left@1"]"#),
        "{failed:?}"
    );
    assert!(
        failed.2.contains(r#"unattempted: ["fixture.test/root@1"]"#),
        "{failed:?}"
    );
    let before = peer.state.lock().unwrap().snapshot();
    assert_eq!(before.0, ORDER[..3]);
    assert_eq!(before.1.len(), 2);

    let retry = fixture.publish("workspace", &["--workspace"]);
    assert_eq!(retry.0, Some(0), "{retry:?}");
    let after = peer.state.lock().unwrap().snapshot();
    assert_eq!(after.0, [ORDER[..3].to_vec(), ORDER.to_vec()].concat());
    assert_eq!(after.1.len(), 4);
    for (member, release) in before.1 {
        assert_eq!(after.1[&member], release);
    }
    let mut roots: Vec<_> = after.1.values().map(|(_, root)| *root).collect();
    roots.sort();
    roots.dedup();
    assert_eq!(roots.len(), 4);
}

#[test]
fn dry_workspace_jobs_are_planned_not_authenticated_child_releases() {
    let fixture = Fixture::new();
    let peer = Peer::start();
    fixture.configure(&peer);
    let output = fixture.publish("workspace", &["--workspace", "--dry-run", "--json"]);
    assert_eq!(output.0, Some(0), "{output:?}");
    let result: Value = serde_json::from_str(&output.1).unwrap();
    let jobs = result["result"]["members"].as_array().unwrap();
    assert_eq!(jobs[1]["planned_child_roots"], json!([jobs[0]["root"]]));
    assert_eq!(jobs[1]["child_roots"], json!([]));
    assert_eq!(peer.state.lock().unwrap().submissions, 0);
}

#[test]
fn workspace_job_cannot_supply_a_child_at_another_receiving_log() {
    let fixture = Fixture::new();
    let peer = Peer::start();
    let other = Peer::start();
    fixture.configure(&peer);
    let root = fixture.dir.path().join("workspace");
    for member in ["base", "left", "right"] {
        let path = root.join(member).join("hirsel.hcfg");
        let text = fs::read_to_string(&path).unwrap();
        fs::write(
            path,
            text.replace("fixture.test/base", "fixture.test/tenant/base"),
        )
        .unwrap();
    }
    let pin = |prefix, authority, legal| {
        route(prefix, authority, true, legal)
            .trim_start_matches("user_v1.Config(routes: [")
            .trim_end_matches("])")
            .to_owned()
    };
    for (authority, diagnostic) in [
        (&other.authority, "with different log trust"),
        (&peer.authority, "contradictory registry trust"),
    ] {
        let config = format!(
            "user_v1.Config(routes: [{}{}])",
            pin("fixture.test/*", &peer.authority, 42),
            pin("fixture.test/tenant/*", authority, 43),
        );
        fs::write(fixture.dir.path().join("config/hirsel/config.hcfg"), config).unwrap();
        let output = fixture.publish("workspace", &["--workspace"]);
        assert_ne!(output.0, Some(0), "{output:?}");
        assert!(output.2.contains(diagnostic), "{output:?}");
        assert_eq!(peer.state.lock().unwrap().submissions, 0);
        assert_eq!(other.state.lock().unwrap().submissions, 0);
    }
}

#[test]
fn workspace_members_publish_their_own_descriptions() {
    let fixture = Fixture::new();
    let peer = Peer::start();
    fixture.configure(&peer);
    let root = fixture.dir.path().join("workspace");
    fs::write(
        root.join("hirsel.hcfg"),
        "pkg_v1.Workspace(members: [\"left\", \"base\"])\n",
    )
    .unwrap();
    let published = fixture.publish("workspace", &["--workspace"]);
    assert_eq!(published.0, Some(0), "{published:?}");
    let descriptions: Vec<(String, String)> = peer
        .state
        .lock()
        .unwrap()
        .rows
        .iter()
        .map(|row| serde_json::from_slice::<Value>(row).unwrap())
        .filter(|row| row[0] == "release")
        .map(|row| {
            let text = |i: usize| row[i].as_str().unwrap().to_owned();
            (text(1), text(5))
        })
        .collect();
    assert_eq!(
        descriptions,
        [
            ("fixture.test/base@1", "The shared base."),
            ("fixture.test/left@1", "Gauche, the left arm, é."),
        ]
        .map(|(id, text)| (id.to_owned(), text.to_owned()))
    );
}

#[test]
fn pack_and_publish_ignore_test_only_dependencies() {
    let fixture = Fixture::new();
    let root = fixture.dir.path().join("workspace");
    let member = "workspace/base";
    let manifest = root.join("base/hirsel.hcfg");
    let bare_manifest = fs::read_to_string(&manifest).unwrap();
    fs::write(
        root.join("hirsel.hcfg"),
        r#"pkg_v1.Workspace(members: ["base", "probe"])"#,
    )
    .unwrap();
    fs::create_dir(root.join("probe")).unwrap();
    fs::write(
        root.join("probe/hirsel.hcfg"),
        bare_manifest.replace("fixture.test/base", "fixture.test/probe"),
    )
    .unwrap();
    fs::copy(root.join("base/lib.hirsel"), root.join("probe/lib.hirsel")).unwrap();
    let run = |args: &[&str]| {
        let mut args = args.to_vec();
        args.extend(["--libraries", fixture.libraries.to_str().unwrap()]);
        let output = fixture.run(member, &args);
        assert_eq!(output.0, Some(0), "{output:?}");
        output.1
    };
    let bare = run(&["pack", "--offline", "-o", "bare.hpkg"]);
    let production_lock = root.join("hirsel.lock");
    let lock_bytes = fs::read(&production_lock).unwrap();
    // The proof runs on an archive outside the publisher's workspace. This
    // checks that the compiler can consume those bytes without a manifest or lock.
    let proof = fixture.dir.path().join("proof");
    fs::create_dir(&proof).unwrap();
    fs::copy(root.join("base/bare.hpkg"), proof.join("proof.hpkg")).unwrap();
    let result = fixture.run(
        "proof",
        &[
            "check",
            "proof.hpkg",
            "--store",
            "compiler",
            "--libraries",
            fixture.libraries.to_str().unwrap(),
        ],
    );
    assert_eq!(result.0, Some(0), "{result:?}");
    assert!(!proof.join("hirsel.lock").exists());

    fs::write(
        &manifest,
        format!(
            r#"{}, tests: Some(Tests(sources: [("probe.hirsel", "lib")], root_limit: None,
            grants: [], runs: [], dependencies: Some([("probe", Path(package: "fixture.test/probe",
                major: 1, path: "../probe", authority: []))]))))"#,
            bare_manifest.strip_suffix(')').unwrap(),
        ),
    )
    .unwrap();
    fs::write(
        root.join("base/probe.hirsel"),
        "@test\nfn use_probe() -> Result[(), ()] { assert(probe.lib.one() == 1u64); Ok(()) }\n",
    )
    .unwrap();
    run(&["check", "--offline"]);
    let test_lock = root.join("hirsel.test.lock");
    fs::remove_file(&test_lock).unwrap();

    assert_eq!(run(&["pack", "--frozen", "-o", "tested.hpkg"]), bare);
    assert_eq!(
        fs::read(root.join("base/tested.hpkg")).unwrap(),
        fs::read(root.join("base/bare.hpkg")).unwrap(),
    );
    let peer = Peer::start();
    fixture.configure(&peer);
    let published = fixture.publish(member, &[]);
    assert_eq!(published.0, Some(0), "{published:?}");
    let state = peer.state.lock().unwrap();
    assert_eq!(state.posts, ["base"]);
    let published_root = state.committed["base"].1;
    assert_eq!(
        bare,
        format!("fixture.test/base@1 1.2.3 {published_root}\n")
    );
    assert_eq!(fs::read(production_lock).unwrap(), lock_bytes);
    assert!(!test_lock.exists());
}

/// G-51 at the submit boundary: each member's README.md and USAGE.md travel as the payload
/// whose digest the publisher signs in the intent, and editing them leaves every code root
/// unchanged. Oversized or non-UTF-8 documents refuse before any submission.
#[test]
fn publish_signs_docs_digests_without_moving_code_roots() {
    let published = |docs: &[(&str, &str, &[u8])]| {
        let fixture = Fixture::new();
        let peer = Peer::start();
        fixture.configure(&peer);
        let root = fixture.dir.path().join("workspace");
        fs::write(
            root.join("hirsel.hcfg"),
            "pkg_v1.Workspace(members: [\"left\", \"base\"])\n",
        )
        .unwrap();
        for (member, name, bytes) in docs {
            fs::write(root.join(member).join(name), bytes).unwrap();
        }
        let output = fixture.publish("workspace", &["--workspace"]);
        let state = peer.state.lock().unwrap();
        (
            output,
            state.committed.clone(),
            state.docs.clone(),
            state.posts.len(),
        )
    };
    let (output, bare, docs, _) = published(&[]);
    assert_eq!(output.0, Some(0), "{output:?}");
    assert!(docs.is_empty());
    let readme = "# Base\n\nUntrusted publisher text, é.\n";
    let (output, documented, docs, _) = published(&[
        ("base", "README.md", readme.as_bytes()),
        ("left", "USAGE.md", b"left.one()\n"),
    ]);
    assert_eq!(output.0, Some(0), "{output:?}");
    assert_eq!(documented, bare, "docs never move a code root");
    let base = PackageDocs::decode(&docs["base"]).unwrap();
    assert_eq!(base.root(), documented["base"].1);
    assert_eq!(base.document(Document::Readme), Some(readme));
    assert_eq!(base.document(Document::Usage), None);
    let left = PackageDocs::decode(&docs["left"]).unwrap();
    assert_eq!(left.document(Document::Usage), Some("left.one()\n"));
    assert_eq!(left.document(Document::Readme), None);
    assert_ne!(base.digest(), DocsDigest::of(&docs["left"]));

    let oversized = vec![b'a'; 64 << 10];
    for (bytes, reason) in [
        (&oversized[..], "docs entry exceeds 65536 bytes"),
        (
            &b"ok\xff"[..],
            "README.md is not UTF-8 (invalid byte at offset 2)",
        ),
    ] {
        let (output, committed, _, posts) = published(&[("base", "README.md", bytes)]);
        assert_ne!(output.0, Some(0), "{output:?}");
        assert!(output.2.contains(reason), "{output:?}");
        assert!(committed.is_empty() && posts == 0, "{output:?}");
    }
}

#[test]
fn workspace_refuses_unpublishable_members_before_contact() {
    let fixture = Fixture::new();
    let peer = Peer::start();
    fixture.configure(&peer);
    let root = fixture.dir.path();
    let members = root.join("workspace/hirsel.hcfg");
    fs::write(
        &members,
        "pkg_v1.Workspace(members: [\"base\", \"left\", \"right\", \"root\", \"no\"])\n",
    )
    .unwrap();
    fs::create_dir(root.join("workspace/no")).unwrap();
    let manifest = root.join("workspace/no/hirsel.hcfg");
    let run = |name: &str, omit_version: bool, source: &str, extra: &str, expected: &str| {
        fs::write(&manifest, format!(
            "pkg_v1.Package(name: {name:?}, {}charge: ChargeV1, sources: [(\"no.hirsel\", \"no\")], {})\n",
            if omit_version { "" } else { "version: \"1.0.0\", min_hirsel: \"0.5.0\", " }, if extra.is_empty() { "dependencies: []," } else { extra },
        )).unwrap();
        fs::write(root.join("workspace/no/no.hirsel"), source).unwrap();
        let result = fixture.publish("workspace", &["--workspace"]);
        assert!(
            result.0 != Some(0) && result.2.contains(expected),
            "{result:?}"
        );
        assert_eq!(peer.state.lock().unwrap().connections, 0, "{result:?}");
    };
    let valid = "pub fn one() -> u64 { 1u64 }\n";
    run("local/no", false, valid, "", "scoped");
    run("no", false, valid, "", "scoped");
    run("fixture.test/no", true, valid, "", "version");
    run(
        "fixture.test/no",
        false,
        valid,
        "dependencies: [(\"outside\", Path(package: \"fixture.test/outside\", major: 1, path: \"../../outside\", authority: []))],",
        "is not a member",
    );
    run(
        "fixture.test/no",
        false,
        "pub fn one() -> u64 { missing }\n",
        "",
        "does not check",
    );
}

fn write_registry_dependency(fixture: &Fixture, peer: &Peer, root: Root) {
    let dir = fixture.dir.path().join("external");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("lib.hirsel"), "pub fn one() -> u64 { 2u64 }\n").unwrap();
    fs::write(
        dir.join("hirsel.hcfg"),
        format!(
            r#"pkg_v1.Package(
    name: "fixture.test/left",
    version: "1.2.3",
    min_hirsel: "0.5.0",
    charge: ChargeV1,
    sources: [("lib.hirsel", "lib")],
    dependencies: [
        ("base", Published(
            package: "fixture.test/base",
            major: 1,
            root: "{root}",
            locator: Registry("https://{}"),
            authority: [],
        )),
    ],
)
"#,
            peer.authority,
        ),
    )
    .unwrap();
}

fn check_registry_dependency(fixture: &Fixture, peer: &Peer) {
    let (_, root) = peer.state.lock().unwrap().committed["base"];
    write_registry_dependency(fixture, peer, root);
    peer.state.lock().unwrap().misdirect_hint = true;
    let refused = fixture.publish("external", &[]);
    assert!(
        refused.0 != Some(0) && refused.2.contains("no authenticated release locator"),
        "{refused:?}"
    );
    assert_eq!(peer.state.lock().unwrap().posts, ["base"]);

    peer.state.lock().unwrap().misdirect_hint = false;
    let accepted = fixture.publish("external", &[]);
    assert_eq!(accepted.0, Some(0), "{accepted:?}");
    assert_eq!(peer.state.lock().unwrap().posts, ["base", "left"]);
}

#[test]
fn single_publish_and_recipe_publish_use_distinct_commands() {
    let fixture = Fixture::new();
    let peer = Peer::start();
    peer.state.lock().unwrap().cache_checkpoints = true;
    fixture.configure(&peer);
    let single = fixture.publish("workspace/base", &[]);
    assert_eq!(single.0, Some(0), "{single:?}");
    let recipe = fixture.run(
        "recipe",
        &[
            "build",
            ".",
            "--emit",
            "recipe",
            "--libraries",
            fixture.libraries.to_str().unwrap(),
            "--code-store",
            fixture.dir.path().join("code").to_str().unwrap(),
            "--store",
            fixture.dir.path().join("objects").to_str().unwrap(),
        ],
    );
    assert_eq!(recipe.0, Some(0), "{recipe:?}");
    let hash = recipe.1.trim();
    assert_eq!(hash.len(), 64, "{recipe:?}");
    assert!(hash.bytes().all(|b| b.is_ascii_hexdigit()), "{recipe:?}");
    assert_eq!(peer.state.lock().unwrap().snapshot().0, ["base"]);
    let help = fixture.run("recipe", &["help", "publish", "--json"]);
    assert_eq!(help.0, Some(0), "{help:?}");
    let help: Value = serde_json::from_str(&help.1).unwrap();
    assert_eq!(help["result"]["name"], "publish");
    assert!(
        help["result"]["options"]
            .as_array()
            .unwrap()
            .iter()
            .any(|option| { option["names"] == json!(["--workspace"]) })
    );
    check_registry_dependency(&fixture, &peer);
}

fn percent_decoded(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut at = 0;
    while at < bytes.len() {
        if bytes[at] == b'%' {
            out.push(u8::from_str_radix(&text[at + 1..at + 3], 16).unwrap());
            at += 3;
        } else {
            out.push(bytes[at]);
            at += 1;
        }
    }
    String::from_utf8(out).unwrap()
}

fn key_subject(public_key: &[u8]) -> Value {
    json!(["ed25519", BASE64.encode(public_key)])
}

fn scope_bind(grants: &[Value]) -> Vec<u8> {
    let owner = grants
        .iter()
        .find(|grant| grant[0] == "owner")
        .expect("an owner grant");
    serde_json::to_vec(&json!([
        "scope-bind",
        "fixture.test",
        grants,
        "ab".repeat(32),
        "100",
        [owner[1], "cd".repeat(32), null, BASE64.encode([0; 64])]
    ]))
    .unwrap()
}

fn pem(label: &str, der: &[u8]) -> String {
    let body = BASE64.encode(der);
    let lines: Vec<&str> = body
        .as_bytes()
        .chunks(64)
        .map(|line| std::str::from_utf8(line).unwrap())
        .collect();
    format!(
        "-----BEGIN {label}-----\n{}\n-----END {label}-----\n",
        lines.join("\n")
    )
}

fn put(out: &mut Vec<u8>, bytes: &[u8]) {
    out.extend((bytes.len() as u32).to_be_bytes());
    out.extend(bytes);
}

/// A compact JWS carrying `claims`, as a CI job's token reads to its holder.
fn jws(claims: &Value) -> String {
    use base64::engine::general_purpose::URL_SAFE_NO_PAD;
    [
        URL_SAFE_NO_PAD.encode(br#"{"alg":"RS256","typ":"JWT"}"#),
        URL_SAFE_NO_PAD.encode(serde_json::to_vec(claims).unwrap()),
        URL_SAFE_NO_PAD.encode(b"signature"),
    ]
    .join(".")
}

struct Fixture {
    dir: tempfile::TempDir,
    libraries: std::path::PathBuf,
    /// The subject of `signing.pem`, the scope's owner.
    owner: Value,
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir(root.join("workspace")).unwrap();
        fs::write(
            root.join("workspace/hirsel.hcfg"),
            "pkg_v1.Workspace(members: [\"root\", \"right\", \"left\", \"base\"])\n",
        )
        .unwrap();
        for (name, deps, description) in [
            (
                "root",
                &["right", "left"][..],
                r#"Joins \"left\" and \"right\"."#,
            ),
            ("right", &["base"][..], "The right arm of the diamond."),
            ("left", &["base"][..], "Gauche, the left arm, é."),
            ("base", &[][..], "The shared base."),
        ] {
            let member = root.join("workspace").join(name);
            fs::create_dir(&member).unwrap();
            let deps: Vec<_> = deps.iter().map(|dep| {
                let kinds = if *dep == "left" { "[Net, Clock]" } else { "[]" };
                format!(r#"("{dep}", Path(package: "fixture.test/{dep}", major: 1, path: "../{dep}", authority: {kinds}))"#)
            }).collect();
            let manifest = format!(
                r#"pkg_v1.Package(name: "fixture.test/{name}", version: "1.2.3", min_hirsel: "0.5.0", description: Some("{description}"),
                charge: ChargeV1, sources: [("lib.hirsel", "lib")], dependencies: [{}])"#,
                deps.join(", ")
            );
            fs::write(member.join("hirsel.hcfg"), manifest).unwrap();
            fs::write(member.join("lib.hirsel"), "pub fn one() -> u64 { 1u64 }\n").unwrap();
        }
        fs::create_dir(root.join("recipe")).unwrap();
        fs::write(root.join("recipe/hirsel.hcfg"),
            "pkg_v1.Package(name: \"local/recipe\", version: \"1.0.0\", min_hirsel: \"0.5.0\", charge: ChargeV1, sources: [(\"main.hirsel\", \"main\")], dependencies: [])\n").unwrap();
        fs::write(
            root.join("recipe/main.hirsel"),
            "pub fn main() -> Result[(), Exit] { Ok(()) }\n",
        )
        .unwrap();
        fs::write(root.join("ca.pem"), CA).unwrap();
        let pkcs8 = Ed25519KeyPair::generate_pkcs8(&ring::rand::SystemRandom::new()).unwrap();
        fs::write(root.join("signing.pem"), pem("PRIVATE KEY", pkcs8.as_ref())).unwrap();
        let owner = key_subject(
            Ed25519KeyPair::from_pkcs8(pkcs8.as_ref())
                .unwrap()
                .public_key()
                .as_ref(),
        );
        Self {
            dir,
            libraries: Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../core")
                .canonicalize()
                .unwrap(),
            owner,
        }
    }

    fn subject(&self) -> Value {
        self.owner.clone()
    }

    fn configure(&self, peer: &Peer) {
        self.configure_grants(peer, Vec::new());
    }

    /// Routes the scope to `peer` and binds it to `signing.pem` as owner and `grants`, in
    /// registry.md's grant-set order.
    fn configure_grants(&self, peer: &Peer, mut grants: Vec<Value>) {
        self.route_to(peer);
        grants.push(json!(["owner", self.owner]));
        grants.sort_by_key(|grant| serde_json::to_vec(&grant[1]).unwrap());
        peer.state.lock().unwrap().rows.push(scope_bind(&grants));
    }

    fn route_to(&self, peer: &Peer) {
        let conf = self.dir.path().join("config/hirsel");
        fs::create_dir_all(&conf).unwrap();
        fs::write(
            conf.join("config.hcfg"),
            route("fixture.test/*", &peer.authority, true, 42),
        )
        .unwrap();
    }

    fn publish(&self, dir: &str, extra: &[&str]) -> (Option<i32>, String, String) {
        let key = self.dir.path().join("signing.pem");
        let mut args = vec!["--key", key.to_str().unwrap()];
        args.extend_from_slice(extra);
        self.publish_as(dir, &args, &[])
    }

    /// `publish` with `extra` and only the signer sources `env` adds.
    fn publish_as(
        &self,
        dir: &str,
        extra: &[&str],
        env: &[(&str, String)],
    ) -> (Option<i32>, String, String) {
        let store = self.dir.path().join("store");
        let mut args = vec![
            "publish",
            "--source-commit",
            SOURCE,
            "--package-store",
            store.to_str().unwrap(),
            "--libraries",
            self.libraries.to_str().unwrap(),
        ];
        args.extend_from_slice(extra);
        self.run_env(dir, &args, env)
    }

    fn run(&self, dir: &str, args: &[&str]) -> (Option<i32>, String, String) {
        self.run_env(dir, args, &[])
    }

    /// Runs the CLI with no signer source but those in `env`.
    fn run_env(
        &self,
        dir: &str,
        args: &[&str],
        env: &[(&str, String)],
    ) -> (Option<i32>, String, String) {
        let root = self.dir.path();
        let args: Vec<_> = args.iter().map(|arg| (*arg).to_owned()).collect();
        let mut command = request_command_at(
            &hirsel_native_fixtures::process::harness(),
            &args,
            &root.join(dir),
        );
        // SAFETY: setsid is async-signal-safe in the forked child.
        unsafe {
            command.pre_exec(|| {
                if libc::setsid() == -1 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        for inherited in [
            "HTTPS_PROXY",
            "https_proxy",
            "ALL_PROXY",
            "all_proxy",
            "HTTP_PROXY",
            "http_proxy",
            "SSH_AUTH_SOCK",
            "HIRSEL_OWNER_KEY",
            "HIRSEL_SIGNING_KEY",
            "HIRSEL_ID_TOKEN",
            "ACTIONS_ID_TOKEN_REQUEST_URL",
            "ACTIONS_ID_TOKEN_REQUEST_TOKEN",
        ] {
            command.env_remove(inherited);
        }
        command
            .env("HIRSEL_TEST_PUBLISH_FIXTURE", "1")
            .env("REQUEST_CHILD_NO_STDIN", "1")
            .env("SSL_CERT_FILE", root.join("ca.pem"))
            .env_remove("SSL_CERT_DIR")
            .env("XDG_CONFIG_HOME", root.join("config"))
            .env("XDG_CACHE_HOME", root.join("cache"))
            .env("XDG_DATA_HOME", root.join("data"))
            .env("HOME", root.join("home"));
        for (name, value) in env {
            command.env(name, value);
        }
        let output = command.output().unwrap();
        let after = |bytes: &[u8]| {
            let text = String::from_utf8_lossy(bytes);
            text.split_once(CHILD_MARK)
                .unwrap_or_else(|| panic!("request child did not start: {output:?}"))
                .1
                .to_owned()
        };
        (
            output.status.code(),
            after(&output.stdout),
            after(&output.stderr),
        )
    }
}

include!("laws/peer.rs");
include!("laws/enroll_peer.rs");
include!("laws/status_peer.rs");
