//! Production deploy capture and staging with a private operator package store.
use hirsel_pkg::package_content::{Binding, Content, Id, Root, Source};
use hirsel_pkg::package_store::PackageStore;
use sha2::{Digest, Sha256};

const JS: &[u8] = b"export const wasm = new URL('./cmd.wasm', import.meta.url);";
const WASM: &[u8] = b"\0asm\x01\0\0\0";
const SELECT: &str =
    r#"LibraryAssets(dependency: "gfx", files: ["web/loader.js", "web/cmd.wasm"], to: "static")"#;

fn isolated_store() -> bool {
    const CHILD: &str = "HIRSEL_TEST_ASSET_STORE";
    if std::env::var_os(CHILD).is_some() {
        return true;
    }
    let temp = tempfile::tempdir().unwrap();
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", std::thread::current().name().unwrap()])
        .env(CHILD, "1")
        .env("XDG_CACHE_HOME", temp.path())
        .env("XDG_STATE_HOME", temp.path())
        .output()
        .unwrap();
    assert!(
        output.status.success() && String::from_utf8_lossy(&output.stdout).contains("1 passed"),
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    false
}

fn libraries() -> (Root, Root) {
    let store = PackageStore::new(None).unwrap();
    let mut content = Content {
        id: Id {
            name: "fixture.test/leaf".into(),
            major: 1,
        },
        version: hirsel_pkg::package_manifest::name::Version::parse("1.0.0").unwrap(),
        min_hirsel: hirsel_core_ids::hirsel_version::Core::new(0, 6, 0),
        comptime: Default::default(),
        bindings: Default::default(),
        files: [(
            "main.hirsel".into(),
            Source {
                module: vec!["main".into()],
                bytes: Default::default(),
            },
        )]
        .into(),
        foreign: Default::default(),
        assets: [("web/transitive.js".into(), b"transitive".to_vec().into())].into(),
    };
    let install = |c: &Content| {
        let (root, bytes) = c.inventory().unwrap().encode().unwrap();
        store.install_entry(root, &bytes).unwrap();
        root
    };
    let leaf = install(&content);
    content
        .bindings
        .insert("leaf".into(), (content.id.clone(), Binding::Exact(leaf)));
    content.id.name = "fixture.test/direct".into();
    content.assets = [
        ("web/loader.js".into(), JS.to_vec().into()),
        ("web/cmd.wasm".into(), WASM.to_vec().into()),
        ("unselected.js".into(), b"unselected".to_vec().into()),
    ]
    .into();
    (install(&content), leaf)
}

fn published(root: Root) -> String {
    format!(
        r#"Published(package: "fixture.test/direct", major: 1, root: "{root}", locator: Store, authority: [])"#
    )
}

#[test]
fn deploy_assets_end_to_end_dotfiles_decoupled_from_source_bytes_and_symlink_refused() {
    use super::{finite::Envelope, submit};
    use crate::{
        launcher::{
            assets::AssetStager,
            session::{Attempt, Event, Group, ManifestFile, Wire},
        },
        operator::*,
    };
    use hirsel_cli_args::{Action, Invocation, parse};
    use hirsel_core_driver::code_store::{CodeStore, ObjectKind};
    use hirsel_core_ids::{ContentHash, DefPath};
    use hirsel_core_ir::{
        Identity,
        release_recipe::{Backend, Export, Launch, Recipe, Serve},
    };
    use std::{
        fs,
        io::{Read, Write},
        os::{
            fd::{AsFd, OwnedFd},
            unix::{
                fs::{PermissionsExt, symlink},
                net::{UnixListener, UnixStream},
            },
        },
        path::Path,
        thread,
    };

    fn make_writable(path: &Path) {
        if let Ok(meta) = fs::symlink_metadata(path) {
            if meta.file_type().is_symlink() {
                return;
            }
            if meta.is_dir() {
                let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o700));
                if let Ok(entries) = fs::read_dir(path) {
                    for entry in entries.flatten() {
                        make_writable(&entry.path());
                    }
                }
            } else {
                let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o600));
            }
        }
    }

    if !isolated_store() {
        return;
    }
    let (direct, leaf) = libraries();
    let authority: u128 = 0x55556666777788889999aaaabbbbcccc;
    let hi = (authority >> 64) as u64;
    let lo = authority as u64;

    let temp = crate::operator_cli::test_root::operator_test_root();
    let root = temp.path().to_owned();

    let state = root.join("state");
    fs::create_dir_all(&state).unwrap();
    fs::set_permissions(&state, fs::Permissions::from_mode(0o700)).unwrap();

    // Intentionally set a tiny `source_bytes` (256 B) while staging an 8 KiB asset bundle
    // to prove static assets are decoupled from `host.operator.source_bytes`.
    let limits = hirsel_core_driver::code_admission::limits::control_limits();
    let policy = crate::launch_settings::HostPolicy {
        source_bytes: 256,
        ..Default::default()
    };
    crate::launcher::admit::write_envelope(&state, &limits, policy).unwrap();
    let (read_limits, policy) = crate::launcher::admit::read_envelope(&state).unwrap();
    let bounds = super::bounds::to_wire(&read_limits, policy, &state).unwrap();

    let code_dir = root.join("code-store");
    let store = CodeStore::new(&code_dir);
    let recipe = Recipe {
        exports: vec![Export::serve(
            Identity::plain(DefPath::from_full("hub@1/main/main").unwrap()),
            ContentHash::default(),
            ContentHash::default(),
            Serve::Program,
        )],
        groups: vec![],
        inline_groups: vec![],
        packs: vec![],
        bodies: vec![],
        sources: Vec::new(),
        values: vec![],
        foreign_modules: vec![],
        foreign_archives: vec![],
        root_reaches_native: false,
        opaque_spawns: vec![],
        toolchain: vec![],
        prepared: vec![],
        launch: Launch {
            backend: Backend::Cranelift,
            target: bounds.target.clone(),
            root_limit: 1,
            n_place: 1,
            exit_status: false,
            accepts_place_links: false,
            sizing: None,
            grants: vec![hirsel_core_ir::release_recipe::GrantBinding {
                ordinal: 0,
                kind: hirsel_core_ids::launch::GrantKind::Dir,
                values: vec![hirsel_core_ids::launch::read_only_dir_slot("static").unwrap()],
                archive: None,
                policy: None,
            }],
        },
    };
    let recipe_hash = store
        .put(ObjectKind::Recipe, &recipe.encode())
        .unwrap()
        .hash;
    let recipe_hex = recipe_hash.to_string();

    // Build an asset tree containing dot-prefixed dirs/files AND a payload > source_bytes.
    let app_dir = root.join("app");
    let build_dir = app_dir.join("web/build");
    fs::create_dir_all(build_dir.join(".svelte-kit/immutable")).unwrap();
    fs::create_dir_all(build_dir.join(".well-known")).unwrap();

    let svelte_entry = b"export const entry = 'svelte-kit-dotdir';\n".to_vec();
    let security_txt = b"Contact: mailto:security@example.test\n".to_vec();
    let big_bundle = vec![0x42u8; 8192]; // 32x larger than `limits.source_bytes` (256 B)

    fs::write(
        build_dir.join(".svelte-kit/immutable/entry.js"),
        &svelte_entry,
    )
    .unwrap();
    fs::write(build_dir.join(".well-known/security.txt"), &security_txt).unwrap();
    fs::write(build_dir.join("app.bundle.js"), &big_bundle).unwrap();
    // A second root nested under the directory a program grants: `pub/dist` under `pub`.
    let nested_page = b"<p>nested</p>\n".to_vec();
    fs::create_dir_all(app_dir.join("pub/build")).unwrap();
    fs::write(app_dir.join("pub/build/index.html"), &nested_page).unwrap();

    let manifest = app_dir.join("hirsel.hcfg");
    let binding = published(direct);
    let doc = format!(
        r#"pkg_v1.Package(
    name: "local/cenote-hub",
    version: "1.0.0",
    min_hirsel: "0.4.4",
    charge: ChargeV1,
    sources: [],
    dependencies: [("gfx", {binding})],
    program: Some(Program(grants: Some([Clock, ReadOnlyDir("static")]))),
    deploy: Some(Deploy(
        trusted: Some(true),
        assets: Some([LocalAssets(from: "web/build", to: "web"), LocalAssets(from: "pub/build", to: "pub/dist"), {SELECT}]),
        places: [],
    )),
)"#
    );
    let inputs = super::receipt::Inputs {
        manifest: manifest.clone(),
        code: Some(code_dir.clone()),
        recipe: Some(recipe_hex.clone()),
        ..Default::default()
    };
    let refuse = |bad: String, reason: &str| {
        fs::write(&manifest, bad).unwrap();
        let err = inputs
            .open(hirsel_compiler_id::IDENTITY, &bounds, None)
            .err()
            .expect("unsafe asset declaration accepted");
        assert!(
            format!("{err:?}").contains(reason),
            "{err:?} expected {reason}"
        );
    };
    for bad in [
        "Inherit",
        r#"Path(package: "fixture.test/direct", major: 1, path: "gfx", authority: [])"#,
    ] {
        refuse(
            doc.replace(&binding, bad),
            "not a direct Published dependency",
        );
    }
    refuse(
        doc.replace(
            &binding,
            r#"Toolchain(package: "std", major: 1, authority: [])"#,
        )
        .replace(r#""gfx""#, r#""std""#),
        "not a direct Published dependency",
    );
    refuse(
        doc.replace(r#"dependency: "gfx""#, r#"dependency: "leaf""#),
        "not a direct Published dependency",
    );
    for absent in ["web/transitive.js", "main.hirsel", "missing.js"] {
        refuse(doc.replace("web/loader.js", absent), "does not ship asset");
    }
    refuse(
        doc.replace(&direct.to_string(), &leaf.to_string()),
        "is fixture.test/leaf@1",
    );
    refuse(
        doc.replace("major: 1", "major: 2"),
        "is fixture.test/direct@1",
    );
    refuse(
        doc.replace(&direct.to_string(), &Root([8; 32]).to_string()),
        "missing from package store",
    );
    refuse(
        doc.replace(
            "locator: Store",
            &format!(
                r#"locator: Git(url: "https://fixture.test/repo", rev: "{}")"#,
                "a".repeat(40)
            ),
        ),
        "missing locator proof",
    );
    refuse(
        doc.replace(r#""static""#, r#""elsewhere""#),
        "attested recipe requires ReadOnlyDir",
    );
    refuse(doc.replace("ReadOnlyDir", "Dir"), "explicit ReadOnlyDir");
    refuse(doc.replace("pub/dist", "STATIC/sub"), "case-colliding");
    let selection = format!(
        r#"selections: Some([("fixture.test/direct@1", Selection(root: "{leaf}", locator: Store))]),"#
    );
    refuse(
        doc.replace("sources: [],", &format!("sources: [], {selection}")),
        "selected root differs",
    );
    let other = published(leaf);
    refuse(
        doc.replace(
            &format!(r#"[("gfx", {binding})]"#),
            &format!(r#"[("gfx", {binding}), ("other", {other})]"#),
        ),
        "conflicting bindings",
    );

    // A sibling's valid direct binding confers no authority on the job.
    let package = |alias: &str| {
        format!(
            r#"Package(name: "local/{alias}", version: "1.0.0", min_hirsel: "0.6.0",
      charge: ChargeV1, sources: [], dependencies: [("{alias}", {binding})],
      program: Some(Program(grants: Some([ReadOnlyDir("static")]))), deploy: Some(Deploy(places: [])))"#
        )
    };
    let stack = format!(
        r#"pkg_v1.Stack(members: [
        ("hub", StackMember(role: Root, recipe: Some("{recipe_hex}"), package: {}, assets: Some([{SELECT}]))),
        ("job", StackMember(role: Job, recipe: Some("{recipe_hex}"), package: {}, assets: Some([{SELECT}])))])"#,
        package("gfx"),
        package("other")
    );
    fs::write(&manifest, &stack).unwrap();
    let mut child = super::receipt::Inputs {
        member: Some("hub".into()),
        recipe: None,
        ..inputs.clone()
    };
    let selected = child
        .open(hirsel_compiler_id::IDENTITY, &bounds, None)
        .unwrap();
    assert_eq!(selected.registration.packages, vec![direct.0]);
    child.member = Some("job".into());
    let err = child
        .open(hirsel_compiler_id::IDENTITY, &bounds, None)
        .err()
        .unwrap();
    assert!(
        format!("{err:?}").contains("not a direct Published dependency"),
        "{err:?}"
    );
    fs::write(&manifest, stack.replace(r#"("other","#, r#"("gfx","#)).unwrap();
    let job = child
        .open(hirsel_compiler_id::IDENTITY, &bounds, None)
        .unwrap();
    assert_eq!(job.registration.assets, selected.registration.assets);

    fs::write(&manifest, &doc).unwrap();

    let sock_path = state.join("operator.sock");
    let listener = UnixListener::bind(&sock_path).unwrap();
    fs::set_permissions(&sock_path, fs::Permissions::from_mode(0o600)).unwrap();

    let pin = root.join("contexts.json");
    fs::write(
        &pin,
        serde_json::json!({
            "active": "test",
            "entries": {
                "test": {
                    "kind": "local",
                    "state": state,
                    "authority": format!("{authority:032x}"),
                }
            }
        })
        .to_string(),
    )
    .unwrap();
    fs::set_permissions(&pin, fs::Permissions::from_mode(0o600)).unwrap();

    // 1. Negative control: symlink inside asset source dir is refused before talking to host.
    let evil_link = build_dir.join("escape.link");
    symlink("/etc/hosts", &evil_link).unwrap();
    {
        let args = vec![
            "deploy".into(),
            manifest.to_string_lossy().into_owned(),
            "--recipe".into(),
            recipe_hex.clone(),
            "--code-store".into(),
            code_dir.to_string_lossy().into_owned(),
            "--context".into(),
            pin.to_string_lossy().into_owned(),
        ];
        let Action::Invoke(Invocation::Deploy(req)) = parse(args).unwrap() else {
            panic!("expected Deploy invocation");
        };
        let mut env = Envelope::read("deploy");
        let err = submit::submit_for_test(req, &mut env)
            .expect_err("symlink inside deploy.assets source must be refused");
        assert!(
            format!("{err:?}").contains("symbolic link"),
            "expected symlink error, got: {err:?}"
        );
    }
    fs::remove_file(&evil_link).unwrap();

    // 2. Positive E2E: deploy streams missing asset blobs and launcher stages read-only tree.
    fn read_ask(socket: &mut UnixStream) -> Ask {
        let mut size = [0u8; 4];
        socket.read_exact(&mut size).unwrap();
        let mut body = vec![0u8; u32::from_le_bytes(size) as usize];
        socket.read_exact(&mut body).unwrap();
        Ask::decode(&body).unwrap()
    }
    fn write_ans(socket: &mut UnixStream, ans: Answer) {
        let bytes = ans.encode();
        socket
            .write_all(&(bytes.len() as u32).to_le_bytes())
            .unwrap();
        socket.write_all(&bytes).unwrap();
    }
    let accept_pinned = move |listener: &UnixListener| -> (UnixStream, Ask) {
        let (mut socket, _) = listener.accept().unwrap();
        assert_eq!(read_ask(&mut socket), Ask::Identify);
        write_ans(&mut socket, Answer::Catalog(hi, lo));
        let Ask::Pinned(got_hi, got_lo, inner) = read_ask(&mut socket) else {
            panic!("expected Pinned");
        };
        assert_eq!((got_hi, got_lo), (hi, lo));
        (socket, Ask::decode(&inner).unwrap())
    };

    let state_server = state.clone();
    let recipe_hash_bytes = recipe_hash.0.to_vec();
    let server = thread::spawn(move || {
        // ObserveGroup -> Absent (fresh deploy)
        let (mut s, req) = accept_pinned(&listener);
        assert_eq!(req, Ask::ObserveGroup("cenote-hub".into()));
        write_ans(
            &mut s,
            Answer::Precondition(Precondition {
                name: "cenote-hub".into(),
                generation: 0,
                predecessor: None,
                assembly: vec![],
                store_id: None,
                policy_digest: vec![],
            }),
        );
        drop(s);

        // Register (fresh deploy) carries `registration.assets = Some(AssetManifest)`
        let (mut s, req) = accept_pinned(&listener);
        let (op_id, registration) = match req {
            Ask::Register(id, reg, ..) => (id, *reg),
            other => panic!("expected Ask::Register, got {other:?}"),
        };
        let manifest = registration
            .assets
            .clone()
            .expect("Registration.assets must be populated");
        let mut roots = manifest.roots.clone();
        roots.sort();
        assert_eq!(roots, vec!["pub/dist", "static", "web"]);
        let mut manifest_paths: Vec<&str> =
            manifest.files.iter().map(|f| f.path.as_str()).collect();
        manifest_paths.sort_unstable();
        assert_eq!(
            manifest_paths,
            vec![
                "pub/dist/index.html",
                "static/web/cmd.wasm",
                "static/web/loader.js",
                "web/.svelte-kit/immutable/entry.js",
                "web/.well-known/security.txt",
                "web/app.bundle.js",
            ]
        );

        assert_eq!(registration.packages, vec![direct.0]);
        for (path, body) in [("static/web/cmd.wasm", WASM), ("static/web/loader.js", JS)] {
            let file = manifest.files.iter().find(|f| f.path == path).unwrap();
            assert_eq!(file.digest, Sha256::digest(body).to_vec());
            assert_eq!(file.len, body.len() as u64);
        }

        let mut stager = AssetStager::new(&state_server);
        let attempt = Attempt { hi: 0, lo: 1 };
        let mfiles: Vec<ManifestFile> = manifest
            .files
            .iter()
            .map(|f| ManifestFile {
                path: f.path.clone(),
                digest: f.digest.clone(),
                len: f.len,
            })
            .collect();
        let events = stager.start(attempt, manifest.roots.clone(), mfiles, None);
        let [Event::AssetsNeed(got_a, digests, true)] = events.as_slice() else {
            panic!("expected single AssetsNeed, got {events:?}");
        };
        assert_eq!(*got_a, attempt);
        assert_eq!(digests.len(), 6);

        let needed: Vec<Needed> = digests
            .iter()
            .map(|d| Needed::AssetBlob(d.as_slice().try_into().unwrap()))
            .collect();
        write_ans(&mut s, Answer::Need(op_id.clone(), attempt, needed, true));

        // Receive streamed `Ask::Data` frames on the same socket until `Ask::End`.
        let staged = loop {
            match read_ask(&mut s) {
                Ask::Data(id, a, chunk) => {
                    assert_eq!(id, op_id);
                    assert_eq!(a, attempt);
                    let evs = stager.data(attempt, &chunk);
                    assert!(
                        evs.is_empty(),
                        "unexpected error events during data: {evs:?}"
                    );
                }
                Ask::End(id, a) => {
                    assert_eq!(id, op_id);
                    assert_eq!(a, attempt);
                    let evs = stager.end(attempt);
                    let [Event::AssetsStaged(a, digest)] = evs.as_slice() else {
                        panic!("expected AssetsStaged, got {evs:?}");
                    };
                    assert_eq!(*a, attempt);
                    let staged = digest.clone();
                    write_ans(
                        &mut s,
                        Answer::State(
                            op_id.clone(),
                            Principal::Uid(0),
                            Group {
                                name: registration.name.clone(),
                                incarnation: 1,
                            },
                            Input::Publication(recipe_hash_bytes.clone()),
                            Phase::Installed(
                                1,
                                vec![0x99; 32],
                                Report {
                                    pause: Pause::NotStarted,
                                    fetch_ns: None,
                                    assemble_ns: None,
                                    preview: Preview::default(),
                                },
                            ),
                        ),
                    );
                    break staged;
                }
                other => panic!("unexpected Ask during asset stream: {other:?}"),
            }
        };
        staged
    });

    let args = vec![
        "deploy".into(),
        manifest.to_string_lossy().into_owned(),
        "--recipe".into(),
        recipe_hex,
        "--code-store".into(),
        code_dir.to_string_lossy().into_owned(),
        "--context".into(),
        pin.to_string_lossy().into_owned(),
        "--json".into(),
    ];
    let Action::Invoke(Invocation::Deploy(req)) = parse(args).unwrap() else {
        panic!("expected Deploy invocation");
    };
    let mut env = Envelope::read("deploy");
    submit::submit_for_test(req, &mut env).unwrap();
    assert_eq!(env.exit, 0, "expected exit 0, got: {:?}", env.error);
    assert_eq!(env.outcome.kind, "Completed");

    let generation = server.join().unwrap();
    let workdir = root.join("work");
    fs::create_dir_all(&workdir).unwrap();
    // A start is handed its generation's tree, and each read-only Dir grant opens there
    // first: `ReadOnlyDir("web")` at a root, `ReadOnlyDir("pub")` above the nested root.
    let tree = crate::launcher::assets::open_tree(&state, &generation).unwrap();
    let work = fs::File::open(&workdir).unwrap();
    let grant = |path: &str| {
        hirsel_rt_host::os::directory_grant::open_read_only(
            Some(work.as_fd()),
            Some(tree.as_fd()),
            Path::new(path),
        )
        .unwrap()
    };
    // What a program reads beneath its grant, one component at a time and following no
    // link, so no component may leave the grant.
    fn beneath(dir: &OwnedFd, rel: &str) -> OwnedFd {
        use rustix::fs::{Mode, OFlags};
        let mut at = dir.try_clone().unwrap();
        for name in rel.split('/') {
            at = rustix::fs::openat(
                &at,
                name,
                OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW,
                Mode::empty(),
            )
            .unwrap_or_else(|e| panic!("`{rel}` does not resolve beneath its grant: {e}"));
        }
        at
    }
    let read = |dir: &OwnedFd, rel: &str| {
        let mut out = Vec::new();
        fs::File::from(beneath(dir, rel))
            .read_to_end(&mut out)
            .unwrap();
        out
    };
    let mode = |dir: &OwnedFd, rel: &str| {
        fs::File::from(beneath(dir, rel))
            .metadata()
            .unwrap()
            .permissions()
            .mode()
            & 0o777
    };

    // Dotfiles preserved, large payload intact, read-only modes.
    let library = grant("static");
    assert_eq!(read(&library, "web/loader.js"), JS);
    assert_eq!(read(&library, "web/cmd.wasm"), WASM);
    assert_eq!(mode(&library, "web/loader.js"), 0o444);
    let web = grant("web");
    assert_eq!(read(&web, ".svelte-kit/immutable/entry.js"), svelte_entry);
    assert_eq!(read(&web, ".well-known/security.txt"), security_txt);
    assert_eq!(read(&web, "app.bundle.js"), big_bundle);
    assert_eq!(mode(&web, ".svelte-kit/immutable/entry.js"), 0o444);
    assert_eq!(mode(&web, ".svelte-kit"), 0o555);
    assert_eq!(mode(&web, "."), 0o555);

    // A root nested under the grant reads beneath it.
    assert_eq!(read(&grant("pub"), "dist/index.html"), nested_page);

    // A directory the staged root no longer holds is not served from the workdir, where
    // an earlier release (or the program itself) left a writable `web/img`.
    fs::create_dir_all(workdir.join("web/img")).unwrap();
    fs::write(workdir.join("web/img/stale.png"), b"stale").unwrap();
    let dropped = hirsel_rt_host::os::directory_grant::open_read_only(
        Some(work.as_fd()),
        Some(tree.as_fd()),
        Path::new("web/img"),
    );
    assert_eq!(
        dropped.err().map(|e| e.kind()),
        Some(std::io::ErrorKind::NotFound),
        "a grant under a staged root fell back to the workdir"
    );
    // A `..` cannot step out of the staged root into the workdir's copy of it.
    let parent = hirsel_rt_host::os::directory_grant::open_read_only(
        Some(work.as_fd()),
        Some(tree.as_fd()),
        Path::new("web/../web/img"),
    );
    assert_eq!(
        parent.err().map(|e| e.kind()),
        Some(std::io::ErrorKind::InvalidInput),
        "a `..` grant skipped the staged tree"
    );
    // A sibling of a nested staged root shares its first component, which the tree holds.
    fs::create_dir_all(workdir.join("pub/uploads")).unwrap();
    let sibling = hirsel_rt_host::os::directory_grant::open_read_only(
        Some(work.as_fd()),
        Some(tree.as_fd()),
        Path::new("pub/uploads"),
    );
    assert_eq!(
        sibling.err().map(|e| e.kind()),
        Some(std::io::ErrorKind::NotFound),
        "a sibling of a staged root opened in the workdir"
    );
    // A grant no staged root covers still opens in the workdir.
    fs::create_dir(workdir.join("data")).unwrap();
    grant("data");

    // Restore writable permissions so `tempfile::TempDir` cleans up cleanly.
    make_writable(&workdir);
    make_writable(&state);
}

#[test]
fn source_assets_bind_the_declaring_members_captured_lock_and_workspace() {
    use super::receipt::Inputs;
    use std::fs;
    if !isolated_store() {
        return;
    }
    let temp = super::test_root::operator_test_root();
    let dir = temp.path();
    let (direct, leaf) = libraries();
    let binding = published(direct);
    let bounds = super::bounds::to_wire(
        &hirsel_core_driver::code_admission::limits::control_limits(),
        Default::default(),
        dir,
    )
    .unwrap();
    let app = dir.join("app");
    fs::create_dir(&app).unwrap();
    let inputs = Inputs {
        manifest: app.join("hirsel.hcfg"),
        source: Some(dir.to_owned()),
        package: Some("app".into()),
        ..Default::default()
    };
    fs::write(app.join("main.hirsel"), "").unwrap();
    let workspace =
        format!(r#"pkg_v1.Workspace(members: ["app"], dependencies: Some([("gfx", {binding})]))"#);
    let doc = format!(
        r#"pkg_v1.Package(name: "local/app", version: "1.0.0", min_hirsel: "0.6.0",
        charge: ChargeV1, sources: [("main.hirsel", "main")], dependencies: [("gfx", Inherit)],
        program: Some(Program(grants: Some([ReadOnlyDir("static")]))),
        deploy: Some(Deploy(places: [], assets: Some([{SELECT}]))))"#
    );
    let lock = format!(
        r#"pkg_v1.Lock(packages: [
        ("fixture.test/direct@1", LockRow(kind: Published(version: "1.0.0", root: "{direct}", source: Store), edges: ["fixture.test/leaf@1"])),
        ("fixture.test/leaf@1", LockRow(kind: Published(version: "1.0.0", root: "{leaf}", source: Store), edges: [])),
        ("local/app@1", LockRow(kind: Member(version: "1.0.0", dir: "app"), edges: ["fixture.test/direct@1"]))])"#
    );
    fs::write(&inputs.manifest, &doc).unwrap();
    fs::write(dir.join("hirsel.hcfg"), &workspace).unwrap();
    let refuse = |reason: &str| {
        let error = inputs
            .open(hirsel_compiler_id::IDENTITY, &bounds, None)
            .err()
            .unwrap();
        assert!(
            format!("{error:?}").contains(reason),
            "{error:?} expected {reason}"
        );
    };
    refuse("captured hirsel.lock does not identify member");
    let path = dir.join("hirsel.lock");
    for invalid in [
        lock.replace(&direct.to_string(), &Root([9; 32]).to_string()),
        lock.replace(
            r#"edges: ["fixture.test/direct@1"]"#,
            r#"edges: ["fixture.test/leaf@1"]"#,
        ),
    ] {
        fs::write(&path, invalid).unwrap();
        refuse("captured hirsel.lock does not bind");
    }
    let git = format!(
        r#"Git(url: "https://fixture.test/repo", rev: "{}")"#,
        "a".repeat(40)
    );
    fs::write(
        &path,
        lock.replacen("source: Store", &format!("source: {git}"), 1),
    )
    .unwrap();
    refuse("missing locked Git proof");
    fs::write(&path, &lock).unwrap();
    fs::write(
        &inputs.manifest,
        doc.replace(r#"dependency: "gfx""#, r#"dependency: "leaf""#),
    )
    .unwrap();
    refuse("not a direct Published dependency");
    fs::write(&inputs.manifest, &doc).unwrap();
    let prepared = inputs
        .open(hirsel_compiler_id::IDENTITY, &bounds, None)
        .unwrap();
    let bundle = prepared.assets.unwrap();
    assert_eq!(
        bundle
            .manifest
            .files
            .iter()
            .map(|f| f.path.as_str())
            .collect::<Vec<_>>(),
        ["static/web/cmd.wasm", "static/web/loader.js"]
    );
    // A changed package store cannot change the bytes behind an already captured digest.
    PackageStore::new(None)
        .unwrap()
        .install_entry(direct, b"damaged")
        .unwrap();
    refuse("damaged in package store");
    let mut output = Vec::new();
    bundle
        .stream_to(
            &[Sha256::digest(JS).into(), Sha256::digest(WASM).into()],
            |chunk| {
                output.extend(chunk);
                Ok(())
            },
        )
        .unwrap();
    assert_eq!(output, [JS, WASM].concat());
}
