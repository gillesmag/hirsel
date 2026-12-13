#[test]
fn comptime_fields_are_finite_and_package_owned() {
    use crate::package_manifest::Manifest;
    use hirsel_core_ids::hirsel_version::HirselVersion;
    let running = HirselVersion::from_release(None).unwrap();
    let read = |fields: &str| {
        let text = format!(
            r#"pkg_v1.Workspace(members: [], root_package: Some(Package(name: "local/demo", version: "1.0.0", min_hirsel: "0.5.0", charge: ChargeV1, dependencies: [], sources: [("a.hirsel", "a")], comptime: Some(Comptime({fields})))))"#
        );
        Manifest::classify_as(
            text.as_bytes(),
            std::path::Path::new("hirsel.hcfg"),
            &running,
        )
        .1
        .map(|m| m.package.unwrap().comptime)
    };
    let policy = read("bytes: 0, activations: 4294967295, steps: 18446744073709551615").unwrap();
    assert_eq!(
        (
            policy.bytes,
            policy.activations,
            policy.steps,
            policy.package_steps
        ),
        (0, u32::MAX, u64::MAX, 33554432)
    );
    for field in [
        "steps: -1",
        "bytes: 18446744073709551616",
        "activations: 4294967296",
        "steps: true",
        "unlimited: 1",
    ] {
        assert!(read(field).is_err(), "{field}");
    }
}

#[test]
fn minimum_hirsel_is_read_before_the_schema() {
    use crate::package_manifest::Manifest;
    use hirsel_core_ids::hirsel_version::HirselVersion;

    let path = std::path::Path::new("app/hirsel.hcfg");
    let package = |head: &str, minimum: &str, extra: &str| {
        format!(
            "{head}Package(name: \"fixture.test/demo\", version: \"2.1.0\",{minimum} charge: ChargeV1, \
         sources: [(\"demo.hirsel\", \"demo\")], dependencies: []{extra})"
        )
    };
    let future = ", later_field: Some(Later(depth: 3))";
    let unsatisfied = "app/hirsel.hcfg: min_hirsel: fixture.test/demo@2 requires Hirsel 9.0.0 or later; \
                   this is Hirsel 0.5.0-pre";
    let released = HirselVersion::from_release(Some("v0.5.0-pre")).unwrap();
    let local = HirselVersion::from_release(None).unwrap();
    let nested = format!(
        "pkg_v7.Workspace(members: [], root_package: Some({}), later: Later)",
        package("", " min_hirsel: \"9.0.0\",", future)
    );
    for (manifest, running, expected) in [
    (package("pkg_v1.", " min_hirsel: \"9.0.0\",", future), &released, unsatisfied),
    (package("pkg_v2.", " min_hirsel: \"9.0.0\",", future), &released, unsatisfied),
    (nested, &released, unsatisfied),
    (package("pkg_v1.", " min_hirsel: \"0.5.0\",", future), &released, "unknown field"),
    (package("pkg_v1.", " min_hirsel: \"9.0.0\",", future), &local, "unknown field"),
    (
        package("pkg_v1.", "", ""),
        &released,
        "app/hirsel.hcfg: min_hirsel: a package declares its minimum Hirsel, for example min_hirsel: \"",
    ),
    (
        package("pkg_v1.", " min_hirsel: \"0.4\",", ""),
        &released,
        "app/hirsel.hcfg: min_hirsel: \"0.4\" is not MAJOR.MINOR.PATCH",
    ),
    (
        package("pkg_v1.", " min_hirsel: \"0.4.3\",", ""),
        &released,
        "app/hirsel.hcfg: min_hirsel: \"0.4.3\" is below 0.4.4, the first Hirsel that reads min_hirsel",
    ),
    (
        "pkg_v1.Package(name: \"store\", version: \"1.0.0\", min_hirsel: \"0.4.4\", charge: ChargeV1, \
         sources: [(\"store.hirsel\", \"store\")], dependencies: [])"
            .into(),
        &released,
        "app/hirsel.hcfg: min_hirsel: a toolchain package declares no minimum",
    ),
] {
    let error = Manifest::classify_as(manifest.as_bytes(), path, running)
        .1
        .err()
        .unwrap_or_else(|| panic!("{manifest} was accepted"));
    let headline = error.lines().next().unwrap_or("");
    assert!(
        error.starts_with(expected)
            || (expected == "unknown field"
                && headline.contains(expected)
                && !headline.contains("min_hirsel")),
        "{manifest}\n{error}"
    );
}
}
