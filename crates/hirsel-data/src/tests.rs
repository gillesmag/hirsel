use super::*;
use serde_json::json;

const SCHEMA: &str = r#"
pub type Site: codec {
    banner: String,
    labels: Map[String, u64],
    attempts: u8 = 3,
    credential: Option[String] = None,
}
"#;

#[test]
fn checked_data_laws() {
    let two = "pub type Pair { value: u64 }";
    let lower = |nodes, depth| {
        Descriptor::lower_with_limits(
            "sample",
            two,
            "Pair",
            SchemaLimits::new(nodes, depth).unwrap(),
        )
    };
    assert!(lower(2, 2).is_ok());
    assert_eq!(
        lower(1, 2).unwrap_err().kind,
        ErrorKind::Limit("host.data.schema_nodes")
    );
    assert_eq!(
        lower(2, 1).unwrap_err().kind,
        ErrorKind::Limit("host.data.schema_depth")
    );
    for (nodes, depth, key) in [
        (0, 1, "host.data.schema_nodes"),
        (65_537, 1, "host.data.schema_nodes"),
        (1, 0, "host.data.schema_depth"),
        (1, 65, "host.data.schema_depth"),
    ] {
        assert_eq!(SchemaLimits::new(nodes, depth), Err(key));
    }
    let schema = Descriptor::lower("orders_v1", SCHEMA, "Site").unwrap();
    let read = |text: &str| decode(text.as_bytes(), &[&schema], Limits::default());
    let doc = read(
        r#"orders_v1.Site(labels: [("k", 18446744073709551615)], // stays
        banner: "hello")"#,
    )
    .unwrap();
    assert_eq!(
        doc.value,
        json!({"labels":[["k", "18446744073709551615"]],"banner":"hello","attempts":3,"credential":{"case":"None","fields":[]}})
    );
    for bad in [
        "other.Site(labels: [], banner: \"secret\")",
        "orders_v1.Site(labels: [])",
        "orders_v1.Site(labels: [], banner: include(\"secret\"))",
        "orders_v1.Site(labels: [], banner: \"secret\" + \"rest\")",
        "orders_v1.Site(labels: [], banner: \"secret\", banner: \"again\")",
    ] {
        let error = read(bad).unwrap_err();
        assert!(!format!("{error:?}").contains("secret"));
    }
    let duplicate = r#"orders_v1.Site(banner: "", labels: [("a", 1), ("\u{61}", 2)])"#;
    let error = read(duplicate).unwrap_err();
    assert_eq!(
        &duplicate[error.issues[0].primary.span.start as usize
            ..error.issues[0].primary.span.end as usize],
        r#""\u{61}""#
    );
    let first = error.issues[0].related.unwrap().span;
    assert_eq!(
        &duplicate[first.start as usize..first.end as usize],
        r#""a""#
    );
    assert!(Descriptor::lower("orders_v1", &SCHEMA.replace("= 3", "= 256"), "Site").is_err());
    let limits = Limits {
        input_bytes: 1,
        ..Limits::default()
    };
    assert_eq!(
        decode(b"not utf8\xff", &[&schema], limits)
            .unwrap_err()
            .outcome,
        Outcome::Limit("input bytes")
    );
}

