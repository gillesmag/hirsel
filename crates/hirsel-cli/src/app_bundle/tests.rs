//! APP-5 laws for the target bundle writer, over a synthetic workspace and a stand-in
//! compiler. The Exec record is checked by the launcher's own policy reader and installation
//! verification, never by this module's writer.
use super::*;
use hirsel_cli_args::CompilerOption;
use hirsel_core_driver::app::{Discovery, Selection, discover};
use hirsel_core_ids::CompilerIdentity;
use std::sync::OnceLock;

const COMPOSE: &str = r#"pub fn compose() -> app.App {
    let editor = app.program("editor", "desktop")
    let importer = app.program("import", "tools/importer")
    let daemon = app.program("daemon", "tools/daemon")
    let sync = app.place("sync", "services/sync")
    let nightly = app.place("nightly", "jobs/nightly")
    let api = http.site("sync.example", sync)
    app.new("notes", [
        app.entry(editor),
        app.entry(importer),
        app.default(editor),
        app.local_program(daemon),
        app.host(sync),
        app.job(nightly),
        http.publish(api),
        app.assets(editor, "themes", "art/themes"),
        app.bundle(editor, "index", "tools/indexer"),
        app.optional(editor, "NOTES_SYNC", api),
        app.require(importer, "NOTES_SYNC", api),
    ])
}
"#;

fn evaluator() -> Evaluator {
    static STORE: OnceLock<tempfile::TempDir> = OnceLock::new();
    let store = STORE.get_or_init(|| tempfile::tempdir().unwrap());
    let compiler = CompilerIdentity::new(ContentHash::of_parts(
        "hirsel.app.bundle.test.v1",
        [b"bundle".as_slice()],
    ));
    Evaluator::new(compiler, store.path()).unwrap()
}

struct Project(tempfile::TempDir);

