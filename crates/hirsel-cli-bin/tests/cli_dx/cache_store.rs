use super::*;
use sha2::{Digest, Sha256};
use std::fs;
use std::os::unix::fs::symlink;

fn tree(root: &Path) -> String {
    fn walk(root: &Path, at: &Path, rows: &mut Vec<String>) {
        let meta = fs::symlink_metadata(at).unwrap();
        let name = at.strip_prefix(root).unwrap().display().to_string();
        if meta.file_type().is_symlink() {
            rows.push(format!(
                "L {name} -> {}",
                fs::read_link(at).unwrap().display()
            ));
        } else if meta.is_dir() {
            rows.push(format!("D {name}"));
            let mut children: Vec<_> = fs::read_dir(at)
                .unwrap()
                .map(|e| e.unwrap().path())
                .collect();
            children.sort();
            for child in children {
                walk(root, &child, rows);
            }
        } else {
            let bytes = fs::read(at).unwrap();
            let digest: String = Sha256::digest(&bytes)
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect();
            rows.push(format!("F {name} {digest}"));
        }
    }
    let mut rows = Vec::new();
    walk(root, root, &mut rows);
    rows.join("\n")
}

fn allocated(path: &Path) -> u64 {
    use std::os::unix::fs::MetadataExt;
    let meta = fs::symlink_metadata(path).unwrap();
    let mut bytes = meta.blocks() * 512;
    if meta.is_dir() {
        for entry in fs::read_dir(path).unwrap() {
            bytes += allocated(&entry.unwrap().path());
        }
    }
    bytes
}

struct Home(tempfile::TempDir);

impl Home {
    fn new() -> Self {
        let home = Self(tempfile::tempdir().unwrap());
        for dir in ["home", "cache", "state", "config", "run", "work"] {
            fs::create_dir(home.path(dir)).unwrap();
        }
        home
    }
    fn path(&self, name: &str) -> PathBuf {
        self.0.path().canonicalize().unwrap().join(name)
    }
    fn hirsel(&self, store: &str, args: &[&str]) -> Output {
        Command::new(hirsel_bin())
            .current_dir(self.path("work"))
            .env("HOME", self.path("home"))
            .env("XDG_CACHE_HOME", self.path("cache"))
            .env("XDG_STATE_HOME", self.path("state"))
            .env("XDG_CONFIG_HOME", self.path("config"))
            .env("XDG_RUNTIME_DIR", self.path("run"))
            .env("HIRSEL_CACHE_DIR", store)
            .args(args)
            .output()
            .unwrap()
    }
}

#[test]
fn opt_goal_cache_info_canonicalizes_the_wasm32_alias() {
    let home = Home::new();
    fs::write(
        home.path("work/hirsel.hcfg"),
        r#"pkg_v1.Package(
            name: "local/cache_target",
            version: "1.0.0",
            min_hirsel: "0.5.0",
            charge: ChargeV1,
            sources: [("main.hirsel", "main")],
            dependencies: [],
        )"#,
    )
    .unwrap();
    fs::write(home.path("work/main.hirsel"), "pub fn main() {}\n").unwrap();
    fs::create_dir(home.path("depot")).unwrap();
    fs::create_dir(home.path("config/hirsel")).unwrap();
    let depot = format!("file://{}", home.path("depot").display());
    let builder = "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a";
    fs::write(
        home.path("config/hirsel/config.hcfg"),
        format!(
            r#"user_v1.Config(routes: [], cache: Some(Remote(
                url: {depot:?},
                trusted: [{builder:?}],
                trusted_checkers: [], trusted_testers: [], verdict_epochs: [],
                settings: Some(RemoteSettings(record_bytes: Some(4096),
                    blob_bytes: Some(4096), work_bytes: Some(65536))),
            )))"#
        ),
    )
    .unwrap();
    let store = home.path("cache/store");
    let run = |args: &[&str]| home.hirsel(store.to_str().unwrap(), args);
    let lock = run(&["lock", "."]);
    assert!(lock.status.success(), "{lock:?}");
    let info = |targets: &[&str], flags: &[&str]| {
        let mut args = vec!["cache", "info", "--json"];
        for target in targets {
            args.extend(["--target", target]);
        }
        args.extend_from_slice(flags);
        run(&args)
    };
    let key = |targets: &[&str], flags: &[&str]| {
        let output = info(targets, flags);
        assert!(output.status.success(), "{output:?}");
        let report: Value = serde_json::from_slice(&output.stdout).unwrap();
        report["result"]["cache_key"].as_str().unwrap().to_owned()
    };
    let canonical = key(&["wasm32-unknown-unknown"], &[]);
    assert_eq!(key(&["wasm32"], &[]), canonical);
    assert_eq!(key(&["wasm32", "wasm32-unknown-unknown"], &[]), canonical);
    assert_ne!(key(&[], &[]), canonical);

    assert_eq!(key(&["wasm32"], &["--opt-goal", "speed"]), canonical);
    assert_ne!(key(&["wasm32"], &["--opt-goal", "size"]), canonical);
    let native = key(&[], &["--opt-goal", "size"]);
    assert_eq!(
        native,
        key(&[], &["--backend", "llvm", "--opt-goal", "size"])
    );
    assert_ne!(
        native,
        key(&[], &["--backend", "cranelift", "--opt-goal", "size"])
    );
    assert_ne!(native, key(&[], &["--opt-goal", "speed"]));

    let explicit = ["--opt-goal", "speed", "--set", "build.root_limit=67108864"];
    let mut released = explicit.to_vec();
    released.push("--release");
    assert_eq!(key(&[], &explicit), key(&[], &released));
    let refused = info(&["riscv64gc-unknown-linux-gnu"], &[]);
    assert_eq!(refused.status.code(), Some(2), "{refused:?}");
    let report: Value = serde_json::from_slice(&refused.stdout).unwrap();
    assert_eq!(
        report["error"]["message"],
        "unknown target riscv64gc-unknown-linux-gnu"
    );
}

