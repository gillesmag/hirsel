use super::PackageLaw;
use hirsel_core_ids::{hex, launch::GrantKind};
use std::collections::BTreeMap;

const POLICY: &str = include_str!("../../../../hirsel-config-schema/fixtures/class-policy.tsv");

#[test]
fn class_policy_literals_match_the_compiled_value_codec() {
    let rows: BTreeMap<_, _> = POLICY
        .lines()
        .filter_map(|line| line.split_once('\t'))
        .collect();
    for (key, kind) in [
        ("CAP.Hub", GrantKind::Hub),
        ("CAP.ChildCall", GrantKind::ChildCall),
    ] {
        assert_eq!(hex::decode(rows[key]).unwrap(), [kind as u8]);
        assert!(!GrantKind::MASKED.contains(&kind));
    }
    let law = PackageLaw::new();
    law.app(
        "app",
        r#"dependencies: [("std", Toolchain(package:"std", major:1, authority:[]))],"#,
    );
    let mut source = String::from(concat!(
        include_str!("../../../../hirsel-config-schema/schemas/pkg_v1.hirsel"),
        "\n",
        include_str!("../../../../hirsel-config-schema/schemas/grants.hirsel"),
        "\n",
        include_str!("../../../../../core/programs/runner/edge-policy-schema.hirsel"),
        "\n",
    ));
    let direction = include_str!("../../../../../core/programs/runner/runner-describe.hirsel")
        .lines()
        .find(|line| line.starts_with("pub type HostDirection:"))
        .unwrap();
    source.push_str(direction);
    source.push_str(
        r#"
fn bytes_of[T: codec](value: T) -> Bytes {
    let c: std.codec.Codec[T] = std.codec.of()
    let mut out: Bytes = list.new()
    result.unwrap(std.codec.encode(c, mut out, value))
    take out
}
pub fn main() -> Result[(), Exit] {
"#,
    );
    for (key, value) in [
        ("Grant.Hub", r#"Hub(parameter:"p",entry:"e")"#),
        (
            "Grant.ChildCall",
            r#"ChildCall(parameter:"p",class:"c",entry:"e")"#,
        ),
        ("NonDirGrant.Hub", r#"Hub(parameter:"p",entry:"e")"#),
        (
            "NonDirGrant.ChildCall",
            r#"ChildCall(parameter:"p",class:"c",entry:"e")"#,
        ),
        ("Room.ScopedPool", "ScopedPool(max_pools:16909060u32)"),
        ("HostDirection.ToHub", "ToHub"),
        ("HostDirection.FromHub", "FromHub"),
    ] {
        let ty = key.split_once('.').unwrap().0;
        let literal: String = hex::decode(rows[key])
            .unwrap()
            .iter()
            .map(|b| format!("\\x{b:02x}"))
            .collect();
        source.push_str(&format!(
            "    assert(bytes_of(({value} : {ty})) == b\"{literal}\")\n"
        ));
    }
    source.push_str("    Ok(())\n}\n");
    law.write("app/main.hirsel", source);
    PackageLaw::pass(law.run(&["run", "app", "--backend", "cranelift"]));
}

#[test]
fn child_call_authority_on_core_only_dependency_survives_record_reuse() {
    let law = PackageLaw::new();
    law.write(
        "w/hirsel.hcfg",
        "pkg_v1.Workspace(members:[\"app\",\"calls\"])\n",
    );
    law.library(
        "w/calls",
        "fixture.test/calls",
        "1.0.0",
        r#"
pub fn ask(c: places.ChildCall[u8, u32], k: places.PlaceKey) -> Result[u32, places.HubError] waits {
    places.child_call(c, k, RunningOnly, 9u8, 100u32)
}
"#,
        "",
    );
    let app = |kinds| {
        law.app("w/app", &format!(r#"dependencies:[("calls",Path(package:"fixture.test/calls",major:1,path:"../calls",authority:[{kinds}]))],"#))
    };
    app("Hub");
    let refuse = || {
        let (status, _, reason) = law.run(&["check", "w/app"]);
        assert_eq!(status, Some(2), "{reason}");
        assert!(
            reason.contains("dependencies.calls: fixture.test/calls@1 reaches ChildCall"),
            "{reason}"
        );
    };
    refuse();
    app("ChildCall");
    PackageLaw::pass(law.run(&["check", "w/app"]));
    app("Places, Seed");
    refuse();
}
