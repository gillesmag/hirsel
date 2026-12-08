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

/// Whether `manifest` holds `binding`, ignoring layout between tokens.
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

const L30_LOCK: &str = "// hirsel.lock: written by hirsel; do not edit.
pkg_v1.Lock(
    packages: [
        (\"fixture.test/json@1\", LockRow(
            kind: Published(
                version: \"1.0.0\",
                root: \"sha256:bdc59640da37001cd0e4e50c90e836a1c388e8262ed62a0a48a0f09c60b88df4\",
                source: Via(\"fixture.test/wrap@1\"),
            ),
            edges: [],
        )),
        (\"fixture.test/wrap@1\", LockRow(
            kind: Published(
                version: \"1.0.0\",
                root: \"sha256:7e742dd408aafff057a3b0439b2d1b911dd8852806776aa2d87a9523e46a7036\",
                source: Git(url: \"https://alpha.test/r1\", rev: \"1f49119bdd93be5d704afef76b1582707a24ef3c\", dir: Some(\"wrap\")),
            ),
            edges: [\"fixture.test/json@1\"],
        )),
        (\"local/app@1\", LockRow(
            kind: Member(
                version: \"1.0.0\",
                dir: \".\",
            ),
            edges: [\"fixture.test/wrap@1\"],
        )),
    ],
)
";