const FORMAT: &[u8] = b"hirsel store 2\ncapacity 21474836480\n";

fn store(root: &Path, generations: &[u64]) {
    fs::create_dir_all(root.join("packs/tmp")).unwrap();
    fs::write(root.join("FORMAT"), FORMAT).unwrap();
    for &g in generations {
        let dir = root.join(format!("packs/g{g}"));
        fs::create_dir(&dir).unwrap();
        fs::write(
            dir.join(format!("{:032x}.hpack", g + 1)),
            format!("pack of generation {g}").repeat(512),
        )
        .unwrap();
    }
}

#[test]
fn cache_commands_leave_a_hostile_store_directory_untouched() {
    let mut failures = Vec::new();
    let mut refused = |label: &str, home: &Home, store: &Path, args: &[&str], names: &str| {
        let before = tree(home.0.path());
        let output = home.hirsel(store.to_str().unwrap(), args);
        let after = tree(home.0.path());
        if output.status.success() {
            failures.push(format!("{label}: exit 0, stderr: {}", stderr(&output)));
        }
        if before != after {
            failures.push(format!("{label}: tree changed\n{before}\n---\n{after}"));
        }
        if !stderr(&output).contains(names) {
            failures.push(format!(
                "{label}: stderr does not name {names:?}: {}",
                stderr(&output)
            ));
        }
    };

    for (label, bytes) in [
        ("format-no-newline", &FORMAT[..FORMAT.len() - 1]),
        (
            "format-newer-revision",
            &b"hirsel store 3\ncapacity 1\n"[..],
        ),
        ("format-no-capacity", &b"hirsel store 2\n"[..]),
        ("format-garbage", &b"not a store\n"[..]),
    ] {
        for command in ["clean", "gc"] {
            let home = Home::new();
            let root = home.path("cache/store");
            store(&root, &[0]);
            fs::write(root.join("FORMAT"), bytes).unwrap();
            refused(
                &format!("{label}-{command}"),
                &home,
                &root,
                &["cache", command],
                "format",
            );
        }
    }

    let home = Home::new();
    let target = home.path("cache/real");
    store(&target, &[0]);
    let root = home.path("cache/store");
    symlink(&target, &root).unwrap();
    refused("root-symlink", &home, &root, &["cache", "clean"], "format");

    let home = Home::new();
    let root = home.path("cache/store");
    store(&root, &[0]);
    fs::remove_file(root.join("FORMAT")).unwrap();
    fs::write(home.path("format-elsewhere"), FORMAT).unwrap();
    symlink(home.path("format-elsewhere"), root.join("FORMAT")).unwrap();
    refused(
        "format-symlink",
        &home,
        &root,
        &["cache", "clean"],
        "FORMAT",
    );

    let home = Home::new();
    let root = home.path("cache/store");
    store(&root, &[0]);
    fs::remove_file(root.join("FORMAT")).unwrap();
    fs::create_dir(root.join("src")).unwrap();
    fs::write(root.join("src/lib.rs"), "fn main() {}\n").unwrap();
    fs::write(root.join("notes.txt"), "mine\n").unwrap();
    let first = root.join("notes.txt").display().to_string();
    refused("user-files", &home, &root, &["cache", "clean"], &first);

    let home = Home::new();
    store(&home.path("work/store"), &[0]);
    store(&home.path("cache/hirsel/store"), &[0]);
    for command in ["clean", "gc", "stats"] {
        refused(
            &format!("relative-{command}"),
            &home,
            Path::new("store"),
            &["cache", command],
            "HIRSEL_CACHE_DIR must be absolute",
        );
    }

    let home = Home::new();
    let root = home.path("cache/store");
    store(&root, &[0, 1]);
    let held_path = root.join(format!("packs/g0/{:032x}.hpack", 1));
    let held_bytes = fs::read(&held_path).unwrap();
    let mut held = fs::File::open(&held_path).unwrap();
    let newer = tree(&root.join("packs/g1"));
    let output = home.hirsel(root.to_str().unwrap(), &["cache", "gc"]);
    if !output.status.success() {
        failures.push(format!("gc: {}", stderr(&output)));
    }
    let mut read = Vec::new();
    std::io::Read::read_to_end(&mut held, &mut read).unwrap();
    if read != held_bytes {
        failures.push("gc: the held pack no longer reads its bytes".into());
    }
    if root.join("packs/g0").exists() || !root.join("packs/g2").is_dir() {
        failures.push(format!(
            "gc: generations after: {}",
            tree(&root.join("packs"))
        ));
    }
    if root.join("packs/g1").exists() && tree(&root.join("packs/g1")) != newer {
        failures.push("gc: the newer generation changed".into());
    }

    let home = Home::new();
    let root = home.path("cache/store");
    fs::write(
        home.path("work/main.hirsel"),
        "pub fn main() -> Result[(), Exit] { Ok(()) }\n",
    )
    .unwrap();
    let checked = home.hirsel(root.to_str().unwrap(), &["check", "."]);
    if !checked.status.success() || !root.join("packs").is_dir() {
        failures.push(format!("control check: {}", stderr(&checked)));
    }
    let populated = tree(&root);
    let clean = home.hirsel(root.to_str().unwrap(), &["cache", "clean"]);
    if !clean.status.success() || root.exists() {
        failures.push(format!("control clean: {}\n{populated}", stderr(&clean)));
    }

    assert!(failures.is_empty(), "{}", failures.join("\n\n"));
}

