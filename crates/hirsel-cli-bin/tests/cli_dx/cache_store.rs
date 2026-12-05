use super::*;
use sha2::{Digest, Sha256};
use std::fs;
use std::os::unix::fs::symlink;

/// Each path under `root`, sorted, with its kind and its link target or bytes,
/// read with `std` alone so no Hirsel code judges the tree it guards.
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

/// A scratch home: every directory Hirsel derives a cache, state or config
/// path from points inside it, so no case can reach a real store.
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

const FORMAT: &[u8] = b"hirsel store 1\n";

/// A store in the cache layout with one pack per generation.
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

/// `cache clean` on a directory that is not, in full, a compiler store
/// exits nonzero and leaves every byte, name and link under it as it was.
/// `cache gc` retires the older generation while a reader holding one of
/// its packs keeps reading the same bytes. A relative `HIRSEL_CACHE_DIR` is
/// refused by every cache command before any path is resolved.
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

    // 1. FORMAT without its trailing newline.
    let home = Home::new();
    let root = home.path("cache/store");
    store(&root, &[0]);
    fs::write(root.join("FORMAT"), &FORMAT[..FORMAT.len() - 1]).unwrap();
    refused(
        "format-no-newline",
        &home,
        &root,
        &["cache", "clean"],
        "format",
    );

    // 2. The root is a symlink to a well-formed store.
    let home = Home::new();
    let target = home.path("cache/real");
    store(&target, &[0]);
    let root = home.path("cache/store");
    symlink(&target, &root).unwrap();
    refused("root-symlink", &home, &root, &["cache", "clean"], "format");

    // 3. FORMAT is a symlink to a file with the right bytes.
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

    // 4. Claimed while empty, then filled with the user's own files.
    let home = Home::new();
    let root = home.path("cache/store");
    store(&root, &[0]);
    fs::create_dir(root.join("src")).unwrap();
    fs::write(root.join("src/lib.rs"), "fn main() {}\n").unwrap();
    fs::write(root.join("notes.txt"), "mine\n").unwrap();
    let first = root.join("notes.txt").display().to_string();
    refused("user-files", &home, &root, &["cache", "clean"], &first);

    // 6. A relative HIRSEL_CACHE_DIR, with a store at both the path it would
    // name from the working directory and the default the CLI would fall to.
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

    // 5. Two generations; a reader holds the older one's pack through gc.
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

    // The control: a store the CLI itself populated is cleaned.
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
