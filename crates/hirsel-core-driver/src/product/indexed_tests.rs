use super::*;
#[test]
fn one_name_does_not_walk_unrelated_library_rows() {
    let mut demanded = vec![];
    for count in [8, 2048] {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("core.hirsel");
        let mut source = "pub fn answer() -> u64 { 7u64 }\n".to_owned();
        for i in 0..count {
            source.push_str(&format!("pub fn unused{i}() -> u64 {{ {i}u64 }}\n"));
        }
        std::fs::write(&file, source).unwrap();
        let inputs = CorpusManifest {
            core: package("core"),
            packages: vec![PackageManifest {
                namespace: None,
                package: package("core"),
                dependencies: vec![],
                sources: vec![hirsel_core_resolve::ModuleSource {
                    package_path: None,
                    foreign: None,
                    captured: None,
                    file,
                    modules: vec!["core".into()],
                    signatures: true,
                }],
                toolchain: false,
            }],
        };
        let product = PackageProduct::sources(
            hirsel_compiler_id::IDENTITY,
            inputs,
            &dir.path().join("products"),
            &mut Meter::new(false),
        )
        .unwrap();
        let path = product.image.store_root();
        drop(product);
        let image = CoreImage::open(hirsel_compiler_id::IDENTITY, &path)
            .unwrap()
            .unwrap();
        assert_eq!(
            (image.checked_index_pages(), image.decoded_index_rows()),
            (0, 0)
        );
        let name = DefPath::from_full("core@1/core/answer").unwrap();
        assert!(image.resolve_name(&name).unwrap().is_some());
        assert!(image.demand_declaration(&name).unwrap());
        let rows = image.decoded_index_rows();
        assert!(
            rows < 16,
            "{count} unrelated bodies demanded {rows} index rows"
        );
        // A keyed row reads its slot, its two offsets and its bytes: each may
        // straddle a page boundary, and none depends on the table's size.
        assert!(image.checked_index_pages() <= rows * 6);
        assert_eq!((image.decoded_bodies(), image.decoded_files()), (0, 0));
        assert!(
            image
                .resolve_name(&DefPath::from_full("core@1/core/missing").unwrap())
                .unwrap()
                .is_none()
        );
        demanded.push(rows);
    }
    assert_eq!(demanded[0], demanded[1]);
}

#[test]
fn imported_columns_validate_transitive_rows_without_decoding_library_bodies() {
    use crate::tests::{library_request, request};

    let lib = tempfile::tempdir().unwrap();
    let mut library = library_request(
        "type Item[T] { value: T }\nfn make[U](take row: U) { let _rows: Option[Columns[U]] = None }\npub fn forward[V](take row: V) { make(Item(value: take row)) }\n",
        lib.path(),
    );
    let core = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../core/core");
    library.inputs.packages[0].sources.extend(
        PackageManifest::directory(&core, package("core"), true)
            .unwrap()
            .sources,
    );
    let (_, produced) = Driver::new(hirsel_compiler_id::IDENTITY)
        .produce_image(library, &mut Meter::new(false))
        .unwrap();
    assert!(produced.is_some());
    let image = CoreImage::open(hirsel_compiler_id::IDENTITY, &lib.path().join("store"))
        .unwrap()
        .unwrap();
    let check = |source| {
        let app = tempfile::tempdir().unwrap();
        let mut req = request(source, app.path());
        req.library = LibraryInput::Image(Arc::clone(&image));
        Driver::new(hirsel_compiler_id::IDENTITY)
            .check(req, &mut Meter::new(false))
            .unwrap()
    };
    let allowed = check("fn root() { lib.forward(7u64) }\n");
    assert!(
        allowed.accepted(),
        "{:?} {:?}",
        allowed.diagnostics,
        allowed.incomplete
    );
    let refused = check(
        "resource type Row { value: u64 } drop(row) { let _ = row.value }\nfn root(take row: Row) { lib.forward(take row) }\n",
    );
    let [refusal] = refused.diagnostics.as_slice() else {
        panic!("{:?}", refused.diagnostics)
    };
    assert_eq!(refusal.rule, "FAIL-8");
    assert!(refusal.message.contains("declares a finalizer"));
    assert_eq!(image.decoded_bodies(), 0);
}
