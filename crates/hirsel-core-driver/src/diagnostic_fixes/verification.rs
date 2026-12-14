use super::*;
use crate::prelude::*;
use hirsel_core_check::check_index;

#[test]
fn rendered_edits_follow_the_current_index_on_warm_and_cold_checks() {
    let dir = tempfile::tempdir().unwrap();
    use crate::diagnostics::verify::{self, Budget, Pass};
    use crate::editor_cache::{Cache, Check};

    let warm_store = dir.path().join("warm");
    let control_store = dir.path().join("control");
    let mut warm_cache = Cache::default();
    let mut control_cache = Cache::default();
    let mut control = Driver::new(hirsel_compiler_id::IDENTITY);
    let mut driver = Driver::new(hirsel_compiler_id::IDENTITY);
    let main = "type Other = Reedy()\n\
                fn member() -> u64 { helpers.carth }\n\
                fn field(p: helpers.Record) -> u64 { p.grein }\n\
                fn variant() -> helpers.Choice { Reedy }\n";
    let common = "pub type Darth { n: u64 }\n\
                  pub type Record { grain: u64 }\n\
                  pub type Choice = Ready | Waiting\n";
    let edits = [
        ("pub const cart: u64 = 1u64\n", &["cart"][..]),
        ("pub const carts: u64 = 1u64\n", &["carts"]),
        ("pub const wagon: u64 = 1u64\n", &[]),
        (
            "pub const wagon: u64 = 1u64\npub const carte: u64 = 2u64\n",
            &["carte"],
        ),
        (
            "pub const cart: u64 = 1u64\npub const carte: u64 = 2u64\n",
            &["cart", "carte"],
        ),
        (
            "const cart: u64 = 1u64\npub const carte: u64 = 2u64\n",
            &["carte"],
        ),
        ("const cart: u64 = 1u64\nconst carte: u64 = 2u64\n", &[]),
    ];
    for (step, (edit, expected)) in edits.into_iter().enumerate() {
        let helpers = format!("{common}{edit}");
        let mut warm_request = modules_request(
            &[("main", main), ("helpers", &helpers)],
            dir.path(),
            &warm_store,
        );
        warm_request.capture_sources().unwrap();
        let mut warm_check = Check::default();
        let warm = driver
            .check_for_editor(warm_request.clone(), &mut warm_cache, &mut warm_check)
            .unwrap();
        let mut control_check = Check::default();
        let control = control
            .check_for_editor(
                CheckRequest {
                    store: control_store.clone(),
                    ..warm_request.clone()
                },
                &mut control_cache,
                &mut control_check,
            )
            .unwrap();
        assert_eq!(warm.rechecked, control.rechecked);
        assert_eq!(warm.root, control.root);
        assert_eq!(
            verify::rows(&warm).unwrap(),
            verify::rows(&control).unwrap()
        );
        assert_eq!(
            serde_json::to_value(warm_check.stats(&warm_cache)).unwrap(),
            serde_json::to_value(control_check.stats(&control_cache)).unwrap()
        );

        let store = warm.check_store.as_ref().unwrap();
        store.commit().unwrap();
        let selector = store.selection(check_index::SELECTION).unwrap();
        let own = pack_state(&warm_store);
        let parse = warm_cache.parse.state();
        let bodies = warm_cache.body_state();
        let mut rows = verify::rows(&warm).unwrap();
        let mut budget = Budget {
            probes: 64,
            obsolete: &|| false,
            pass: Pass::All,
        };
        driver
            .verify(
                &warm_request,
                &warm,
                &mut rows,
                Some(warm_cache.parse_cache()),
                &mut budget,
            )
            .unwrap();
        assert!(budget.probes < 64);
        assert!(rows.iter().flat_map(|row| &row.fixes).all(|fix| {
            fix.verified
                .as_ref()
                .is_some_and(hirsel_envelope::Verified::clean)
        }));

        if step == 0 {
            let record = warm.definitions.values().next().unwrap().record;
            let overlay = store.overlay();
            assert!(overlay.get_body_head(record).unwrap().is_some());
            overlay.remove_damaged(record).unwrap();
            assert!(overlay.get_body_head(record).unwrap().is_none());
            assert!(overlay.overlay_damaged());
            overlay.commit().unwrap();
            assert!(store.get_body_head(record).unwrap().is_some());
            header_changing_probe(&mut driver, &warm_request, &warm, &warm_cache, &helpers);
        }
        store.commit().unwrap();
        assert_eq!(store.selection(check_index::SELECTION).unwrap(), selector);
        assert_eq!(pack_state(&warm_store), own);
        assert_eq!(warm_cache.parse.state(), parse);
        assert_eq!(warm_cache.body_state(), bodies);
        if step > 0 {
            let member = DefPath::from_full("app@1/main/member").unwrap();
            assert!(!warm.rechecked.contains(&member));
        }
        let disk = Driver::new(hirsel_compiler_id::IDENTITY)
            .check(warm_request.clone(), &mut Meter::new(false))
            .unwrap();
        assert!(disk.rechecked.is_empty());
        let cold = Driver::new(hirsel_compiler_id::IDENTITY)
            .check(
                CheckRequest {
                    store: dir.path().join(format!("cold-{step}")),
                    ..warm_request
                },
                &mut Meter::new(false),
            )
            .unwrap();
        for product in [warm, disk, cold] {
            let rows = product.machine_diagnostics().unwrap();
            assert_eq!(rows.len(), 3, "edit {step}");
            for (rule, written, expected, signatures) in [
                ("LANG-7", "carth", expected, Vec::new()),
                ("LANG-9", "grein", &["grain"][..], vec!["grain: u64"]),
                ("LANG-7", "Reedy", &["Ready"][..], vec!["Ready"]),
            ] {
                let start = main.rfind(written).unwrap() as u32;
                let row = rows
                    .iter()
                    .find(|row| {
                        let primary = row.primary.as_ref().unwrap();
                        row.rule.as_deref() == Some(rule)
                            && primary.span.start <= start
                            && start < primary.span.end
                    })
                    .unwrap_or_else(|| panic!("edit {step}: no {rule} row for {written}"));
                assert_eq!(row.fixes.len(), expected.len(), "edit {step}, {rule}");
                for (i, (fix, name)) in row.fixes.iter().zip(expected).enumerate() {
                    assert_eq!(fix.applicability, Applicability::Maybe);
                    let [edit] = fix.edits.as_slice() else {
                        panic!("expected one edit: {fix:?}");
                    };
                    assert_eq!(
                        (edit.module.as_str(), edit.text.as_str()),
                        ("app@1/main", *name)
                    );
                    assert_eq!(edit.span.start, start);
                    assert_eq!(edit.span.end, start + written.len() as u32);
                    let signature = signatures.get(i).map_or_else(
                        || format!("pub const {name}: u64"),
                        |signature| (*signature).to_owned(),
                    );
                    assert_eq!(fix.signature.as_deref(), Some(signature.as_str()));
                }
                let available: Vec<_> = row
                    .available_members
                    .iter()
                    .map(|member| member.name.as_str())
                    .collect();
                assert_eq!(
                    available,
                    if written == "carth" && step == 2 {
                        &["wagon"][..]
                    } else {
                        &[]
                    }
                );
            }
            assert!(
                crate::request_record::Value::of(crate::request_record::Answer {
                    product: &product,
                    diagnostics: &rows,
                    incomplete: &[],
                    resources: &[],
                    reach: None,
                    native: None,
                })
                .is_none(),
                "a whole-request hit has no index from which to derive the edits",
            );
        }
    }
}

