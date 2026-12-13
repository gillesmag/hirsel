use super::{check_single_source, core_request};
use crate::{Driver, Meter};
use serde_json::{Value, json};

fn one(source: &str) -> Value {
    let (_, rows) = check_single_source(source);
    assert_eq!(rows.len(), 1, "{source}\n{rows:#?}");
    rows.into_iter().next().unwrap()
}

fn pair(swapped: bool) -> String {
    let (params, args) = if swapped {
        (
            "make: StaticFn[fn() -> T], use_it: StaticFn[fn(mut T) -> ()]",
            "code.describe(make), code.describe(consume)",
        )
    } else {
        (
            "use_it: StaticFn[fn(mut T) -> ()], make: StaticFn[fn() -> T]",
            "code.describe(consume), code.describe(make)",
        )
    };
    format!(
        "fn consume(mut x: u32) {{}}\nfn make() -> u64 {{ 1 }}\nfn pair[T]({params}) {{}}\nfn entry() {{ pair({args}) }}\n"
    )
}

#[test]
fn shared_formal_uses_the_second_site_and_two_resolved_declarations() {
    for swapped in [false, true] {
        let src = pair(swapped);
        let row = one(&src);
        let c = &row["comparison"];
        assert_eq!(row["rule"], "LANG-11", "{row}");
        assert_eq!(c["kind"], "repeated_parameter", "{row}");
        assert_eq!(c["origin"]["formal"], 0);
        assert_eq!(c["origin"]["other"], 0);
        assert_eq!(c["call"]["ordinal"], 1);
        assert_eq!(c["call"]["definition"], "app@1/main/pair");
        assert_eq!(c["call"]["producer"], "core@1/code/describe");
        assert_eq!(
            row["primary"]["span"]["start"],
            src.rfind("code.describe").unwrap()
        );
        for (side, ty, line) in [
            (
                "provided",
                if swapped { "u32" } else { "u64" },
                if swapped { 1 } else { 2 },
            ),
            (
                "expected",
                if swapped { "u64" } else { "u32" },
                if swapped { 2 } else { 1 },
            ),
        ] {
            assert_eq!(c[side]["value"], ty, "{row}");
            let i = c[side]["site"]["secondary"].as_u64().unwrap() as usize;
            assert_eq!(row["secondary"][i]["site"]["line"], line, "{row}");
            assert!(row["secondary"][i]["label"].as_str().unwrap().contains(ty));
        }
    }
}

#[test]
fn cold_warm_shift_rebinds_every_reference_without_rechecking() {
    let dir = tempfile::tempdir().unwrap();
    let check = |src: &str| {
        let product = Driver::new(hirsel_compiler_id::IDENTITY)
            .check(core_request(src, dir.path()), &mut Meter::new(false))
            .unwrap();
        let before = product.rechecked.clone();
        let json = serde_json::to_value(product.machine_diagnostics().unwrap()).unwrap();
        assert_eq!(product.rechecked, before);
        (before, json)
    };
    let src = pair(false);
    let (checks, cold) = check(&src);
    assert!(!checks.is_empty());
    let (checks, warm) = check(&src);
    assert!(checks.is_empty());
    assert_eq!(cold, warm);
    let (checks, moved) = check(&format!("// λ\r\n{src}"));
    assert!(checks.is_empty(), "{checks:?}");
    assert_eq!(cold[0]["comparison"], moved[0]["comparison"]);
    assert_eq!(cold[0]["primary"]["line"], 4);
    assert_eq!(moved[0]["primary"]["line"], 5);
    for (a, b) in cold[0]["secondary"]
        .as_array()
        .unwrap()
        .iter()
        .zip(moved[0]["secondary"].as_array().unwrap())
    {
        assert_eq!(a["label"], b["label"]);
        assert_eq!(a["site"]["line"].as_u64().unwrap() + 1, b["site"]["line"]);
    }
}

#[test]
fn callable_fit_keeps_the_rejected_component_and_accepts_weakening() {
    for (params, marks, kind) in [
        ("x: u32", "", "parameter_mode"),
        ("mut x: u32", " waits", "effect"),
        ("", "", "arity"),
    ] {
        let row = one(&format!(
            "fn f({params}){marks} {{}}\nfn apply[T](work: StaticFn[fn(mut T) -> ()]) {{}}\nfn bad() {{ apply(code.describe(f)) }}\n"
        ));
        assert_eq!(row["comparison"]["kind"], kind, "{row}");
        assert!(row["comparison"]["origin"]["formal"].is_null());
        assert!(
            !row["message"]
                .as_str()
                .unwrap()
                .contains("determined twice")
        );
    }
    let (p, rows) = check_single_source(
        "fn f(mut x: u32) {}\nfn apply[T](work: StaticFn[fn(mut T) -> () waits]) {}\nfn good() { apply(code.describe(f)) }\n",
    );
    assert!(p.accepted(), "{rows:?}");
}

