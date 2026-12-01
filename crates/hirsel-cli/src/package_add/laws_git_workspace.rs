// ---- Helpers ----

/// The roots a package store holds.
fn stored(law: &PackageLaw, store: &str) -> BTreeSet<String> {
    let Ok(shards) = fs::read_dir(law.path(store)) else {
        return BTreeSet::new();
    };
    let mut roots = BTreeSet::new();
    for shard in shards {
        let shard = shard.unwrap();
        let prefix = shard.file_name();
        let prefix = prefix.to_str().unwrap();
        // The commit records of git sources (packages.md section 7).
        if prefix == "git" {
            continue;
        }
        assert_eq!(prefix.len(), 2);
        for entry in fs::read_dir(shard.path()).unwrap() {
            let suffix = entry.unwrap().file_name();
            let suffix = suffix.to_str().unwrap();
            assert_eq!(suffix.len(), 62);
            let hex = format!("{prefix}{suffix}");
            assert!(
                hex.bytes()
                    .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
            );
            roots.insert(format!("sha256:{hex}"));
        }
    }
    roots
}

fn roots(list: &[&str]) -> BTreeSet<String> {
    list.iter().map(|root| (*root).to_owned()).collect()
}

/// The binding L23 writes, for `git` at `rev`, with `reference` when one was resolved.
fn wrap_binding(git: &str, rev: &str, root: &str, reference: Option<&str>) -> String {
    let reference = reference.map_or_else(|| "None".into(), |r| format!("Some({r:?})"));
    format!(
        "(\"wrap\", Published(package: \"fixture.test/wrap\", major: 1, root: \"{root}\", locator: Git(url: \"{git}\", rev: \"{rev}\", reference: {reference}, dir: Some(\"wrap\")), authority: []))"
    )
}

fn manifest_text(law: &PackageLaw, dir: &str) -> String {
    fs::read_to_string(law.path(&format!("{dir}/hirsel.hcfg"))).unwrap()
}

/// Whether `manifest` holds `binding` as written. `add` writes `hirsel fmt --data`'s layout of
/// the edited file, and the formatter changes only whitespace between tokens.
fn holds(manifest: &str, binding: &str) -> bool {
    compact(manifest).contains(&compact(binding))
}

/// A fresh single-package workspace `dir` binding nothing.
fn app_at(law: &PackageLaw, dir: &str) {
    law.app(dir, "");
}

fn info(host: &str, repo: &str) -> String {
    format!("{host} GET /{repo}/info/refs")
}

fn listing(host: &str, repo: &str, prefixes: &[&str]) -> String {
    let args: Vec<String> = prefixes.iter().map(|p| format!("ref-prefix {p}")).collect();
    format!("{host} ls-refs /{repo}/git-upload-pack {}", args.join(", "))
}

fn fetching(host: &str, repo: &str, want: &str) -> String {
    format!("{host} fetch /{repo}/git-upload-pack want {want}")
}

const L30_LOCK: &str = "# hirsel.lock: written by hirsel; do not edit.
version = 2

[[package]]
id = \"fixture.test/json@1\"
version = \"1.0.0\"
root = \"sha256:7e901515569017a3661a4c9c126e7b544b15171f4ec63beb162a1f2c3d82be62\"
source = \"via:fixture.test/wrap@1\"
edges = []

[[package]]
id = \"fixture.test/wrap@1\"
version = \"1.0.0\"
root = \"sha256:0964d488f67621104362224e048ed22ec94fe5de0831cf86df2606037a591494\"
source = \"git:https://alpha.test/r1#10db31da08f6c22e51d217d4502d215ca1b54582/wrap\"
edges = [\"fixture.test/json@1\"]

[[package]]
id = \"local/app@1\"
version = \"1.0.0\"
source = \"member:.\"
edges = [\"fixture.test/wrap@1\"]
";
