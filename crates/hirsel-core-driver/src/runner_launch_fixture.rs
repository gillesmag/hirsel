use super::*;

pub(super) fn runner_launch_fixture(
    directory: &Path,
    runner_override: Option<&Path>,
) -> Arc<CheckProduct> {
    let request = runner_request(directory, runner_override);
    let product = Driver::new(hirsel_compiler_id::IDENTITY)
        .check(request, &mut Meter::new(false))
        .unwrap();
    assert!(
        product.accepted(),
        "{:?} {:?}",
        product.diagnostics,
        product.incomplete
    );
    product
}

fn runner_request(directory: &Path, runner_override: Option<&Path>) -> CheckRequest {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut request = CheckRequest::program(
        &root.join("core/programs/runner"),
        &root.join("core"),
        &directory.join("store"),
    )
    .unwrap();
    request.entry = None;
    let runner = request
        .inputs
        .packages
        .iter_mut()
        .find(|package| package.package == crate::package("runner"))
        .unwrap();
    if let Some(path) = runner_override {
        let source = runner
            .sources
            .iter_mut()
            .find(|source| source.file.ends_with("runner.hirsel"))
            .unwrap();
        source.file = path.to_owned();
        source.captured = None;
    }
    let file = root.join("crates/hirsel-core-driver/src/testdata/runner_launch.hirsel");
    runner.sources.push(hirsel_core_resolve::ModuleSource {
        package_path: None,
        foreign: None,
        captured: Some(hirsel_core_resolve::CapturedSource {
            bytes: std::fs::read(&file).unwrap().into(),
            name: None,
            on_disk: true,
            test: true,
        }),
        file,
        modules: vec!["runner_launch".into()],
        signatures: false,
    });
    request
}

pub(super) fn run_runner_launch(
    product: &CheckProduct,
    name: &str,
    n_place: u64,
    describe: bool,
) -> eval::Report {
    let identity = hirsel_core_ir::Identity::plain(
        DefPath::from_full(&format!("runner@1/runner_launch/{name}")).unwrap(),
    );
    let units = product
        .units([identity.clone()], crate::InstanceLimit::fixed(65_536))
        .unwrap();
    let modules = units.modules().unwrap();
    let (module, entry) = hirsel_core_materialize::join(&modules, &identity).unwrap();
    let launch = hirsel_core_ids::launch::Metadata::embedded(
        Some([7; 32]),
        "test-target",
        n_place,
        describe,
    );
    eval::run_launch(&module, entry, &[0, 1, 2], 64 * 1024 * 1024, &[], &launch)
}

#[test]
fn launch_digest_static_analysis_distinguishes_metadata_from_digest_on_lowered_runner() {
    let directory = tempfile::tempdir().unwrap();
    let runner = include_str!("../../../core/programs/runner/runner.hirsel");
    let source = format!(
        "{runner}\npub fn law_metadata_only() -> u64 {{\n launch_word(0u64, 0u64) + launch_word(5u64, 0u64)\n}}\npub fn law_digest_reader() -> u64 {{\n list.len(result.unwrap(launch_digest()))\n}}\n"
    );
    let path = directory.path().join("runner.hirsel");
    std::fs::write(&path, source).unwrap();
    let product = runner_launch_fixture(directory.path(), Some(&path));

    let metadata_id = hirsel_core_ir::Identity::plain(
        DefPath::from_full("runner@1/runner/law_metadata_only").unwrap(),
    );
    let metadata_units = product
        .units([metadata_id.clone()], crate::InstanceLimit::fixed(65_536))
        .unwrap();
    let metadata_modules = metadata_units.modules().unwrap();
    let (metadata_mod, metadata_entry) =
        hirsel_core_materialize::join(&metadata_modules, &metadata_id).unwrap();
    assert!(
        !hirsel_core_ir::step_contexts::uses_launch_digest(
            &metadata_mod,
            &[metadata_entry],
            &BTreeMap::new(),
        ),
        "lowered non-digest launch_word(0/5) must keep launch_digest_unused = true"
    );

    let digest_id = hirsel_core_ir::Identity::plain(
        DefPath::from_full("runner@1/runner/law_digest_reader").unwrap(),
    );
    let digest_units = product
        .units([digest_id.clone()], crate::InstanceLimit::fixed(65_536))
        .unwrap();
    let digest_modules = digest_units.modules().unwrap();
    let (digest_mod, digest_entry) =
        hirsel_core_materialize::join(&digest_modules, &digest_id).unwrap();
    assert!(
        hirsel_core_ir::step_contexts::uses_launch_digest(
            &digest_mod,
            &[digest_entry],
            &BTreeMap::new(),
        ),
        "lowered launch_digest() must keep launch_digest_unused = false"
    );
}