#[test]
fn one_callback_and_pinned_driver_constraints_are_distinct() {
    let row =
        one("fn f(x: u32) -> u64 { 1 }\nfn apply[T](work: fn(T) -> T) {}\nfn bad() { apply(f) }\n");
    assert_eq!(
        row["comparison"]["origin"]["kind"], "within_argument",
        "{row}"
    );
    assert_eq!(
        row["comparison"]["expected"]["path"],
        json!([{"kind":"parameter","index":0}])
    );
    for (body, origin) in [
        ("first::[u32](true)", "explicit_type_argument"),
        ("first(true)", "expected_result"),
    ] {
        let row = one(&format!(
            "fn first[T: plain](a: T) -> T {{ a }}\nfn bad() -> u32 {{ {body} }}\n"
        ));
        assert_eq!(row["comparison"]["origin"]["kind"], origin, "{row}");
        assert_eq!(row["primary"]["line"], 2);
    }
}

#[test]
fn open_descriptor_cannot_borrow_a_later_determination() {
    let source = "fn id[T: plain](x: T) -> T { x }\nfn accept[T](work: StaticFn[fn(T) -> T], x: T) {}\nfn bad() { accept(code.describe(id), 1u32) }\n";
    let row = one(source);
    assert_eq!(row["rule"], "PROG-9", "{row}");
    assert_eq!(
        row["primary"]["span"]["start"],
        source.rfind("id)").unwrap()
    );
    let (p, rows) = check_single_source(&source.replace("accept(code", "accept::[u32](code"));
    assert!(p.accepted(), "{rows:?}");
}

fn dependency(req: &mut crate::CheckRequest, dir: &std::path::Path, name: &str, text: &str) {
    let mut pkg = req.inputs.packages[0].clone();
    pkg.package.name = name.into();
    pkg.dependencies.clear();
    pkg.sources[0].file = dir.join(format!("{name}.hirsel"));
    pkg.sources[0].captured = None;
    pkg.sources[0].modules = vec![name.into()];
    std::fs::write(&pkg.sources[0].file, text).unwrap();
    req.inputs.packages[0]
        .dependencies
        .push(pkg.package.clone());
    req.inputs.packages.push(pkg);
}

#[test]
fn nominal_owners_survive_equal_names_and_layouts() {
    let dir = tempfile::tempdir().unwrap();
    let mut req = core_request(
        "fn pair[T](a: fn(T) -> (), b: fn() -> T) {}\nfn test() { pair(alpha.consume, beta.make) }\n",
        dir.path(),
    );
    dependency(
        &mut req,
        dir.path(),
        "alpha",
        "pub type Item { n: u32 }\npub fn consume(x: Item) {}\n",
    );
    dependency(
        &mut req,
        dir.path(),
        "beta",
        "pub type Item { n: u32 }\npub fn make() -> Item { Item(n: 1) }\n",
    );
    let p = Driver::new(hirsel_compiler_id::IDENTITY)
        .check(req, &mut Meter::new(false))
        .unwrap();
    let rows = p.machine_diagnostics().unwrap();
    assert_eq!(rows.len(), 1, "{rows:?}");
    let c = rows[0].comparison.as_ref().unwrap();
    assert_eq!(c.provided.value, "beta@1/beta/Item");
    assert_eq!(c.expected.value, "alpha@1/alpha/Item");
    assert_eq!(c.origin.other, Some(0));
}

#[test]
fn bound_spelling_stays_in_the_resolved_dependency() {
    for (header, rule) in [
        ("pub fn different() {}", "LANG-7"),
        ("pub fn wrok() {}", "LANG-7"),
        ("fn work() {}", "PROG-2"),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let mut req = core_request(
            "fn test() { let _ = code.describe(client.work) }\n",
            dir.path(),
        );
        dependency(&mut req, dir.path(), "client", header);
        dependency(&mut req, dir.path(), "decoy", "pub fn work() {}");
        let p = Driver::new(hirsel_compiler_id::IDENTITY)
            .check(req, &mut Meter::new(false))
            .unwrap();
        let rows = p.machine_diagnostics().unwrap();
        assert_eq!(rows.len(), 1, "{rows:?}");
        assert_eq!(rows[0].rule.as_deref(), Some(rule));
        assert!(rows[0].fixes.is_empty(), "{rows:?}");
        assert_eq!(
            rows[0].available_members.iter().any(|m| m.name == "wrok"),
            header.contains("wrok"),
            "{rows:?}"
        );
    }
}

