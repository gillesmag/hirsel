use super::*;
fn sorted_json<T: Serialize>(rows: T) -> Vec<String> {
    let value = serde_json::to_value(rows).unwrap();
    let mut rows = value
        .as_array()
        .unwrap()
        .iter()
        .map(|v| {
            let mut v = v.clone();
            // `rendered` formats secondary sites in `core` as `line:col` when source
            // files are loaded vs `start..end` against a published `core` image.
            if let Some(obj) = v.as_object_mut() {
                obj.remove("rendered");
            }
            v.to_string()
        })
        .collect::<Vec<_>>();
    rows.sort();
    rows
}
fn compare(source: &CheckProduct, product: &CheckProduct) {
    assert_eq!(
        sorted_json(source.machine_diagnostics().unwrap()),
        sorted_json(product.machine_diagnostics().unwrap())
    );
    assert_eq!(
        sorted_json(source.machine_incomplete().unwrap()),
        sorted_json(product.machine_incomplete().unwrap())
    );
    for (path, body) in &source.definitions {
        if path.0.package == package("core") {
            continue;
        }
        let image = product.demand_body(path).unwrap();
        assert_eq!(
            hirsel_core_ir::text::print(body.ir().unwrap()),
            hirsel_core_ir::text::print(image.ir().unwrap()),
            "CoreIR for {path}"
        );
        assert_eq!(
            encode(&body.check.template).unwrap(),
            encode(&image.check.template).unwrap(),
            "template {path}"
        );
    }
}
fn run(inputs: CorpusManifest, entry: Option<DefPath>, dir: &Path, cache: &Path) {
    let expect_std = inputs.packages.iter().any(|p| p.package == package("std"));
    let mut request = CheckRequest {
        manifest: None,
        inputs,
        store: dir.join("source"),
        library: LibraryInput::Sources,
        entry: entry.clone(),
    };
    let source = Driver::new(hirsel_compiler_id::IDENTITY)
        .check(request.clone(), &mut Meter::new(false))
        .unwrap();
    request.store = dir.join("product");
    let product = Driver::new(hirsel_compiler_id::IDENTITY)
        .check_with_product(request, cache, &mut Meter::new(false))
        .unwrap();
    compare(&source, &product);
    if expect_std {
        assert!(product.image.is_some());
        assert!(product.files.iter().all(|f| {
            ![package("core"), package("std")]
                .contains(&product.index.module_path(f.module).package)
        }));
        assert!(
            product
                .rechecked
                .iter()
                .all(|p| ![package("core"), package("std")].contains(&p.0.package))
        );
        let entry = entry.unwrap();
        let a = source
            .reachable(&entry, crate::InstanceLimit::fixed(65_536))
            .unwrap();
        let b = product
            .reachable(&entry, crate::InstanceLimit::fixed(65_536))
            .unwrap();
        assert!(a.accepted() && b.accepted());
        assert_eq!(a.instances.as_ref().unwrap(), b.instances.as_ref().unwrap());
        for key in a.instances.as_ref().unwrap() {
            assert_eq!(
                hirsel_core_ir::text::print(a.materialized.get(key).ir().unwrap()),
                hirsel_core_ir::text::print(b.materialized.get(key).ir().unwrap()),
                "instance {key:?}"
            );
        }
    }
}
const FRONT_PARTS: usize = 4;

fn front_cases_agree_with_published_core(part: usize) {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let dir = tempfile::tempdir().unwrap();
    let cache = dir.path().join("products");
    fn walk(path: &Path, out: &mut Vec<PathBuf>) {
        for entry in std::fs::read_dir(path).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                walk(&path, out);
            } else if path.extension().is_some_and(|e| e == "hirsel") {
                out.push(path);
            }
        }
    }
    let mut cases = vec![];
    walk(&root.join("core/front/cases"), &mut cases);
    cases.sort();
    let core = PackageManifest::directory(&root.join("core/core"), package("core"), true).unwrap();
    let count = cases.len();
    assert!(count > 200);
    for (i, file) in cases
        .into_iter()
        .enumerate()
        .skip(part)
        .step_by(FRONT_PARTS)
    {
        let inputs = CorpusManifest {
            core: package("core"),
            packages: vec![
                core.clone(),
                PackageManifest {
                    comptime: Default::default(),
                    namespace: None,
                    package: package("app"),
                    dependencies: vec![package("core")],
                    sources: vec![ModuleSource {
                        package_path: None,
                        foreign: None,
                        captured: None,
                        file: file.clone(),
                        modules: vec!["case".into()],
                        signatures: false,
                    }],
                    toolchain: false,
                },
            ],
        };
        // Entry policy is the same one used by the front corpus.
        let text = std::fs::read_to_string(&file).unwrap();
        let entry = text
            .contains("fn main(")
            .then(|| DefPath::from_full("app@1/case/main").unwrap());
        run(inputs, entry, &dir.path().join(format!("case{i}")), &cache);
    }
}

#[test]
fn front_cases_0_agree_with_published_core() {
    front_cases_agree_with_published_core(0);
}

#[test]
fn front_cases_1_agree_with_published_core() {
    front_cases_agree_with_published_core(1);
}

#[test]
fn front_cases_2_agree_with_published_core() {
    front_cases_agree_with_published_core(2);
}

