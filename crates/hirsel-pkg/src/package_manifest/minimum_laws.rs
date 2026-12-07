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
                   this is Hirsel 0.5.0-pre\n  to upgrade, run: hirsel upgrade";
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
    // Satisfied, by the core or by a local build: the schema decides.
    (package("pkg_v1.", " min_hirsel: \"0.5.0\",", future), &released, "unknown field"),
    (package("pkg_v1.", " min_hirsel: \"9.0.0\",", future), &local, "unknown field"),
    // MIN-1 on a manifest this schema reads.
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