#[test]
fn host_and_guest_structure_preserve_values_and_error_spans() {
    let grants = include_str!("../../hirsel-config-schema/schemas/grants.hirsel");
    let package = include_str!("../../hirsel-config-schema/schemas/pkg_v1.hirsel");
    let policy = include_str!("../../../core/programs/runner/edge-policy-schema.hirsel");
    let package = format!("{package}\n{policy}\n{grants}");
    let user = include_str!("../../hirsel-config-schema/schemas/user_v1.hirsel");
    let user = format!("{user}\n{grants}");
    let schemas = [
        ("pkg_v1", "Package", package.as_str()),
        ("pkg_v1", "Workspace", package.as_str()),
        ("user_v1", "Config", user.as_str()),
        ("pkg_v1", "Stack", package.as_str()),
        (
            "orders_v1",
            "Site",
            include_str!("../../hirsel-config-schema/fixtures/orders_v1.hirsel"),
        ),
    ]
    .map(|(module, root, source)| {
        let descriptor = Descriptor::lower(module, source, root).unwrap();
        if (module, root) == ("user_v1", "Config") {
            descriptor.with_empty_list_default("git_auth").unwrap()
        } else {
            descriptor
        }
    });
    assert!(
        schemas[0].hooked().is_some(),
        "Package declares a validation hook"
    );
    let docs: [&[u8]; 5] = [
        include_bytes!("../../hirsel-config-schema/fixtures/app/hirsel.hcfg"),
        include_bytes!("../../hirsel-config-schema/fixtures/hirsel.hcfg"),
        include_bytes!("../../hirsel-config-schema/fixtures/config.hcfg"),
        include_bytes!("../../hirsel-config-schema/fixtures/stack.hcfg"),
        include_bytes!("../../hirsel-config-schema/fixtures/site.hcfg"),
    ];
    for (i, doc) in docs.into_iter().enumerate() {
        for (j, schema) in schemas.iter().enumerate() {
            let limits = Limits::default();
            let host = structure(doc, &[schema], limits).map(|d| d.value);
            let guest =
                read::guest_with_budget(doc, schema, limits, &mut |_| Ok(()), |value, _| {
                    value.projection()
                });
            assert_eq!(guest, host, "document {i}, schema {j}");
            assert_eq!(host.is_ok(), i == j);
            let admitted = decode(doc, &[schema], limits).map(|d| d.value);
            if i == j && schema.hooked().is_some() {
                let report = admitted.unwrap_err();
                assert_eq!(report.outcome, Outcome::Invalid);
                assert_eq!(report.issues.len(), 1);
                assert_eq!(report.issues[0].code, "data.structure");
                assert!(report.issues[0].message.contains("carries no rule image"));
            } else {
                assert_eq!(admitted, host, "document {i}, schema {j}");
            }
        }
    }
}

// tools/decoder-fuzz builds this crate's test configuration with the libFuzzer
// callback for nightly discovery. No other build compiles it.
#[cfg(fuzzing)]
#[path = "../../../tools/decoder-fuzz/host_target.rs"]
mod host_target;
/// The limits every reviewed and discovered `.hcfg` document is read under.
const REVIEWED_LIMITS: Limits = Limits {
    input_bytes: 4096,
    depth: 16,
    nodes: 256,
    collection: 8,
    decoded_bytes: 1024,
    comparison_bytes: 4096,
    diagnostics: 1,
    validation_steps: 1 << 22,
    validation_bytes: 1 << 22,
};

#[derive(Debug, PartialEq, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
enum Observed {
    Decoded(serde_json::Value),
    /// The document is not a value of the schema.
    Invalid(String),
    /// The document is past one of the limits.
    Limit(String),
}

fn orders() -> Descriptor {
    let source = include_str!("../../hirsel-config-schema/fixtures/orders_v1.hirsel");
    Descriptor::lower("orders_v1", source, "Site").unwrap()
}

/// The owner predicate of the `.hcfg` reader: the host's value or typed
/// refusal, which the guest projection of the same bytes must equal.
fn observe(schema: &Descriptor, bytes: &[u8]) -> Observed {
    let host = decode(bytes, &[schema], REVIEWED_LIMITS).map(|document| document.value);
    let guest = read::guest_with_budget(
        bytes,
        schema,
        REVIEWED_LIMITS,
        &mut |_| Ok(()),
        |value, _| value.projection(),
    );
    assert_eq!(guest, host, "guest and host readings");
    match host {
        Ok(value) => Observed::Decoded(value),
        Err(error) => match error.outcome {
            Outcome::Invalid => Observed::Invalid(error.issues[0].message.clone()),
            Outcome::Limit(limit) => Observed::Limit(limit.into()),
            resource => panic!("the reader ran out of {resource:?}"),
        },
    }
}

