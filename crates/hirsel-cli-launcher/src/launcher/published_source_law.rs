//! Laws of a Hub admission's sealed package view (G-122 Cut 3): it holds only the pins the
//! group may read, it refuses every other pin the same way whatever another group left in
//! the shared store, and event 26 carries the receipt as the frozen publication record.
use super::super::super::session::{Event, Grants, Summary, Wire};
use super::*;
use hirsel_pkg::package_content::{Content, Id, Source};
use hirsel_pkg::package_manifest::name::Version;
use hirsel_pkg::package_store::Entry;
use hirsel_pkg::root_evidence::PinRow;

const ID: &str = "fixture.test/json@1";

/// An empty library `fixture.test/json@1` version 1.0.0, as its root and encoded bytes.
fn library(source: &'static str) -> (Root, Vec<u8>) {
    let content = Content {
        assets: Default::default(),
        comptime: Default::default(),
        id: Id {
            name: "fixture.test/json".into(),
            major: 1,
        },
        version: Version {
            major: 1,
            minor: 0,
            patch: 0,
            pre: String::new(),
        },
        min_hirsel: hirsel_core_ids::hirsel_version::Core::minimum_base(),
        bindings: Default::default(),
        files: [(
            "json.hirsel".into(),
            Source {
                module: vec!["json".into()],
                bytes: source.as_bytes().into(),
            },
        )]
        .into(),
        foreign: Default::default(),
    };
    content.inventory().unwrap().encode().unwrap()
}

/// A member package whose root lock pins `root` for `fixture.test/json@1`.
fn tree(root: Root) -> Tree {
    let lock = format!(
        concat!(
            "// hirsel.lock: written by hirsel; do not edit.\n",
            "pkg_v1.Lock(\n",
            "    packages: [\n",
            "        (\"{ID}\", LockRow(\n",
            "            kind: Published(\n",
            "                version: \"1.0.0\",\n",
            "                root: \"{root}\",\n",
            "                source: Archive(\"vendor/json.hpkg\"),\n",
            "            ),\n",
            "            edges: [],\n",
            "        )),\n",
            "        (\"local/app@1\", LockRow(\n",
            "            kind: Member(\n",
            "                version: \"1.0.0\",\n",
            "                dir: \".\",\n",
            "            ),\n",
            "            edges: [\"{ID}\"],\n",
            "        )),\n",
            "    ],\n",
            ")\n",
        ),
        ID = ID,
        root = root
    );
    let manifest = "pkg_v1.Package(name: \"local/app\", version: \"1.0.0\", sources: [])\n";
    let files = vec![
        ("hirsel.hcfg".to_string(), manifest.as_bytes().to_vec()),
        ("hirsel.lock".to_string(), lock.into_bytes()),
    ];
    Tree {
        package: ".".into(),
        files,
        ..Tree::default()
    }
}

fn holds(store: &Path, root: Root) -> bool {
    let store = PackageStore::new(Some(store.to_path_buf())).unwrap();
    matches!(store.read(root).unwrap(), Entry::Present(_))
}

