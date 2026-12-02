use super::*;
const MEMBER: &[u8] = include_bytes!("../fixtures/app/hirsel.hcfg");
const WORKSPACE: &[u8] = include_bytes!("../fixtures/hirsel.hcfg");
const GROUP: &[u8] = include_bytes!("../fixtures/group.hcfg");
const CONFIG: &[u8] = include_bytes!("../fixtures/config.hcfg");
#[test]
fn proposal_roots_and_app_edits() {
    hirsel_core_eval::validate::install();
    use hirsel_data::{Descriptor, PathPart, decode};
    let limits = Limits::default();
    let pkg = pkg_v1::Package::read(MEMBER, limits).unwrap();
    assert_eq!(pkg.sources, [("main.hirsel".into(), "main".into())]);
    assert!(
        matches!(&pkg.dependencies[0].1,pkg_v1::Dependency::Path{path,..} if path=="../ffi_laws")
    );
    assert_eq!(
        pkg_v1::Workspace::read(WORKSPACE, limits).unwrap().members,
        ["app", "ffi_laws"]
    );
    let private = user_v1::Config::read(CONFIG, limits).unwrap();
    assert_eq!(private.default_context.as_deref(), Some("lab"));
    assert!(matches!(
        private.contexts[0].1,
        user_v1::Context::Host {
            principal: user_v1::Principal::Uid(1001),
            ..
        }
    ));
    let group = host_v1::Group::read(GROUP, limits).unwrap();
    assert_eq!(group.memory_bytes, Some(268435456));
    assert_eq!(group.grants, [host_v1::Grant::Clock]);
    let s = Descriptor::lower(
        "orders_v1",
        include_str!("../fixtures/orders_v1.hirsel"),
        "Site",
    )
    .unwrap();
    let source = include_str!("../fixtures/site.hcfg")
        .replace("    timeout:", "    // author comment\n    timeout:");
    let doc = decode(source.as_bytes(), &[&s], limits).unwrap();
    assert_eq!(doc.value["retries"], "3");
    let labels = PathPart::Field("labels".into());
    let sample = [labels.clone(), PathPart::Key("role".into())];
    assert!(
        doc.replace(&sample, "\"writer\"", limits)
            .unwrap()
            .is_none()
    );
    let edited = doc.replace(&sample, "\"reader\"", limits).unwrap().unwrap();
    let mut result = source.clone();
    result.replace_range(
        edited.span.start as usize..edited.span.end as usize,
        &edited.replacement,
    );
    assert_eq!(result, source.replace("\"writer\"", "\"reader\""));
    let insert = doc
        .insert(&[labels], PathPart::Key("rack".into()), "\"blue\"", limits)
        .unwrap()
        .unwrap();
    let at = source.find("(\"region\"").unwrap();
    assert_eq!(
        (insert.span.start as usize, insert.span.end as usize),
        (at, at)
    );
    assert_eq!(insert.replacement, "(\"rack\", \"blue\"), ");
}

