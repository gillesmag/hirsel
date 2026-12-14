use super::{Fixture, Peer, Root, fs, json};
use hirsel_compiler::ModulePolicy;
use hirsel_compiler::check_library::{CheckLibraryRequest, LibraryEntry};
use hirsel_core_ids::ContentHash;
use hirsel_pkg::package_content::Library;
use serde_json::Value;
use sha2::Digest as _;
use std::path::Path;

fn git_object(git: &Path, kind: &str, data: &[u8]) -> Vec<u8> {
    let mut bytes = format!("{kind} {}\0", data.len()).into_bytes();
    bytes.extend_from_slice(data);
    let id = sha1_checked::Sha1::digest(&bytes).to_vec();
    let hex = crate::registry_laws::hex(&id);
    let dir = git.join("objects").join(&hex[..2]);
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join(&hex[2..]),
        miniz_oxide::deflate::compress_to_vec_zlib(&bytes, 6),
    )
    .unwrap();
    id
}

fn member_tree(git: &Path, workspace: &Path, member: &str) -> Vec<u8> {
    let mut tree = Vec::new();
    for name in ["hirsel.hcfg", "lib.hirsel"] {
        tree.extend(format!("100644 {name}\0").as_bytes());
        tree.extend(git_object(
            git,
            "blob",
            &fs::read(workspace.join(member).join(name)).unwrap(),
        ));
    }
    git_object(git, "tree", &tree)
}

fn git_snapshot(workspace: &Path, repository: &Path) -> String {
    let git = repository.join(".git");
    let mut tree = b"40000 base\0".to_vec();
    tree.extend(member_tree(&git, workspace, "base"));
    tree.extend(b"100644 hirsel.hcfg\0");
    tree.extend(git_object(
        &git,
        "blob",
        b"pkg_v1.Workspace(members: [\"base\", \"left\"])\n",
    ));
    tree.extend(b"40000 left\0");
    tree.extend(member_tree(&git, workspace, "left"));
    let tree = crate::registry_laws::hex(&git_object(&git, "tree", &tree));
    let commit = format!(
        "tree {tree}\nauthor Test <test@example.test> 100 +0000\ncommitter Test <test@example.test> 100 +0000\n\nCommit the closure.\n"
    );
    let commit = crate::registry_laws::hex(&git_object(&git, "commit", commit.as_bytes()));
    fs::write(git.join("HEAD"), format!("{commit}\n")).unwrap();
    commit
}

/// The receiving registry's check of a real packed frame, under the confined
/// `check_library` worker (Landlock, sealed seccomp without exec, clone or
/// socket, delegated cgroup). The worker is handed only the frames it decodes:
/// no project directory, store, images or engine request. A malformed head under
/// its own root is refused by the shared `C` decoder, the same verdict in- and
/// out-of-process, deterministically, and leaves no job scratch behind.
pub(super) fn check_on_receiving_worker(head: &Library, children: &[(Root, Library)]) {
    use hirsel_compiler::Refusal;
    let scratch = tempfile::tempdir().unwrap();
    let jobs = scratch.path().join("jobs");
    let closure: Vec<_> = children
        .iter()
        .map(|(root, library)| LibraryEntry {
            root: ContentHash(root.0),
            content: &library.encoded,
        })
        .collect();
    let worker = std::env::var_os("HIRSEL_ENGINE_FREE_WORKER").expect("the registry check worker");
    let worker = hirsel_native_fixtures::workspace()
        .join(worker)
        .canonicalize()
        .unwrap();
    let service = ModulePolicy::resolve(None, &["host.compiler.workers=1"], 8 << 30)
        .unwrap()
        .service(worker.clone(), jobs.clone())
        .with_engine_free(worker);
    let check = |content: &[u8]| {
        let result = service.check_library(&CheckLibraryRequest {
            root: ContentHash(Root::of(content).0),
            content,
            closure: &closure,
            history: &[],
        });
        let left: Vec<_> = fs::read_dir(&jobs)
            .map(|dir| dir.map(|entry| entry.unwrap().file_name()).collect())
            .unwrap_or_default();
        assert!(left.is_empty(), "a check leaves job scratch {left:?}");
        result
    };
    let checked = check(&head.encoded).unwrap();
    assert_eq!(checked.header.identity, head.content.id.to_string());
    assert_eq!(checked.header.version, head.content.version.to_string());

    // One byte short, under the root of the shortened bytes: the root check
    // passes and the shared decoder refuses it.
    let malformed = bytes::Bytes::copy_from_slice(&head.encoded[..head.encoded.len() - 1]);
    let reason = hirsel_pkg::package_content::Content::decode_as(&malformed, false)
        .err()
        .expect("a truncated frame does not decode");
    let expected = format!("content {}: {reason}", Root::of(&malformed));
    for _ in 0..2 {
        match check(&malformed) {
            Err(Refusal::Rejected(said)) => assert_eq!(said.trim_end(), expected),
            other => panic!("expected the decoder's refusal {expected:?}, got {other:?}"),
        }
    }
}