#[test]
fn independent_errors_do_not_supply_each_others_constraints() {
    let source = "fn id[T: plain](x: T) -> T { x }\nfn need(x: u32) {}\nfn entry() { need(id(true)); need(false) }\n";
    let (_, rows) = check_single_source(source);
    assert_eq!(rows.len(), 2, "{rows:?}");
    assert!(
        rows.iter()
            .all(|row| row["rule"] == "LANG-11" && row["comparison"]["origin"]["other"].is_null())
    );
    assert!(
        rows.iter()
            .any(|row| row["primary"]["span"]["start"] == source.find("true").unwrap())
    );
    assert!(
        rows.iter()
            .any(|row| row["primary"]["span"]["start"] == source.find("false").unwrap())
    );
}

#[test]
fn unusable_suffix_and_variant_do_not_become_repairs() {
    for helper in [
        "fn take_num_u32(a: u64, b: u32) {}",
        "fn take_num_u32(a: u32) {}",
        "fn take_num_u32(mut a: u32, b: u64) {}",
        "fn take_num_u32(a: u32, b: u64) waits {}",
    ] {
        let row = one(&format!(
            "fn take_num(a: u64, b: u64) {{}}\n{helper}\nfn bad(a: u32) {{ take_num(a, 1u64) }}\n"
        ));
        assert!(
            !row["message"].as_str().unwrap().contains("available:"),
            "{row}"
        );
    }
    let row = one(
        "type Boxed[T] { x: T }\ntype Choice[T] = Only(Boxed[bool]) | More(T)\nfn read[T](take x: Choice[T], y: T) {}\nfn bad() { read(Boxed(x: 1u32), 1u64) }",
    );
    assert!(
        !row["message"].as_str().unwrap().contains("Only(..)"),
        "{row}"
    );
}

#[test]
fn comparison_references_validate_against_the_final_secondary_order() {
    let row = one(&pair(false));
    let count = row["secondary"].as_array().unwrap().len();
    let mut c: hirsel_envelope::Comparison =
        serde_json::from_value(row["comparison"].clone()).unwrap();
    assert_eq!(serde_json::to_value(&c).unwrap(), row["comparison"]);
    assert!(c.valid_sites(true, count));
    c.origin.site = Some(hirsel_envelope::SiteRef::Secondary(count));
    assert!(!c.valid_sites(true, count));
    c.origin.site = Some(hirsel_envelope::SiteRef::Primary(false));
    assert!(!c.valid_sites(true, count));
}

#[test]
fn installed_callback_uses_captured_source_without_loading_its_body() {
    let dir = tempfile::tempdir().unwrap();
    let library = super::library_request("// 😀\r\npub fn consume(x: u32) {}\r\n", dir.path());
    let (_, image) = Driver::new(hirsel_compiler_id::IDENTITY)
        .produce_image(library, &mut Meter::new(false))
        .unwrap();
    let image = image.unwrap();
    std::fs::remove_file(dir.path().join("main.hirsel")).unwrap();
    let app = tempfile::tempdir().unwrap();
    let mut req = super::request(
        "fn apply[T](work: fn(mut T) -> ()) {}\nfn entry() { apply(lib.consume) }",
        app.path(),
    );
    req.library = crate::LibraryInput::Image(image.clone());
    let p = Driver::new(hirsel_compiler_id::IDENTITY)
        .check(req, &mut Meter::new(false))
        .unwrap();
    assert_eq!(image.decoded_bodies(), 0);
    let rows = p.machine_diagnostics().unwrap();
    assert_eq!(rows.len(), 1, "{rows:?}");
    let c = rows[0].comparison.as_ref().unwrap();
    assert_eq!(c.kind, hirsel_envelope::ComparisonKind::ParameterMode);
    let Some(hirsel_envelope::SiteRef::Secondary(index)) = c.provided.site else {
        panic!("{rows:?}")
    };
    let site = &rows[0].secondary[index].site;
    assert_eq!(site.line, Some(2));
    assert_eq!(site.line_text.as_deref(), Some("pub fn consume(x: u32) {}"));
    assert!(rows[0].fixes.is_empty());
    assert_eq!(image.decoded_bodies(), 0);
}

#[test]
fn exhausting_the_enclosing_call_budget_keeps_the_refusal() {
    let mut expr = "true".to_owned();
    for _ in 0..11 {
        expr = format!("id({expr})");
    }
    let row = one(&format!(
        "fn id[T: plain](x: T) -> T {{ x }}\nfn bad() -> u32 {{ {expr} }}\n"
    ));
    assert_eq!(row["rule"], "LANG-11");
    assert_eq!(row["declared"], "bool");
    assert_eq!(row["required"], "u32");
    assert_eq!(row["comparison"]["partial"], true, "{row}");
}
