use super::numeric::bounded_numeric_oracle;
use crate::support::{native_options, source_request};
use hirsel_core_driver::{Backend, CheckRequest, Driver, Meter, package};
use hirsel_core_ids::DefPath;
use hirsel_core_resolve::PackageManifest;
use hirsel_driver_fixtures::run_clean;
use std::path::Path;
use std::process::Command;

/// Run a front case natively: `main` checks each `// expect: run f(args) = v` line of the
/// case, so both engines meet the case's own hand-derived values; exit status i + 1 names
/// the first line that differs.
/// The case's run lines (and `// native: run` lines, for what the evaluator does not
/// run) on a native engine: the returning ones in one program, and each
/// failure in its own. Failures must exit 101 and print the expected cause and any `@line:column` site.
pub(super) fn run_lines_native(backend: Backend, case: &str) {
    let mut main = String::from("pub fn main() -> Result[(), Exit] {\n");
    let runs = case.lines().filter_map(|l| {
        l.strip_prefix("// expect: run ")
            .or_else(|| l.strip_prefix("// native: run "))
    });
    for (i, line) in runs.enumerate() {
        let (call, want) = line.split_once(" = ").expect("a run line");
        // The evaluator checks the trace and held bytes. The native entry compares the value.
        let want = want.split_once(" trace ").map_or(want, |(v, _)| v);
        let want = want.split_once(" used ").map_or(want, |(v, _)| v);
        if let Some(cause) = want.strip_prefix("fail ") {
            let dir = tempfile::tempdir().unwrap();
            let source =
                format!("{case}\npub fn main() -> Result[(), Exit] {{ let _ = {call}; Ok(()) }}\n");
            let request = case_request(&source, dir.path());
            let product = Driver::new(hirsel_compiler_id::IDENTITY)
                .check(request, &mut Meter::new(false))
                .unwrap();
            let entry = DefPath::from_full("app@1/main/main").unwrap();
            let built = product
                .build(&entry, &native_options(backend, dir.path()))
                .unwrap();
            let output = Command::new(&built.executable).output().unwrap();
            assert_eq!(output.status.code(), Some(101), "{call}: {output:?}");
            if let Some((kind, site)) = cause.split_once('@') {
                let site = if site.contains(".hirsel:") {
                    site.to_owned()
                } else {
                    format!("app@1/main.hirsel:{site}")
                };
                assert_eq!(
                    output.stderr,
                    format!("{kind} at {site}\n").as_bytes(),
                    "{call}: {output:?}"
                );
            } else {
                assert!(
                    output.stderr.starts_with(cause.as_bytes()),
                    "{call}: {output:?}"
                );
            }
            continue;
        }
        main += &format!(
            "  if {call} != {want} {{ return Error(Exit(status: {})) }}\n",
            i + 1
        );
    }
    main += "  Ok(())\n}\n";
    ordered_case(backend, &format!("{case}\n{main}"));
}

pub(super) fn case_request(source: &str, dir: &Path) -> CheckRequest {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../core");
    let mut request = source_request(source, dir);
    request.inputs.packages[1] =
        PackageManifest::directory(&root.join("core"), package("core"), true).unwrap();
    if source
        .lines()
        .any(|line| line == "// library: numeric-oracle")
    {
        bounded_numeric_oracle::add_dependency(&mut request.inputs, &root);
    }
    request
}

pub(super) fn ordered_case(backend: Backend, source: &str) {
    let dir = tempfile::tempdir().unwrap();
    let request = case_request(source, dir.path());
    let product = Driver::new(hirsel_compiler_id::IDENTITY)
        .check(request, &mut Meter::new(false))
        .unwrap();
    let entry = DefPath::from_full("app@1/main/main").unwrap();
    let built = product
        .build(&entry, &native_options(backend, dir.path()))
        .unwrap();
    run_clean(&built.executable, 0);
}