/// A pin the group neither approved nor submitted is refused by one text that names only
/// its row, before and after another group's admission puts its root in the shared store,
/// and the refused view holds nothing; an approved root is copied in, and submitted bytes
/// are read without approval from an empty shared store.
#[test]
fn sealed_view_discloses_no_other_groups_roots() {
    let (root, bytes) = library("pub const one: u64 = 1u64\n");
    let dir = tempfile::tempdir().unwrap();
    let host = dir.path().join("host");
    let scratch = |name: &str| {
        let path = dir.path().join(name);
        fs::create_dir(&path).unwrap();
        path
    };
    let pinned = tree(root);
    let cold = seal(&pinned, &[], &[], &host, &scratch("cold")).err();
    assert!(
        matches!(&cold, Some(Failure::Invalid(text)) if text.starts_with(
            &format!("SuppliedPure MissingPackageBytes for {ID} {root} ")
        )),
        "{cold:?}"
    );
    let other = PackageStore::new(Some(host.clone())).unwrap();
    other.install_entry(root, &bytes).unwrap();
    let warm = scratch("warm");
    assert_eq!(
        seal(&pinned, &[], &[], &host, &warm).err(),
        cold,
        "another group's cached root changed the refusal"
    );
    assert!(
        !holds(&warm.join("packages"), root),
        "a refused view read the shared store"
    );

    let approved = seal(&pinned, &[root.0], &[], &host, &scratch("approved")).unwrap();
    assert!(holds(&approved.packages, root));

    let supplied = seal(&pinned, &[], &[root.0], &host, &scratch("supplied")).unwrap();
    assert!(holds(&supplied.packages, root));
    assert!(supplied.supplied.contains(&(ID.to_string(), root)));

    let mut inline = tree(root);
    let hex = hirsel_core_ids::hex::encode(&root.0);
    inline.files.push((
        format!("vendor/packages/{}/{}", &hex[..2], &hex[2..]),
        bytes,
    ));
    assert_eq!(
        seal(&inline, &[], &[root.0], &host, &scratch("inline")).err(),
        Some(Failure::Invalid(
            "publish source: inline vendor/packages is unsupported; stage package roots".into()
        ))
    );
    let mut git = tree(root);
    git.files[1].1 = String::from_utf8(git.files[1].1.clone())
        .unwrap()
        .replace(
            r#"Archive("vendor/json.hpkg")"#,
            r#"Git(url: "https://fixture.test/json", rev: "0123456789abcdef0123456789abcdef01234567")"#,
        )
        .into_bytes();
    assert!(
        matches!(seal(&git, &[], &[root.0], &host, &scratch("git")), Err(Failure::Invalid(text))
            if text.starts_with(&format!("SuppliedPure GitSource for {ID} {root} "))
                && text.ends_with("Git pins require a verified fetch and class approval"))
    );
}

#[test]
fn publication_receipt_requires_pin_provenance_and_approval() {
    let (root, bytes) = library("pub const one: u64 = 1u64\n");
    let dir = tempfile::tempdir().unwrap();
    let host = dir.path().join("host");
    PackageStore::new(Some(host.clone()))
        .unwrap()
        .install_entry(root, &bytes)
        .unwrap();
    let view = |name, approved: &[[u8; 32]], supplied: &[[u8; 32]]| {
        let scratch = dir.path().join(name);
        fs::create_dir(&scratch).unwrap();
        seal(&tree(root), approved, supplied, &host, &scratch).unwrap()
    };
    let approved = view("approved", &[root.0], &[]);
    let supplied = view("supplied", &[], &[root.0]);
    let recipe = ContentHash([0x45; 32]);
    let toolchain = b"fixture compiler";
    for (view, correct, wrong, condition) in [
        (
            &approved,
            PinUse::NeedsApproval,
            PinUse::SuppliedPure,
            "ReceiptSource",
        ),
        (
            &supplied,
            PinUse::SuppliedPure,
            PinUse::NeedsApproval,
            "ReceiptApproval",
        ),
    ] {
        let submission = Submission::parse(&view.body).unwrap();
        let mut evidence = RootEvidence {
            inputs: Inputs {
                tree: submission.tree(),
                lock: Sha256::digest(submission.lock()).into(),
                graph: [0; 32],
                recipe: recipe.0,
                toolchain: Sha256::digest(toolchain).into(),
            },
            rows: vec![PinRow {
                id: ID.into(),
                root,
                usage: correct,
            }],
        };
        let receipt = view.receipt.join(PUBLISH_RECEIPT);
        fs::write(&receipt, evidence.encode().unwrap()).unwrap();
        assert_eq!(view.evidence(recipe, toolchain), Ok(evidence.clone()));
        evidence.rows[0].usage = wrong;
        fs::write(&receipt, evidence.encode().unwrap()).unwrap();
        assert!(
            matches!(view.evidence(recipe, toolchain), Err(Failure::Invalid(text)) if text.starts_with(
                &format!("SuppliedPure {condition} for {ID} {root}: ")
            ))
        );
    }
}

