use super::{hirsel_bin, run_in, stderr, stdout};
use std::{fs, path::Path, process::Command};

fn assert_new_package(directory: &Path, name: &str, version: &str, major: u32) {
    let path = directory.join("hirsel.hcfg");
    let manifest =
        fs::read_to_string(&path).unwrap_or_else(|error| panic!("{}: {error}", path.display()));
    assert!(
        manifest.contains(&format!("name: \"{name}\",")),
        "{manifest}"
    );
    assert!(
        manifest.contains(&format!("version: \"{version}\",")),
        "{manifest}"
    );

    let lock = fs::read_to_string(directory.join("hirsel.lock")).unwrap();
    let member = format!(
        "(\"{name}@{major}\", LockRow(\n            kind: Member(\n                version: \"{version}\",\n                dir: \".\","
    );
    assert!(lock.contains(&member), "{lock}");
    assert!(directory.join("main.hirsel").is_file());
    assert!(directory.join("tests.hirsel").is_file());
}

#[test]
fn new_scoped_path_uses_label_as_directory_and_full_name_as_identity() {
    for (name, label) in [
        ("github.com/sam/json", "json"),
        ("acme.dev/http", "http"),
        ("k.hirsel.ai/q7m3xk2hbn4fz6tw5yd2lcrvge/codec", "codec"),
    ] {
        let work = tempfile::tempdir().unwrap();
        let output = run_in(work.path(), &["new", name]);
        let (code, out, err) = (output.status.code(), stdout(&output), stderr(&output));
        assert_eq!(code, Some(0), "{name}: {out}\n{err}");
        assert_new_package(&work.path().join(label), name, "0.1.0", 0);
        assert!(
            out.lines().any(|line| line == format!("  cd {label}")),
            "{out}"
        );
        assert!(!work.path().join(name.split_once('/').unwrap().0).exists());
    }
}

#[test]
fn new_scoped_path_refuses_invalid_names_before_writing() {
    let work = tempfile::tempdir().unwrap();
    for name in [
        "GitHub.com/sam/json",
        "github..com/sam/json",
        "github.com/-sam/json",
        "github.com/sam/",
        "github.com/sam/../json",
        "github.com/sam/sub/json",
        "github.com/sam/json@1",
        "github.com/sam/json/",
    ] {
        let output = run_in(work.path(), &["new", name]);
        let (code, out, err) = (output.status.code(), stdout(&output), stderr(&output));
        assert_eq!(code, Some(2), "{name}: {out}\n{err}");
        assert!(
            err.contains("scoped package name") && err.contains(name),
            "{err}"
        );
        assert!(
            fs::read_dir(work.path()).unwrap().next().is_none(),
            "{name}"
        );
    }
}

#[test]
fn new_scoped_path_keeps_local_directory_forms() {
    let work = tempfile::tempdir().unwrap();
    for path in ["DIR", "nested/project", "./github.com/sam/json"] {
        let output = run_in(work.path(), &["new", path]);
        let (code, out, err) = (output.status.code(), stdout(&output), stderr(&output));
        assert_eq!(code, Some(0), "{path}: {out}\n{err}");
        assert_new_package(&work.path().join(path), "local/app", "1.0.0", 1);
    }
}

#[test]
fn new_scoped_path_keeps_library_and_place_templates() {
    let work = tempfile::tempdir().unwrap();
    for (name, label, flag, template_file) in [
        ("github.com/sam/library", "library", "--lib", "lib.hirsel"),
        (
            "github.com/sam/service",
            "service",
            "--place",
            "web/dist/index.html",
        ),
    ] {
        let cache = tempfile::tempdir().unwrap();
        let output = Command::new(hirsel_bin())
            .current_dir(work.path())
            .args(["new", name, flag])
            .env("XDG_CACHE_HOME", cache.path())
            .env("HOME", cache.path())
            .output()
            .unwrap();
        let (code, out, err) = (output.status.code(), stdout(&output), stderr(&output));
        assert_eq!(code, Some(0), "{name}: {out}\n{err}");
        let directory = work.path().join(label);
        assert_new_package(&directory, name, "0.1.0", 0);
        assert!(directory.join(template_file).is_file());
        let lock = fs::read_to_string(directory.join("hirsel.lock")).unwrap();
        let dependencies = if flag == "--place" {
            r#"edges: ["hirsel.ai/assets@1", "jwtbind@1", "runner@1", "std@1", "store@1"],"#
        } else {
            r#"edges: ["std@1"],"#
        };
        assert!(
            lock.contains(&format!(
                "dir: \".\",\n            ),\n            {dependencies}"
            )),
            "{lock}"
        );
    }

    let output = run_in(work.path(), &["new", "acme.dev/both", "--lib", "--place"]);
    let (code, out, err) = (output.status.code(), stdout(&output), stderr(&output));
    assert_eq!(code, Some(2), "{out}\n{err}");
    assert!(
        err.contains("--lib and --place are mutually exclusive"),
        "{err}"
    );
    assert!(!work.path().join("both").exists());
    assert!(!work.path().join("acme.dev").exists());
}

#[test]
fn new_place_emits_canonical_sources_and_refuses_existing_files() {
    let work = tempfile::tempdir().unwrap();
    let root = work.path();
    let output = run_in(root, &["new", "acme.dev/notes", "--place"]);
    assert!(output.status.success(), "{}", stderr(&output));
    let output = run_in(
        &root.join("notes"),
        &[
            "fmt",
            "--check",
            "hirsel.hcfg",
            "main.hirsel",
            "auth.hirsel",
            "tests.hirsel",
        ],
    );
    assert!(
        output.status.success(),
        "{}\n{}",
        stdout(&output),
        stderr(&output)
    );

    for existing in ["tests.hirsel", ".dev-issuer.jwk"] {
        let destination = root.join("collision");
        fs::create_dir(&destination).unwrap();
        let file = destination.join(existing);
        fs::write(&file, b"keep existing bytes").unwrap();
        let output = run_in(root, &["new", "collision", "--place"]);
        assert!(!output.status.success(), "{}", stdout(&output));
        assert!(stderr(&output).contains(&format!("existing `{existing}`")));
        assert_eq!(fs::read(&file).unwrap(), b"keep existing bytes");
        assert_eq!(fs::read_dir(&destination).unwrap().count(), 1);
        fs::remove_dir_all(&destination).unwrap();
    }
}