/// Discovery's entry to the owner predicate. `expect` is a declared status
/// that the observation must also meet. Returns the observation.
#[cfg(fuzzing)]
fn discovered(input: &[u8], _schedule: usize, expect: Option<&str>) -> String {
    let observation = match observe(&orders(), input) {
        Observed::Decoded(value) => format!("decoded {value}"),
        Observed::Invalid(reason) => format!("invalid {reason}"),
        Observed::Limit(limit) => format!("limit {limit}"),
    };
    if let Some(expect) = expect {
        let status = observation.split(' ').next().unwrap();
        assert_eq!(status, expect, "discovered: declared status");
    }
    observation
}

#[test]
fn reviewed_hcfg() {
    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Setup {
        schema: String,
    }
    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Schedule {
        kind: String,
    }
    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Budget {
        input_bytes: u64,
        depth: u64,
        nodes: u64,
        collection: u64,
        decoded_bytes: u64,
        comparison_bytes: u64,
        diagnostics: u64,
    }
    type Case = hirsel_reviewed_corpus::Case<Budget, Setup, Observed, Schedule>;
    let cases: Vec<(Case, Vec<u8>)> = hirsel_reviewed_corpus::read(
        hirsel_reviewed_corpus::HCFG,
        "hcfg",
        "reviewed_hcfg",
        "hcfg-document",
        "hirsel-data-projection",
    )
    .unwrap();
    let mut statuses = [0; 3];
    for (case, bytes) in cases {
        let id = &case.id;
        let budget = &case.limits;
        let limits = Limits::from([
            budget.input_bytes,
            budget.depth,
            budget.nodes,
            budget.collection,
            budget.decoded_bytes,
            budget.comparison_bytes,
            budget.diagnostics,
            REVIEWED_LIMITS.validation_steps,
            REVIEWED_LIMITS.validation_bytes,
        ]);
        assert_eq!(
            format!("{limits:?}"),
            format!("{REVIEWED_LIMITS:?}"),
            "{id}"
        );
        assert_eq!(case.setup.schema, "orders_v1.Site", "{id}");
        assert!(
            matches!(case.schedules.as_slice(), [one] if one.kind == "contiguous"),
            "{id}"
        );
        // Two replays, each from a newly lowered schema.
        let first = observe(&orders(), &bytes);
        assert_eq!(observe(&orders(), &bytes), first, "{id}: replay");
        assert_eq!(first, case.expected, "{id}");
        let status = match first {
            Observed::Decoded(_) => 0,
            Observed::Invalid(_) => 1,
            Observed::Limit(_) => 2,
        };
        statuses[status] += 1;
        eprintln!("{id}: {} twice", ["decoded", "invalid", "limit"][status]);
    }
    // A value, a semantic refusal and a budget refusal are separate cases.
    assert!(statuses.iter().all(|&count| count > 0), "{statuses:?}");
}

