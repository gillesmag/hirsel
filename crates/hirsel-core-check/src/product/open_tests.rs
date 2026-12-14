use super::*;
#[test]
fn open_reads_only_the_fixed_root_and_not_the_package_index() {
    let dir = tempfile::tempdir().unwrap();
    let product = PackageProduct::bundled(
        hirsel_compiler_id::IDENTITY,
        dir.path(),
        &mut Meter::new(false),
    )
    .unwrap();
    let root_path = product.image.store_root();
    let root: crate::image::ImageRoot = decode(
        &product
            .image
            .store
            .get(product.image.identity)
            .unwrap()
            .unwrap(),
    )
    .unwrap();
    assert_eq!(encode(&root).unwrap().len(), 4 + 5 * 32 + 1);
    assert!(
        product
            .image
            .store
            .damage(crate::store::kind::RECORD, root.directory, |b| *b =
                b"damaged unused directory".to_vec())
    );
    let opened = CoreImage::open(hirsel_compiler_id::IDENTITY, &root_path)
        .unwrap()
        .unwrap();
    assert_eq!(opened.decoded_files(), 0);
    assert_eq!(opened.decoded_bodies(), 0);
    assert!(opened.directory().is_err());
}