#[test]
fn publication_cli_names_the_refused_pin_and_boundary() {
    use super::super::super::stores::Stores;
    use super::super::compiler_at;
    use hirsel_pkg_registry::{package_resolve::Resolution, package_sources::PackageSources};
    use std::time::Duration;

    let dir = tempfile::tempdir().unwrap();
    let compiler = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(std::env::var_os("HIRSEL_DEV_TEST_DRIVER").unwrap())
        .canonicalize()
        .unwrap();
    let identity = hirsel_compiler_id::IDENTITY;
    let stores = Stores::open(identity, dir.path(), Duration::from_secs(86400)).unwrap();
    let ad = Admission::open(
        identity,
        dir.path(),
        stores.records(),
        super::super::super::limits(),
        64 << 20,
        Default::default(),
    )
    .unwrap()
    .compile_with(compiler_at(compiler));
    for (name, library_source, allowance, condition, member, detail) in [
        (
            "mutable",
            "pub fn replace(mut x: u64) -> () { x = 7u64 }\n",
            "",
            "FunctionBoundary",
            "fixture.test/json@1/json/replace",
            "parameter x has unsupported mode Mut",
        ),
        (
            "callback",
            "pub fn call(f: fn(u64) -> u64, x: u64) -> u64 { f(x) }\n",
            "",
            "FunctionBoundary",
            "fixture.test/json@1/json/call",
            "parameter f requires owned inert codec data",
        ),
        (
            "type",
            "pub type Value { value: u64 }\n",
            "",
            "TypeBoundary",
            "fixture.test/json@1/json/Value",
            "public type does not declare codec",
        ),
        (
            "allowance",
            "pub const one: u64 = 1u64\n",
            "Clock",
            "DependencyAuthority",
            ID,
            "dependencies.json from local/app@1 allows Clock",
        ),
    ] {
        let (root, bytes) = library(library_source);
        let mut tree = tree(root);
        let manifest = format!(
            r#"pkg_v1.Package(name:"local/app",version:"1.0.0",min_hirsel:"0.5.0",charge:ChargeV1,sources:[("main.hirsel","main")],dependencies:[("json",Published(package:"fixture.test/json",major:1,root:"{root}",locator:Store,authority:[{allowance}]))])"#
        );
        let main = b"pub fn main() -> Result[(), ()] { Ok(()) }\n";
        tree.files[0].1 = manifest.as_bytes().to_vec();
        tree.files.push(("main.hirsel".into(), main.to_vec()));

        let source = dir.path().join(name);
        fs::create_dir(&source).unwrap();
        fs::write(source.join("hirsel.hcfg"), manifest).unwrap();
        fs::write(source.join("main.hirsel"), main).unwrap();
        let packages = PackageSources::new(Some(dir.path().join("fixture-packages"))).unwrap();
        packages.cache.install_entry(root, &bytes).unwrap();
        let workspace =
            hirsel_pkg::package_workspace::Workspace::discover_standalone(&source).unwrap();
        let resolution = Resolution::resolve(workspace, packages, true).unwrap();
        tree.files[1].1 =
            package_lock::encode(&hirsel_pkg_registry::package_lock::make_rows(&resolution))
                .into_bytes();
        PackageStore::new(Some(dir.path().join("packages")))
            .unwrap()
            .install_entry(root, &bytes)
            .unwrap();
        let refused = super::super::publish(
            &ad,
            &tree,
            Some(HubSource {
                image_bytes: 1 << 20,
                supplied: vec![root.0],
            }),
            None,
            &Approvals::default(),
            &AtomicBool::new(false),
            Instant::now() + Duration::from_secs(300),
        )
        .unwrap()
        .err();
        let expected =
            format!("SuppliedPure {condition} for {ID} {root} (production, {member}): {detail}");
        assert!(
            matches!(&refused, Some(Failure::Uncompiled(text)) if text.contains(&expected)),
            "{name}: expected {expected:?}, got {refused:?}"
        );
    }
}

