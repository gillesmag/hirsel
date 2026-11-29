use super::*;

pub(super) fn runner_launch_fixture(
    directory: &Path,
    runner_override: Option<&Path>,
) -> Arc<CheckProduct> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut request =
        CheckRequest::libraries(&root.join("core"), &directory.join("store")).unwrap();
    // Bind only the store and runner members exercised by the launch fixture.
    let mut store = hirsel_pkg::package_resolve::open_directory(
        &root.join("core/programs/store"),
        crate::installation::installed_packages,
    )
    .unwrap();
    store.trust_library_root(&root.join("core")); // Installed Store, as the driver binds it.
    let store = store.package;
    let directory = root.join("core/programs/runner");
    let hirsel_config_schema::pkg_v1::Package { sources, .. } =
        hirsel_config_schema::read_file(&directory.join("hirsel.hcfg")).unwrap();
    let mut runner = hirsel_core_resolve::PackageManifest {
        namespace: None,
        package: crate::package("runner"),
        sources: sources
            .into_iter()
            .map(|(file, module)| hirsel_core_resolve::ModuleSource {
                foreign: None,
                captured: None,
                file: directory.join(file),
                modules: vec![module],
                signatures: false,
            })
            .collect(),
        dependencies: vec![
            crate::package("core"),
            crate::package("std"),
            crate::package("store"),
        ],
        toolchain: true,
    };
    request.inputs.packages.push(store);
    if let Some(path) = runner_override {
        let source = runner
            .sources
            .iter_mut()
            .find(|source| source.file.ends_with("runner.hirsel"))
            .unwrap();
        source.file = path.to_owned();
        source.captured = None;
    }
    runner.sources.push(hirsel_core_resolve::ModuleSource {
        foreign: None,
        captured: None,
        file: root.join("crates/hirsel-core-driver/src/testdata/runner_launch.hirsel"),
        modules: vec!["runner_launch".into()],
        signatures: false,
    });
    request.inputs.packages.push(runner);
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

pub(super) fn run_runner_launch(
    product: &CheckProduct,
    name: &str,
    n_place: u64,
    describe: bool,
) -> eval::Report {
    let identity = hirsel_core_ir::Identity::plain(
        DefPath::from_full(&format!("runner@1/runner_launch/{name}")).unwrap(),
    );
    let units = product.units([identity.clone()], 65_536).unwrap();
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