#[test]
fn runner_sizing_description_and_pure_check() {
    let directory = tempfile::tempdir().unwrap();
    let product = runner_launch_fixture(directory.path(), None);
    let described = run_runner_launch(&product, "law_sized", 1024 * 1024, true);
    assert_eq!(described.outcome, eval::Outcome::Returned(vec![0]));
    let declaration = hirsel_sdk::Describe::read(&described.stdout)
        .unwrap()
        .sizing
        .expect("registered sizing declaration");
    let mut wire = hirsel_sdk::Reader::new(&declaration);
    assert_eq!(wire.count().unwrap(), 1, "declaration layout");
    assert_eq!(wire.count().unwrap(), 1, "RealtimeRoom profile");
    assert_eq!(wire.count().unwrap(), 1, "one owner row");
    assert_eq!(wire.name().unwrap(), "worker");
    assert_eq!(wire.count().unwrap(), 0, "root parent");
    assert_eq!(wire.word().unwrap(), 2, "two overlapping tasks");
    assert_eq!(wire.word().unwrap(), 262144);

    let entry = DefPath::from_full("runner@1/runner_launch/sized_check").unwrap();
    let triple = crate::host::HOST_TARGET.triple();
    let total = 2 * hirsel_core_layout::charge::task(0, 262144).unwrap();
    let root = total + 4096;
    let result = product.sizing_evidence(&entry, triple, Some(root)).unwrap();
    let mut proof = hirsel_sdk::Reader::new(&result);
    assert_eq!(proof.count().unwrap(), 0, "complete fit");
    assert_eq!(proof.word().unwrap(), root);
    assert_eq!(proof.count().unwrap(), 1, "RealtimeRoom profile");
    assert_eq!(proof.word().unwrap(), 4096, "largest admissible rung");
    assert_eq!(proof.word().unwrap(), total, "floor excludes root margin");
    assert_eq!(
        proof.word().unwrap(),
        total,
        "concurrent task records charged once"
    );
    assert_eq!(proof.word().unwrap(), 4096);
    assert_eq!(proof.word().unwrap(), 4096);
    let refusal = product
        .sizing_evidence(&entry, triple, Some(root - 1))
        .unwrap_err();
    assert!(refusal.contains("short by 1 B"), "{refusal}");
}