/// Event 26 is the attempt, recipe root and summary of the first `Admitted` session vector,
/// then crates/hirsel-pkg/testdata/publication/root-evidence.hex verbatim.
#[test]
fn publish_admitted_carries_the_frozen_receipt() {
    let row = |id: &str, byte: u8, usage| PinRow {
        id: id.into(),
        root: Root([byte; 32]),
        usage,
    };
    let event = Event::PublishAdmitted(
        super::super::super::session::Attempt {
            hi: 0x0102030405060708,
            lo: 0x1112131415161718,
        },
        vec![0xcc; 32],
        Summary {
            root_limit: 1024,
            old_root_limit: 2048,
            grants: Grants {
                added: vec!["Clock".into()],
                removed: vec!["Dir=a".into()],
            },
            bindings: vec![hirsel_core_driver::native::recipe_grants::EntryBinding {
                kind: hirsel_core_ids::launch::GrantKind::Clock,
                slot: 3,
                param: "clock".into(),
                values: vec!["Clock".into()],
                policy: None,
                hub: None,
            }],
            dedicated: Some("Env".into()),
            target: "t".into(),
            n_place: 3,
            sizing: None,
            gate: None,
        },
        RootEvidence {
            inputs: Inputs {
                tree: [0x11; 32],
                lock: [0x22; 32],
                graph: [0x33; 32],
                recipe: [0x44; 32],
                toolchain: [0x55; 32],
            },
            rows: vec![
                row("local/a@1", 0xaa, PinUse::NeedsApproval),
                row("local/b@1", 0xbb, PinUse::SuppliedPure),
            ],
        },
    );
    let wire = hirsel_core_ids::hex::decode(concat!(
        "1a0000000807060504030201181716151413121120000000cccccccccccccccccccccccccccccccc",
        "cccccccccccccccccccccccccccccccc000400000000000000080000000000000100000005000000",
        "436c6f636b01000000050000004469723d6101000000020000000300000005000000636c6f636b01",
        "00000005000000436c6f636b00000000000000000100000003000000456e76010000007403000000",
        "00000000000000000000000001000000111111111111111111111111111111111111111111111111",
        "11111111111111112222222222222222222222222222222222222222222222222222222222222222",
        "33333333333333333333333333333333333333333333333333333333333333334444444444444444",
        "44444444444444444444444444444444444444444444444455555555555555555555555555555555",
        "5555555555555555555555555555555502000000090000006c6f63616c2f614031aaaaaaaaaaaaaa",
        "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa00000000090000006c6f63616c2f62",
        "4031bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb01000000",
    ))
    .unwrap();
    assert_eq!(event.encode(), wire);
    assert_eq!(Event::decode(&wire).unwrap(), event);
    let mut extra = wire;
    extra.push(0);
    assert!(
        Event::decode(&extra).is_err(),
        "a trailing byte was read into the receipt"
    );
}

/// The receipt's `tree` hashes the public `places.publish` body the platform hashed
/// (platform-places.hirsel `publish_tree`): package, grants and files, each count and length
/// a u64le, in the order sent.
#[test]
fn receipt_body_is_the_public_publish_body() {
    let tree = Tree {
        package: ".".into(),
        grants: vec!["Clock".into()],
        files: vec![("b".into(), b"y".to_vec()), ("a".into(), b"x".to_vec())],
        ..Tree::default()
    };
    let wire = hirsel_core_ids::hex::decode(concat!(
        "01000000000000002e",
        "0100000000000000",
        "0500000000000000436c6f636b",
        "0200000000000000",
        "0100000000000000620100000000000000",
        "79",
        "0100000000000000610100000000000000",
        "78",
    ))
    .unwrap();
    assert_eq!(body(&tree), wire);
}

/// An approved toolchain-vendored pin (`hirsel_bundled::PINNED`) is admitted even when
/// absent from the launcher's shared package store, while an unapproved vendored pin is
/// still refused without consulting the shared store.
#[test]
fn sealed_view_admits_approved_toolchain_vendored_pins_without_host_store() {
    let Some((raw_root, _)) = hirsel_bundled::PINNED.first() else {
        return;
    };
    let root = Root(*raw_root);
    assert!(hirsel_pkg::package_content::is_vendored(root));
    let dir = tempfile::tempdir().unwrap();
    let empty_host = dir.path().join("host");
    let scratch = |name: &str| {
        let path = dir.path().join(name);
        fs::create_dir(&path).unwrap();
        path
    };
    let pinned = tree(root);
    let refused = seal(&pinned, &[], &[], &empty_host, &scratch("unapproved")).err();
    assert!(
        matches!(&refused, Some(Failure::Invalid(text)) if text.contains(ID)),
        "{refused:?}"
    );
    let approved = seal(&pinned, &[root.0], &[], &empty_host, &scratch("approved")).unwrap();
    assert!(!holds(&approved.packages, root));
}
