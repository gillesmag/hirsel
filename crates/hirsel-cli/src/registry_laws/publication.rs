use super::*;

pub(crate) fn publication_dependency(
    cache: &Path,
) -> (
    hirsel_core_resolve::PackageManifest,
    impl FnOnce(&Path) + use<>,
) {
    let (id, root, encoded) = content(TARGET, BTreeMap::new());
    let server = Server::start();
    let transport = server.transport();
    let routes = parse_routes(&route("*", ALPHA, true, 3)).unwrap();
    serve_target_release(&server, root);
    let path = frame_path(root);
    server.serve(ALPHA, &path, compress(&encoded, 1, false));
    server.serve(
        ALPHA,
        "/status/checkpoint",
        note(ALPHA, Log::Status, 0, merkle(&[]), None),
    );
    let client = Client::new(&routes, routes.for_name(TARGET).unwrap(), &transport, cache);
    let status = client.status_replay(NOW, None).unwrap();
    let library = client.frame(&status, &id, root, |_| Ok(())).unwrap();
    let archive = hirsel_pkg::package_content::PackageArchive {
        head: root,
        entries: [(root, library)].into(),
        docs: None,
    };
    let dependency = hirsel_pkg::package_dir::PackageDir::from_archive(
        &archive,
        hirsel_core_driver::installation::installed_packages,
    )
    .unwrap()
    .package;
    let deny_fresh = move |fresh_cache: &Path| {
        let (row, intent) = signed_takedown(
            ALPHA,
            "fixture.test/tenant",
            root.0,
            json!(null),
            "removed",
            3,
        );
        let rows = [serde_json::to_vec(&row).unwrap()];
        server.serve(
            ALPHA,
            &format!("/e/{}", hex(&Sha256::digest(&intent))),
            intent,
        );
        server.serve(
            ALPHA,
            "/status/checkpoint",
            note(ALPHA, Log::Status, 1, merkle(&rows), None),
        );
        server.serve(ALPHA, "/status/tile/entries/000.p/1", bundle(&rows));
        server.take();
        let fresh = Client::new(
            &routes,
            routes.for_name(TARGET).unwrap(),
            &transport,
            fresh_cache,
        );
        let status = fresh.status_replay(NOW, None).unwrap();
        let refusal = fresh
            .frame(&status, &id, root, |_| Ok(()))
            .err()
            .expect("takedown refuses");
        assert!(refusal.to_string().contains("taken down"), "{refusal}");
        assert!(!server.take().0.contains(&format!("{ALPHA}{path}")));
    };
    (dependency, deny_fresh)
}
