use super::*;
use crate::tests::request;

#[test]
fn entry_waits_policy_is_an_explicit_cached_request_input() {
    let dir = tempfile::tempdir().unwrap();
    let source = "\
pub fn main() { helper() }
fn helper() waits {
let f = fn() -> u64 waits { 42 };
let _ = f()
}
";
    let mut driver = Driver::new(hirsel_compiler_id::IDENTITY);
    let mut req = request(source, dir.path());
    req.entry = Some(DefPath::from_full("app@1/main/main").unwrap());
    let entry = driver.check(req, &mut Meter::new(false)).unwrap();
    // PROG-3 refuses unit main. Only the entry is allowed to call the
    // waiting signature without declaring waits.
    assert!(entry.diagnostics.iter().any(|d| d.rule == "PROG-3"));
    assert!(!entry.diagnostics.iter().any(|d| d.rule == "LANG-8"));
    let library = driver
        .check(request(source, dir.path()), &mut Meter::new(false))
        .unwrap();
    assert!(!library.accepted());
    assert_eq!(
        library.rechecked,
        [DefPath::from_full("app@1/main/main").unwrap()]
    );
    let [refusal] = library.diagnostics.as_slice() else {
        panic!("{:?}", library.diagnostics);
    };
    assert_eq!(refusal.rule, "LANG-8");
    assert_eq!(refusal.declared.as_deref(), Some("not waits"));
    assert_eq!(refusal.required.as_deref(), Some("waits"));
}
#[test]
fn request_hit_preserves_diagnostic_edit_coordinates() {
    let dir = tempfile::tempdir().unwrap();
    let source = "// é\r\nfn f() -> u64 { let n = 7; n }\r\n";
    let product = Driver::new(hirsel_compiler_id::IDENTITY)
        .check(
            crate::tests::request(source, dir.path()),
            &mut Meter::new(false),
        )
        .unwrap();
    let rows = product.machine_diagnostics().unwrap();
    let value = Value::of(Answer {
        product: &product,
        diagnostics: &rows,
        incomplete: &[],
        resources: &[],
        reach: None,
        native: None,
    })
    .expect("a check with an untyped integer literal is recordable");
    let request = Request {
        tuple: Vec::new(),
        native: false,
        workers: None,
        cas: dir.path().join("store"),
        remote: None,
    };
    let key = request.key(product.root);
    publish(request.cas(), None, key, value).unwrap();
    let hit = lookup(key, &request, || {
        product
            .files
            .iter()
            .map(|file| {
                file_name(
                    file.name.as_deref(),
                    &product.index.module_path(file.module),
                )
            })
            .collect()
    })
    .unwrap()
    .unwrap();
    let rendered = hit.render();
    for diagnostics in [&rows, &rendered.diagnostics] {
        let edit = &diagnostics
            .iter()
            .find(|row| row.rule.as_deref() == Some("LANG-11"))
            .unwrap_or_else(|| panic!("expected an untyped literal refusal: {diagnostics:?}"))
            .fixes[0]
            .edits[0];
        assert!(edit.old.is_empty());
        assert_eq!(edit.text, ": u64");
        assert_eq!((edit.span.start, edit.span.end), (28, 28));
        assert_eq!((edit.line, edit.column), (Some(2), Some(22)));
        assert_eq!((edit.end_line, edit.end_column), (Some(2), Some(22)));
    }
}

/// A walk's limit names the setting that chose it, and only that one: the
/// configured instance limit names `build.native.instance_limit`; the same
/// count fixed, and the fixed recursive-instantiation bound, name none.
/// Each survives a recorded reply.
#[test]
fn recorded_resource_refusals_keep_the_setting_that_chose_each_limit() {
    let dir = tempfile::tempdir().unwrap();
    let source = "\
type Wrap[T] { value: T }
fn grow[T](take x: T, n: u64) -> u64 {
if n == 0 { n } else { grow(Wrap(value: take x), n - 1) }
}
pub fn probe(n: u64) -> u64 { grow(n, n) }
fn status() -> u64 { 7 }
pub fn main() -> u64 { status() }
";
    let product = Driver::new(hirsel_compiler_id::IDENTITY)
        .check(request(source, dir.path()), &mut Meter::new(false))
        .unwrap();
    let refusal = |entry: &str, limit| {
        let reached = product
            .reachable(&DefPath::from_full(entry).unwrap(), limit)
            .unwrap();
        let [refusal] = reached.resources.as_slice() else {
            panic!("{:?}", reached.resources);
        };
        refusal.clone()
    };
    // `main` then `status`: the second instance passes a limit of 1.
    let configured = refusal("app@1/main/main", crate::InstanceLimit::native(1));
    // The same walk and count, but no setting chose it.
    let same_count = refusal("app@1/main/main", crate::InstanceLimit::fixed(1));
    assert!(
        configured
            .message
            .contains("--set build.native.instance_limit=N")
    );
    assert!(
        !same_count.message.contains("--set"),
        "{}",
        same_count.message
    );
    // `grow` changes its argument type 13 times, past the fixed 12, under
    // the same configured instance limit.
    let fixed = refusal(
        "app@1/main/probe",
        crate::InstanceLimit::native(crate::native::DEFAULT_INSTANCE_LIMIT),
    );
    let expected = [
        serde_json::json!({
            "kind": "budget_exceeded",
            "knob": "build.native.instance_limit",
            "amount": 2,
            "limit": 1,
            "unit": "instances",
        }),
        serde_json::json!({
            "kind": "budget_exceeded",
            "knob": null,
            "amount": 2,
            "limit": 1,
            "unit": "instances",
        }),
        serde_json::json!({
            "kind": "budget_exceeded",
            "knob": null,
            "amount": 13,
            "limit": 12,
            "unit": "type argument changes",
        }),
    ];
    let rows = product
        .resources_for([&configured, &same_count, &fixed])
        .unwrap();
    let value = Value::of(Answer {
        product: &product,
        diagnostics: &[],
        incomplete: &[],
        resources: &rows,
        reach: None,
        native: None,
    })
    .expect("a measured refusal is recordable");
    let request = Request {
        tuple: Vec::new(),
        native: false,
        workers: None,
        cas: dir.path().join("store"),
        remote: None,
    };
    let key = request.key(product.root);
    publish(request.cas(), None, key, value).unwrap();
    let hit = lookup(key, &request, || {
        product
            .files
            .iter()
            .map(|file| {
                file_name(
                    file.name.as_deref(),
                    &product.index.module_path(file.module),
                )
            })
            .collect()
    })
    .unwrap()
    .unwrap();
    for rows in [&rows, &hit.render().resources] {
        let repairs: Vec<_> = rows
            .iter()
            .map(|row| serde_json::to_value(&row.repair).unwrap())
            .collect();
        assert_eq!(repairs, expected);
        assert!(!rows[1].message.contains("--set"), "{}", rows[1].message);
    }
}
