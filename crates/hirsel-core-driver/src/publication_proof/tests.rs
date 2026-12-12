use super::*;
use hirsel_pkg::package_content::{Content, Source};
use hirsel_pkg::package_workspace::Workspace;
use hirsel_pkg_registry::package_sources::PackageSources;
use std::fs;

fn field(body: &mut Vec<u8>, bytes: &[u8]) {
    body.extend((bytes.len() as u64).to_le_bytes());
    body.extend(bytes);
}

fn submission(files: &BTreeMap<String, Vec<u8>>) -> Vec<u8> {
    let mut body = Vec::new();
    field(&mut body, b".");
    body.extend(0u64.to_le_bytes());
    body.extend((files.len() as u64).to_le_bytes());
    for (path, content) in files {
        field(&mut body, path.as_bytes());
        field(&mut body, content);
    }
    body
}

#[test]
fn publication_library_evidence_uses_checked_bodies_and_submitted_source_on_cache_hits() {
    hirsel_core_eval::validate::install();
    let scratch = tempfile::tempdir().unwrap();
    let root_dir = scratch.path().join("source");
    fs::create_dir(&root_dir).unwrap();
    let store = PackageSources::new(Some(scratch.path().join("sealed"))).unwrap();
    let mut deps = Vec::new();
    let mut files = BTreeMap::<String, Vec<u8>>::new();
    let mut expected = BTreeMap::new();
    let mut unused_dependency = String::new();
    let mut supplied = Vec::new();
    for (name, source, usage) in [
        ("coalesced", "pub const n: u8 = 2u8\n", PinUse::SuppliedPure),
        ("absent", "pub const n: u8 = 9u8\n", PinUse::NeedsApproval),
        ("foreign", "pub const n: u8 = 3u8\n", PinUse::NeedsApproval),
        ("allowed", "pub const n: u8 = 4u8\n", PinUse::NeedsApproval),
        (
            "data",
            "pub const answer: u64 = 7u64\n",
            PinUse::SuppliedPure,
        ),
        (
            "pure",
            "pub fn add(x: u64) -> u64 { x + 1u64 }\n",
            PinUse::SuppliedPure,
        ),
        (
            "host",
            "pub fn add(x: u64) -> u64 { x + 1u64 }\n",
            PinUse::NeedsApproval,
        ),
        (
            "lent",
            "pub fn call(f: fn(u64) -> u64, x: u64) -> u64 { f(x) }\n",
            PinUse::NeedsApproval,
        ),
        (
            "write",
            "pub fn replace(mut x: u64) -> () { x = 7u64 }\n",
            PinUse::NeedsApproval,
        ),
    ] {
        let id = Id {
            name: format!("guest.test/{name}"),
            major: 1,
        };
        let mut content = Content {
            assets: Default::default(),
            id: id.clone(),
            version: hirsel_pkg::package_manifest::name::Version::parse("1.0.0").unwrap(),
            min_hirsel: hirsel_core_ids::hirsel_version::Core::minimum_base(),
            comptime: Default::default(),
            bindings: BTreeMap::new(),
            foreign: BTreeMap::new(),
            files: BTreeMap::from([(
                "api.hirsel".into(),
                Source {
                    module: vec!["api".into()],
                    bytes: source.into(),
                },
            )]),
        };
        if name == "foreign" {
            // Authority is empty: there is no callable foreign function in this header.
            // The archive nevertheless prevents the pin from claiming a source-only boundary.
            use hirsel_pkg::package_content::{ArchiveRow, ForeignCode, ForeignModule};
            let bytes = b"!<arch>\n";
            content.files.insert(
                "native.hirsel".into(),
                Source {
                    module: vec!["native".into()],
                    bytes: Default::default(),
                },
            );
            content.foreign.insert(
                vec!["native".into()],
                ForeignModule {
                    symbols: "guest_".into(),
                    code: ForeignCode::Native {
                        thread: hirsel_core_ids::ForeignThread::Own,
                        archives: BTreeMap::from([(
                            "x86_64-unknown-linux-gnu".into(),
                            ArchiveRow {
                                path: "libguest.a".into(),
                                pin: hirsel_core_ids::Sha256Digest(Sha256::digest(bytes).into()),
                                system: vec![],
                                bytes: bytes.as_slice().into(),
                            },
                        )]),
                    },
                },
            );
        }
        let (root, encoded) = content.inventory().unwrap().encode().unwrap();
        if name == "coalesced" {
            files.insert("coalesced/hirsel.hcfg".into(), br#"pkg_v1.Package(name:"guest.test/coalesced",version:"1.0.0",min_hirsel:"0.4.4",charge:ChargeV1,sources:[("api.hirsel","api")],dependencies:[])"#.to_vec());
            files.insert("coalesced/api.hirsel".into(), source.into());
        } else {
            store.cache.install_entry(root, &encoded).unwrap();
        }
        if name != "host" && name != "coalesced" {
            supplied.push(root.0);
        }
        let allowance = if name == "allowed" { "Clock" } else { "" };
        let edge = format!(
            r#"("{name}",Published(package:"{}",major:1,root:"{root}",locator:Store,authority:[{allowance}]))"#,
            id.name
        );
        if name == "absent" {
            unused_dependency = edge;
        } else {
            deps.push(edge);
        }
        expected.insert((id.to_string(), root), usage);
    }
    files.insert("unused/hirsel.hcfg".into(), format!(r#"pkg_v1.Package(name:"local/unused",version:"1.0.0",min_hirsel:"0.4.4",charge:ChargeV1,sources:[("api.hirsel","api")],dependencies:[{unused_dependency}])"#).into_bytes());
    files.insert(
        "unused/api.hirsel".into(),
        b"pub const n: u8 = 1u8\n".to_vec(),
    );
    let manifest = format!(
        r#"pkg_v1.Workspace(members:["coalesced","unused"],root_package:Some(Package(name:"local/app",version:"1.0.0",min_hirsel:"0.4.4",charge:ChargeV1,sources:[("main.hirsel","main")],dependencies:[{}])))"#,
        deps.join(",")
    );
    let source = "pub fn main() -> Result[(), ()] {\n    if pure.api.add(data.api.answer) + host.api.add(0u64) == 0u64 { Error(()) } else { Ok(()) }\n}\n";
    files.insert("hirsel.hcfg".into(), manifest.into_bytes());
    files.insert("main.hirsel".into(), source.into());
    for (path, bytes) in &files {
        let path = root_dir.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, bytes).unwrap();
    }
    let resolve = || {
        Resolution::resolve(
            Workspace::discover_standalone(&root_dir).unwrap(),
            store.clone(),
            true,
        )
        .unwrap()
    };
    let resolved = resolve();
    let lock = package_lock::encode(&hirsel_pkg_registry::package_lock::make_rows(&resolved));
    files.insert("hirsel.lock".into(), lock.into_bytes());
    let body = submission(&files);
    let tree = Submission::parse(&body).unwrap().with_supplied(&supplied);
    let selected = resolved.workspace.selected().unwrap();
    let check = |tests| {
        Driver::new(hirsel_compiler_id::IDENTITY)
            .check_publication_variant(
                &tree,
                &resolved,
                selected,
                tests,
                &scratch.path().join("bodies"),
                &mut Meter::new(false),
            )
            .unwrap()
    };
    let cold = check(false);
    assert!(!cold.product.rechecked.is_empty());
    let warm = check(true);
    assert!(warm.product.rechecked.is_empty());
    let gate_product = Arc::downgrade(&warm.product);
    let mut warm = warm.into_evidence();
    assert!(gate_product.upgrade().is_none());
    let cold = cold.into_evidence();
    assert_eq!(cold.pins, warm.pins);
    assert_eq!(cold.graph.digest().unwrap(), warm.graph.digest().unwrap());

    let key = |name| {
        expected
            .keys()
            .find(|(id, _)| id == &format!("guest.test/{name}@1"))
            .unwrap()
    };
    let proof = |name| cold.pins[key(name)].as_ref().unwrap_err();
    for (name, condition, member, detail) in [
        (
            "absent",
            Condition::UncheckedPackage,
            "guest.test/absent@1",
            "no checked library boundary for this exact pin",
        ),
        (
            "foreign",
            Condition::ForeignInput,
            "guest.test/foreign@1",
            "foreign module native",
        ),
        (
            "host",
            Condition::Source,
            "guest.test/host@1",
            "missing staged package root",
        ),
        (
            "lent",
            Condition::FunctionBoundary,
            "guest.test/lent@1/api/call",
            "parameter f requires owned inert codec data",
        ),
        (
            "write",
            Condition::FunctionBoundary,
            "guest.test/write@1/api/replace",
            "parameter x has unsupported mode Mut",
        ),
    ] {
        assert_eq!(proof(name), &Failure::new(condition, member, detail));
    }
    let allowed = proof("allowed");
    assert_eq!(allowed.condition, Condition::DependencyAuthority);
    assert_eq!(allowed.member, "guest.test/allowed@1");
    assert_eq!(
        allowed.detail,
        "dependencies.allowed from local/app@1 allows Clock"
    );

    let approved: Vec<_> = expected
        .iter()
        .filter_map(|((_, root), usage)| (*usage == PinUse::NeedsApproval).then_some(root.0))
        .collect();
    let rows = cold.pin_rows(&warm, &approved).unwrap();
    assert_eq!(
        rows.into_iter()
            .map(|row| ((row.id, row.root), row.usage))
            .collect::<BTreeMap<_, _>>(),
        expected
    );
    let error = cold.pin_rows(&warm, &[]).unwrap_err().to_string();
    for name in ["absent", "foreign", "host", "lent", "write", "allowed"] {
        let why = proof(name);
        let (id, root) = key(name);
        assert!(
            error.lines().any(|line| line
                == format!(
                    "SuppliedPure {:?} for {id} {root} (production, {}): {}",
                    why.condition, why.member, why.detail
                )),
            "{error}"
        );
    }

    let (id, root) = key("pure");
    warm.pins.remove(key("pure")).unwrap().unwrap();
    assert_eq!(
        cold.pin_rows(&warm, &approved).unwrap_err().to_string(),
        format!(
            "SuppliedPure MissingGatePin for {id} {root} (gate, {id}): exact pin is absent from the gate lock"
        ),
    );
    warm.pins.insert(
        key("pure").clone(),
        Err(Failure::new(
            Condition::FunctionBoundary,
            "guest.test/pure@1/api/add",
            "test function",
        )),
    );
    assert_eq!(
        cold.pin_rows(&warm, &approved).unwrap_err().to_string(),
        format!(
            "SuppliedPure FunctionBoundary for {id} {root} (gate, guest.test/pure@1/api/add): test function"
        ),
    );
    warm.pins.insert(key("pure").clone(), Ok(()));
    let extra_root = Root([0x33; 32]);
    warm.pins
        .insert(("guest.test/gate@1".into(), extra_root), Ok(()));
    assert_eq!(
        cold.pin_rows(&warm, &approved).unwrap_err().to_string(),
        format!(
            "SuppliedPure GateOnlyPin for guest.test/gate@1 {extra_root} (gate, guest.test/gate@1): exact pin is absent from the production lock"
        ),
    );

    // Reusing the resolution cannot attest different submitted source, even when
    // every library record and the submitted lock still match.
    files
        .get_mut("main.hirsel")
        .unwrap()
        .extend(b"// changed\n");
    let changed = submission(&files);
    let rejected = Driver::new(hirsel_compiler_id::IDENTITY)
        .check_publication_variant(
            &Submission::parse(&changed).unwrap(),
            &resolved,
            selected,
            false,
            &scratch.path().join("bodies"),
            &mut Meter::new(false),
        )
        .err()
        .expect("different staged source accepted");
    assert_eq!(
        rejected.to_string(),
        "staged member source differs from frozen capture"
    );
}
