//! PROG-4 refusal cases. A case is the one module of a dependent of the package under
//! test, checked as that dependent; its refusals are decided by the corpus's matcher.
use hirsel_core_driver::checked::Checked;
use hirsel_core_driver::diagnostics::Diagnostic;
use hirsel_core_driver::request_record::RefusalCaseRecord;
use hirsel_core_driver::{CheckRequest, Driver, Meter, package};
use hirsel_core_ids::PackageId;
use hirsel_core_resolve::{CapturedSource, ModuleSource, PackageManifest};
use hirsel_pkg::package_workspace::RefusalCase;

#[path = "../../../core/front/support/cases.rs"]
#[allow(dead_code)]
mod case_source;
#[path = "../../../core/front/support/refusals.rs"]
#[allow(dead_code)]
mod refusal_match;

/// The dependent package a case is checked as. It is unscoped, so no package
/// a manifest declares can take its name.
pub const CASE_PACKAGE: &str = "app";

/// Remove the owner's test-only sources and return the dependencies visible to
/// each refusal case. All cases share this input to library preparation.
pub fn dependencies(request: &mut CheckRequest, owner: &PackageId) -> Vec<PackageId> {
    request.entry = None;
    let mut dependencies = vec![package("core")];
    for row in &mut request.inputs.packages {
        if &row.package == owner {
            row.sources
                .retain(|source| !source.captured.as_ref().is_some_and(|c| c.test));
            if row.dependencies.contains(&package("std")) {
                dependencies.push(package("std"));
            }
        }
    }
    dependencies.push(owner.clone());
    dependencies
}

/// Check just this case as the dependent's main module.
pub fn request(
    base: &CheckRequest,
    dependencies: &[PackageId],
    case: &RefusalCase,
) -> CheckRequest {
    let mut request = base.clone();
    let file = request
        .manifest
        .as_deref()
        .map_or_else(|| case.path.clone().into(), |root| root.join(&case.path));
    request.inputs.packages.push(PackageManifest {
        namespace: None,
        package: package(CASE_PACKAGE),
        dependencies: dependencies.to_vec(),
        sources: vec![ModuleSource {
            package_path: None,
            foreign: None,
            captured: Some(CapturedSource {
                on_disk: true,
                bytes: case.bytes.clone(),
                name: Some(case.path.clone()),
                test: false,
            }),
            file,
            modules: vec!["main".into()],
            signatures: false,
        }],
        toolchain: false,
    });
    request
}

/// Check the dependent and compare its diagnostics with this case's expectations.
pub fn check(
    driver: &mut Driver,
    request: CheckRequest,
    record: Option<&RefusalCaseRecord>,
    case: &RefusalCase,
) -> std::io::Result<serde_json::Value> {
    let checked = driver.check_recorded(
        request,
        &mut Meter::new(false),
        record.map(RefusalCaseRecord::request),
    )?;
    let (product, key) = match checked {
        Checked::Hit(hit) => return Ok(row(case, &hit.render().diagnostics, Vec::new())),
        Checked::Product(product, key) => (product, key),
        Checked::DevInputMatch(_) => unreachable!("ordinary check has no dev candidate"),
    };
    let diagnostics = product.machine_diagnostics()?;
    let problems: Vec<_> = product
        .incomplete
        .iter()
        .map(|gap| format!("unbuilt: {}", gap.message))
        .chain(
            product
                .resources
                .iter()
                .map(|r| format!("resource refusal: {}", r.message)),
        )
        .collect();
    if let (Some(key), Some(record)) = (key, record) {
        record.publish(key, &product, &diagnostics)?;
    }
    Ok(row(case, &diagnostics, problems))
}

fn row(case: &RefusalCase, diagnostics: &[Diagnostic], problems: Vec<String>) -> serde_json::Value {
    let source = String::from_utf8_lossy(&case.bytes);
    let here = |site: &hirsel_core_driver::diagnostics::SourceSite| match (site.line, site.column) {
        (Some(line), Some(column)) if site.module == case.path => format!("{line}:{column}"),
        _ => site.module.clone(),
    };
    let found: Vec<_> = diagnostics
        .iter()
        .map(|d| refusal_match::Found {
            rule: d.rule.clone().unwrap_or_default(),
            at: d.primary.as_ref().map_or_else(String::new, here),
            message: d.message.clone(),
            causes: d.secondary.iter().map(|c| here(&c.site)).collect(),
            declared: d.declared.clone(),
            required: d.required.clone(),
            shape: d.explain.as_ref().and_then(|explain| explain.shape.clone()),
        })
        .collect();
    let compared = refusal_match::compare(&source, &found, false);
    let mut failures = compared.failures;
    for line in &compared.rest {
        failures.push(format!("a refusal case states only diagnostics: `{line}`"));
    }
    if compared.refusals == 0 {
        failures.push("a refusal case expects at least one refusal".into());
    }
    failures.extend(problems);
    serde_json::json!({
        "definition": case.path,
        "refusal": true,
        "passed": failures.is_empty(),
        "source": "checked",
        "failures": failures,
    })
}