impl Project {
    fn new() -> Self {
        let p = Self(tempfile::tempdir().unwrap());
        let members = [
            (
                "desktop",
                r#"Env(["NOTES_SYNC"]), InstalledDir("assets/themes"), Exec(policy: "exec.hcfg", profiles: ["index"])"#,
                "themes: Dir, env: Env, exec: Exec",
            ),
            ("tools/indexer", "", ""),
            ("tools/importer", r#"Env(["NOTES_SYNC"])"#, "env: Env"),
            ("tools/daemon", "", ""),
            ("services/sync", "", ""),
            ("jobs/nightly", "", ""),
        ];
        let names = members.iter().map(|m| m.0).collect::<Vec<_>>();
        p.write(
            "hirsel.hcfg",
            &format!("pkg_v1.Workspace(members: {names:?})"),
        );
        for (i, (path, grants, params)) in members.iter().enumerate() {
            p.write(
                &format!("{path}/hirsel.hcfg"),
                &format!(
                    r#"pkg_v1.Package(name: "local/m{i}", version: "1.0.0", min_hirsel: "0.4.4", charge: ChargeV1, sources: [("main.hirsel", "main")], dependencies: [], program: Some(Program(grants: Some([{grants}]))))"#
                ),
            );
            p.write(
                &format!("{path}/main.hirsel"),
                &format!("pub fn main({params}) -> Result[(), ()] {{ Ok(()) }}\n"),
            );
        }
        p.write(
            "desktop/exec.hcfg",
            &format!(
                r#"exec_v1.Policy(install: None, profiles: [("index", Profile(image: "/usr/bin/indexer", sha256: "{}", argv0: "indexer", args: [[Lit("--scan"), Any]], env: [("LANG", Caller)], dirs: [("work", "/var/empty")]))])"#,
                "0".repeat(64)
            ),
        );
        p.write("art/themes/base.css", "ink");
        p.write("art/themes/dark/extra.css", "night");
        p.write("app.hirsel", COMPOSE);
        p
    }

    fn write(&self, file: &str, text: &str) {
        let path = self.0.path().join(file);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    fn plan(&self, members: &[&str]) -> CheckedPlan {
        let Discovery::Composition(capture) = discover(self.0.path(), Path::new(".")).unwrap()
        else {
            panic!("expected a composition")
        };
        let selection = Selection {
            command: Command::Build,
            members: members.iter().map(|m| m.to_string()).collect(),
            ..Default::default()
        };
        evaluator().check(&capture, &selection).unwrap()
    }
}

/// A stand-in compiler. A helper is the host shell, so the launcher's verification can open
/// and pin it. Every other image's bytes depend on `salt`.
struct Fake {
    salt: &'static str,
    calls: Vec<(String, Role, Option<Vec<String>>)>,
}

impl Fake {
    fn new(salt: &'static str) -> Self {
        Self {
            salt,
            calls: Vec::new(),
        }
    }
}

impl Builder for Fake {
    fn image(&mut self, unit: &Unit<'_>) -> Result<Vec<u8>, String> {
        if let Some(exec) = unit.exec {
            // The owner binds a policy that already records every helper it names.
            let text = std::fs::read_to_string(exec.root.join(exec.file)).unwrap();
            for name in exec.names {
                assert!(text.contains(&format!("{name:?}")), "{text}");
            }
        }
        self.calls.push((
            unit.key.into(),
            unit.role,
            unit.exec.map(|e| e.names.to_vec()),
        ));
        Ok(match unit.role {
            Role::Helper => std::fs::read(std::fs::canonicalize("/bin/sh").unwrap()).unwrap(),
            _ => format!("{} image {}", self.salt, unit.key).into_bytes(),
        })
    }

    fn launcher(&mut self, _target: &str) -> Result<Vec<u8>, String> {
        Ok(b"launcher".to_vec())
    }
}

fn load(root: &Path) -> Result<hirsel_core_net::exec::Policy, String> {
    hirsel_core_net::exec::Request::new(
        root.join(POLICY).to_string_lossy().into_owned(),
        vec!["index".into()],
    )
    .unwrap()
    .load()
}

/// A default build delivers every entry, hosted Place and job, and nothing dev-only. The
/// program's helper is built before its owner and pinned by an install record that the
/// launcher verifies where the installation lies, before and after it moves.
#[test]
fn app_bundle_default_build_installs_every_built_member() {
    crate::openat2_required::require();
    let p = Project::new();
    let mut plan = p.plan(&[]);
    let out = tempfile::tempdir().unwrap();
    let target = hirsel_core_net::exec::HOST_TARGET;
    let mut fake = Fake::new("a");
    let built = write(&evaluator(), &mut plan, out.path(), target, &mut fake).unwrap();

    let keys = built.iter().map(|b| b.key.as_str()).collect::<Vec<_>>();
    assert_eq!(keys, ["editor", "import", "nightly", "sync"]);
    assert!(!out.path().join("daemon").exists());
    let role = |k: &str| built.iter().find(|b| b.key == k).unwrap().manifest.role;
    assert_eq!(
        [
            role("editor"),
            role("import"),
            role("nightly"),
            role("sync")
        ],
        [Role::Program, Role::Program, Role::Job, Role::Place]
    );
    let index = fake.calls.iter().position(|c| c.0 == "index").unwrap();
    let editor = fake.calls.iter().position(|c| c.0 == "editor").unwrap();
    assert!(index < editor, "{:?}", fake.calls);
    assert_eq!(fake.calls[editor].2, Some(vec!["index".to_string()]));

    let root = out.path().join("editor");
    // The image lies at the root beside the policy, so its InstalledDir grant and the
    // policy's installed profiles resolve beneath the same directory.
    for path in [
        "editor",
        "hirsel",
        POLICY,
        "libexec/index",
        "assets/themes/base.css",
    ] {
        assert!(root.join(path).is_file(), "{path}");
    }
    assert_eq!(
        std::fs::read(root.join("assets/themes/dark/extra.css")).unwrap(),
        b"night"
    );
    // A hosted build is started by the serving host's launcher, so it carries none.
    assert!(!out.path().join("sync/hirsel").exists());
    assert!(out.path().join("sync/sync").is_file());

    let before = load(&root).unwrap();
    let install = before.install.as_ref().unwrap();
    assert_eq!(install.target, target);
    assert!(install.files.contains_key("libexec/index"));
    assert!(install.files.contains_key("assets/themes/base.css"));
    let digest = before.digest;
    before.pin_images().unwrap();

    let moved = out.path().join("elsewhere/moved editor");
    std::fs::create_dir_all(moved.parent().unwrap()).unwrap();
    std::fs::rename(&root, &moved).unwrap();
    let after = load(&moved).unwrap();
    assert_eq!(
        after.digest, digest,
        "moving the installation changed its digest"
    );
    after.pin_images().unwrap();

    // A changed helper is refused before any image is pinned.
    let helper = moved.join("libexec/index");
    std::fs::set_permissions(&helper, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::write(&helper, b"#!/bin/sh\n").unwrap();
    std::fs::set_permissions(&helper, std::fs::Permissions::from_mode(0o555)).unwrap();
    assert!(load(&moved).unwrap().pin_images().is_err());

    // The consumer's input keeps its delivery: an optional link through its reserved Env name.
    let editor = &built.iter().find(|b| b.key == "editor").unwrap().manifest;
    assert_eq!(editor.inputs.len(), 1);
    // The launch reads the policy beneath the image's root, never the working directory, so
    // the moved installation starts from anywhere.
    assert_eq!(
        editor.exec.as_deref(),
        Some("InstalledExec=exec.hcfg index")
    );
    assert_eq!(editor.inputs[0].slot, "NOTES_SYNC");
    assert_eq!(editor.inputs[0].delivery, Kind::Link);
    assert!(!editor.inputs[0].required);
    assert_eq!(
        editor.assets["themes"],
        AssetDir {
            dir: "assets/themes".into(),
            grant: Some("InstalledDir=assets/themes".into()),
        }
    );
}

/// The artifact digest identifies the delivered bytes: the same reviewed inputs built into
/// different images give different digests, and neither is the input fingerprint.
#[test]
fn app_bundle_artifact_digest_binds_final_bytes() {
    let p = Project::new();
    let target = hirsel_core_net::exec::HOST_TARGET;
    let mut digests = Vec::new();
    for salt in ["a", "b"] {
        let mut plan = p.plan(&["import"]);
        let out = tempfile::tempdir().unwrap();
        write(
            &evaluator(),
            &mut plan,
            out.path(),
            target,
            &mut Fake::new(salt),
        )
        .unwrap();
        let artifact = plan.ship.artifact_digest["import"].clone();
        assert_ne!(artifact, plan.ship.input_digest["import"]);
        digests.push((plan.ship.input_digest["import"].clone(), artifact));
    }
    assert_eq!(digests[0].0, digests[1].0);
    assert_ne!(digests[0].1, digests[1].1);
}

/// `--member` builds what it names and nothing else.
#[test]
fn app_bundle_member_selection_omits_unrequested_members() {
    let p = Project::new();
    let mut plan = p.plan(&["import"]);
    let out = tempfile::tempdir().unwrap();
    let mut fake = Fake::new("a");
    write(
        &evaluator(),
        &mut plan,
        out.path(),
        hirsel_core_net::exec::HOST_TARGET,
        &mut fake,
    )
    .unwrap();
    let mut names = std::fs::read_dir(out.path())
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect::<Vec<_>>();
    names.sort();
    assert_eq!(names, ["import"]);
    assert_eq!(
        plan.ship.artifact_digest.keys().collect::<Vec<_>>(),
        ["import"]
    );
    assert!(fake.calls.iter().all(|c| c.0 == "import"));
}

/// An input changed after review refuses before any image is built or file written.
#[test]
fn app_bundle_refuses_a_stale_capture_before_effects() {
    let p = Project::new();
    let mut plan = p.plan(&["editor"]);
    p.write("art/themes/base.css", "changed");
    let out = tempfile::tempdir().unwrap();
    let dest = out.path().join("bundle");
    let mut fake = Fake::new("a");
    let error = write(&evaluator(), &mut plan, &dest, "x", &mut fake).unwrap_err();
    assert_eq!(error.category, "APP-STALE");
    assert!(!dest.exists());
    assert!(fake.calls.is_empty());
    assert!(plan.ship.artifact_digest.is_empty());
}

/// A desktop program for an Apple target is an application bundle whose installation root
/// is `Contents/MacOS`, the image's directory, with the policy and its record there.
#[test]
fn app_bundle_apple_program_is_an_application_bundle() {
    let p = Project::new();
    let mut plan = p.plan(&["editor"]);
    let out = tempfile::tempdir().unwrap();
    let built = write(
        &evaluator(),
        &mut plan,
        out.path(),
        "aarch64-apple-darwin",
        &mut Fake::new("a"),
    )
    .unwrap();
    let contents = out.path().join("editor.app/Contents/MacOS");
    assert_eq!(built[0].root, contents);
    for path in [
        "editor",
        "hirsel",
        "libexec/index",
        "assets/themes/base.css",
        "../Info.plist",
    ] {
        assert!(contents.join(path).is_file(), "{path}");
    }
    let text = std::fs::read(contents.join(POLICY)).unwrap();
    let policy = exec_v1::Policy::read(&text, Limits::default()).unwrap();
    let install = policy.install.unwrap();
    assert_eq!(install.target, "aarch64-apple-darwin");
    assert!(
        install
            .files
            .iter()
            .any(|(path, _)| path == "libexec/index")
    );
    // The record is for another target, so this host's launcher refuses to run it.
    assert!(load(&contents).unwrap().pin_images().is_err());
}

/// An `InstalledDir` grant that names no delivered directory would refuse every start, so the
/// build refuses it before any image is built or file written.
#[test]
fn app_bundle_refuses_an_installed_dir_it_does_not_deliver() {
    let p = Project::new();
    p.write(
        "tools/importer/hirsel.hcfg",
        r#"pkg_v1.Package(name: "local/m2", version: "1.0.0", min_hirsel: "0.4.4", charge: ChargeV1, sources: [("main.hirsel", "main")], dependencies: [], program: Some(Program(grants: Some([Env(["NOTES_SYNC"]), InstalledDir("assets/missing")]))))"#,
    );
    p.write(
        "tools/importer/main.hirsel",
        "pub fn main(env: Env, extra: Dir) -> Result[(), ()] { Ok(()) }\n",
    );
    let mut plan = p.plan(&["import"]);
    let out = tempfile::tempdir().unwrap();
    let dest = out.path().join("bundle");
    let mut fake = Fake::new("a");
    let error = write(
        &evaluator(),
        &mut plan,
        &dest,
        hirsel_core_net::exec::HOST_TARGET,
        &mut fake,
    )
    .unwrap_err();
    assert_eq!(error.category, "APP-BUNDLE");
    assert!(
        error.message.contains("InstalledDir=assets/missing"),
        "{}",
        error.message
    );
    assert!(!dest.exists());
    assert!(fake.calls.is_empty());
}

/// The owner's build binds each bundled profile once, through the installation's policy: a
/// manifest `Exec` grant that also names it keeps only its unbundled profiles, so a moved
/// installation never resolves a bundled helper from its working directory.
#[test]
fn app_bundle_installed_exec_replaces_the_manifest_binding_of_a_bundled_profile() {
    let p = Project::new();
    p.write(
        "desktop/hirsel.hcfg",
        r#"pkg_v1.Package(name: "local/m0", version: "1.0.0", min_hirsel: "0.4.4", charge: ChargeV1, sources: [("main.hirsel", "main")], dependencies: [], program: Some(Program(grants: Some([Env(["NOTES_SYNC"]), InstalledDir("assets/themes"), Exec(policy: "exec.hcfg", profiles: ["index", "fmt"])]))))"#,
    );
    let mut plan = p.plan(&["editor"]);
    let out = tempfile::tempdir().unwrap();
    let mut fake = Fake::new("a");
    let built = write(
        &evaluator(),
        &mut plan,
        out.path(),
        hirsel_core_net::exec::HOST_TARGET,
        &mut fake,
    )
    .unwrap();
    let exec = built[0].manifest.exec.as_deref().unwrap();

    // The owner's build binds its manifest grants with the invocation's, as `program_grants`
    // does.
    let bytes = std::fs::read(p.0.path().join("desktop/hirsel.hcfg")).unwrap();
    let manifest = cfg::Package::read(&bytes, Limits::default()).unwrap();
    let declared = manifest.program.unwrap().grants.unwrap();
    let mut owner = hirsel_pkg::package_dir::grants::decode(declared).unwrap();
    let mut invocation = hirsel_pkg::package_dir::Grants::default();
    invocation.grant(exec).unwrap();
    owner.bind_exec(invocation.exec);
    let bound = owner.exec.iter().map(|b| b.grant()).collect::<Vec<_>>();
    assert_eq!(
        bound,
        ["Exec=exec.hcfg fmt", "InstalledExec=exec.hcfg index"]
    );
}

/// A member at the workspace root is the `root_package` of a `Workspace` manifest: its
/// reviewed bytes decode to that package, whose grants bind the bundled helper.
#[test]
fn app_bundle_reads_a_workspace_root_package_member() {
    let p = Project(tempfile::tempdir().unwrap());
    p.write(
        "hirsel.hcfg",
        r#"pkg_v1.Workspace(members: ["tools/indexer"], root_package: Some(Package(name: "local/tool", version: "1.0.0", min_hirsel: "0.4.4", charge: ChargeV1, sources: [("main.hirsel", "main")], dependencies: [], program: Some(Program(grants: Some([Exec(policy: "exec.hcfg", profiles: ["index"])]))))))"#,
    );
    p.write(
        "main.hirsel",
        "pub fn main(exec: Exec) -> Result[(), ()] { Ok(()) }\n",
    );
    p.write(
        "exec.hcfg",
        &format!(
            r#"exec_v1.Policy(install: None, profiles: [("index", Profile(image: "/usr/bin/indexer", sha256: "{}", argv0: "indexer", args: [[Any]], env: [], dirs: [("work", "/var/empty")]))])"#,
            "0".repeat(64)
        ),
    );
    p.write(
        "tools/indexer/hirsel.hcfg",
        r#"pkg_v1.Package(name: "local/indexer", version: "1.0.0", min_hirsel: "0.4.4", charge: ChargeV1, sources: [("main.hirsel", "main")], dependencies: [], program: Some(Program(grants: Some([]))))"#,
    );
    p.write(
        "tools/indexer/main.hirsel",
        "pub fn main() -> Result[(), ()] { Ok(()) }\n",
    );
    p.write(
        "app.hirsel",
        r#"pub fn compose() -> app.App {
    let tool = app.program("tool", ".")
    app.new("solo", [
        app.entry(tool),
        app.bundle(tool, "index", "tools/indexer"),
    ])
}
"#,
    );
    let mut plan = p.plan(&[]);
    let out = tempfile::tempdir().unwrap();
    let mut fake = Fake::new("a");
    let built = write(
        &evaluator(),
        &mut plan,
        out.path(),
        hirsel_core_net::exec::HOST_TARGET,
        &mut fake,
    )
    .unwrap();
    assert_eq!(built.len(), 1);
    assert_eq!(built[0].key, "tool");
    assert_eq!(
        built[0].manifest.exec.as_deref(),
        Some("InstalledExec=exec.hcfg index")
    );
}

#[test]
fn app_bundle_nested_build_bypasses_the_resident_compiler() {
    use std::ffi::OsStr;
    let names = vec!["index".to_owned()];
    let ceiling = ["Stdout".to_owned(), "ReadOnlyDir(\"conf\")".to_owned()];
    let unit = Unit {
        key: "editor",
        role: Role::Program,
        package: PathBuf::from("/ws/desktop"),
        entry: None,
        assets: &[],
        target: hirsel_core_net::exec::HOST_TARGET,
        exec: Some(ExecBinding {
            root: Path::new("/staged"),
            file: "exec.hcfg",
            names: &names,
        }),
        ceiling: Some(&ceiling),
    };
    let packages = native::package_flags(Some(Path::new("packages")), (true, true, false)).unwrap();
    let command = native::build_command(
        Path::new("/bin/hirsel"),
        &packages,
        &unit,
        Path::new("/out/image"),
    )
    .unwrap();
    // A nested build routed back to the resident serving this request would wait behind it.
    assert!(command.get_envs().any(|e| e
        == (
            OsStr::new(crate::resident::NO_RESIDENT_VARIABLE),
            Some(OsStr::new("1"))
        )));
    assert_eq!(command.get_current_dir(), Some(Path::new("/staged")));
    let args: Vec<_> = command.get_args().collect();
    assert_eq!(args[1], OsStr::new("/ws/desktop"));
    let argv: Vec<_> = args
        .iter()
        .map(|a| a.to_str().unwrap().to_owned())
        .collect();
    let request = image_request(&argv).unwrap().unwrap();
    assert_eq!(request.command.name, "build");
    // The child builds from its staged root, so it resolves the command's own package store
    // and modes, and binds only its member's ceiling.
    let store = std::path::absolute("packages").unwrap();
    for option in [
        CompilerOption::PackageStore(store.to_str().unwrap().to_owned()),
        CompilerOption::Locked,
        CompilerOption::Offline,
        CompilerOption::AppImageCeiling(ceiling.join("\n")),
    ] {
        assert!(request.options.contains(&option), "{option:?}");
    }
    assert_eq!(
        args[args.len() - 2..],
        [
            OsStr::new("--grant"),
            OsStr::new("InstalledExec=exec.hcfg index")
        ]
    );
}

#[test]
fn root_member_image_never_reenters_app_selection() {
    let unit = Unit {
        key: "checkbox",
        role: Role::Place,
        package: PathBuf::from("/ws/."),
        entry: None,
        assets: &[],
        target: hirsel_core_net::exec::HOST_TARGET,
        exec: None,
        ceiling: None,
    };
    let command = native::build_command(
        Path::new("/bin/hirsel"),
        &[],
        &unit,
        Path::new("/out/image"),
    )
    .unwrap();
    let mut args: Vec<_> = command
        .get_args()
        .map(|a| a.to_str().unwrap().to_owned())
        .collect();
    assert_ne!(args[0], "build");
    let request = image_request(&args).unwrap().unwrap();
    assert_eq!(request.positional.as_deref(), Some("/ws/."));
    assert_eq!(request.command.name, "build");
    assert!(
        command
            .get_envs()
            .any(|(key, value)| key == "HIRSEL_APP_IMAGE_CHILD"
                && value == Some(std::ffi::OsStr::new("1")))
    );
    let relative = [&args[..6], &["--package-store".into(), "packages".into()]].concat();
    assert!(image_request(&relative).is_err());
    args.extend(["--member".into(), "checkbox".into()]);
    assert!(image_request(&args).is_err());
    args[0] = "build".into();
    assert!(image_request(&args).unwrap().is_none());
}
