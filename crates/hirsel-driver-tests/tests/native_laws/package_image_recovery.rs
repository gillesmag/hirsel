fn assert_package_image_repair(law: &PackageLaw, upper: &str, rebuild: impl FnOnce()) {
    let received = law.path("repair/cache/hirsel/store/images/received");
    let image = std::fs::read_dir(received)
        .unwrap()
        .map(|entry| entry.unwrap().path().join(upper))
        .find(|path| path.is_dir())
        .unwrap();
    let selection = || {
        crate::store::Store::image(&image)
            .unwrap()
            .selection("image-root")
            .unwrap()
    };
    let intact = selection().unwrap();
    for pack in std::fs::read_dir(image.join("packs/g0")).unwrap() {
        std::fs::write(pack.unwrap().path(), b"short").unwrap();
    }
    assert_eq!(selection(), None);
    rebuild();
    assert_eq!(
        selection(),
        Some(intact),
        "production must repair the same key"
    );
    let run = Command::new(law.path("repair/program")).output().unwrap();
    assert!(run.status.success(), "{run:?}");
}