#[test]
fn runner_describe_capture_matches_reply_schema() {
    let directory = tempfile::tempdir().unwrap();
    let product = runner_launch_fixture(directory.path(), None);
    let report = run_runner_launch(&product, "law_main", 1024 * 1024, true);
    assert_eq!(report.outcome, eval::Outcome::Returned(vec![0]));
    // The launch writer uses one layout whether or not the Place has hooks.
    assert_eq!(
        &report.stdout[4..8],
        &hirsel_core_ids::launch::DESCRIBE_VERSION.to_le_bytes()
    );
    for old in [3u32, 4, 5, 6, 7, 8, 9, 10, 11, 12, 14] {
        let mut raw = report.stdout.clone();
        raw[4..8].copy_from_slice(&old.to_le_bytes());
        assert_eq!(
            hirsel_sdk::Describe::read(&raw).err().unwrap().to_string(),
            format!("UnsupportedDescribeVersion({old}, 13)")
        );
    }
    let hooked = run_runner_launch(&product, "law_hooked", 1024 * 1024, true);
    assert_eq!(hooked.outcome, eval::Outcome::Returned(vec![0]));
    assert_eq!(
        &hooked.stdout[4..8],
        &hirsel_core_ids::launch::DESCRIBE_VERSION.to_le_bytes()
    );
    let with_hooks = hirsel_sdk::Describe::read(&hooked.stdout).unwrap();
    let [connect] = with_hooks.hooks.as_slice() else {
        panic!("expected the registered connect hook");
    };
    assert_eq!(connect.role, hirsel_sdk::HookRole::Connect);
    assert!(
        connect
            .identity
            .starts_with(b"\x03runner@1/runner_launch/connect(")
    );
    assert_eq!(connect.byte_limit, 65536);

    let [host] = with_hooks.host_entries.as_slice() else {
        panic!("expected the host-only ping entry");
    };
    assert_eq!(host.entry.name, "ping");
    assert_eq!(host.entry.args, [3, 0, 0, 0, 0, 3]);
    assert_eq!(host.entry.result, [3, 0, 0, 0, 0, 5]);
    assert_eq!((host.entry.bytes_max, host.entry.steps), (16384, 900));
    assert!(
        host.entry
            .key
            .starts_with(b"\x03runner@1/runner_launch/hub_ping(")
    );
    assert!(
        with_hooks
            .exported
            .iter()
            .all(|e| !host.entry.key.starts_with(&e.identity))
    );

    let describe = hirsel_sdk::Describe::read(&report.stdout).unwrap();
    assert_eq!(describe.digest, [7; 32]);
    assert_eq!(describe.target, "test-target");
    assert_eq!(describe.n_place, 1024 * 1024);
    assert!(describe.revision.is_empty());
    assert!(describe.tables.is_empty());
    assert!(describe.bindings.is_empty());
    assert!(describe.hooks.is_empty());

    let [compute, transact] = describe.exported.as_slice() else {
        panic!("expected a compute and a transact export");
    };
    assert_eq!(compute.kind(), hirsel_sdk::EntryKind::Compute);
    assert!(
        compute
            .identity
            .starts_with(b"\x03runner@1/runner_launch/echo(")
    );
    assert!(compute.recovery().is_none());
    assert_eq!(transact.kind(), hirsel_sdk::EntryKind::Transact);
    assert!(
        transact
            .identity
            .starts_with(b"\x03runner@1/runner_launch/transaction(")
    );
    assert!(matches!(
        transact.recovery(),
        Some(hirsel_sdk::Recovery::Recovered)
    ));

    const U64_FP: u64 = 0x8dbfb7fd6918702c;
    for export in &describe.exported {
        assert_eq!(export.args().root(), &serde_json::json!([6]));
        assert_eq!(export.args_fp(), U64_FP);
        assert!(export.revision.is_empty());
        assert!(export.binding().slots().is_empty());
    }
    assert_eq!(compute.binding().result().root(), &serde_json::json!([6]));
    assert_eq!(compute.result_fp(), U64_FP);
    assert_eq!(
        transact.binding().result().root(),
        &serde_json::json!([17, [6], [1]])
    );
    assert_eq!(transact.result_fp(), 0xebc2239a2dc21ea8);

    let projections = run_runner_launch(&product, "law_projections", 4 * 1024 * 1024, true);
    assert_eq!(projections.outcome, eval::Outcome::Returned(vec![0]));
    assert_eq!(
        &projections.stdout[4..8],
        &hirsel_core_ids::launch::DESCRIBE_VERSION.to_le_bytes()
    );
    let projected = hirsel_sdk::Describe::read(&projections.stdout).unwrap();
    let [query, event, room] = projected.exported.as_slice() else {
        panic!("expected Query, Event and Room exports");
    };
    assert_eq!(query.kind(), hirsel_sdk::EntryKind::Query);
    assert_eq!(query.reads, Some(hirsel_sdk::Reads::Follower(250)));
    assert_eq!(event.reads, None);
    assert_eq!(room.reads, None);
    assert_eq!(event.kind(), hirsel_sdk::EntryKind::Event);
    assert_eq!(room.kind(), hirsel_sdk::EntryKind::Room);
    use hirsel_sdk::binding::EntryBinding;
    let EntryBinding::Event {
        query: event_query,
        payload,
    } = event.binding()
    else {
        panic!("expected Event binding");
    };
    let EntryBinding::Room {
        query: room_query,
        room: room_binding,
    } = room.binding()
    else {
        panic!("expected Room binding");
    };
    assert_eq!(payload.root(), &serde_json::json!([6])); // u64
    assert_eq!(room_binding.state.root(), &serde_json::json!([4])); // u16
    assert_eq!(room_binding.message.root(), &serde_json::json!([5])); // u32
    assert_eq!(room_binding.peers, 3);
    let EntryBinding::Query(query_binding) = query.binding() else {
        panic!("expected Query binding");
    };
    assert_eq!(query_binding.value.root(), &serde_json::json!([4])); // u16
    assert_eq!(event_query.value.root(), &serde_json::json!([1])); // bool
    assert!(room_query.value.declarations("Grant").contains("\"Join\""));
    for (binding, name) in [
        (query_binding, "query_rows"),
        (event_query, "event_rows"),
        (room_query, "room_rows"),
    ] {
        let [slot] = binding.slots.as_slice() else {
            panic!("expected a declared table slot for {name}");
        };
        assert_eq!(slot.name, name);
        assert!(slot.kind == hirsel_sdk::SlotKind::Table);
        assert!(slot.key.is_key());
        assert_eq!(slot.key.root(), &serde_json::json!([6])); // ordered u64
        assert_eq!(slot.key_json.root(), &serde_json::json!([6])); // u64
        assert_eq!(slot.row.root(), &serde_json::json!([5])); // u32
    }
}