#[test]
fn publish_local_git_proves_the_exact_closure_and_cold_install_needs_no_git() {
    let fixture = Fixture::new();
    let peer = Peer::start();
    fixture.configure(&peer);
    peer.state.lock().unwrap().exact_chain = true;
    let dir = fixture.dir.path();
    let mount = dir.join("private-publisher-repository");
    let commit = git_snapshot(&dir.join("workspace"), &mount);
    let mount_text = mount.to_str().unwrap();
    let locator = format!(
        r#"Git(url: "file://{mount_text}", rev: "{commit}", reference: None, dir: Some("left"))"#
    );
    let packed = fixture.run(
        "workspace/left",
        &[
            "pack",
            "--offline",
            "-o",
            "left.hpkg",
            "--libraries",
            fixture.libraries.to_str().unwrap(),
        ],
    );
    assert_eq!(packed.0, Some(0), "{packed:?}");
    let expected_left = packed
        .1
        .lines()
        .next()
        .unwrap()
        .split_whitespace()
        .last()
        .unwrap();
    let parent = dir.join("external");
    fs::create_dir(&parent).unwrap();
    fs::write(
        parent.join("lib.hirsel"),
        "pub fn one() -> u64 { left.lib.one() }\n",
    )
    .unwrap();
    let manifest = |root: &str, source: &str, selection: &str| {
        format!(
            r#"
pkg_v1.Package(name: "fixture.test/root", version: "1.2.3", min_hirsel: "0.6.0",
    charge: ChargeV1, sources: [("lib.hirsel", "lib")],
    dependencies: [("left", Published(package: "fixture.test/left", major: 1,
        root: "{root}", locator: {source}, authority: [Clock, Net]))], {selection})
"#
        )
    };
    let producer = parent.join("hirsel.hcfg");
    fs::write(&producer, manifest(expected_left, &locator, "")).unwrap();
    let absent = fixture.publish("external", &[]);
    assert_eq!(absent.0, Some(3), "{absent:?}");
    assert!(
        absent.2.contains("fixture.test/left@1")
            && absent.2.contains("no authenticated release locator"),
        "{absent:?}"
    );
    assert_eq!(peer.state.lock().unwrap().submissions, 0);

    for member in ["base", "left"] {
        let published = fixture.publish(&format!("workspace/{member}"), &[]);
        assert_eq!(published.0, Some(0), "{published:?}");
    }
    let (left, base) = {
        let state = peer.state.lock().unwrap();
        (state.committed["left"].1, state.committed["base"].1)
    };
    assert_eq!(left.to_string(), expected_left);
    let wrong_root = "bb".repeat(32);
    for (edit, diagnostic) in [
        (None, "fixture.test/base@1 1.2.3"),
        (
            Some((1_usize, "fixture.test/wrong@1")),
            "fixture.test/left@1",
        ),
        (Some((2, "1.2.4")), "fixture.test/left@1 1.2.3"),
        (Some((4, wrong_root.as_str())), "fixture.test/left@1"),
    ] {
        let other = Peer::start();
        fixture.configure(&other);
        {
            let original = peer.state.lock().unwrap();
            let mut state = other.state.lock().unwrap();
            let mut row: Value = serde_json::from_slice(&original.rows[2]).unwrap();
            if let Some((field, wrong)) = edit {
                row[field] = json!(wrong);
                state.rows.push(original.rows[1].clone());
                state.committed.insert("base".into(), (1, base));
            }
            let index = state.rows.len() as u64;
            state.rows.push(serde_json::to_vec(&row).unwrap());
            state.committed.insert("left".into(), (index, left));
        }
        let refused = fixture.publish("external", &[]);
        assert_eq!(refused.0, Some(3), "{refused:?}");
        assert!(
            refused.2.contains(diagnostic)
                && refused.2.contains("no authenticated release locator"),
            "{refused:?}"
        );
        assert_eq!(other.state.lock().unwrap().submissions, 0);
    }
    fixture.route_to(&peer);

    let unused = "sha256:".to_owned() + &"bb".repeat(32);
    let selected = format!(
        r#"selections: Some([("fixture.test/left@1", Selection(root: "{left}", locator: {locator})), ("fixture.test/unused@1", Selection(root: "{unused}", locator: {locator}))]),"#
    );
    let registry = format!(r#"Registry("https://{}")"#, peer.authority);
    for text in [
        manifest(expected_left, &locator, ""),
        manifest(expected_left, &registry, &selected),
    ] {
        fs::write(&producer, &text).unwrap();
        let dry = fixture.publish("external", &["--dry-run", "--json"]);
        assert_eq!(dry.0, Some(0), "{dry:?}");
        let result = &serde_json::from_str::<Value>(&dry.1).unwrap()["result"];
        let mut ordered = [left, base];
        ordered.sort_unstable();
        assert_eq!(
            result["frames"],
            json!([
                result["root"],
                ordered[0].to_string(),
                ordered[1].to_string()
            ])
        );
        assert_eq!(result["child_roots"], json!([]));
        assert_eq!(result["planned_child_roots"], json!([]));
        let published = fixture.publish("external", &[]);
        assert_eq!(published.0, Some(0), "{published:?}");
        assert_eq!(fs::read_to_string(&producer).unwrap(), text);
    }
    {
        let state = peer.state.lock().unwrap();
        for root in [state.committed["root"].1, left, base] {
            let data = &state.frames[&crate::registry_laws::hex(&root.0)];
            let (actual, library) =
                Library::read_frame(&data[..], Some(data.len() as u64)).unwrap();
            assert_eq!(actual, root);
            for needle in ["file://", mount_text] {
                assert!(
                    !library
                        .encoded
                        .windows(needle.len())
                        .any(|window| window == needle.as_bytes())
                );
            }
        }
        let signed = String::from_utf8_lossy(&state.intent["root"]);
        assert!(!signed.contains("file://"));
        assert!(!signed.contains(mount_text));
    }
    fs::remove_dir_all(&mount).unwrap();
    let cold = dir.join("cold-store");
    assert!(!cold.exists());
    let added = fixture.run(
        "recipe",
        &[
            "add",
            "fixture.test/root@1.2.3",
            "--package-store",
            cold.to_str().unwrap(),
            "--libraries",
            fixture.libraries.to_str().unwrap(),
        ],
    );
    assert_eq!(added.0, Some(0), "{added:?}");
    let checked = fixture.run(
        "recipe",
        &[
            "check",
            "--frozen",
            "--package-store",
            cold.to_str().unwrap(),
            "--libraries",
            fixture.libraries.to_str().unwrap(),
        ],
    );
    assert_eq!(checked.0, Some(0), "{checked:?}");
}