#[test]
fn front_cases_3_agree_with_published_core() {
    front_cases_agree_with_published_core(3);
}

#[test]
fn m1_closures_agree_with_published_core() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let dir = tempfile::tempdir().unwrap();
    let cache = dir.path().join("products");
    let core = PackageManifest::directory(&root.join("core/core"), package("core"), true).unwrap();
    let std = CheckRequest::source_std(&root.join("core/std")).unwrap();
    let manifest: serde_json::Value = serde_json::from_slice(
        &std::fs::read(root.join("core/programs/m1/manifest.json")).unwrap(),
    )
    .unwrap();
    let mut inputs: CorpusManifest = serde_json::from_value(manifest.clone()).unwrap();
    for p in &mut inputs.packages {
        for s in &mut p.sources {
            s.file = root.join(&s.file);
        }
    }
    inputs.packages.splice(..0, [core, std]);
    for (i, entry) in manifest["entries"].as_array().unwrap().iter().enumerate() {
        let name = entry["package"]["name"].as_str().unwrap();
        let mut selected = inputs.clone();
        selected
            .packages
            .retain(|p| ["core", "std", "m1", name].contains(&p.package.name.as_str()));
        let path = DefPath::from_full(&format!(
            "{name}@1/{}/{}",
            entry["module"].as_str().unwrap(),
            entry["function"].as_str().unwrap()
        ))
        .unwrap();
        run(
            selected,
            Some(path),
            &dir.path().join(format!("m1{i}")),
            &cache,
        );
    }
}

#[test]
fn std_image_preserves_both_files_of_a_module() {
    use hirsel_core_ir::Identity;

    const SOURCES: &[LibrarySource] = &[
        (
            "math-extra.hirsel",
            "math",
            "pub fn base() -> u64 { 40u64 }\n",
        ),
        (
            "math.hirsel",
            "math",
            "pub fn answer() -> u64 { base() + 2u64 }\n",
        ),
    ];
    let directory = tempfile::tempdir().unwrap();
    let std = directory.path().join("std");
    let mut inventory = hirsel_bundled::STD_SOURCES.to_vec();
    inventory.extend_from_slice(SOURCES);
    inventory.sort_unstable_by_key(|&(file, _, _)| file);
    let rows = inventory
        .iter()
        .map(|&(file, module, _)| format!("({file:?}, {:?})", module.replace('/', ".")))
        .collect::<Vec<_>>()
        .join(", ");
    for &(file, _, text) in &inventory {
        let file = std.join(file);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, text).unwrap();
    }
    std::fs::write(
        std.join("hirsel.hcfg"),
        format!(
            r#"pkg_v1.Package(name: "std", version: "1.0.0", charge: ChargeV1,
                sources: [{rows}], dependencies: [])"#
        ),
    )
    .unwrap();
    let manifest = CheckRequest::source_std(&std).unwrap();
    let selected = bundled_std_selection(&manifest, &inventory).unwrap();
    let compiler = hirsel_compiler_id::IDENTITY;
    let root = directory.path().join("products");
    let mut meter = Meter::new(false);
    let source = PackageProduct::sources(
        compiler,
        CorpusManifest {
            core: package("core"),
            packages: vec![
                PackageProduct::bundled_manifest(Path::new("core/core")),
                manifest,
            ],
        },
        &root,
        &mut meter,
    )
    .unwrap();
    let request = PackageProduct::request(
        CorpusManifest {
            core: package("core"),
            packages: vec![
                PackageProduct::bundled_manifest(Path::new("core/core")),
                PackageProduct::manifest(
                    Path::new("core/std"),
                    "std",
                    &inventory,
                    vec![package("core")],
                ),
            ],
        },
        root.clone(),
    );
    let bundled =
        PackageProduct::bundled_libraries(compiler, &root, &mut meter, Some(&selected)).unwrap();
    let materialized = bundled.image.store_root().join("sources/std");
    for &(file, _, text) in SOURCES {
        assert_eq!(
            std::fs::read_to_string(materialized.join(file)).unwrap(),
            text
        );
    }
    std::fs::remove_dir_all(&materialized).unwrap();
    let reused =
        PackageProduct::bundled_libraries(compiler, &root, &mut meter, Some(&selected)).unwrap();
    assert!(!reused.rebuilt);
    let mut driver = Driver::new(compiler);
    for image in [&source.image, &bundled.image, &reused.image] {
        let mut request = request.clone();
        assert!(request.use_image(image.clone()).unwrap());
        let product = driver.check(request, &mut meter).unwrap();
        assert!(product.accepted(), "{:?}", product.diagnostics);
        for (name, value) in [("std@1/math/base", 40), ("std@1/math/answer", 42)] {
            let entry = Identity::plain(DefPath::from_full(name).unwrap());
            let units = product
                .units(vec![entry.clone()], crate::InstanceLimit::fixed(64))
                .unwrap();
            let (module, function) =
                hirsel_core_materialize::join(&units.modules().unwrap(), &entry).unwrap();
            let result = hirsel_core_eval::run(&module, function, &[], 1_000_000);
            assert_eq!(
                result.outcome,
                hirsel_core_eval::Outcome::Returned(vec![value])
            );
        }
    }
}
