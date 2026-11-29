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
