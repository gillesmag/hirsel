// B2. An importer binds source names once. New closed widths come from the checked template.
#[test]
fn bounded_numeric_package_artifacts() {
    use hirsel_pkg::package_workspace::Workspace;
    use hirsel_pkg_registry::package_resolve::Resolution;
    use hirsel_pkg_registry::package_sources::PackageSources;
    let law = PackageLaw::new();
    let fixture = law.libraries.join("front/fixtures/numeric-generics");
    let copy = |file: &str| law.write(file, std::fs::read(fixture.join(file)).unwrap());
    for file in [
        "producer/hirsel.hcfg",
        "producer/kernel.hirsel",
        "producer/numbers.hirsel",
        "consumer/hirsel.hcfg",
        "consumer/main.hirsel",
        "invalid/hirsel.hcfg",
        "invalid/invalid.hirsel",
    ] {
        copy(file);
    }
    let request = |dir: &str, store: &str| {
        let workspace = Workspace::discover(&law.path(dir)).unwrap().unwrap();
        let member = workspace.selected().unwrap().clone();
        let resolution = Resolution::resolve(
            workspace,
            PackageSources::new(Some(law.path("packages"))).unwrap(),
            false,
        )
        .unwrap();
        let app = resolution
            .package_dir(&member, false, crate::installation::installed_packages)
            .unwrap();
        let mut r = CheckRequest::from_app(app, Some(&law.libraries), &law.path(store)).unwrap();
        r.entry = None;
        r
    };
    let check = |r| {
        Driver::new(hirsel_compiler_id::IDENTITY)
            .check(r, &mut Meter::new(false))
            .unwrap_or_else(|error| {
                error
                    .get_ref()
                    .and_then(|e| e.downcast_ref::<crate::RejectedCheck>())
                    .map(|r| r.product.clone())
                    .unwrap_or_else(|| panic!("{error}"))
            })
    };
    let path = |s: &str| DefPath::from_full(s).unwrap();
    let invalid = check({
        let mut r = CheckRequest::directory(
            &law.path("invalid"),
            &law.libraries,
            &law.path("invalid-store"),
        )
        .unwrap();
        r.entry = None;
        r
    });
    let diagnostics = invalid.machine_diagnostics().unwrap();
    assert!(
        matches!(diagnostics.as_slice(), [r] if r.rule.as_deref() == Some("LANG-21") && r.primary.as_ref().is_some_and(|p| p.line == Some(2) && p.column == Some(5))),
        "{:?}",
        invalid.diagnostics
    );
    copy("hirsel.hcfg");
    let producer = "fixture.test/producer";
    let helper = path("fixture.test/producer@1/kernel/sum");
    let sum = path("fixture.test/producer@1/numbers/sum");
    let cold = check(request("consumer", "source"));
    let observe = |product: &CheckProduct| {
        assert!(
            product.accepted(),
            "{:?} {:?}",
            product.diagnostics,
            product.incomplete
        );
        let entry = Identity::plain(path("fixture.test/consumer@1/main/accepts"));
        let units = product
            .units(
                vec![entry.clone()],
                hirsel_core_driver::InstanceLimit::fixed(256),
            )
            .unwrap();
        let modules = units.modules().unwrap();
        let (joined, f) = hirsel_core_materialize::join(&modules, &entry).unwrap();
        let outcome = hirsel_core_eval::run(&joined, f, &[], 1 << 20).outcome;
        let mut facts = BTreeMap::new();
        for unit in modules {
            hirsel_core_ir::wf::module(unit.module).unwrap();
            if unit.identity.definition.0.package.name == producer {
                facts.insert(
                    unit.identity.clone(),
                    (
                        units.revision(unit.identity).unwrap(),
                        hirsel_core_ir::normal::encode(unit.module, unit.function).bytes,
                    ),
                );
            }
        }
        assert_eq!(facts.keys().filter(|id| id.definition == sum).count(), 8);
        assert_eq!(facts.keys().filter(|id| id.definition == helper).count(), 8);
        for name in ["root", "unit"] {
            let definition = path(&format!("fixture.test/producer@1/numbers/{name}"));
            assert_eq!(
                facts
                    .keys()
                    .filter(|id| id.definition == definition)
                    .count(),
                2
            );
        }
        (facts, outcome)
    };
    let source = observe(&cold);
    assert_eq!(source.1, hirsel_core_eval::Outcome::Returned(vec![1]));
    assert!(cold.rechecked.contains(&helper) && cold.rechecked.contains(&sum));
    let member = path("fixture.test/consumer@1/main/accepts")
        .0
        .package
        .clone();
    let archive = law.fixture("producer", "consumer/producer.hpkg");
    let root = archive.split_whitespace().last().unwrap();
    let manifest = std::fs::read_to_string(law.path("consumer/hirsel.hcfg")).unwrap();
    let published = manifest.replace("Path(", "Published(").replace(
        "path: \"../producer\"",
        &format!("root: \"{root}\", locator: Archive(\"producer.hpkg\")"),
    );
    law.write("consumer/hirsel.hcfg", &published);
    law.write("hirsel.hcfg", r#"pkg_v1.Workspace(members:["consumer"])"#);
    std::fs::rename(law.path("producer"), law.path("saved")).unwrap();
    assert_eq!(observe(&check(request("consumer", "archive"))), source);
    // The consumer over the producer's package image (PKG §10).
    let composed = |store: &str| {
        let meter = &mut Meter::new(false);
        let mut r = Driver::prepare_package_product(
            hirsel_compiler_id::IDENTITY,
            request("consumer", store),
            &law.path("toolchain"),
            meter,
            (false, crate::product::ProductLibraries::SourceTree),
        )
        .unwrap();
        let used = crate::image::use_package_images(
            hirsel_compiler_id::IDENTITY,
            &mut r,
            Some(&member),
            &crate::image::ImageStores {
                checked: &[],
                produced: &law.path("images"),
            },
            None,
            meter,
        )
        .unwrap();
        assert!(used.is_some(), "the producer has a package image");
        r
    };
    let warm = |store: &str| {
        let product = check(composed(store));
        assert!(
            product
                .rechecked
                .iter()
                .all(|p| p.0.package.name != producer)
        );
        product
    };
    let LibraryInput::Image(image) = composed("image").library else {
        panic!("a composed request reads an image");
    };
    let demand = image.demand(&helper).unwrap();
    assert!(
        !demand
            .check
            .template
            .as_ref()
            .unwrap()
            .numeric_sites
            .is_empty()
    );
    let main = std::fs::read_to_string(law.path("consumer/main.hirsel")).unwrap();
    law.write(
        "consumer/main.hirsel",
        "pub fn first()->i8 { numbers.numbers.sum(numbers.numbers.Pair(left: 1i8,right: 2i8)) }",
    );
    let first = warm("warm");
    let root = Identity::plain(path("fixture.test/consumer@1/main/first"));
    let units = first
        .units(
            vec![root.clone()],
            hirsel_core_driver::InstanceLimit::fixed(256),
        )
        .unwrap();
    let (module, f) = hirsel_core_materialize::join(&units.modules().unwrap(), &root).unwrap();
    assert_eq!(
        hirsel_core_eval::run(&module, f, &[], 1 << 20).outcome,
        hirsel_core_eval::Outcome::Returned(vec![3])
    );
    law.write("consumer/main.hirsel", &main);
    assert_eq!(observe(&warm("warm")), source);
    law.write(
        "consumer/main.hirsel",
        format!("{main}\nfn hidden()->u8 {{ numbers.kernel.sum(1u8, 2u8) }}"),
    );
    let hidden = warm("warm");
    assert!(
        hidden.diagnostics.iter().any(|d| d.rule == "PROG-2"
            && d.declared.as_deref() == Some("package-visible definition")
            && d.required.as_deref() == Some("public definition across package boundary")),
        "{:?}",
        hidden.diagnostics
    );
    law.write("consumer/main.hirsel", &main);
    let audit: serde_json::Value =
        serde_json::from_str(&PackageLaw::pass(law.run(&["audit", "consumer", "--json"]))).unwrap();
    let card = audit["result"]["packages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["id"] == "fixture.test/producer@1")
        .unwrap();
    assert_eq!(
        card["card"]["reached"]["numbers/stamp"]["kinds"],
        serde_json::json!(["Clock"])
    );
    law.write("consumer/hirsel.hcfg", published.replace("[Clock]", "[]"));
    let (_, _, denied) = law.run(&["check", "consumer"]);
    assert!(
        denied.contains("fixture.test/producer@1 reaches Clock")
            && denied.contains("/kernel/stamp -> WallMs"),
        "{denied}"
    );
    std::fs::rename(law.path("saved"), law.path("producer")).unwrap();
    copy("hirsel.hcfg");
    law.write("consumer/hirsel.hcfg", manifest);
    let kernel = std::fs::read_to_string(law.path("producer/kernel.hirsel")).unwrap();
    let numbers = std::fs::read_to_string(law.path("producer/numbers.hirsel")).unwrap();
    for (file, source_text, accept) in [
        ("kernel.hirsel", kernel.replace("a + b", "a - b"), true),
        ("kernel.hirsel", kernel.replacen("pkg fn", "fn", 1), false),
        (
            "numbers.hirsel",
            numbers.replace("sum[I: integer]", "sum[I: float]"),
            false,
        ),
    ] {
        copy("producer/kernel.hirsel");
        law.write(&format!("producer/{file}"), source_text);
        let mut r = request("consumer", "warm");
        assert!(!r.use_image(image.clone()).unwrap());
        let warm = check(r);
        let fresh = check(request("consumer", &format!("edit-{file}-{accept}")));
        assert_eq!(fresh.accepted(), accept, "{:?}", fresh.diagnostics);
        assert_eq!(warm.accepted(), accept, "{:?}", warm.diagnostics);
        assert_eq!(
            serde_json::to_value(warm.machine_diagnostics().unwrap()).unwrap(),
            serde_json::to_value(fresh.machine_diagnostics().unwrap()).unwrap()
        );
        if accept {
            let changed = observe(&fresh);
            assert_eq!(changed.1, hirsel_core_eval::Outcome::Returned(vec![0]));
            assert_eq!(changed, observe(&warm));
            assert_ne!(changed.0, source.0);
        }
    }
}