#[test]
fn launch_settings_law() {
    hirsel_core_eval::validate::install();
    use crate::launch::{self, RootLimit};
    let read = |fields| {
        let text = format!(
            "pkg_v1.Package(name:\"local/law\", version:\"1.0.0\", min_hirsel: \"0.4.4\", charge:ChargeV1, sources:[], dependencies:[], {fields})"
        );
        pkg_v1::Package::read(text.as_bytes(), Limits::default())
    };
    assert!(read("program:Some(Program(limit:Some(67108864)))").is_err());
    assert!(read("program:Some(Program(limit:Some(67108864))), build:Some(Build(root_limit:Some(33554432)) )").is_err());
    for removed in [
        "tests:Some(Tests(sources:[], grants:[], runs:[], limit:67108864))",
        "tests:Some(Tests(sources:[], grants:[], runs:[], limit:67108864, root_limit:Some(67108864)))",
        "tests:Some(Tests(sources:[], grants:[], runs:[(\"local/law@1/main/law\", TestRun(limit:Some(33554432)))]))",
        "tests:Some(Tests(sources:[], grants:[], runs:[(\"local/law@1/main/law\", TestRun(limit:Some(33554432), root_limit:Some(33554432)))]))",
    ] {
        assert!(read(removed).is_err(), "{removed}");
    }
    for (field, bytes) in [
        ("", 1 << 30),
        ("root_bytes: 8192", 8192),
        ("root_bytes: 288", 288),
        ("root_bytes: 287", 287),
    ] {
        let product = format!(
            r#"product_v1.Product(build: Build(store_tool: StoreTool({field})), hosts: [], runtime_targets: [], runtime_slots: [], sockets: Sockets(launcher: "", operator: ""), helpers: [], host_inventory: Inventory(version: 1, additions: []))"#
        );
        let root = product_v1::Product::read(product.as_bytes(), Limits::default())
            .unwrap()
            .build
            .store_tool
            .root_bytes;
        assert_eq!(root, bytes);
        assert_eq!(launch::BUILD_ROOT.check(root).is_ok(), bytes >= 288);
    }
    let group = std::str::from_utf8(GROUP).unwrap();
    let retired = "recording: Some(Recording(dir: \"/srv/orders/recordings\", retention_days: 30))";
    let current = group
        .lines()
        .find(|line| line.contains("recording_policy:"))
        .unwrap();
    for replacement in [format!("{retired},"), format!("{current}\n{retired},")] {
        let input = group.replace(current, &replacement);
        assert!(host_v1::Group::read(input.as_bytes(), Limits::default()).is_err());
    }
    for key in ["record_bytes", "blob_bytes", "work_bytes"] {
        for replacement in [
            "",
            ", settings: Some(RemoteSettings(record_bytes: Some(1), blob_bytes: Some(1), work_bytes: Some(1)))",
        ] {
            let doc = format!(
                r#"user_v1.Config(contexts: [], routes: [], cache: Some(Remote(url: "https://cache", trusted: [], trusted_checkers: [], {key}: 1{replacement})))"#
            );
            let error = user_v1::Config::read(doc.as_bytes(), Limits::default()).unwrap_err();
            assert_eq!(error.outcome, hirsel_data::Outcome::Invalid);
            assert_eq!(error.issues[0].message, "unknown field");
            let span = error.issues[0].primary.span;
            assert_eq!(&doc[span.start as usize..span.end as usize], key);
        }
    }
    let input = read("build:Some(Build(root_limit:Some(33554432), workers:Some(4)))").unwrap();
    let build = input.build.unwrap();
    assert_eq!(
        launch::BUILD_ROOT.check(build.root_limit.unwrap()),
        Ok(33554432)
    );
    assert_eq!(
        launch::BUILD_WORKERS.check(u64::from(build.workers.unwrap())),
        Ok(4)
    );
    assert_eq!(launch::BUILD_WORKERS.check(1), Ok(1));
    assert_eq!(launch::BUILD_WORKERS.check(1024), Ok(1024));
    assert!(launch::BUILD_WORKERS.check(0).is_err());
    assert!(launch::BUILD_WORKERS.check(1025).is_err());
    assert_eq!(
        launch::root_limit(None, RootLimit::Development),
        Ok(67108864)
    );
    assert!(launch::root_limit(None, RootLimit::Release).is_err());
    for setting in launch::NUMERIC {
        let allows_zero = matches!(
            setting.key,
            "host.compiler.retired_code_bytes"
                | "host.compiler.resident.budget"
                | "host.compiler.resident.pressure"
                | "host.compiler.resident.remembered_links"
                | "host.dev.desk.timeline_bytes"
                | "host.registry.min_age_s"
                | "host.registry.witness_fresh_s"
        );
        assert_eq!(setting.check(0).is_ok(), allows_zero, "{}", setting.key);
    }
    // INVENTORY build.stack.reserve_bytes: the floor is 15.75 MiB at a 7.5 MiB allowance.
    const FLOOR: u64 = 16_515_072;
    assert_eq!(hirsel_core_layout::stack::RESERVATION_FLOOR, FLOOR);
    for page in [4096, 16384] {
        assert_eq!(launch::stack_reserve(Some(FLOOR), page), Ok(FLOOR));
        assert!(launch::stack_reserve(Some(FLOOR - page), page).is_err());
        assert_eq!(
            launch::stack_reserve(Some(FLOOR + 3 * 4096), page).is_ok(),
            page == 4096
        );
    }
    assert_eq!(launch::stack_reserve(None, 16384), Ok(16 << 20));
    assert!(launch::PLACE_TIMEOUT.check(u64::MAX).is_err());
    assert!(launch::check_place_budget(33_554_433, 33_554_432).is_err());
    assert_eq!(
        launch::reference(),
        include_str!("../../../docs/launch-settings.md")
    );
}
