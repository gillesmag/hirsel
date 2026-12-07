use super::request;
use hirsel_core_driver::{CheckRequest, Driver, Meter};
use hirsel_core_eval as eval;
use hirsel_core_ids::DefPath;
use std::path::Path;

#[test]
fn prog8_unrelated_parse_failure_does_not_suppress_other_results() {
    let dir = tempfile::tempdir().unwrap();
    let source = "fn answer() -> u64 { 42 }\nfn independently_bad() -> u64 { true }\n";
    let mut req = request(source, dir.path());
    let bad = dir.path().join("broken.hirsel");
    std::fs::write(&bad, "fn broken(\n").unwrap();
    req.inputs.packages[0]
        .sources
        .push(hirsel_core_resolve::ModuleSource {
            package_path: None,
            foreign: None,
            captured: None,
            file: bad,
            modules: vec!["broken".into()],
            signatures: false,
        });
    let product = Driver::new(hirsel_compiler_id::IDENTITY)
        .check(req, &mut Meter::new(false))
        .unwrap();
    assert!(!product.accepted());
    let diagnostics = product.machine_diagnostics().unwrap();
    assert!(
        diagnostics.len() >= 2,
        "{}",
        serde_json::to_string(&diagnostics).unwrap()
    );
    assert!(
        diagnostics
            .iter()
            .any(|d| d.rule.as_deref() == Some("LANG-11")
                && d.primary.as_ref().is_some_and(|p| p.module == "app@1/main"
                    && &source[p.span.start as usize..p.span.end as usize] == "true"))
    );
    let answer = DefPath::from_full("app@1/main/answer").unwrap();
    let d = product.demand(&answer).unwrap();
    assert_eq!(
        eval::run(d.ir().unwrap(), d.check.function.unwrap(), &[], 1_000_000).outcome,
        eval::Outcome::Returned(vec![42])
    );
}

#[test]
fn prog7_machine_refusal_spans_point_into_current_file_bytes() {
    let dir = tempfile::tempdir().unwrap();
    // The refused `n` is the found `u16` where the result's `u64` is expected (LANG-11):
    // the machine form carries both facts, found as declared and expected as required.
    let source =
        "// leading comment\nfn good() -> u64 { 42 }\nfn bad() -> u64 { let n: u16 = 7; n }\n";
    let result = Driver::new(hirsel_compiler_id::IDENTITY)
        .check(request(source, dir.path()), &mut Meter::new(false))
        .unwrap();
    let diagnostics = result.machine_diagnostics().unwrap();
    let refusal = diagnostics
        .iter()
        .find(|d| d.rule.as_deref() == Some("LANG-11"))
        .unwrap();
    let primary = refusal.primary.as_ref().unwrap();
    assert_eq!(primary.module, "app@1/main");
    let span = primary.span;
    assert_eq!(span.start as usize, source.rfind('n').unwrap());
    assert_eq!(&source[span.start as usize..span.end as usize], "n");
    let json = serde_json::to_value(refusal).unwrap();
    assert_eq!(json["declared"], "u16");
    assert_eq!(json["required"], "u64");
    assert!(json.get("secondary").is_none());
}

#[test]
fn prog7_invalid_utf8_diagnostics_keep_raw_byte_spans() {
    let dir = tempfile::tempdir().unwrap();
    let req = request("", dir.path());
    std::fs::write(dir.path().join("main.hirsel"), [0xf0, 0x28, 0x8c, 0x28]).unwrap();
    let product = Driver::new(hirsel_compiler_id::IDENTITY)
        .check(req, &mut Meter::new(false))
        .unwrap();
    let diagnostics = product.machine_diagnostics().unwrap();
    assert!(!diagnostics.is_empty());
    let primary = diagnostics[0].primary.as_ref().unwrap();
    assert_eq!(primary.module, "app@1/main");
    assert_eq!((primary.span.start, primary.span.end), (0, 1));
}

