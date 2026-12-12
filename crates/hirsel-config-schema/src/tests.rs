use super::*;
const MEMBER: &[u8] = include_bytes!("../fixtures/app/hirsel.hcfg");
const WORKSPACE: &[u8] = include_bytes!("../fixtures/hirsel.hcfg");
const STACK: &[u8] = include_bytes!("../fixtures/stack.hcfg");
const CONFIG: &[u8] = include_bytes!("../fixtures/config.hcfg");

#[test]
fn deployment_stack_recipe_requirement_follows_role_and_class_references() {
    hirsel_core_eval::validate::install();
    let hub_digest = "ab".repeat(32);
    let child_digest = "cd".repeat(32);
    let hub_recipe = format!(r#"recipe: Some("{hub_digest}"),"#);
    let child_recipe = format!(r#"recipe: Some("{child_digest}"),"#);
    let member = |name, role, recipe, classes| {
        format!(
            r#"("{name}", StackMember(role: {role}, {recipe} package: Package(
                name: "local/{name}", version: "1.0.0", min_hirsel: "0.4.4", charge: ChargeV1,
                sources: [], dependencies: [], program: Some(Program(grants: Some([Clock]))),
                deploy: Some(Deploy(places: [{classes}])),
            )))"#
        )
    };
    let implicit =
        r#"Class(param: "child", code: Published("child", 2), children: 1, retire: Keep)"#;
    let explicit =
        r#"Class(param: "apps", code: Published("child", 2), children: 1, retire: Keep)"#;
    let fixed = r#"Class(param: "fixed", code: Pinned("child"), children: 1, retire: Keep)"#;
    let open_then_fixed = format!("{implicit}, {fixed}");
    let fixed_then_open = format!("{fixed}, {explicit}");
    let all_open = format!("{implicit}, {explicit}");
    let bad_recipe = format!(r#"recipe: Some("{}"),"#, "z".repeat(64));
    let missing = "stack member child requires an attested recipe";
    for (role, classes, may_omit) in [
        ("Template", implicit, true),
        ("Template", explicit, true),
        ("Template", &all_open, true),
        ("Template", "", false),
        ("Template", fixed, false),
        ("Template", &open_then_fixed, false),
        ("Template", &fixed_then_open, false),
        ("Root", "", false),
        ("Job", "", false),
    ] {
        let hub = member("hub", "Root", hub_recipe.as_str(), classes);
        let absent = if may_omit { Ok(None) } else { Err(missing) };
        for (recipe, expected) in [
            ("", absent),
            ("recipe: None,", absent),
            (child_recipe.as_str(), Ok(Some(child_digest.as_str()))),
            (bad_recipe.as_str(), Err("invalid attested member recipe")),
        ] {
            let child = member("child", role, recipe, "");
            let stack = format!("pkg_v1.Stack(members: [{hub}, {child}])");
            let lowered = deployment::lower(stack.as_bytes(), &Default::default());
            match expected {
                Ok(recipe) => {
                    let plan = lowered.unwrap_or_else(|why| panic!("{role} {classes}: {why}"));
                    assert!(plan.is_stack);
                    assert_eq!(plan.rows["hub"]["recipe"], hub_digest);
                    assert_eq!(plan.rows["child"]["recipe"], serde_json::json!(recipe));
                }
                Err(reason) => {
                    let why = lowered.err().expect("stack must refuse this recipe");
                    assert!(why.contains(reason), "{role} {classes}: {why}");
                }
            }
        }
    }

    let child = member("child", "Template", child_recipe.as_str(), "");
    let stack = format!("pkg_v1.Stack(members: [{child}])");
    let why = deployment::lower(stack.as_bytes(), &Default::default())
        .err()
        .unwrap();
    assert!(why.contains("stack needs a root Place"), "{why}");
}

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
    assert!(private.routes.is_empty());
    let retired = br#"user_v1.Config(contexts: [("lab", Host(state: "/srv/host", catalog_id: "00000000000000000000000000000001", principal: Uid(1001)))], default_context: Some("lab"), routes: [])"#;
    assert!(user_v1::Config::read(retired, limits).is_err());
    let stack = pkg_v1::Stack::read(STACK, limits).unwrap();
    let (name, member) = &stack.members[0];
    assert_eq!(name, "orders");
    assert_eq!(
        member.package.deploy.as_ref().unwrap().memory_bytes,
        Some(268435456)
    );
    assert_eq!(
        member.package.program.as_ref().unwrap().grants.as_deref(),
        Some([pkg_v1::Grant::Clock].as_slice())
    );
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
    for old in ["host_v1.Group", "host_v1.Admission"] {
        assert!(schema(old).is_none());
        let doc = format!("{old}()");
        assert!(hirsel_data::decode(doc.as_bytes(), &catalog(), Limits::default()).is_err());
    }
    for key in ["record_bytes", "blob_bytes", "work_bytes"] {
        for replacement in [
            "",
            ", settings: Some(RemoteSettings(record_bytes: Some(1), blob_bytes: Some(1), work_bytes: Some(1)))",
        ] {
            let doc = format!(
                r#"user_v1.Config(routes: [], cache: Some(Remote(url: "https://cache", trusted: [], trusted_checkers: [], trusted_testers: [], verdict_epochs: [], {key}: 1{replacement})))"#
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
            "evolve.pause_rows"
                | "host.compiler.retired_code_bytes"
                | "host.compiler.resident.budget"
                | "host.compiler.resident.pressure"
                | "host.compiler.resident.remembered_links"
                | "host.dev.desk.timeline_bytes"
                | "host.places.pack_processes"
                | "host.places.workspace.reserve"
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
    use launch::{BUILD_ROOT, MANIFEST_BYTES, PLACE_BYTES, SOURCE_BYTES, check_bounds};
    assert!(check_bounds(&[(PLACE_BYTES, 33_554_433), (BUILD_ROOT, 33_554_432)]).is_err());
    assert!(check_bounds(&[(PLACE_BYTES, 33_554_432), (BUILD_ROOT, 33_554_432)]).is_ok());
    let frame = launch::LAUNCHER_FRAME;
    assert!(check_bounds(&[(SOURCE_BYTES, frame / 2 + 1), (MANIFEST_BYTES, frame / 2)]).is_err());
    assert!(check_bounds(&[(SOURCE_BYTES, frame / 2), (MANIFEST_BYTES, frame / 2)]).is_ok());
    assert_eq!(
        launch::reference(),
        include_str!("../../../docs/launch-settings.md")
    );
}

/// Every default is in its own range and every bound over defaulted settings
/// holds, so binding nothing never refuses; every bound names listed settings.
#[test]
fn launch_defaults_satisfy_their_bounds() {
    let listed = |key: &str| launch::NUMERIC.iter().any(|n| n.key == key);
    let mut defaults = Vec::new();
    for setting in launch::NUMERIC {
        if let Some(value) = setting.default {
            assert_eq!(setting.check(value), Ok(value), "{}", setting.key);
            defaults.push((*setting, value));
        }
    }
    for bound in launch::BOUNDS {
        for part in bound.parts {
            assert!(listed(part.key), "{}", part.key);
        }
        if let launch::Limit::Key(limit) = bound.limit {
            assert!(listed(limit.key), "{}", limit.key);
        }
    }
    assert_eq!(launch::check_bounds(&defaults), Ok(()));
}

#[test]
fn deployment_roots_keep_grants_in_the_program() {
    hirsel_core_eval::validate::install();
    let package = |deploy: &str| {
        format!(
            r#"pkg_v1.Package(name:"local/app", version:"1.0.0", min_hirsel:"0.4.4", charge:ChargeV1, sources:[], dependencies:[], program:Some(Program(grants:Some([Clock]))), deploy:Some(Deploy({deploy})))"#
        )
    };
    let read = |s: &str| pkg_v1::Package::read(s.as_bytes(), Limits::default());
    read(&package(
        "places:[], serve:Some([Http([\"app.example.org\"])]), memory_bytes:Some(268435456)",
    ))
    .unwrap();
    for field in [
        "places:[], grants:[Clock]",
        "places:[Class(param:\"children\", code:Pinned(\"child\"), children:1, retire:Keep, grants:[Clock])]",
    ] {
        let refusal = read(&package(field)).unwrap_err();
        assert_eq!(refusal.issues[0].message, "unknown field");
    }
}

#[test]
fn child_call_requires_a_manager_and_scoped_pool_counts_births() {
    hirsel_core_eval::validate::install();
    let source = r#"pkg_v1.Package(name:"local/hub",version:"1.0.0",min_hirsel:"0.4.4",charge:ChargeV1,sources:[],dependencies:[],program:Some(Program(grants:Some([ChildCall(parameter:"cancel",class:"runs",entry:"cancel")]))),deploy:Some(Deploy(places:[Class(param:"runs",code:Pinned("worker"),children:2,room:Some(ScopedPool(max_pools:2)),retire:Delete)])))"#;
    let read = |text: &str| pkg_v1::Package::read(text.as_bytes(), Limits::default());
    read(source).unwrap();
    for (bad, why) in [
        (
            source.replace("max_pools:2", "max_pools:0"),
            "ScopedPool max_pools",
        ),
        (
            source.replace("max_pools:2", "max_pools:3"),
            "ScopedPool max_pools",
        ),
        (
            source.replace("class:\"runs\"", "class:\"other\""),
            "unknown ChildCall manager class",
        ),
    ] {
        let error = read(&bad).unwrap_err();
        assert!(
            error.issues.iter().any(|issue| issue.message.contains(why)),
            "{error:?}"
        );
    }
}

#[test]
fn same_owner_signaling_turn_and_private_shell_paths() {
    hirsel_core_eval::validate::install();
    let fixture = include_str!("../fixtures/front-stack.hcfg");
    let plan = deployment::lower(fixture.as_bytes(), &Default::default()).unwrap();
    let media = pkg_v1::Package::from_value(&plan.rows["media"]["package"]).unwrap();
    let bindings = media.deploy.unwrap().serve.unwrap();
    assert!(
        matches!(bindings.as_slice(), [pkg_v1::Serve::Http(http), pkg_v1::Serve::Turn(turn, 14400)]
        if http == &["media.example.org"] && turn == &["turn.example.org"])
    );
    let control = pkg_v1::Package::from_value(&plan.rows["control"]["package"]).unwrap();
    let routes = control.deploy.unwrap().edge_policy.unwrap();
    assert!(routes.iter().any(|r| r.hostname == "example.org"
        && r.policy.prefix.as_deref() == Some("/internal")
        && matches!(r.policy.exposure, pkg_v1::Exposure::Private)));
    for (good, bad, reason) in [
        ("turn.example.org", "media.example.org", "duplicate"),
        (
            "prefix: Some(\"/internal\")",
            "prefix: Some(\"/\")",
            "duplicate",
        ),
        (
            "prefix: Some(\"/\")",
            "prefix: Some(\"/internal/escape\")",
            "shadow",
        ),
    ] {
        let err = deployment::lower(fixture.replace(good, bad).as_bytes(), &Default::default())
            .err()
            .unwrap();
        assert!(err.contains(reason), "{err}");
    }
}

#[test]
fn deployment_stack_checks_dependencies_and_routes() {
    hirsel_core_eval::validate::install();
    let root = schema("pkg_v1.Stack").expect("built-in stack root");
    let place = |name: &str, host: &str, dependency: &str| {
        format!(
            r#"("{name}", StackMember(package:Package(name:"local/{name}", version:"1.0.0", min_hirsel:"0.4.4", charge:ChargeV1, sources:[("main.hirsel","main")], dependencies:[], program:Some(Program(grants:Some([Clock]))), deploy:Some(Deploy(places:[], serve:Some([Http(["{host}"])]), readiness:Some([{dependency}])))), role:Root, recipe:Some("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa")))"#
        )
    };
    let stack = |host, dependency, peer| {
        format!(
            r#"pkg_v1.Stack(members:[{},{}])"#,
            place("app", "app.example.org", dependency),
            place("db", host, peer)
        )
    };
    let check = |input: String| {
        hirsel_data::decode(input.as_bytes(), &[root], Limits::default()).map(|_| ())
    };
    check(stack("db.example.org", "Healthy(\"db\")", "")).unwrap();
    for (input, message) in [
        (stack("app.example.org", "", ""), "hostname"),
        (
            stack("db.example.org", "Healthy(\"db\")", "Started(\"app\")"),
            "cycle",
        ),
        (
            stack("db.example.org", "Started(\"missing\")", ""),
            "reference",
        ),
        (stack("db.example.org", "CompletedJob(\"db\")", ""), "job"),
    ] {
        let refusal = check(input).unwrap_err();
        assert!(
            refusal.issues.iter().any(|e| e.message.contains(message)),
            "{refusal:?}"
        );
    }
    let stack = include_str!("../fixtures/stack.hcfg");
    check(stack.to_owned()).unwrap();
    check(stack.replace(
        "role: Root,",
        r#"role: Root, tenant: Some("acme"), trusted: Some(true),"#,
    ))
    .unwrap();
    for (bad_member, reason) in [
        (
            stack.replace("role: Root,", r#"role: Root, tenant: Some(""),"#),
            "tenant",
        ),
        (
            stack
                .replace("role: Root,", r#"role: Root, tenant: Some("a"),"#)
                .replace("places: [],", r#"places: [], tenant: Some("b"),"#),
            "conflicting",
        ),
        (
            stack
                .replace("role: Root,", r#"role: Root, trusted: Some(true),"#)
                .replace("places: [],", r#"places: [], trusted: Some(false),"#),
            "conflicting",
        ),
    ] {
        let refusal = check(bad_member).unwrap_err();
        assert!(
            refusal
                .issues
                .iter()
                .any(|issue| issue.message.contains(reason)),
            "{refusal:?}"
        );
    }
    let pin = pkg_v1::ToolchainPin {
        request: "stable".into(),
        release: "0.4.4".into(),
        record_sha256: "a".repeat(64),
    };
    let pinned = set_project_toolchain(stack.as_bytes(), &pin).unwrap();
    let (workspace, found) = project_toolchain(&pinned, false).unwrap();
    assert!(!workspace);
    assert_eq!(found.unwrap().record_sha256, pin.record_sha256);
    check(String::from_utf8(pinned).unwrap()).unwrap();
    let route = |fields: &str| {
        stack.replace("places: [],",&format!("places: [], edge_policy: Some([RoutePolicy(hostname: \"orders.example\", policy: EdgePolicy(exposure: Private, prefix: Some(\"/api\"), methods: [], allow_query: true, strip_cookie: false, {fields}))]),"))
    };
    check(route(
        r#"headers:[EdgeField(name:"x-private",value:"1")], concurrent_max:Some(2)"#,
    ))
    .unwrap();
    for (source, reason) in [
        (
            route(r#"headers:[EdgeField(name:"Content-Length",value:"1")]"#),
            "header",
        ),
        (route("headers:[], concurrent_max:Some(0)"), "limits"),
        (
            route("headers:[]").replace("/api", "/api/../private"),
            "path",
        ),
        (
            stack.replace("places: [],", "places: [], edge_policy: Some([]),"),
            "edge_policy",
        ),
        (
            stack.replace(
                r#"serve: Some([Http(["orders.example"])]),"#,
                "serve: Some([]),",
            ),
            "serve",
        ),
        (
            stack.replace(
                r#"serve: Some([Http(["orders.example"])]),"#,
                "serve: Some([Http([])]),",
            ),
            "hostname",
        ),
        (stack.replace("orders.example", "127.0.0.1"), "IP address"),
        (stack.replace("orders.example", "bad_.example"), "hostname"),
        (
            stack.replace(
                "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                "unknown",
            ),
            "recipe",
        ),
        (
            stack.replace(
                "places: [],",
                r#"places:[Class(param:"tenant", code:Pinned("tenant"), children:1, retire:Keep)],"#,
            ),
            "template",
        ),
        (
            stack.replace(
                "role: Root,",
                r#"role:Root, secrets:Some([("unknown","db_password")]),"#,
            ),
            "secret",
        ),
    ] {
        let refusal = check(source).unwrap_err();
        assert!(
            refusal
                .issues
                .iter()
                .any(|issue| issue.message.contains(reason)),
            "{refusal:?}"
        );
    }
}

#[test]
fn deployment_desired_rows_exclude_the_host_environment() {
    hirsel_core_eval::validate::install();
    let bytes = br#"pkg_v1.Package(name:"local/app",version:"1.0.0",min_hirsel:"0.4.4",charge:ChargeV1,sources:[],dependencies:[],program:Some(Program(grants:Some([Clock]))),deploy:Some(Deploy(memory_bytes:Some(268435456),places:[])))"#;
    let compile =
        |manifest: &[u8]| crate::deployment::lower(manifest, &Default::default()).unwrap();
    let first = compile(bytes);
    let second = compile(
        format!(
            "// another checkout\n{}",
            std::str::from_utf8(bytes).unwrap()
        )
        .as_bytes(),
    );
    assert_eq!(first.rows, second.rows);
    assert_eq!(first.digest, second.digest);
    const HOST_RECEIPT: &str = "HIRSEL_TEST_DEPLOY_RECEIPT";
    if let Some(output) = std::env::var_os(HOST_RECEIPT) {
        std::fs::write(
            output,
            serde_json::to_vec(&(first.rows, first.digest)).unwrap(),
        )
        .unwrap();
        return;
    }
    let hosts = std::env::temp_dir()
        .canonicalize()
        .unwrap()
        .join(format!("hirsel-deploy-law-{}", std::process::id()));
    std::fs::create_dir(&hosts).unwrap();
    // Two live sockets guarantee distinct allocated ports even if the kernel immediately reuses one.
    let bindings = [
        std::net::TcpListener::bind("127.0.0.1:0").unwrap(),
        std::net::TcpListener::bind("127.0.0.1:0").unwrap(),
    ];
    for (number, socket) in bindings.iter().enumerate() {
        let home = hosts.join(number.to_string());
        std::fs::create_dir(&home).unwrap();
        let receipt = home.join("receipt");
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "tests::deployment_desired_rows_exclude_the_host_environment",
            ])
            .current_dir(&home)
            .env("XDG_STATE_HOME", &home)
            .env("HOME", &home)
            .env("PORT", socket.local_addr().unwrap().port().to_string())
            .env(HOST_RECEIPT, &receipt)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(
            std::fs::read(&receipt).unwrap(),
            serde_json::to_vec(&(&first.rows, first.digest)).unwrap()
        );
    }
    std::fs::remove_dir_all(hosts).unwrap();
    let mut settings = crate::deployment::Settings::default();
    settings.memory_bytes.insert("local/app".into(), 4294967296);
    let larger = crate::deployment::lower(bytes, &settings).unwrap();
    assert_ne!(first.digest, larger.digest);
    assert_eq!(
        larger.rows["local/app"]["package"]["deploy"]["fields"][0]["memory_bytes"]["fields"][0],
        "4294967296"
    );
    settings.memory_bytes.insert("missing".into(), 1);
    assert!(
        matches!(crate::deployment::lower(bytes,&settings),Err(e) if e.contains("unknown Place"))
    );
    let mut settings = crate::deployment::Settings::default();
    settings.target = Some("wasm32-unknown-unknown".into());
    assert!(matches!(crate::deployment::lower(bytes,&settings),Err(e) if e.contains("target")));
    let clock = std::str::from_utf8(bytes)
        .unwrap()
        .replace("[Clock]", "[Random]");
    assert_ne!(first.digest, compile(clock.as_bytes()).digest);
    assert_eq!(
        first.rows["local/app"]["package"]["deploy"]["fields"][0]["memory_bytes"]["fields"][0],
        "268435456"
    );
    assert_eq!(
        first.rows["local/app"]["package"]["program"]["fields"][0]["grants"]["fields"][0][0]["case"],
        "Clock"
    );
}

#[test]
fn deploy_assets_schema_and_lowering() {
    hirsel_core_eval::validate::install();
    let limits = Limits::default();
    let pkg = |assets: &str| {
        format!(
            r#"pkg_v1.Package(
    name: "local/web",
    version: "1.0.0",
    min_hirsel: "0.4.4",
    charge: ChargeV1,
    sources: [("main.hirsel", "main")],
    dependencies: [],
    program: Some(Program(grants: Some([Clock]))),
    deploy: Some(Deploy(places: [], assets: {assets})),
)"#
        )
    };
    let ok_doc = pkg(
        r#"Some([LocalAssets(from: ".work/web", to: "web"), LocalAssets(from: "public", to: "static/files")])"#,
    );
    let parsed = pkg_v1::Package::read(ok_doc.as_bytes(), limits).unwrap();
    let assets = parsed.deploy.unwrap().assets.unwrap();
    assert!(matches!(&assets[..], [
        pkg_v1::Asset::LocalAssets { from, to },
        pkg_v1::Asset::LocalAssets { to: second, .. },
    ] if from == ".work/web" && to == "web" && second == "static/files"));

    let library =
        r#"LibraryAssets(dependency: "gfx", files: ["web/a.js", "web/b.wasm"], to: "static/gfx")"#;
    let valid = pkg(&format!("Some([{library}])")).replace("Clock", r#"ReadOnlyDir("static/gfx")"#);
    pkg_v1::Package::read(valid.as_bytes(), limits).unwrap();
    let files = r#"["web/a.js", "web/b.wasm"]"#;
    for invalid in [
        valid.replace("ReadOnlyDir", "Dir"),
        valid.replace(r#"ReadOnlyDir("static/gfx")"#, r#"ReadOnlyDir("static")"#),
        valid.replace(files, "[]"),
        valid.replace("web/b.wasm", "web/a.js"),
        valid.replace("web/b.wasm", "../escape.js"),
        valid.replace("static/gfx", ".static/gfx"),
        valid.replace("web/b.wasm", &format!("{}x.js", "dir/".repeat(254))),
    ] {
        assert!(
            pkg_v1::Package::read(invalid.as_bytes(), limits).is_err(),
            "{invalid}"
        );
    }
    for to in ["static", "Static/gfx", "STATIC/other", "static/GFX/sub"] {
        let local = format!(r#"LocalAssets(from: "bundle", to: "{to}")"#);
        for entries in [format!("{local}, {library}"), format!("{library}, {local}")] {
            let bad = valid.replace(library, &entries);
            assert!(
                pkg_v1::Package::read(bad.as_bytes(), limits).is_err(),
                "{bad}"
            );
        }
    }

    // Invalid `from` / `to` cases refused by built-in validator.
    for bad in [
        r#"Some([LocalAssets(from: "", to: "web")])"#,
        r#"Some([LocalAssets(from: "web", to: "")])"#,
        r#"Some([LocalAssets(from: "web", to: "/etc/web")])"#,
        r#"Some([LocalAssets(from: "web", to: "../escape")])"#,
        r#"Some([LocalAssets(from: "web", to: "a/../b")])"#,
        r#"Some([LocalAssets(from: "web", to: "a/./b")])"#,
        r#"Some([LocalAssets(from: "web", to: "a\\b")])"#,
        r#"Some([LocalAssets(from: "web", to: "a/")])"#,
        r#"Some([LocalAssets(from: "a", to: "web"), LocalAssets(from: "b", to: "web")])"#,
        r#"Some([LocalAssets(from: "a", to: "web"), LocalAssets(from: "b", to: "web/sub")])"#,
        r#"Some([LocalAssets(from: "a", to: "web/sub"), LocalAssets(from: "b", to: "web")])"#,
    ] {
        let doc = pkg(bad);
        assert!(
            pkg_v1::Package::read(doc.as_bytes(), limits).is_err(),
            "expected schema refusal for {bad}"
        );
    }

    // StackMember.assets propagates to package.deploy.assets during lowering; conflicts are refused.
    let recipe = "1".repeat(64);
    let stack = format!(
        r#"pkg_v1.Stack(
    members: [
        ("hub", StackMember(
            role: Root,
            recipe: Some("{recipe}"),
            assets: Some([LocalAssets(from: ".work/web", to: "web")]),
            package: Package(
                name: "local/hub",
                version: "1.0.0",
                min_hirsel: "0.4.4",
                charge: ChargeV1,
                sources: [("main.hirsel", "main")],
                dependencies: [],
                program: Some(Program(grants: Some([Clock]))),
                deploy: Some(Deploy(places: [])),
            ),
        )),
    ],
)"#
    );
    let lowered = crate::deployment::lower(stack.as_bytes(), &Default::default()).unwrap();
    let lowered_assets = &lowered.rows["hub"]["package"]["deploy"]["fields"][0]["assets"];
    assert_eq!(lowered_assets["case"], "Some");
    let asset = &lowered_assets["fields"][0][0];
    assert_eq!(asset["case"], "LocalAssets");
    assert_eq!(asset["fields"]["from"], ".work/web");
    assert_eq!(asset["fields"]["to"], "web");

    for from in [".work/web", ".work/other"] {
        let conflict = stack.replace(
            "Deploy(places: [])",
            &format!(
                r#"Deploy(places: [], assets: Some([LocalAssets(from: "{from}", to: "web")]))"#
            ),
        );
        let error = pkg_v1::Stack::read(conflict.as_bytes(), limits).unwrap_err();
        assert!(
            error
                .render(None, conflict.as_bytes())
                .contains("conflicting stack member and deploy assets")
        );
    }
    let template = stack.replace("role: Root", "role: Template");
    let error = pkg_v1::Stack::read(template.as_bytes(), limits).unwrap_err();
    assert!(
        error
            .render(None, template.as_bytes())
            .contains("Template cannot declare assets")
    );
}

#[test]
fn compute_wire_bytes_defaults_and_bounds() {
    hirsel_core_eval::validate::install();
    let limits = Limits::default();
    let omitted = pkg_v1::Compute::omitted();
    assert_eq!(omitted.wire_bytes, COMPUTE_WIRE_BYTES_DEFAULT);
    assert_eq!(omitted.wire_bytes, 1_048_576);

    let read = |compute: &str| {
        let doc = format!(
            r#"pkg_v1.Package(name: "local/wire", version: "1.0.0", min_hirsel: "0.4.4", charge: ChargeV1, sources: [], dependencies: []{compute})"#
        );
        pkg_v1::Package::read(doc.as_bytes(), limits)
    };

    assert!(read("").unwrap().compute.is_none());
    let partial = read(", compute: Some(Compute(memory_pages: 256))")
        .unwrap()
        .compute
        .unwrap();
    assert_eq!(partial.memory_pages, 256);
    assert_eq!(partial.wire_bytes, 1_048_576);

    for valid in [1u32, 4_194_304, COMPUTE_WIRE_BYTES_MAX] {
        let parsed = read(&format!(
            ", compute: Some(Compute(memory_pages: 256, wire_bytes: {valid}))"
        ))
        .unwrap()
        .compute
        .unwrap();
        assert_eq!(parsed.wire_bytes, valid);
    }

    for invalid in [0u64, u64::from(COMPUTE_WIRE_BYTES_MAX) + 1] {
        let report = read(&format!(
            ", compute: Some(Compute(memory_pages: 256, wire_bytes: {invalid}))"
        ))
        .unwrap_err();
        assert!(
            report
                .issues
                .iter()
                .any(|issue| issue.message.contains("compute.wire_bytes")),
            "expected compute.wire_bytes refusal for {invalid}, got {report:?}"
        );
    }

    for overflow in ["4294967296", "-1"] {
        assert!(
            read(&format!(", compute: Some(Compute(wire_bytes: {overflow}))")).is_err(),
            "expected parse refusal for wire_bytes {overflow}"
        );
    }
}

#[test]
fn host_cores_defaults_and_pure_park() {
    for (fields, expected) in [("", (0, 50)), ("dedicated: 3, spin_us: 0", (3, 0))] {
        let text = format!("host_v1.Host(cores: Some(CoresSettings({fields})))");
        let settings = host_v1::Host::read(text.as_bytes(), Limits::default())
            .unwrap()
            .cores
            .unwrap();
        assert_eq!((settings.dedicated, settings.spin_us), expected);
    }
}