fn pack_state(root: &Path) -> Vec<(PathBuf, ContentHash)> {
    fn walk(root: &Path, path: &Path, files: &mut Vec<(PathBuf, ContentHash)>) {
        for entry in std::fs::read_dir(path).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                walk(root, &path, files);
            } else {
                let bytes = std::fs::read(&path).unwrap();
                files.push((
                    path.strip_prefix(root).unwrap().to_owned(),
                    ContentHash::of_bytes(&bytes),
                ));
            }
        }
    }
    let mut files = Vec::new();
    walk(root, &root.join("packs"), &mut files);
    files.sort_unstable_by(|a, b| a.0.cmp(&b.0));
    files
}

fn header_changing_probe(
    driver: &mut Driver,
    request: &CheckRequest,
    product: &CheckProduct,
    cache: &crate::editor_cache::Cache,
    helpers: &str,
) {
    use crate::diagnostics::{
        apply,
        verify::{self, Budget, Pass},
    };
    let mut rows = verify::rows(product).unwrap();
    let target = rows
        .iter()
        .position(|row| row.fixes.iter().any(|fix| fix.edits[0].text == "cart"))
        .unwrap();
    let range = helpers.find("u64 = 1u64").unwrap();
    let edit = crate::diagnostics::Edit {
        module: "app@1/helpers".into(),
        span: hirsel_envelope::Span {
            start: range as u32,
            end: (range + "u64 = 1u64".len()) as u32,
        },
        old: "u64 = 1u64".into(),
        text: "bool = true".into(),
        line: None,
        column: None,
        end_line: None,
        end_column: None,
    };
    rows[target].fixes[0].edits.push(edit);
    driver
        .verify(
            request,
            product,
            &mut rows,
            Some(cache.parse_cache()),
            &mut Budget {
                probes: 64,
                obsolete: &|| false,
                pass: Pass::All,
            },
        )
        .unwrap();
    let fix = &rows[target].fixes[0];
    let mut edited = request.clone();
    edited.store = request.store.with_file_name("cold-header");
    for source in &mut edited.inputs.packages[0].sources {
        let name = format!("app@1/{}", source.modules.join("/"));
        let capture = source.captured.as_mut().unwrap();
        let edits = fix
            .edits
            .iter()
            .filter(|edit| edit.module == name)
            .collect::<Vec<_>>();
        capture.bytes = apply::splice(&capture.bytes, &edits).into();
    }
    let cold = Driver::new(hirsel_compiler_id::IDENTITY)
        .check_for_editor(
            edited,
            &mut crate::editor_cache::Cache::default(),
            &mut crate::editor_cache::Check::default(),
        )
        .unwrap();
    let expected = apply::verdict(&rows, &verify::rows(&cold).unwrap(), &rows[target], fix);
    assert!(expected.answered);
    assert!(
        expected
            .introduced
            .iter()
            .any(|row| row.rule.as_deref() == Some("LANG-11"))
    );
    assert_eq!(fix.verified.as_ref(), Some(&expected));
}