#[test]
fn admission_derives_serving_placement_from_the_checked_root() {
    use crate::code_admission::{NativeSemantics, admit_local, limits::control_limits};
    use crate::code_store::{CodeStore, ObjectKind};
    use hirsel_core_ir::release_recipe::{Role, Serve};

    let work = tempfile::tempdir().unwrap();
    let directory = work.path();
    let code = CodeStore::new(directory.join("objects"));
    let mut options = crate::test_fixtures::native_options(
        hirsel_compiler_id::IDENTITY,
        Backend::Cranelift,
        directory,
    );
    options.instance_limit = crate::native::DEFAULT_INSTANCE_LIMIT;
    let recipe = |request: CheckRequest, size| -> Result<_, String> {
        let entry = request.entry.clone().unwrap();
        let product = Driver::new(hirsel_compiler_id::IDENTITY)
            .check(request, &mut Meter::new(false))
            .map_err(|error| error.to_string())?;
        assert!(product.accepted(), "{:?}", product.diagnostics);
        let reached = product
            .reachable_recipe(&entry, &options)
            .map_err(|e| e.to_string())?;
        Ok(product
            .publish_release(&entry, &reached, &options, &code, size)
            .map_err(|e| e.to_string())?
            .recipe()
            .clone())
    };
    let publish = |name, source: &str, size| {
        let path = directory.join(name);
        std::fs::create_dir(&path).unwrap();
        std::fs::write(path.join("main.hirsel"), source).unwrap();
        let mut request = runner_request(directory, None);
        std::fs::write(path.join("hirsel.hcfg"), format!(
            r#"pkg_v1.Package(name: "fixture.test/{name}", version: "1.0.0", min_hirsel: "0.4.4", charge: ChargeV1, sources: [("main.hirsel", "main")], dependencies: [])"#
        )).unwrap();
        let mut app =
            hirsel_pkg_registry::package_resolve::open_directory(&path, None, || Ok(None))
                .unwrap()
                .package;
        app.dependencies
            .extend(["std", "runner", "store"].map(package));
        let entry = DefPath::from_full(&format!("fixture.test/{name}@1/main/main")).unwrap();
        request.entry = Some(entry.clone());
        request.inputs.packages.push(app);
        recipe(request, size)
    };
    let plain = publish(
        "plain",
        include_str!("../../../core/programs/m2b/static_mut/generic.hirsel"),
        0,
    )
    .unwrap();
    let place_source = r#"
fn registration(mut r: runner.Registry[(), ()]) -> Result[(), runner.RegisterError] {
    Ok(())
}
fn schema(mut d: store.Declare) -> Result[(), store.Error] { Ok(()) }
fn serve(_c: Clock) -> Result[(), Exit] { Ok(()) }
pub fn main(c: Clock) -> Result[(), Exit] {
    let Some(factory) = runner.launch_factory(c, code.describe(registration), code.describe(schema),
        code.describe(serve))? else { return Ok(()) }
    let start = code.callable(factory)
    start(c)
}
"#;
    let place = publish("placed", place_source, 65536).unwrap();
    let nested_source = place_source.replace("pub fn main(", "fn start_place(")
        + "pub fn main(c: Clock) -> Result[(), Exit] { start_place(c) }";
    let refusal = publish("nested", &nested_source, 65536).unwrap_err();
    assert!(refusal.contains("use Place(binding)"), "{refusal}");
    assert_eq!(plain.exports[0].role, Role::Serve(Serve::Program));
    let Role::Serve(Serve::Place(binding)) = &place.exports[0].role else {
        panic!("the checked Place was published as Program")
    };
    let invalid = place_source
        .replace("fn serve(_c: Clock)", "fn serve(_c: u64)")
        .replace("start(c)", "start(42u64)");
    let refusal = publish("invalid", &invalid, 65536).unwrap_err();
    assert!(
        refusal.contains("do not form a typed placement"),
        "{refusal}"
    );
    let mut wrong_activation = binding.clone();
    wrong_activation.activation.address = binding.factory.address;
    let mut wrong = binding.clone();
    std::mem::swap(&mut wrong.schema, &mut wrong.factory);
    let cases = [
        (&plain, plain.exports[0].role.clone(), None),
        (&place, place.exports[0].role.clone(), None),
        (
            &place,
            Role::Serve(Serve::Place(wrong_activation)),
            Some("Binding(Place identities differ from Serve root)"),
        ),
        (
            &plain,
            place.exports[0].role.clone(),
            Some("Binding(Program root carries a placement)"),
        ),
        (
            &place,
            Role::Serve(Serve::Program),
            Some("Binding(Place root recorded as Program)"),
        ),
        (
            &place,
            Role::Serve(Serve::Place(wrong)),
            Some("Binding(Place identities differ from Serve root)"),
        ),
    ];
    let mut results = Vec::new();
    for (recipe, role, expected) in cases {
        let mut recipe = recipe.clone();
        recipe.exports[0].role = role;
        let root = code.put(ObjectKind::Recipe, &recipe.encode()).unwrap().hash;
        let error = admit_local(
            hirsel_compiler_id::IDENTITY,
            &code,
            root,
            &control_limits(),
            &NativeSemantics,
        )
        .err()
        .map(|e| e.to_string());
        results.push((error, expected.map(str::to_owned)));
    }
    assert!(
        results.iter().all(|(got, expected)| got == expected),
        "{results:?}"
    );

    let crash = recipe(crash_request(directory), 524288).unwrap();
    let root = code.put(ObjectKind::Recipe, &crash.encode()).unwrap().hash;
    let verified = admit_local(
        hirsel_compiler_id::IDENTITY,
        &code,
        root,
        &control_limits(),
        &NativeSemantics,
    )
    .unwrap();
    assert_eq!(
        verified.recipe().serve().unwrap().role,
        Role::Serve(Serve::Program)
    );
}