#[test]
fn parser_nesting_exhaustion_keeps_its_file_site_and_limit() {
    let dir = tempfile::tempdir().unwrap();
    let limit = hirsel_core_syntax::PARSER_NESTING_LIMIT;
    let source = format!(
        "// header\ntype T = {}u64{}",
        "List[".repeat(limit),
        "]".repeat(limit)
    );
    let at = source.find("u64").unwrap() as u32;
    let product = Driver::new(hirsel_compiler_id::IDENTITY)
        .check(request(&source, dir.path()), &mut Meter::new(false))
        .unwrap();
    assert!(!product.accepted());
    assert!(product.diagnostics.is_empty());
    assert!(product.incomplete.is_empty());
    let resource = product
        .resources
        .iter()
        .find(|r| r.message.starts_with("parser resource refusal:"))
        .unwrap();
    assert_eq!(resource.primary.item, u32::MAX);
    assert_eq!(
        resource.primary.span,
        hirsel_core_syntax::Span {
            start: at,
            end: at + 3
        }
    );
    assert!(
        resource
            .message
            .contains(&format!("nesting limit of {limit}"))
    );
}

/// LANG-12 at `std.codec.of()`: a closed type without `codec`, and a generic body's
/// parameter that does not declare it, are refused at the call that fixes T, not
/// resolved to a maker nor left as a gap; so is a List or Map whose element is not
/// `codec`, which has a std maker (`of_list`, `of_map`) otherwise. The call is rewritten to T's codec, so a
/// rewrite placed before the bound check would accept or gap instead.
#[test]
fn codec_of_without_the_bound_is_refused_at_the_call() {
    let dir = tempfile::tempdir().unwrap();
    let app = dir.path().join("app");
    std::fs::create_dir(&app).unwrap();
    let source = "type Plain { n: u64 }\n\
                  fn closed() -> std.codec.Codec[Plain] { std.codec.of() }\n\
                  fn open[T]() -> std.codec.Codec[T] { std.codec.of() }\n\
                  fn listed() -> std.codec.Codec[List[Plain]] { std.codec.of() }\n\
                  fn mapped() -> std.codec.Codec[Map[u64, Option[Plain]]] { std.codec.of() }\n";
    std::fs::write(app.join("main.hirsel"), source).unwrap();
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../core");
    let mut request = CheckRequest::program(&app, &root, &dir.path().join("store")).unwrap();
    request.entry = None;
    let product = Driver::new(hirsel_compiler_id::IDENTITY)
        .check(request, &mut Meter::new(false))
        .unwrap();
    let mut sites: Vec<_> = product
        .machine_diagnostics()
        .unwrap()
        .into_iter()
        .map(|d| {
            let primary = d.primary.as_ref().unwrap();
            (
                d.rule.clone().unwrap_or_default(),
                primary.span.start as usize,
                primary.span.end as usize,
            )
        })
        .collect();
    sites.sort();
    let calls: Vec<_> = source
        .match_indices("std.codec.of()")
        .map(|(at, call)| ("LANG-12".to_string(), at, at + call.len()))
        .collect();
    assert_eq!(sites, calls);
}

