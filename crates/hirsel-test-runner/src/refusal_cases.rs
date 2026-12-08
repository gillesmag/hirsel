//! PROG-4 refusal cases. A case is the one module of a dependent of the package under
//! test, checked as that dependent; its refusals are decided by the corpus's matcher.
use hirsel_core_driver::{CheckProduct, CheckRequest, package};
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

/// `base` with the package under test's test sources removed and the case added as module
/// `main` of a package that depends on core, the package under test, and std when the
/// package under test does.
pub fn request(base: &CheckRequest, owner: &PackageId, case: &RefusalCase) -> CheckRequest {
    let mut request = base.clone();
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
    let file = request
        .manifest
        .as_deref()
        .map_or_else(|| case.path.clone().into(), |root| root.join(&case.path));
    request.inputs.packages.push(PackageManifest {
        namespace: None,
        package: package(CASE_PACKAGE),
        dependencies,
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

/// The case's report row: it passes when its refusals are exactly its `refuse` lines and
/// its other diagnostic lines hold, and it states nothing but diagnostics.
pub fn row(product: &CheckProduct, case: &RefusalCase) -> std::io::Result<serde_json::Value> {
    let source = String::from_utf8_lossy(&case.bytes);
    let here = |site: &hirsel_core_driver::diagnostics::SourceSite| match (site.line, site.column) {
        (Some(line), Some(column)) if site.module == case.path => format!("{line}:{column}"),
        _ => site.module.clone(),
    };
    let found: Vec<_> = product
        .machine_diagnostics()?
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
    for gap in &product.incomplete {
        failures.push(format!("unbuilt: {}", gap.message));
    }
    for resource in &product.resources {
        failures.push(format!("resource refusal: {}", resource.message));
    }
    Ok(serde_json::json!({
        "definition": case.path,
        "refusal": true,
        "passed": failures.is_empty(),
        "source": "checked",
        "failures": failures,
    }))
}
