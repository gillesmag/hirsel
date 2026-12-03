#[test]
fn package_manifest_refusals_follow_workspace_member_and_key_order() {
    let law = PackageLaw::new();
    law.write(
        "work/hirsel.hcfg",
        "pkg_v1.Workspace(members: [\"zeta\", \"alpha\"])\n",
    );
    law.write(
        "work/zeta/hirsel.hcfg",
        "pkg_v1.Package(zzz: true, aaa: true, name: \"local/zeta\", version: \"1.0.0\", min_hirsel: \"0.4.4\", charge: ChargeV1, sources: [], dependencies: [])\n",
    );
    law.library("work/alpha", "Alpha", "1.0.0", PACKAGE_X_SOURCE, "");

    for directory in ["work", "work/zeta"] {
        let (status, stdout, stderr) = law.run(&["lock", directory]);
        assert_eq!(status, Some(2), "{stdout}\n{stderr}");
        let diagnostics: Vec<_> = stderr
            .lines()
            .map(|line| line.strip_prefix("hirsel: ").unwrap_or(line))
            .filter(|line| line.starts_with("work/") && line.contains("/hirsel.hcfg:"))
            .collect();
        assert_eq!(
            diagnostics,
            [
                "work/zeta/hirsel.hcfg:1:27: unknown field `aaa`",
                "work/zeta/hirsel.hcfg:1:16: unknown field `zzz`",
                "work/alpha/hirsel.hcfg: package.name: \"Alpha\" is not a scoped or local name",
            ],
            "{stderr}"
        );
        assert!(!law.path("work/hirsel.lock").exists());
    }
}