#[test]
fn occurrence_reports_admit_only_complete_values() {
    let schema = Descriptor::lower(
        "app",
        "pub type R: codec { n: u8, xs: List[u8], m: Map[String,u8], retry: u8 = 3, opt: Option[u8] }",
        "R",
    )
    .unwrap();
    let valid = r#"app.R(n: 1, xs: [2, 0x02], m: [("a", 7)])"#;
    let field = |name: &str| PathPart::Field(name.to_owned());
    let limits = Limits {
        diagnostics: 0,
        ..Limits::default()
    };
    let doc = decode(valid.as_bytes(), &[&schema], limits).unwrap();
    let location = |spelling: &str, role| {
        let start = valid.find(spelling).unwrap() as u32;
        Origin {
            role,
            span: Span {
                start,
                end: start + spelling.len() as u32,
            },
        }
    };
    assert_eq!(
        doc.key_origin(&[field("xs")]),
        Some(location("xs", Role::Label))
    );
    assert_eq!(
        doc.origin(&[field("xs"), PathPart::Index(0)]),
        Some(location("2", Role::Value))
    );
    assert_eq!(
        doc.origin(&[field("xs"), PathPart::Index(1)]),
        Some(location("0x02", Role::Value))
    );
    assert_eq!(
        doc.key_origin(&[field("m"), PathPart::Index(0)]),
        Some(location("\"a\"", Role::MapKey))
    );
    assert_eq!(
        doc.origin(&[field("m"), PathPart::Index(0)]),
        Some(location("7", Role::Value))
    );
    let close = valid.rfind(')').unwrap() as u32;
    for (name, role) in [("opt", Role::Omitted), ("retry", Role::DeclaredDefault)] {
        assert_eq!(
            doc.origin(&[field(name)]),
            Some(Origin {
                role,
                span: Span {
                    start: close,
                    end: close
                }
            })
        );
        assert_eq!(doc.literal_span(&[field(name)]), None);
    }
    let admit = |bytes: &[u8], limits| {
        read::guest_with_budget(bytes, &schema, limits, &mut |_| Ok(()), |value, _| {
            value.projection()
        })
    };
    assert_eq!(admit(valid.as_bytes(), limits).unwrap(), doc.value);
    let bad = r#"app.R(z: 1, b: 9, a: 7, xs: [false, "x"], m: [("a", 2), ("\u{61}", 1)])"#;
    let verify = |source: &str, limits| {
        let report = decode(source.as_bytes(), &[&schema], limits).unwrap_err();
        let guest = read::guest_with_budget(
            source.as_bytes(),
            &schema,
            limits,
            &mut |_| Ok(()),
            |_, _| panic!("incomplete input reached typed admission"),
        );
        assert_eq!(guest, Err::<(), _>(report.clone()));
        report
    };
    for cap in [0, 1, 2, 6, 7, 8] {
        let report = verify(
            bad,
            Limits {
                diagnostics: cap,
                ..limits
            },
        );
        let expected = [
            ("data.unknown_field", "", Role::Label, "a", None),
            ("data.unknown_field", "", Role::Label, "b", None),
            ("data.unknown_field", "", Role::Label, "z", None),
            ("data.missing_field", "n", Role::Omitted, "", None),
            ("data.scalar", "xs", Role::Value, "false", None),
            ("data.scalar", "xs", Role::Value, "\"x\"", None),
            (
                "data.duplicate_key",
                "m",
                Role::MapKey,
                r#""\u{61}""#,
                Some("\"a\""),
            ),
        ];
        let slice = |span: Span| &bad[span.start as usize..span.end as usize];
        let details: Vec<_> = report
            .issues
            .iter()
            .map(|issue| {
                (
                    issue.code.as_str(),
                    issue.path.first().map_or("", String::as_str),
                    issue.primary.role,
                    slice(issue.primary.span),
                    issue.related.map(|r| slice(r.span)),
                )
            })
            .collect();
        assert_eq!(details, expected[..cap.min(expected.len())]);
        assert_eq!(report.truncated, cap < expected.len());
        assert_eq!(
            report.outcome,
            if cap == 0 {
                Outcome::Limit("diagnostics")
            } else {
                Outcome::Invalid
            }
        );
        if let Some(issue) = report.issues.get(3) {
            assert_eq!(issue.primary.span.start as usize, bad.len() - 1);
        }
    }
    let hard = verify(
        "app.R(n: false, xs: [1], m: [])",
        Limits {
            depth: 2,
            diagnostics: 4,
            ..limits
        },
    );
    assert_eq!(hard.outcome, Outcome::Limit("depth"));
    assert_eq!(
        hard.issues
            .iter()
            .map(|i| (i.message.as_str(), i.path.as_slice()))
            .collect::<Vec<_>>(),
        [("expected scalar literal", ["n".to_owned()].as_slice())]
    );
    let syntax = verify(
        "app.R(n: @)",
        Limits {
            diagnostics: 1,
            ..limits
        },
    );
    assert_eq!(syntax.outcome, Outcome::Invalid);
    assert_eq!(syntax.issues[0].code, "data.syntax");
    assert_eq!(
        verify("app.R(n: @)", limits).outcome,
        Outcome::Limit("diagnostics")
    );
}