#[test]
fn cache_commands_cover_every_cache_directory() {
    let home = Home::new();
    let cache = home.path("cache/hirsel");
    let root = cache.join("store");
    let hex = |n: u8, len: usize| format!("{n:02x}").repeat(32)[..len].to_owned();
    let write = |path: &Path, bytes: usize, at: u64| {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, vec![b'x'; bytes]).unwrap();
        fs::File::open(path)
            .unwrap()
            .set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(at))
            .unwrap();
    };
    store(&root, &[]);
    let image = root.join("images").join(hex(1, 64));
    write(&image.join("pages"), 3000, 50);
    let image_allocated = allocated(&image);
    assert!(image_allocated >= 3000);
    let archives = cache.join("guest-archives");
    let (older, newer) = (archives.join(hex(2, 64)), archives.join(hex(3, 64)));
    write(&older, 100, 100);
    write(&newer, 200, 200);
    let packages = cache.join("packages");
    write(&packages.join("ab").join(hex(4, 62)), 50, 1);
    write(&packages.join("git").join(hex(5, 64)), 70, 1);
    let verified = packages.join("registry").join(hex(6, 64)).join("verified");
    write(&verified, 30, 1);
    let run = |args: &[&str]| home.hirsel(root.to_str().unwrap(), args);

    let stats = run(&["cache", "stats", "--json"]);
    assert!(stats.status.success(), "{}", stderr(&stats));
    let envelope: Value = serde_json::from_slice(&stats.stdout).unwrap();
    let stats = &envelope["result"];
    let usage = |value: &Value| (value["entries"].as_u64(), value["bytes"].as_u64());
    assert_eq!(
        usage(&stats["store"]["images"]),
        (Some(1), Some(image_allocated))
    );
    assert_eq!(
        stats["store"]["allocated_bytes"].as_u64(),
        Some(allocated(&root))
    );
    assert_eq!(usage(&stats["packages"]), (Some(3), Some(150)));
    assert_eq!(usage(&stats["guest-archives"]), (Some(2), Some(300)));

    let resize = run(&["cache", "gc", "--capacity", "1048576"]);
    assert!(resize.status.success(), "{}", stderr(&resize));
    assert_eq!(
        fs::read(root.join("FORMAT")).unwrap(),
        b"hirsel store 2\ncapacity 1048576\n"
    );
    let stats = run(&["cache", "stats", "--json"]);
    let envelope: Value = serde_json::from_slice(&stats.stdout).unwrap();
    assert_eq!(
        envelope["result"]["store"]["capacity"].as_u64(),
        Some(1048576)
    );

    let before = tree(&packages);
    let gc = run(&["cache", "gc", "--max-bytes", "200"]);
    assert!(gc.status.success(), "{}", stderr(&gc));
    let stdout = String::from_utf8_lossy(&gc.stdout);
    assert_eq!(
        stdout.lines().last(),
        Some(format!("{} bytes freed", image_allocated + 100).as_str()),
        "unexpected cache gc output: {stdout}"
    );
    assert!(!image.exists());
    assert!(!older.exists() && newer.is_file());
    assert_eq!(tree(&packages), before);

    let stray = packages.join("notes.txt");
    write(&stray, 5, 1);
    let before = tree(home.0.path());
    let refused = run(&["cache", "clean"]);
    assert!(!refused.status.success());
    assert!(
        stderr(&refused).contains(&stray.display().to_string()),
        "{}",
        stderr(&refused)
    );
    assert_eq!(tree(home.0.path()), before);

    fs::remove_file(&stray).unwrap();
    let clean = run(&["cache", "clean"]);
    assert!(clean.status.success(), "{}", stderr(&clean));
    assert!(!root.exists() && !archives.exists());
    let left: Vec<_> = fs::read_dir(&packages)
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert_eq!(left, ["registry"]);
    assert_eq!(fs::read(&verified).unwrap(), vec![b'x'; 30]);
}