#[test]
fn launch_kind_distinguishes_runner_clients_from_place_hosts() {
    let directory = tempfile::tempdir().unwrap();
    let product = runner_launch_fixture(directory.path(), None);
    for (name, is_place) in [("plain_http", false), ("law_main", true)] {
        let entry = DefPath::from_full(&format!("runner@1/runner_launch/{name}")).unwrap();
        let reached = product
            .reachable(
                &entry,
                crate::InstanceLimit::fixed(crate::native::DEFAULT_INSTANCE_LIMIT),
            )
            .unwrap();
        let instances = reached.require().unwrap();
        assert_eq!(product.reaches_place(instances), is_place, "{entry}");
    }
}

// Stage the crash program and its path dependencies with their real manifests.
// The outer repository workspace also includes packages unrelated to this law.
fn crash_request(directory: &Path) -> CheckRequest {
    use hirsel_pkg::package_manifest::Manifest;
    let core = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../core");
    let staged = directory.join("programs");
    std::fs::create_dir(&staged).unwrap();
    let packages = [
        "claim_rule",
        "store",
        "runner",
        "runner/fixtures",
        "jwtbind",
        "platform",
        "store-crash",
    ];
    std::fs::write(
        staged.join("hirsel.hcfg"),
        format!("pkg_v1.Workspace(members: {packages:?})"),
    )
    .unwrap();
    for name in packages {
        let original = core.join("programs").join(name);
        let target = staged.join(name);
        std::fs::create_dir_all(&target).unwrap();
        let manifest = original.join("hirsel.hcfg");
        let raw = std::fs::read(&manifest).unwrap();
        let package = Manifest::parse(&raw, &manifest).unwrap().package.unwrap();
        std::fs::write(target.join("hirsel.hcfg"), raw).unwrap();
        for file in package
            .sources
            .keys()
            .chain(package.test_sources.keys())
            .chain(&package.refusal_cases)
        {
            let destination = target.join(file);
            std::fs::create_dir_all(destination.parent().unwrap()).unwrap();
            std::fs::write(destination, std::fs::read(original.join(file)).unwrap()).unwrap();
        }
    }
    let app = hirsel_pkg_registry::package_resolve::open_directory(
        &staged.join("store-crash"),
        Some(directory),
        crate::installation::installed_packages,
    )
    .unwrap();
    CheckRequest::from_app(app, Some(&core), &directory.join("store")).unwrap()
}