#[test]
fn human_readable_hcfg_errors_render_location_line_suggestion_and_legal_fields() {
    let schema = Descriptor::lower("orders_v1", SCHEMA, "Site").unwrap();
    let doc = "orders_v1.Site(\n    baner: \"hi\",\n    labels: [],\n)\n";
    let report = decode(doc.as_bytes(), &[&schema], Limits::default()).unwrap_err();
    assert_eq!(report.issues[0].code, "data.unknown_field");
    assert_eq!(report.issues[0].message, "unknown field");
    let rendered = report.render(Some(std::path::Path::new("site.hcfg")), doc.as_bytes());
    assert!(
        rendered.contains("site.hcfg:2:5: unknown field `baner`"),
        "{rendered}"
    );
    assert!(rendered.contains("baner: \"hi\","), "{rendered}");
    assert!(rendered.contains("^^^^^"), "{rendered}");
    assert!(rendered.contains("did you mean `banner`?"), "{rendered}");
    assert!(
        rendered.contains("legal fields: banner, labels, attempts, credential"),
        "{rendered}"
    );
    assert!(!rendered.contains("Invalid("), "{rendered}");
    assert!(!report.to_string().contains("Invalid("), "{report}");

    let fix = report.issues[0].fix.as_ref().expect("a near field");
    assert_eq!(
        &doc[fix.span.start as usize..fix.span.end as usize],
        "baner"
    );
    assert_eq!(fix.replacement, "banner");
    decode(fix.apply(doc).as_bytes(), &[&schema], Limits::default()).unwrap();

    for doc in [
        "orders_v1.Site(qqqqqqqq: \"hi\", banner: \"x\", labels: [])",
        "orders_v1.Site(baner: \"hi\", banner: \"x\", labels: [])",
    ] {
        let report = decode(doc.as_bytes(), &[&schema], Limits::default()).unwrap_err();
        assert_eq!(report.issues[0].code, "data.unknown_field");
        assert_eq!(report.issues[0].fix, None);
    }

    let fault = ReadFault {
        kind: ErrorKind::Invalid("wrong nominal root"),
        span: Span { start: 0, end: 5 },
    };
    assert!(
        fault
            .render(Some(std::path::Path::new("site.hcfg")), doc.as_bytes())
            .starts_with("site.hcfg:1:1: wrong nominal root\n  orders_v1.Site(")
    );
    let fault_text = fault.to_string();
    assert!(!fault_text.contains("Invalid("), "{fault_text}");
    assert!(fault_text.contains("wrong nominal root"), "{fault_text}");

    // Old user_v1.Config fields (`contexts`, `default_context`) include a migration hint.
    let user_schema = Descriptor::lower(
        "user_v1",
        "pub type Config { host: Option[String], routes: List[String], cache: Option[String] }",
        "Config",
    )
    .unwrap();
    let old = "user_v1.Config(contexts: [], routes: [])\n";
    let old_report = decode(old.as_bytes(), &[&user_schema], Limits::default()).unwrap_err();
    let old_rendered = old_report.render(
        Some(std::path::Path::new(
            "/home/alice/.config/hirsel/config.hcfg",
        )),
        old.as_bytes(),
    );
    assert!(
        old_rendered
            .contains("/home/alice/.config/hirsel/config.hcfg:1:16: unknown field `contexts`"),
        "{old_rendered}"
    );
    assert!(
        old_rendered.contains("operator contexts were removed from user_v1.Config"),
        "{old_rendered}"
    );
    assert!(
        old_rendered.contains("legal fields: host, routes, cache"),
        "{old_rendered}"
    );
}
