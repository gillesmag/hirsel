//! Observe the compiler's receipt and the launcher's Green independently, over one
//! serving tree with both a staged guest pin and host-only installed packages.
use super::*;
use hirsel_core_driver::{Driver, Meter, host::HOST_TARGET};
use hirsel_pkg::package_content::{Content, Id, Source as PackageSource};
use hirsel_pkg::package_workspace::Workspace;
use hirsel_pkg::root_evidence::{PinRow, PinUse, Submission};
use hirsel_pkg_registry::{package_resolve::Resolution, package_sources::PackageSources};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

#[test]
fn publication_serving_receipt_is_identical_after_checked_body_reuse() {
    let test = concat!(
        module_path!(),
        "::publication_serving_receipt_is_identical_after_checked_body_reuse"
    );
    if !super::test_installation::in_installed_harness(test.split_once("::").unwrap().1) {
        return;
    }
    let scratch = tempfile::tempdir().unwrap();
    let install = super::test_installation::path();
    hirsel_core_eval::validate::install();
    let dir = scratch.path();
    let source = dir.join("src");
    fs::create_dir(&source).unwrap();
    let guest = Content {
        assets: Default::default(),
        id: Id {
            name: "guest.test/offset".into(),
            major: 1,
        },
        version: hirsel_pkg::package_manifest::name::Version::parse("1.0.0").unwrap(),
        min_hirsel: hirsel_core_ids::hirsel_version::Core::minimum_base(),
        bindings: BTreeMap::new(),
        foreign: BTreeMap::new(),
        comptime: Default::default(),
        files: BTreeMap::from([(
            "api.hirsel".into(),
            PackageSource {
                module: vec!["api".into()],
                bytes: b"pub const increment: u64 = 1u64\n".as_slice().into(),
            },
        )]),
    };
    let (root, bytes) = guest.inventory().unwrap().encode().unwrap();
    let sealed = PackageSources::new(Some(dir.join("packages"))).unwrap();
    sealed.cache.install_entry(root, &bytes).unwrap();
    let mut files: BTreeMap<String, Vec<u8>> = BTreeMap::from([
        ("hirsel.hcfg".into(), include_str!("../testdata/hosted_open_place/hirsel.hcfg")
            .replace("Dir(\".\"), Clock, Random, Tasks", "Clock")
            .replace("    program:", "    tests: Some(Tests(sources: [], root_limit: Some(67108864), grants: [], runs: [])),\n    program:")
            .replace("dependencies: [", &format!(r#"dependencies: [("offset", Published(package:"guest.test/offset",major:1,root:"{root}",locator:Store,authority:[])),"#)).into_bytes()),
        ("main.hirsel".into(), include_str!("../testdata/packed_describe.hirsel").replace("value + 1u64", "value + offset.api.increment").into_bytes()),
    ]);
    for (path, bytes) in &files {
        let path = source.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, bytes).unwrap();
    }
    let resolve = || {
        Resolution::resolve(
            Workspace::discover_standalone(&source).unwrap(),
            sealed.clone(),
            true,
        )
        .unwrap()
    };
    let lock =
        hirsel_pkg::package_lock::encode(&hirsel_pkg_registry::package_lock::make_rows(&resolve()));
    files.insert("hirsel.lock".into(), lock.into_bytes());
    let tree = Tree {
        package: ".".into(),
        files: files.into_iter().collect(),
        ..Default::default()
    };
    let mut body = Vec::new();
    let field = |body: &mut Vec<u8>, data: &[u8]| {
        body.extend((data.len() as u64).to_le_bytes());
        body.extend(data)
    };
    field(&mut body, b".");
    body.extend(0u64.to_le_bytes());
    body.extend((tree.files.len() as u64).to_le_bytes());
    for (path, bytes) in &tree.files {
        field(&mut body, path.as_bytes());
        field(&mut body, bytes);
    }
    let supplied = [root.0];
    let public = Submission::parse(&body).unwrap().with_supplied(&supplied);

    let identity = hirsel_compiler_id::IDENTITY;
    let stores =
        super::super::stores::Stores::open(identity, dir, Duration::from_secs(86400)).unwrap();
    let admission = Admission::open(
        identity,
        dir,
        stores.records(),
        super::super::limits(),
        64 << 20,
        Default::default(),
    )
    .unwrap()
    .compile_with(compiler_at(install.join("hirsel")));
    let staged = Sha256::digest(tree.manifest()).into();
    let (_, green, _) = publish(
        &admission,
        &tree,
        None,
        Some(staged),
        &Approvals::default(),
        &AtomicBool::new(false),
        Instant::now() + Duration::from_secs(300),
    )
    .unwrap()
    .unwrap();
    let green = green.expect("staged serving tree passed its actual law gate");
    assert_eq!(green.tree, staged);
    let expected_toolchain: [u8; 32] = Sha256::digest(&green.toolchain).into();

    let mut options = NativeOptions::development(
        identity,
        HOST_TARGET.triple().into(),
        Default::default(),
        hirsel_core_driver::Link::Driver(Default::default()),
        dir.join("mod"),
        dir.join("cas"),
    );
    options.output_kind = hirsel_core_layout::OutputKind::Module;
    options.grant_mask = hirsel_core_ids::launch::GrantKind::Clock.bit();
    options.root_limit = 536870912;
    hirsel_core_driver::request_record::Request::new(
        "build",
        (false, false, false),
        Some(&mut options),
    )
    .unwrap();
    let build = |warm| {
        let r = resolve();
        let approved: Vec<_> = hirsel_pkg_registry::package_lock::make_rows(&r)
            .values()
            .filter_map(|row| row.root().filter(|pin| *pin != root).map(|pin| pin.0))
            .collect();
        let variant = |tests| {
            let v = Driver::new(identity)
                .check_publication_variant(
                    &public,
                    &r,
                    r.workspace.selected().unwrap(),
                    tests,
                    &dir.join(if tests { "gate" } else { "prod" }),
                    &mut Meter::new(false),
                )
                .unwrap();
            assert_eq!(
                v.product().rechecked.is_empty(),
                warm,
                "gate={tests}, warm={warm}"
            );
            v
        };
        let gate = variant(true).into_evidence();
        let (published, receipt) = variant(false)
            .publish(
                &gate,
                &public,
                &options,
                &CodeStore::new(dir.join("receipt-code")),
                1 << 20,
                &approved,
            )
            .unwrap();
        assert_eq!(receipt.inputs.recipe, published.0);
        assert_eq!(receipt.inputs.toolchain, expected_toolchain);
        assert_ne!(receipt.inputs.tree.as_slice(), &green.tree);
        let expected_guest = PinRow {
            id: guest.id.to_string(),
            root,
            usage: PinUse::SuppliedPure,
        };
        assert!(receipt.rows.contains(&expected_guest));
        assert!(
            receipt
                .rows
                .iter()
                .any(|p| p.usage == PinUse::NeedsApproval)
        );
        assert!(
            receipt
                .rows
                .iter()
                .all(|p| p == &expected_guest || p.usage == PinUse::NeedsApproval)
        );
        receipt.encode().unwrap()
    };
    assert_eq!(build(false), build(true));
}