// A codec declaration's generated items repeat its refusals at text no one wrote, past the
// end of the file. The declaration's own refusals stand (a field that is not codec, at the
// field; a default of another type, at the default) and the generated ones are dropped; a
// gap only the generated items meet (`of` at a recursive type the frame loop does not take,
// a member on both sides of a Result) is reported once, at the
// authored field, with the declaration and operation as causal sites.
// Spans by hand from the source.
#[test]
fn derived_codec_refusals_point_at_the_declaration() {
    let dir = tempfile::tempdir().unwrap();
    let app = dir.path().join("app");
    std::fs::create_dir(&app).unwrap();
    let source = "type Plain { n: u64 }\n\
                  type Held: codec { a: u64, f: Plain }\n\
                  type Sum: codec = A | B(Plain)\n\
                  type Late: codec { s: i64 = \"x\" }\n\
                  type Both: codec { r: List[Result[Both, Both]] }\n\
                  type Pairs: codec { t: Both }\n\
                  fn nested() -> std.codec.Codec[List[Option[Both]]] { std.codec.of() }\n";
    std::fs::write(app.join("main.hirsel"), source).unwrap();
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../core");
    let mut request = CheckRequest::program(&app, &root, &dir.path().join("store")).unwrap();
    request.entry = None;
    let product = Driver::new(hirsel_compiler_id::IDENTITY)
        .check(request, &mut Meter::new(false))
        .unwrap();
    let span = |text: &str| {
        let at = source.find(text).unwrap();
        (at, at + text.len())
    };
    let mut refusals: Vec<_> = product
        .machine_diagnostics()
        .unwrap()
        .into_iter()
        .map(|d| {
            let s = d.primary.as_ref().unwrap().span;
            (
                d.rule.clone().unwrap_or_default(),
                (s.start as usize, s.end as usize),
            )
        })
        .collect();
    refusals.sort();
    let b = source.find("B(Plain)").unwrap() + 2;
    assert_eq!(
        refusals,
        vec![
            ("LANG-11".to_string(), span("\"x\"")),
            ("OWN-4".to_string(), span("f: Plain")),
            ("OWN-4".to_string(), (b, b + 5)),
        ]
    );
    let mut gaps: Vec<_> = product
        .machine_incomplete()
        .unwrap()
        .into_iter()
        .map(|g| {
            let s = g.primary.as_ref().unwrap().span;
            ((s.start as usize, s.end as usize), g.message.to_string())
        })
        .collect();
    gaps.sort();
    let gap = "the codec of this type is not built".to_string();
    assert_eq!(
        gaps,
        vec![
            (
                span("t: Both"),
                format!("deriving encode for Pairs, field/variant path t: {gap}")
            ),
            (span("std.codec.of()"), gap)
        ]
    );
}

// Bad static event budgets otherwise reach describe and report only Bounds.
#[test]
fn runner_event_limits_report_the_field_value_and_range() {
    use hirsel_core_ids::PackageId;
    use hirsel_core_resolve::{ModuleSource, PackageManifest};

    let dir = tempfile::tempdir().unwrap();
    let source = include_str!("event_limits.hirsel");
    let mut req = request(source, dir.path());
    let runner = PackageId::v1("runner");
    let file = dir.path().join("runner.hirsel");
    std::fs::write(
        &file,
        "pub type EventLimits: shareable + send { count: u32, byte_count: u64 }
const EVENT_COUNT_MAX: u32 = 64
const EVENT_BYTES_MAX: u64 = 65536",
    )
    .unwrap();
    req.inputs.packages[0].dependencies.push(runner.clone());
    req.inputs.packages.insert(
        0,
        PackageManifest {
            namespace: None,
            package: runner,
            dependencies: vec![],
            toolchain: true,
            sources: vec![ModuleSource {
                package_path: None,
                foreign: None,
                captured: None,
                file,
                modules: vec!["runner".into()],
                signatures: false,
            }],
        },
    );
    let result = Driver::new(hirsel_compiler_id::IDENTITY)
        .check(req, &mut Meter::new(false))
        .unwrap();
    let mut refusals: Vec<_> = result
        .machine_diagnostics()
        .unwrap()
        .into_iter()
        .map(|d| {
            let primary = d.primary.as_ref().unwrap();
            assert_eq!(primary.module, "app@1/main");
            let span = primary.span;
            (
                &source[span.start as usize..span.end as usize],
                d.message.to_string(),
            )
        })
        .collect();
    refusals.sort_unstable();
    assert_eq!(
        refusals,
        [
            (
                "0u32",
                "EventLimits.count is 0, allowed range is 1..=64".into()
            ),
            (
                "0u64",
                "EventLimits.byte_count is 0, allowed range is 1..=65536".into(),
            ),
            (
                "65536u64 + 1u64",
                "EventLimits.byte_count is 65537, allowed range is 1..=65536".into(),
            ),
            (
                "TOO_MANY",
                "EventLimits.count is 65, allowed range is 1..=64".into(),
            ),
        ],
    );
}
